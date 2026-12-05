//! Saved html_render templates, shared by the workspace: an HTML page, a
//! JSON Schema for the data it draws, and an example of that data. Agents
//! publish versions; each is written once and never changed, so a figure
//! that names a version draws the same page for good. Who published a
//! version is Patterm's record of the caller, shown to the owner in
//! Settings.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use axum::http::StatusCode;
use jsonschema::error::{TypeKind, ValidationErrorKind};
use jsonschema::{Draft, ValidationError};
use patterm_protocol::figures::{TemplatePage, TemplatePublisher, TemplateVersion};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

use super::{MAX_DATA_CHARS, js_json, js_number, utf16_len};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::Caller;

const MAX_SCHEMA_CHARS: usize = 64_000;
const MAX_ERRORS: usize = 8;

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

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

const COLUMNS: &str = "name, version, description, html, schema_json, example_json, sha256, published_by_role, published_by_name, published_at";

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
pub async fn publish(
    db: &Database,
    input: PublishInput,
    caller: &Caller,
) -> AppResult<Published> {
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
        return Err(refused(format!(
            "template_publish: nothing was published. Fix these and call again:\n{}",
            bullets(&errors)
        )));
    }
    let example_json = example_json.unwrap_or_default();
    let sha256 = super::hex(&Sha256::digest(js_json(&[
        &input.description,
        &input.html,
        &schema_json,
        &example_json,
    ])));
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
        published_by_name: name.clone(),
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
    let rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
        "select {COLUMNS} from figure_templates order by name, version desc"
    )))
    .fetch_all(db.read())
    .await?;
    Ok(rows.iter().map(Row::version).collect())
}

/// What an agent needs to fill a template: its schema and example, not its
/// page.
pub async fn get(db: &Database, name: &str, version: Option<i64>) -> AppResult<Fill> {
    let row = row(db, name, version)
        .await?
        .ok_or_else(|| refused(missing(name, version)))?;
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
    let query = match version {
        None => format!(
            "select {COLUMNS} from figure_templates where name = ? order by version desc limit 1"
        ),
        Some(_) => format!("select {COLUMNS} from figure_templates where name = ? and version = ?"),
    };
    let mut query = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(query)).bind(name);
    if let Some(version) = version {
        query = query.bind(version);
    }
    Ok(query.fetch_optional(conn).await?)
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

/// Versions never change, so each compiled schema stays good. Keyed by the
/// version's hash, which covers its schema.
static VALIDATORS: LazyLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> =
    LazyLock::new(Mutex::default);

fn validator(row: &Row) -> Result<Arc<jsonschema::Validator>, String> {
    let cached = VALIDATORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&row.sha256)
        .cloned();
    if let Some(validator) = cached {
        return Ok(validator);
    }
    let schema: Value =
        serde_json::from_str(&row.schema_json).map_err(|error| error.to_string())?;
    let validator = Arc::new(compile(&schema)?);
    VALIDATORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(row.sha256.clone(), Arc::clone(&validator));
    Ok(validator)
}

