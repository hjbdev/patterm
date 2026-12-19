//! Copies the MCP servers each harness configures for itself into Patterm.
//! The harnesses' files are only read, never changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use patterm_protocol::mcp_servers::{
    McpAuth, McpDelivery, McpImportAdded, McpImportResult, McpImportSkipped, SaveMcpServer,
    SaveMcpTransport,
};
use serde_json::{Map, Value};

use super::servers;

/// Earlier harnesses win when two define the same name differently.
const ORDER: [&str; 3] = ["claude", "codex", "opencode"];

struct Candidate {
    harness: &'static str,
    input: SaveMcpServer,
}

/// Where to look, and the environment Codex's variables come from.
pub struct Sources {
    pub home: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Sources {
    pub fn current() -> Option<Self> {
        Some(Self {
            home: std::env::home_dir()?,
            env: std::env::vars().collect(),
        })
    }

    fn discover(&self) -> (Vec<Candidate>, Vec<McpImportSkipped>) {
        let mut candidates = Vec::new();
        let mut skipped = Vec::new();
        let mut add = |harness: &'static str, name: &str, entry: &Value| match convert(
            harness, name, entry, &self.env,
        ) {
            Ok(input) => candidates.push(Candidate { harness, input }),
            Err(reason) => skipped.push(McpImportSkipped {
                harness: Some(harness.into()),
                name: name.into(),
                reason,
            }),
        };

        let claude = read_json(&self.home.join(".claude.json"));
        for (name, entry) in object(claude.get("mcpServers")) {
            add("claude", name, entry);
        }
        let mut project_only = Vec::new();
        for (project, value) in object(claude.get("projects")) {
            for name in object(value.get("mcpServers")).keys() {
                project_only.push(McpImportSkipped {
                    harness: Some("claude".into()),
                    name: name.clone(),
                    reason: format!("Only configured for {project}; Patterm servers are global"),
                });
            }
        }

        let codex_home = self
            .env
            .get("CODEX_HOME")
            .filter(|home| !home.is_empty())
            .map_or_else(|| self.home.join(".codex"), PathBuf::from);
        let codex = std::fs::read_to_string(codex_home.join("config.toml"))
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|table| serde_json::to_value(table).ok())
            .unwrap_or(Value::Null);
        for (name, entry) in object(codex.get("mcp_servers")) {
            add("codex", name, entry);
        }

        let config_home = self
            .env
            .get("XDG_CONFIG_HOME")
            .filter(|home| !home.is_empty())
            .map_or_else(|| self.home.join(".config"), PathBuf::from);
        for file in ["opencode.jsonc", "opencode.json", "config.json"] {
            let Some(opencode) = read_json_file(&config_home.join("opencode").join(file)) else {
                continue;
            };
            let mcp = object(opencode.get("mcp"));
            // OpenCode 2 nests servers under mcp.servers and still accepts mcp.NAME.
            for (name, entry) in object(mcp.get("servers")) {
                add("opencode", name, entry);
            }
            for (name, entry) in mcp {
                if name != "servers" && name != "timeout" && truthy(entry.get("type")) {
                    add("opencode", name, entry);
                }
            }
            break;
        }
        skipped.extend(project_only);
        (candidates, skipped)
    }
}

/// Adds servers Patterm doesn't have yet.
pub async fn import(
    app: &crate::app::App,
    sources: &Sources,
) -> crate::error::AppResult<McpImportResult> {
    let (candidates, mut skipped) = sources.discover();
    let mut groups: Vec<(String, Vec<Candidate>)> = Vec::new();
    for candidate in candidates {
        let key = candidate.input.name.to_lowercase();
        match groups.iter_mut().find(|(name, _)| *name == key) {
            Some((_, group)) => group.push(candidate),
            None => groups.push((key, vec![candidate])),
        }
    }
    let mut added = Vec::new();
    for (_, mut group) in groups {
        group.sort_by_key(|candidate| {
            ORDER
                .iter()
                .position(|harness| *harness == candidate.harness)
        });
        let mut group = group.into_iter();
        let Some(chosen) = group.next() else { continue };
        let name = chosen.input.name.clone();
        if servers::find_by_name(app, &name).await?.is_some() {
            skipped.push(McpImportSkipped {
                harness: None,
                name,
                reason: "Already in Patterm".into(),
            });
            continue;
        }
        let mut from = vec![chosen.harness.to_owned()];
        for other in group {
            if same_endpoint(&chosen.input.transport, &other.input.transport) {
                if !from.iter().any(|harness| harness == other.harness) {
                    from.push(other.harness.into());
                }
            } else {
                skipped.push(McpImportSkipped {
                    harness: Some(other.harness.into()),
                    name: name.clone(),
                    reason: format!(
                        "Differs from the {} definition, which was imported",
                        chosen.harness
                    ),
                });
            }
        }
        match servers::save(app, chosen.input).await {
            Ok(_) => added.push(McpImportAdded { name, from }),
            Err(error) => skipped.push(McpImportSkipped {
                harness: Some(chosen.harness.into()),
                name,
                reason: error.to_string(),
            }),
        }
    }
    Ok(McpImportResult { added, skipped })
}

