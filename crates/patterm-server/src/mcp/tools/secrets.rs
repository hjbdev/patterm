//! An agent's secrets: `secret_request`, `secret_list`, `secret_run` and
//! `secret_write`. `browser_fill_secret` arrives with the browser service
//! (see `secrets::browser_fill`).
//!
//! A paired host's agents are refused, as on the TypeScript server, both
//! here and by their absence from the peer method table.

use std::collections::BTreeMap;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::secrets::{
    InjectionPlace, SecretInjection, SecretKind, SecretUse, SessionSecret,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::mcp::{Call, Registry, refused};
use crate::secrets::runner::{self, DEFAULT_RUN_SECONDS, MAX_RUN_SECONDS, RunEnv, RunInput};
use crate::secrets::{SecretRequest, js_trim, usage};

/// What agents read about secrets, in `help` and inline.
pub const SECRET_INSTRUCTIONS: &[&str] = &[
    "When a task needs a password, API key or token, call secret_request. Never ask the user to paste one into the conversation, and never print, echo, log or commit a secret value.",
    "The user enters it in Patterm and chooses how you may use it: through Patterm's egress proxy for API requests (secret_run with urls), as a value in a command's environment (secret_run with env, or secret_write for a .env file), or typed into your browser with browser_fill_secret. A message arrives when it is ready; secret_list shows each secret's usage.",
    "Prefer the proxy for API keys: the key never reaches your processes, and it works only for the hosts the user allowed.",
];

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "secret_request",
            "secrets",
            "Ask the user for a password, API key or token. They enter it in Patterm, never in the conversation, and decide how you may use it. It lasts 24 hours unless they choose longer. Returns at once; a message arrives when it is ready.",
        )
        .usage(SECRET_INSTRUCTIONS)
        .changes(&[ChangeTopic::Secrets])
        .handle(request);
    registry
        .tool(
            "secret_list",
            "secrets",
            "List your session's secrets: their status, allowed hosts, and how to use each. Never shows values.",
        )
        .reads()
        .handle(async |call: Call, _args: NoArgs| {
            local_only(&call)?;
            let session = call
                .app
                .secrets
                .live_session(&call.app.db, &call.caller.session_id)
                .await?;
            let listed: Vec<Value> = call
                .app
                .secrets
                .list(&call.app.db, &session.id)
                .await?
                .iter()
                .map(view)
                .collect();
            Ok(json!({ "secrets": listed }))
        });
    registry
        .tool(
            "secret_run",
            "secrets",
            "Run a shell command with your secrets in its environment and return its exit code and output, with secret values and proxy URLs masked. Patterm runs it outside your own shell and sandbox, without stdin; use it only for commands that need a secret.",
        )
        .usage(&[
            "env maps variable names to secrets, such as {\"STRIPE_KEY\": \"stripe_test\"}; a login's fields are \"github_login.username\" and \"github_login.password\". urls maps names to proxy addresses, such as {\"STRIPE_URL\": \"stripe_test\"} or \"stripe_test@api.stripe.com\", that stand in for https://<host>/ and add the key.",
            "It runs in your working folder unless cwd says otherwise, and stops after timeout_seconds (default 50, at most 600); some harnesses stop waiting for a tool after about a minute. Output keeps the last 64 KB of each stream.",
        ])
        .destructive()
        .open_world(true)
        .changes(&[])
        .handle(run);
    registry
        .tool(
            "secret_write",
            "secrets",
            "Write secrets into a dotenv file as NAME=value lines, replacing ones already there. The file gets mode 0600 and is added to .git/info/exclude unless git already ignores it. Never returns the values.",
        )
        .destructive()
        .idempotent()
        .open_world(false)
        .changes(&[])
        .handle(write);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

