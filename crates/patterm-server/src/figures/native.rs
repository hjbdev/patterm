//! Native Rune figures: PsychoScript pages agents show in Rune's sandboxed
//! `@rune/ui` renderer. The parent module holds the HTML figures before them,
//! which paired hosts on older versions can still read.

use axum::http::StatusCode;
use patterm_protocol::figures::StoredNativeFigure;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::native_templates;
use super::{FIGURE_ID, MAX_HTML_CHARS, TEMPLATE_NAME, TEMPLATE_NAME_MESSAGE, js_json, templates};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::Caller;

/// Native scripts are bounded like legacy HTML pages.
pub const MAX_SCRIPT_CHARS: usize = MAX_HTML_CHARS;
const MAX_TITLE_CHARS: usize = 200;
const MAX_TEMPLATE_NAME_CHARS: usize = 120;
const MAX_INPUT_ERRORS: usize = 8;
const ARGUMENTS: [&str; 7] = [
    "id", "title", "script", "template", "version", "data", "height",
];

/// `figure_render`: checks a native figure, stores either its literal script
/// or the template version and data it names, and returns the transcript
/// reference.
pub async fn render(app: &App, _caller: &Caller, args: &Map<String, Value>) -> AppResult<Value> {
    let input = RenderInput::read(args).map_err(|errors| rejected(&errors))?;
    let id = input
        .id
        .clone()
        .unwrap_or_else(|| format!("fig_{}", hex::encode(rand::random::<[u8; 3]>())));
    let reference = format!("[patterm_figure:{id}]");
    let shown = format!(
        "Not shown yet. Put {reference} on its own line in your reply where it belongs and write around it; do not describe what the figure already shows."
    );
    let mut page = Map::new();
    if let Some(id) = &input.id {
        page.insert("id".into(), json!(id));
    }
    page.insert("title".into(), json!(input.title));
    if let Some(height) = args.get("height") {
        page.insert("height".into(), height.clone());
    }
    let mut reply = Map::new();
    reply.insert("ok".into(), json!(true));
    reply.insert("ref".into(), json!(reference));
    reply.insert("shown".into(), json!(shown));
    if let Some(template) = input.template {
        let data = args.get("data").cloned().unwrap_or(Value::Null);
        let (name, version) = native_templates::check(&app.db, &template, input.version, &data)
            .await?
            .map_err(|errors| rejected(&errors))?;
        page.insert("template".into(), json!(template));
        page.insert("data".into(), data);
        let drawn = json!({ "name": name, "version": version });
        let sha256 = save(&app.db, json!({ "page": page, "template": drawn })).await?;
        reply.insert("template".into(), drawn);
        reply.insert("sha256".into(), json!(sha256));
        return Ok(Value::Object(reply));
    }
    let script = input.script.unwrap_or_default();
    page.insert("script".into(), json!(script));
    let sha256 = save(&app.db, json!({ "page": page })).await?;
    reply.insert("sha256".into(), json!(sha256));
    Ok(Value::Object(reply))
}

fn rejected(errors: &[String]) -> AppError {
    AppError::http(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!(
            "figure_render: nothing was rendered. Fix these and call again:\n{}",
            templates::bullets(errors)
        ),
    )
}

struct RenderInput {
    id: Option<String>,
    title: String,
    script: Option<String>,
    template: Option<String>,
    version: Option<i64>,
}

impl RenderInput {
    fn read(args: &Map<String, Value>) -> Result<Self, Vec<String>> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
        let mut issues = Vec::new();
        let id = text("id");
        if id.as_deref().is_some_and(|id| !FIGURE_ID.is_match(id)) {
            issues.push("id: use letters, digits, _ and -, up to 48".to_owned());
        }
        let title = crate::util::js_trim(&text("title").unwrap_or_default()).to_owned();
        if utf16_len(&title) < 1 {
            issues.push("title: String must contain at least 1 character(s)".to_owned());
        }
        if utf16_len(&title) > MAX_TITLE_CHARS {
            issues.push(format!(
                "title: String must contain at most {MAX_TITLE_CHARS} character(s)"
            ));
        }
        let script = text("script");
        if let Some(script) = &script {
            if script.is_empty() {
                issues.push("script: send the figure as script".to_owned());
            } else if utf16_len(script) > MAX_SCRIPT_CHARS {
                issues.push(format!(
                    "script: keep the script under {MAX_SCRIPT_CHARS} characters"
                ));
            }
        }
        let template = text("template");
        if let Some(template) = &template {
            if utf16_len(template) > MAX_TEMPLATE_NAME_CHARS {
                issues.push(format!(
                    "template: String must contain at most {MAX_TEMPLATE_NAME_CHARS} character(s)"
                ));
            }
            if !TEMPLATE_NAME.is_match(template) {
                issues.push(format!("template: {TEMPLATE_NAME_MESSAGE}"));
            }
        }
        let version = args
            .get("version")
            .and_then(Value::as_f64)
            .map(|version| version as i64);
        if version.is_some_and(|version| version < 1) {
            issues.push("version: Number must be greater than or equal to 1".to_owned());
        }
        let unknown: Vec<String> = args
            .keys()
            .filter(|key| !ARGUMENTS.contains(&key.as_str()))
            .map(|key| format!("'{key}'"))
            .collect();
        if !unknown.is_empty() {
            issues.push(format!(
                "input: Unrecognized key(s) in object: {}",
                unknown.join(", ")
            ));
        }
        let data = args.contains_key("data");
        match (&script, &template) {
            (Some(_), Some(_)) => {
                issues.push("template: send script or template, not both".to_owned())
            }
            (None, None) => issues.push(
                "script: send the figure as script, or name a saved template with its data"
                    .to_owned(),
            ),
            _ => {}
        }
        if template.is_none() && (data || version.is_some()) {
            let field = if data { "data" } else { "version" };
            issues.push(format!("{field}: data and version go with template"));
        }
        if template.is_some() && !data {
            issues.push("data: send the data the template draws".to_owned());
        }
        if !issues.is_empty() {
            issues.truncate(MAX_INPUT_ERRORS);
            return Err(issues);
        }
        Ok(Self {
            id,
            title,
            script,
            template,
            version,
        })
    }
}

/// Stores a validated native page by the hash of its JSON and returns the hash.
async fn save(db: &Database, figure: Value) -> AppResult<String> {
    let payload = js_json(&figure);
    let sha256 = hex::encode(Sha256::digest(&payload));
    sqlx::query(
        "insert or ignore into native_figures (sha256, payload_json, created_at) values (?, ?, ?)",
    )
    .bind(&sha256)
    .bind(&payload)
    .bind(crate::time::now_iso())
    .execute(db.write())
    .await?;
    Ok(sha256)
}

/// A stored native page by its hash, or `None` when it isn't saved or no longer reads.
pub async fn stored(db: &Database, sha256: &str) -> AppResult<Option<StoredNativeFigure>> {
    if !super::is_sha256(sha256) {
        return Ok(None);
    }
    let payload: Option<String> =
        sqlx::query_scalar("select payload_json from native_figures where sha256 = ?")
            .bind(sha256)
            .fetch_optional(db.read())
            .await?;
    Ok(payload.and_then(|json| serde_json::from_str::<StoredNativeFigure>(&json).ok()))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}