/// A registry input, or why the entry can't be imported.
fn convert(
    harness: &str,
    name: &str,
    entry: &Value,
    env: &BTreeMap<String, String>,
) -> Result<SaveMcpServer, String> {
    let mut command = None;
    let mut args = Vec::new();
    let mut environment = BTreeMap::new();
    let mut url = None;
    let mut headers = BTreeMap::new();
    if harness == "opencode" {
        match entry.get("type").and_then(Value::as_str) {
            Some("local") => {
                let parts = strings(entry.get("command"));
                command = parts.first().cloned();
                args = parts.into_iter().skip(1).collect();
                environment = string_map(entry.get("environment"));
            }
            Some("remote") => {
                url = string(entry.get("url"));
                headers = string_map(entry.get("headers"));
            }
            _ => {}
        }
    } else {
        command = string(entry.get("command"));
        args = strings(entry.get("args"));
        environment = string_map(entry.get("env"));
        url = string(entry.get("url"));
        headers = string_map(entry.get(if harness == "codex" {
            "http_headers"
        } else {
            "headers"
        }));
        if harness == "claude"
            && let Some(kind @ ("sse" | "ws")) = entry.get("type").and_then(Value::as_str)
        {
            return Err(format!(
                "{} servers are not supported by every harness",
                kind.to_uppercase()
            ));
        }
        if harness == "codex" {
            for (header, variable) in string_map(entry.get("env_http_headers")) {
                let value = env
                    .get(&variable)
                    .ok_or_else(|| format!("Header {header} reads {variable}, which is not set"))?;
                headers.insert(header, value.clone());
            }
            if let Some(bearer) = string(entry.get("bearer_token_env_var")) {
                let value = env
                    .get(&bearer)
                    .ok_or_else(|| format!("The bearer token variable {bearer} is not set"))?;
                headers.insert("Authorization".into(), format!("Bearer {value}"));
            }
            for variable in strings(entry.get("env_vars")) {
                if let Some(value) = env.get(&variable) {
                    environment.insert(variable, value.clone());
                }
            }
        }
    }
    let enabled = entry.get("enabled") != Some(&Value::Bool(false))
        && entry.get("disabled") != Some(&Value::Bool(true));
    let transport = if let Some(command) = command {
        SaveMcpTransport::Stdio {
            command,
            args,
            env: environment,
        }
    } else if let Some(url) = url {
        let authorization = headers
            .keys()
            .any(|header| header.eq_ignore_ascii_case("authorization"));
        SaveMcpTransport::Http {
            url,
            headers,
            auth: if authorization {
                McpAuth::None
            } else {
                McpAuth::Oauth
            },
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_scopes: None,
        }
    } else {
        return Err("Has neither a command nor a URL".into());
    };
    Ok(SaveMcpServer {
        id: None,
        name: name.to_owned(),
        enabled,
        delivery: McpDelivery::default(),
        transport,
    })
}

fn same_endpoint(left: &SaveMcpTransport, right: &SaveMcpTransport) -> bool {
    match (left, right) {
        (SaveMcpTransport::Http { url: left, .. }, SaveMcpTransport::Http { url: right, .. }) => {
            left == right
        }
        (
            SaveMcpTransport::Stdio {
                command: left,
                args: left_args,
                ..
            },
            SaveMcpTransport::Stdio {
                command: right,
                args: right_args,
                ..
            },
        ) => left == right && left_args == right_args,
        _ => false,
    }
}

fn read_json(path: &Path) -> Value {
    read_json_file(path).unwrap_or(Value::Null)
}

/// JSON with comments and trailing commas, as OpenCode and Claude accept.
fn read_json_file(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&strip_jsonc(&text))
        .ok()
        .filter(Value::is_object)
}

/// Removes `//` and `/* */` comments and commas before `}` or `]`, outside
/// strings.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
                out.push(' ');
            }
            // Strings end in a quote, so a comma here is always JSON's own.
            '}' | ']' => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.remove(end - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn object(value: Option<&Value>) -> &Map<String, Value> {
    static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    value.and_then(Value::as_object).unwrap_or(&EMPTY)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(_) => true,
    }
}

fn string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    object(value)
        .iter()
        .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_keeps_only_json() {
        let text = r#"{
            "a": [1, 2, // last
            ],
            "b": "x,} // y", /* note */ "c": {"d": 1,
                /* trailing */ },
        }"#;
        assert_eq!(
            serde_json::from_str::<Value>(&strip_jsonc(text)).expect("JSON"),
            serde_json::json!({ "a": [1, 2], "b": "x,} // y", "c": { "d": 1 } })
        );
    }
}