// The kinds, uses and placements as agents name them.
#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    ApiKey,
    Login,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Use {
    Env,
    Proxy,
    Browser,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Place {
    Header,
    Query,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Injection {
    #[serde(rename = "in")]
    place: Place,
    name: String,
    #[serde(default)]
    prefix: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequestArgs {
    /// A short handle such as "stripe_test" or "github_login".
    #[schemars(regex(pattern = "^[a-z][a-z0-9_]{0,63}$"))]
    name: String,
    /// "login" holds a username and password; "api_key" one value.
    #[serde(default = "api_key")]
    kind: Kind,
    /// What you need it for, shown to the user.
    #[schemars(length(min = 1, max = 500))]
    purpose: String,
    /// Hosts it is for, such as "api.stripe.com" or "*.example.com". Required for the proxy and the browser.
    #[schemars(length(max = 20))]
    hosts: Option<Vec<String>>,
    /// How you want to use it: "proxy" (API requests through Patterm), "env" (values in secret_run and secret_write), "browser" (browser_fill_secret). The user decides.
    uses: Option<Vec<Use>>,
    /// Where the proxy puts the credential. Defaults to the header "Authorization: Bearer <value>".
    injection: Option<Injection>,
}

fn api_key() -> Kind {
    Kind::ApiKey
}

/// Secrets belong to agents on this host, never another host's.
fn local_only(call: &Call) -> AppResult<()> {
    if call.caller.session_role == "remote" {
        Err(refused("Secrets belong to agents on their own host"))
    } else {
        Ok(())
    }
}

async fn request(call: Call, args: RequestArgs) -> AppResult<Value> {
    let tool = "secret_request";
    local_only(&call)?;
    let purpose = js_trim(&args.purpose).to_owned();
    if purpose.is_empty() {
        return Err(invalid(tool, "purpose must be at least 1 character"));
    }
    let hosts = crate::secrets::socket::hosts(&args.hosts.unwrap_or_default())
        .map_err(|_| invalid(tool, "hosts must each be between 1 and 253 characters"))?;
    if args.uses.as_ref().is_some_and(|uses| uses.len() > 3) {
        return Err(invalid(tool, "uses must have at most 3 items"));
    }
    let injection = args
        .injection
        .map(|injection| {
            crate::secrets::socket::injection(SecretInjection {
                place: match injection.place {
                    Place::Header => InjectionPlace::Header,
                    Place::Query => InjectionPlace::Query,
                },
                name: injection.name,
                prefix: injection.prefix,
            })
            .map_err(|_| invalid(tool, "injection name must match ^[A-Za-z0-9_-]{1,100}$"))
        })
        .transpose()?;
    let kind = match args.kind {
        Kind::ApiKey => SecretKind::ApiKey,
        Kind::Login => SecretKind::Login,
    };
    let uses: Vec<SecretUse> = args
        .uses
        .unwrap_or_default()
        .into_iter()
        .map(|use_| match use_ {
            Use::Env => SecretUse::Env,
            Use::Proxy => SecretUse::Proxy,
            Use::Browser => SecretUse::Browser,
        })
        .collect();
    let uses = if !uses.is_empty() {
        uses
    } else if kind == SecretKind::Login {
        vec![SecretUse::Browser]
    } else if !hosts.is_empty() {
        vec![SecretUse::Proxy]
    } else {
        vec![SecretUse::Env]
    };
    let session = call
        .app
        .secrets
        .live_session(&call.app.db, &call.caller.session_id)
        .await?;
    let (secret, created) = call
        .app
        .secrets
        .request(
            &call.app,
            &session,
            SecretRequest {
                name: args.name,
                kind,
                purpose,
                hosts,
                uses,
                injection,
            },
        )
        .await?;
    let message = if secret.status == patterm_protocol::secrets::SecretStatus::Ready {
        format!("\"{}\" is already available.", secret.name)
    } else {
        format!(
            "{} the user to enter \"{}\" in Patterm. You will get a message when it is ready; carry on with other work meanwhile, or stop and wait.",
            if created { "Asked" } else { "Reminded" },
            secret.name
        )
    };
    Ok(json!({ "ok": true, "secret": view(&secret), "message": message }))
}

/// Variable names and the secrets they hold, in the order given.
#[derive(Default)]
struct Refs(Vec<(String, String)>);

impl<'de> Deserialize<'de> for Refs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // serde_json's map keeps the order with `preserve_order`.
        let map = serde_json::Map::<String, Value>::deserialize(deserializer)?;
        map.into_iter()
            .map(|(name, reference)| match reference {
                Value::String(reference) => Ok((name, reference)),
                _ => Err(serde::de::Error::custom("values must be strings")),
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl Refs {
    /// Checks names and references as the TypeScript schema did.
    fn checked(&self, tool: &str, field: &str) -> AppResult<&[(String, String)]> {
        static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new("^[A-Za-z_][A-Za-z0-9_]{0,127}$").expect("variable name pattern")
        });
        for (name, reference) in &self.0 {
            if !NAME.is_match(name) {
                return Err(invalid(
                    tool,
                    &format!("{field} has a name that is not an environment variable name"),
                ));
            }
            if !(1..=400).contains(&reference.encode_utf16().count()) {
                return Err(invalid(
                    tool,
                    &format!("{field} values must be between 1 and 400 characters"),
                ));
            }
        }
        Ok(&self.0)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    /// The shell command, run with sh -c (cmd.exe on Windows).
    command: String,
    /// Environment variables holding secret values, by secret name or name.field.
    #[schemars(with = "Option<BTreeMap<String, String>>")]
    env: Option<Refs>,
    /// Environment variables holding proxy URLs, by secret name or name@host.
    #[schemars(with = "Option<BTreeMap<String, String>>")]
    urls: Option<Refs>,
    /// Folder to run in, relative to your working folder.
    cwd: Option<String>,
    #[serde(default = "default_run_seconds")]
    #[schemars(range(min = 1, max = 600))]
    timeout_seconds: i64,
}

fn default_run_seconds() -> i64 {
    i64::from(DEFAULT_RUN_SECONDS)
}

async fn run(call: Call, args: RunArgs) -> AppResult<runner::RunResult> {
    let tool = "secret_run";
    local_only(&call)?;
    if !(1..=20_000).contains(&args.command.encode_utf16().count()) {
        return Err(invalid(
            tool,
            "command must be between 1 and 20000 characters",
        ));
    }
    if args
        .cwd
        .as_ref()
        .is_some_and(|cwd| !(1..=4096).contains(&cwd.encode_utf16().count()))
    {
        return Err(invalid(tool, "cwd must be between 1 and 4096 characters"));
    }
    let env = args.env.unwrap_or_default();
    let urls = args.urls.unwrap_or_default();
    let (env, urls) = (env.checked(tool, "env")?, urls.checked(tool, "urls")?);
    let timeout = u32::try_from(args.timeout_seconds.clamp(1, i64::from(MAX_RUN_SECONDS)))
        .unwrap_or(DEFAULT_RUN_SECONDS);
    let secrets = &call.app.secrets;
    let session = secrets
        .live_session(&call.app.db, &call.caller.session_id)
        .await?;
    let mut entries = Vec::new();
    for (name, reference) in env {
        let value = secrets
            .command_value(&call.app.db, &session.id, reference)
            .await?;
        entries.push(RunEnv {
            name: name.clone(),
            mask: value.clone(),
            value,
            label: reference.clone(),
        });
    }
    for (name, reference) in urls {
        let value = secrets
            .proxy_url(&call.app.db, &session.id, reference)
            .await?;
        // The URL's token is the credential, so masking it hides any form
        // of the URL.
        let token = url::Url::parse(&value)
            .ok()
            .and_then(|url| url.path().split('/').nth(1).map(str::to_owned))
            .unwrap_or_default();
        entries.push(RunEnv {
            name: name.clone(),
            value,
            label: format!("{reference} url"),
            mask: token,
        });
    }
    if entries.is_empty() {
        return Err(refused(
            "secret_run needs at least one secret in env or urls; run other commands in your own shell",
        ));
    }
    let cwd = runner::place(session.cwd.as_deref(), args.cwd.as_deref())?;
    secrets
        .runner
        .run(RunInput {
            session_id: session.id,
            command: args.command,
            cwd,
            env: entries,
            timeout_seconds: timeout,
        })
        .await
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    /// The file, such as ".env.local", relative to your working folder.
    path: String,
    /// Variable names and the secrets they hold, by secret name or name.field.
    #[schemars(with = "BTreeMap<String, String>")]
    env: Refs,
}

async fn write(call: Call, args: WriteArgs) -> AppResult<Value> {
    let tool = "secret_write";
    local_only(&call)?;
    if !(1..=4096).contains(&args.path.encode_utf16().count()) {
        return Err(invalid(tool, "path must be between 1 and 4096 characters"));
    }
    let refs = args.env.checked(tool, "env")?;
    let secrets = &call.app.secrets;
    let session = secrets
        .live_session(&call.app.db, &call.caller.session_id)
        .await?;
    let mut entries = Vec::new();
    for (name, reference) in refs {
        entries.push((
            name.clone(),
            secrets
                .command_value(&call.app.db, &session.id, reference)
                .await?,
        ));
    }
    if entries.is_empty() {
        return Err(refused("Name at least one secret to write"));
    }
    let file = runner::place(session.cwd.as_deref(), Some(&args.path))?;
    let written = runner::write(&file, &entries).await?;
    let mut reply = json!({
        "ok": true,
        "path": file.to_string_lossy(),
        "written": entries.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        "excluded_by": written.excluded,
    });
    if let Some(warning) = written.warning {
        reply["warning"] = json!(warning);
    }
    Ok(reply)
}

/// A secret as its agent sees it.
fn view(secret: &SessionSecret) -> Value {
    json!({
        "name": secret.name,
        "kind": secret.kind,
        "status": secret.status,
        "purpose": secret.purpose,
        "allowed_hosts": secret.allowed_hosts,
        "uses": secret.uses,
        "expires_at": secret.expires_at,
        "usage": usage(secret),
    })
}

/// Arguments the TypeScript schema refused, named as this server names
/// the others.
fn invalid(tool: &str, problem: &str) -> AppError {
    refused(format!("invalid arguments for {tool}: {problem}"))
}
