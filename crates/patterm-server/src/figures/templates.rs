//! Saved html_render templates, shared by the workspace: an HTML page, a
//! JSON Schema for the data it draws, and an example of that data. Agents
//! publish versions; each is written once and never changed, so a figure
//! that names a version draws the same page for good. Who published a
//! version is Patterm's record of the caller, shown to the owner in
//! Settings.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use jsonschema::Draft;
use jsonschema::error::ValidationErrorKind;
use patterm_protocol::figures::{
    TemplateExample, TemplatePage, TemplatePublisher, TemplateVersion,
};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

use super::{MAX_DATA_CHARS, js_json, utf16_len};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::Caller;
use crate::mcp::schema::format_instance_path;

const MAX_SCHEMA_CHARS: usize = 64_000;
const MAX_ERRORS: usize = 8;

#[derive(sqlx::FromRow)]
struct Row {
    name: String,
    version: i64,
    description: String,
    html: String,
    schema_json: String,
    example_json: String,
    sha256: String,
    published_by_role: String,
    published_by_name: Option<String>,
    published_at: String,
}

impl Row {
    fn version(&self) -> TemplateVersion {
        TemplateVersion {
            name: self.name.clone(),
            version: u32::try_from(self.version).unwrap_or_default(),
            description: self.description.clone(),
            sha256: self.sha256.clone(),
            published_by: TemplatePublisher {
                role: self.published_by_role.clone(),
                name: self.published_by_name.clone(),
            },
            published_at: self.published_at.clone(),
        }
    }
}

macro_rules! template_columns {
    () => {
        "name, version, description, html, schema_json, example_json, sha256, published_by_role, published_by_name, published_at"
    };
}

#[derive(Serialize)]
pub struct Published {
    #[serde(flatten)]
    pub version: TemplateVersion,
    pub unchanged: bool,
}

#[derive(Serialize)]
pub struct Listed {
    #[serde(flatten)]
    pub version: TemplateVersion,
    pub versions: i64,
}

#[derive(Serialize)]
pub struct Fill {
    #[serde(flatten)]
    pub version: TemplateVersion,
    pub schema: Value,
    pub example: Value,
}

/// What `template_publish` takes, read loosely so each mistake gets its
/// own message.
pub struct PublishInput {
    pub name: String,
    pub description: String,
    pub html: String,
    pub schema: Map<String, Value>,
    pub example: Option<Value>,
}

/// A new version, unless it matches the latest one exactly, which is
/// returned instead so republishing the same files is harmless.
pub async fn publish(db: &Database, input: PublishInput, caller: &Caller) -> AppResult<Published> {
    let mut errors = Vec::new();
    let local: Vec<String> = super::image_paths(&input.html)
        .into_iter()
        .chain(super::video_paths(&input.html))
        .collect();
    if !local.is_empty() {
        let named: Vec<String> = local
            .iter()
            .take(3)
            .map(|file| format!("\"{file}\""))
            .collect();
        errors.push(format!(
            "html: templates cannot show local files ({}); use data: or https URLs",
            named.join(", ")
        ));
    }
    let schema = Value::Object(input.schema);
    let schema_json = js_json(&schema);
    if utf16_len(&schema_json) > MAX_SCHEMA_CHARS {
        errors.push(format!(
            "schema: keep it under {MAX_SCHEMA_CHARS} characters"
        ));
    }
    let example_json = input.example.as_ref().map(js_json);
    match &example_json {
        None => errors.push("example: send an example of the data".to_owned()),
        Some(json) if utf16_len(json) > MAX_DATA_CHARS => {
            errors.push(format!(
                "example: keep it under {MAX_DATA_CHARS} characters"
            ));
        }
        Some(_) => {}
    }
    if errors.is_empty() {
        match compile(&schema) {
            Ok(validator) => {
                let example = input.example.as_ref().unwrap_or(&Value::Null);
                errors.extend(
                    schema_errors(&validator, example)
                        .into_iter()
                        .map(|error| format!("example: {error}")),
                );
            }
            Err(error) => errors.push(format!("schema: {error}")),
        }
    }
    if !errors.is_empty() {
        return Err(AppError::refused(format!(
            "template_publish: nothing was published. Fix these and call again:\n{}",
            bullets(&errors)
        )));
    }
    let example_json = example_json.unwrap_or_default();
    let sha256 = hex::encode(Sha256::digest(js_json(&[
        &input.description,
        &input.html,
        &schema_json,
        &example_json,
    ])));
    let (role, name) = publisher(caller);
    let role = role.as_str();
    let mut tx = db.begin().await?;
    let latest = row_in(&mut tx, &input.name, None).await?;
    if let Some(latest) = latest.as_ref().filter(|latest| latest.sha256 == sha256) {
        return Ok(Published {
            version: latest.version(),
            unchanged: true,
        });
    }
    let row = Row {
        name: input.name.clone(),
        version: latest.map_or(0, |latest| latest.version) + 1,
        description: input.description.clone(),
        html: input.html.clone(),
        schema_json: schema_json.clone(),
        example_json: example_json.clone(),
        sha256: sha256.clone(),
        published_by_role: role.to_owned(),
        published_by_name: name,
        published_at: crate::time::now_iso(),
    };
    sqlx::query(
        "insert into figure_templates (name, version, description, html, schema_json, example_json, sha256,
             published_by_role, published_by_name, published_by_session_id, published_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.name)
    .bind(row.version)
    .bind(&row.description)
    .bind(&row.html)
    .bind(&row.schema_json)
    .bind(&row.example_json)
    .bind(&row.sha256)
    .bind(&row.published_by_role)
    .bind(&row.published_by_name)
    .bind(&caller.session_id)
    .bind(&row.published_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Published {
        version: row.version(),
        unchanged: false,
    })
}