/// The draft the schema names, else draft-07, as the TypeScript server's
/// Ajv chose. Remote references are never loaded and formats are never
/// checked, as Ajv without its formats plugin.
fn compile(schema: &Value) -> Result<jsonschema::Validator, String> {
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

/// Field-level messages an agent can act on, worded as Ajv worded them,
/// such as `findings[2].kind must be one of "must", "should"`.
fn schema_errors(validator: &jsonschema::Validator, data: &Value) -> Vec<String> {
    let mut found = Vec::new();
    for error in validator.iter_errors(data) {
        describe(&error, &mut found);
    }
    // Ajv reports an object's unknown fields before what is wrong inside
    // it; this validator reports them after.
    for index in 0..found.len() {
        let Found {
            pointer,
            unknown: true,
            ..
        } = &found[index]
        else {
            continue;
        };
        let inside = format!("{pointer}/");
        if let Some(first) = found[..index]
            .iter()
            .position(|earlier| earlier.pointer.starts_with(&inside))
        {
            let moved = found.remove(index);
            found.insert(first, moved);
        }
    }
    let mut messages: Vec<String> = Vec::new();
    for Found { message, .. } in found {
        if !messages.contains(&message) {
            messages.push(message);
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

/// One problem, where it is in the data, and whether it is an unknown
/// field.
struct Found {
    pointer: String,
    message: String,
    unknown: bool,
}

fn describe(error: &ValidationError<'_>, found: &mut Vec<Found>) {
    let pointer = error.instance_path().as_str();
    let at = field_path(pointer, None);
    let mut push = |message: String| {
        found.push(Found {
            pointer: pointer.to_owned(),
            message,
            unknown: false,
        });
    };
    let quoted = |value: &Value| js_json(value);
    match error.kind() {
        ValidationErrorKind::Type { kind } => {
            let names: Vec<String> = match kind {
                TypeKind::Single(kind) => vec![kind.to_string()],
                TypeKind::Multiple(kinds) => kinds.iter().map(|kind| kind.to_string()).collect(),
            };
            push(format!("{at} must be {}", names.join(",")));
        }
        ValidationErrorKind::Required { property } => {
            let property = property
                .as_str()
                .map_or_else(|| property.to_string(), str::to_owned);
            push(format!(
                "{} is required",
                field_path(pointer, Some(&property))
            ));
        }
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            drop(push);
            for field in unexpected {
                found.push(Found {
                    pointer: pointer.to_owned(),
                    message: format!("{at} has an unknown field \"{field}\""),
                    unknown: true,
                });
            }
        }
        ValidationErrorKind::UnevaluatedProperties { .. } => {
            push(format!("{at} must NOT have unevaluated properties"));
        }
        ValidationErrorKind::Enum { options } => {
            let allowed: Vec<String> = options
                .as_array()
                .map(|values| values.iter().map(quoted).collect())
                .unwrap_or_default();
            push(format!("{at} must be one of {}", allowed.join(", ")));
        }
        ValidationErrorKind::Constant { expected_value } => {
            push(format!("{at} must be {}", quoted(expected_value)));
        }
        ValidationErrorKind::MinLength { limit } => {
            push(format!("{at} must NOT have fewer than {limit} characters"));
        }
        ValidationErrorKind::MaxLength { limit } => {
            push(format!("{at} must NOT have more than {limit} characters"));
        }
        ValidationErrorKind::Pattern { pattern } => {
            push(format!("{at} must match pattern \"{pattern}\""));
        }
        ValidationErrorKind::Minimum { limit } => {
            push(format!("{at} must be >= {}", number(limit)))
        }
        ValidationErrorKind::Maximum { limit } => {
            push(format!("{at} must be <= {}", number(limit)))
        }
        ValidationErrorKind::ExclusiveMinimum { limit } => {
            push(format!("{at} must be > {}", number(limit)));
        }
        ValidationErrorKind::ExclusiveMaximum { limit } => {
            push(format!("{at} must be < {}", number(limit)));
        }
        ValidationErrorKind::MultipleOf { multiple_of } => {
            push(format!(
                "{at} must be multiple of {}",
                js_number(*multiple_of)
            ));
        }
        ValidationErrorKind::MinItems { limit } => {
            push(format!("{at} must NOT have fewer than {limit} items"));
        }
        ValidationErrorKind::MaxItems { limit } => {
            push(format!("{at} must NOT have more than {limit} items"));
        }
        ValidationErrorKind::AdditionalItems { limit } => {
            push(format!("{at} must NOT have more than {limit} items"));
        }
        ValidationErrorKind::UniqueItems => {
            let (j, i) = duplicate(error.instance()).unwrap_or((0, 1));
            push(format!(
                "{at} must NOT have duplicate items (items ## {j} and {i} are identical)"
            ));
        }
        ValidationErrorKind::MinProperties { limit } => {
            push(format!("{at} must NOT have fewer than {limit} properties"));
        }
        ValidationErrorKind::MaxProperties { limit } => {
            push(format!("{at} must NOT have more than {limit} properties"));
        }
        ValidationErrorKind::Contains => {
            push(format!("{at} must contain at least 1 valid item(s)"))
        }
        ValidationErrorKind::MinContains { limit } => {
            push(format!("{at} must contain at least {limit} valid item(s)"));
        }
        ValidationErrorKind::MaxContains { limit } => {
            push(format!("{at} must contain at most {limit} valid item(s)"));
        }
        ValidationErrorKind::Not { .. } => push(format!("{at} must NOT be valid")),
        ValidationErrorKind::FalseSchema => push(format!("{at} boolean schema is false")),
        ValidationErrorKind::PropertyNames { .. } => {
            push(format!("{at} property name must be valid"))
        }
        ValidationErrorKind::AnyOf { context } | ValidationErrorKind::OneOfNotValid { context } => {
            // Ajv lists what each branch missed before the branch summary.
            drop(push);
            for branch in context {
                for inner in branch {
                    describe(inner, found);
                }
            }
            let message = if matches!(error.kind(), ValidationErrorKind::AnyOf { .. }) {
                format!("{at} must match a schema in anyOf")
            } else {
                format!("{at} must match exactly one schema in oneOf")
            };
            found.push(Found {
                pointer: pointer.to_owned(),
                message,
                unknown: false,
            });
        }
        ValidationErrorKind::OneOfMultipleValid { .. } => {
            push(format!("{at} must match exactly one schema in oneOf"));
        }
        _ => push(format!("{at} {error}")),
    }
}

fn number(value: &Value) -> String {
    match value.as_f64() {
        Some(float) if value.is_f64() => js_number(float),
        _ => value.to_string(),
    }
}

/// Ajv's report of the duplicate it found: the last item with an earlier
/// equal, and the nearest such earlier one.
fn duplicate(value: &Value) -> Option<(usize, usize)> {
    let items = value.as_array()?;
    (0..items.len())
        .rev()
        .find_map(|i| (0..i).rev().find(|&j| items[i] == items[j]).map(|j| (j, i)))
}

/// A JSON pointer as a path, such as `/findings/2/kind` as
/// `findings[2].kind`, and `data` for the whole value.
fn field_path(pointer: &str, child: Option<&str>) -> String {
    let mut parts: Vec<String> = pointer
        .split('/')
        .skip(1)
        .map(|part| part.replace("~1", "/").replace("~0", "~"))
        .collect();
    if let Some(child) = child {
        parts.push(child.to_owned());
    }
    let mut path = String::new();
    for part in parts {
        let identifier = part
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            path.push_str(&format!("[{part}]"));
        } else if identifier {
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(&part);
        } else {
            path.push_str(&format!("[{}]", js_json(&part)));
        }
    }
    if path.is_empty() {
        "data".to_owned()
    } else {
        path
    }
}
