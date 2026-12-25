//! Saved templates of the HTML figures agents used to make, which paired hosts
//! on older versions still read, and what native templates share: replies,
//! JSON Schema checks and who published a version.

use jsonschema::Draft;
use jsonschema::error::ValidationErrorKind;
use patterm_protocol::figures::{TemplatePage, TemplatePublisher, TemplateVersion};
use serde::Serialize;
use serde_json::Value;

use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::Caller;
use crate::mcp::schema::format_instance_path;

const MAX_ERRORS: usize = 8;

#[derive(sqlx::FromRow)]
struct Row {
    name: String,
    version: i64,
    description: String,
    html: String,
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
        "name, version, description, html, sha256, published_by_role, published_by_name, published_at"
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

/// The page a figure draws.
pub async fn page(db: &Database, name: &str, version: u32) -> AppResult<Option<TemplatePage>> {
    let row = sqlx::query_as::<_, Row>(concat!(
        "select ",
        template_columns!(),
        " from figure_templates where name = ? and version = ?",
    ))
    .bind(name)
    .bind(i64::from(version))
    .fetch_optional(db.read())
    .await?;
    Ok(row.map(|row| TemplatePage {
        html: row.html,
        sha256: row.sha256,
    }))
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