/// Each template's latest version, by name.
pub async fn list(db: &Database) -> AppResult<Vec<Listed>> {
    let mut listed: Vec<Listed> = Vec::new();
    for version in history(db).await? {
        match listed.last_mut() {
            Some(latest) if latest.version.name == version.name => latest.versions += 1,
            _ => listed.push(Listed {
                version,
                versions: 1,
            }),
        }
    }
    Ok(listed)
}

/// Every version, newest first within each name, for Settings.
pub async fn history(db: &Database) -> AppResult<Vec<TemplateVersion>> {
    let rows = sqlx::query_as::<_, Row>(concat!(
        "select ",
        template_columns!(),
        " from figure_templates order by name, version desc",
    ))
    .fetch_all(db.read())
    .await?;
    Ok(rows.iter().map(Row::version).collect())
}

/// What an agent needs to fill a template: its schema and example, not its
/// page.
pub async fn get(db: &Database, name: &str, version: Option<i64>) -> AppResult<Fill> {
    let row = row(db, name, version)
        .await?
        .ok_or_else(|| AppError::refused(missing(name, version)))?;
    Ok(Fill {
        version: row.version(),
        schema: serde_json::from_str(&row.schema_json)?,
        example: serde_json::from_str(&row.example_json)?,
    })
}

/// The page a figure draws. Only Patterm's renderer reads it.
pub async fn page(db: &Database, name: &str, version: u32) -> AppResult<Option<TemplatePage>> {
    Ok(row(db, name, Some(i64::from(version)))
        .await?
        .map(|row| TemplatePage {
            html: row.html,
            sha256: row.sha256,
        }))
}

/// One saved template version's assembled example page + data for Settings preview.
pub async fn example(
    app: &crate::app::App,
    name: &str,
    version: u32,
) -> AppResult<Option<TemplateExample>> {
    let Some(row) = row(&app.db, name, Some(i64::from(version))).await? else {
        return Ok(None);
    };
    let data: Value = serde_json::from_str(&row.example_json)?;
    let appearance =
        crate::settings::read::<patterm_protocol::settings::AppearanceSettings>(&app.db).await?;
    let fonts =
        super::page::font_css(&appearance, &app.config.renderer_dir.join("figure-fonts")).await;
    let html = super::page::prepare_with_data(&row.html, &fonts, Some(&data));
    Ok(Some(TemplateExample {
        name: row.name,
        version: u32::try_from(row.version).unwrap_or_default(),
        html,
        source_html: row.html,
        sha256: row.sha256,
        data,
    }))
}

/// Checks data against a version's schema, the one named or else the
/// latest, and says which version it was.
pub async fn check(
    db: &Database,
    name: &str,
    version: Option<i64>,
    data: &Value,
) -> AppResult<Result<(String, u32), Vec<String>>> {
    let Some(row) = row(db, name, version).await? else {
        return Ok(Err(vec![missing(name, version)]));
    };
    if utf16_len(&js_json(data)) > MAX_DATA_CHARS {
        return Ok(Err(vec![format!(
            "data: keep it under {MAX_DATA_CHARS} characters"
        )]));
    }
    let errors = match validator(&row) {
        Ok(validator) => schema_errors(&validator, data),
        Err(error) => vec![format!("schema: {error}")],
    };
    let version = u32::try_from(row.version).unwrap_or_default();
    Ok(if errors.is_empty() {
        Ok((row.name, version))
    } else {
        Err(errors)
    })
}

async fn row(db: &Database, name: &str, version: Option<i64>) -> AppResult<Option<Row>> {
    let mut conn = db.read().acquire().await?;
    row_in(&mut conn, name, version).await
}

async fn row_in(
    conn: &mut SqliteConnection,
    name: &str,
    version: Option<i64>,
) -> AppResult<Option<Row>> {
    let row = match version {
        None => {
            sqlx::query_as::<_, Row>(concat!(
                "select ",
                template_columns!(),
                " from figure_templates where name = ? order by version desc limit 1",
            ))
            .bind(name)
            .fetch_optional(conn)
            .await?
        }
        Some(version) => {
            sqlx::query_as::<_, Row>(concat!(
                "select ",
                template_columns!(),
                " from figure_templates where name = ? and version = ?",
            ))
            .bind(name)
            .bind(version)
            .fetch_optional(conn)
            .await?
        }
    };
    Ok(row)
}

fn missing(name: &str, version: Option<i64>) -> String {
    match version {
        None => format!("template: no template is saved as \"{name}\"; template_list shows them"),
        Some(version) => format!("template: \"{name}\" has no version {version}"),
    }
}

pub(super) fn bullets(errors: &[String]) -> String {
    errors
        .iter()
        .map(|error| format!("- {error}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The caller recorded as a template version's publisher.
pub(super) fn publisher(caller: &Caller) -> (String, Option<String>) {
    let role = if caller.is_assistant() {
        "assistant"
    } else if caller.is_bot() {
        "bot"
    } else if caller.session_role == "routine" {
        "routine"
    } else {
        "agent"
    };
    let name = if caller.is_bot() {
        caller.bot_id.clone().or_else(|| caller.title.clone())
    } else {
        caller.title.clone()
    };
    (role.to_owned(), name)
}

/// Versions never change, so each compiled schema stays good. Keyed by the
/// version's hash, which covers its schema.
static VALIDATORS: LazyLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> =
    LazyLock::new(Mutex::default);

fn validator(row: &Row) -> Result<Arc<jsonschema::Validator>, String> {
    let cached = crate::util::lock(&VALIDATORS).get(&row.sha256).cloned();
    if let Some(validator) = cached {
        return Ok(validator);
    }
    let schema: Value =
        serde_json::from_str(&row.schema_json).map_err(|error| error.to_string())?;
    let validator = Arc::new(compile(&schema)?);
    crate::util::lock(&VALIDATORS).insert(row.sha256.clone(), Arc::clone(&validator));
    Ok(validator)
}

/// The draft the schema names, else draft-07, as the TypeScript server's
/// Ajv chose. Remote references are never loaded and formats are never
/// checked, as Ajv without its formats plugin.
pub(super) fn compile(schema: &Value) -> Result<jsonschema::Validator, String> {
    let named = schema
        .get("$schema")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let draft = if named.contains("2020-12") {
        Draft::Draft202012
    } else if named.contains("2019-09") {
        Draft::Draft201909
    } else if named.is_empty()
        || matches!(
            named,
            "http://json-schema.org/draft-07/schema" | "http://json-schema.org/draft-07/schema#"
        )
    {
        Draft::Draft7
    } else {
        return Err(format!("no schema with key or ref \"{named}\""));
    };
    // An $async schema validates through a promise in Ajv, which would read
    // as valid.
    if schema.get("$async") == Some(&Value::Bool(true)) {
        return Err("$async schemas are not supported".to_owned());
    }
    jsonschema::options()
        .with_draft(draft)
        .should_validate_formats(false)
        .build(schema)
        .map_err(|error| match error.kind() {
            ValidationErrorKind::Referencing(error) => error.to_string(),
            _ => format!("schema is invalid: {error}"),
        })
}

/// Field-level messages an agent can act on, such as
/// `findings[2].kind ...` or `findings[0].text is required`.
pub(super) fn schema_errors(validator: &jsonschema::Validator, data: &Value) -> Vec<String> {
    let mut messages = Vec::new();
    for error in validator.iter_errors(data) {
        let pointer = error.instance_path().as_str();
        match error.kind() {
            ValidationErrorKind::Required { property } => {
                let property = property
                    .as_str()
                    .map_or_else(|| property.to_string(), str::to_owned);
                let message = format!(
                    "{} is required",
                    format_instance_path(pointer, Some(&property), "data")
                );
                if !messages.contains(&message) {
                    messages.push(message);
                }
            }
            ValidationErrorKind::AdditionalProperties { unexpected } => {
                for field in unexpected {
                    let at = format_instance_path(pointer, Some(field), "data");
                    let message = format!("{at} is an unknown field");
                    if !messages.contains(&message) {
                        messages.push(message);
                    }
                }
            }
            _ => {
                let message = format!("{} {error}", format_instance_path(pointer, None, "data"));
                if !messages.contains(&message) {
                    messages.push(message);
                }
            }
        }
    }
    if messages.len() <= MAX_ERRORS {
        return messages;
    }
    let more = messages.len() - MAX_ERRORS;
    messages.truncate(MAX_ERRORS);
    messages.push(format!("and {more} more"));
    messages
}
