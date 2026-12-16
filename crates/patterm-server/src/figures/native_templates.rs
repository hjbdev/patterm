//! Saved native `figure_render` templates: a PsychoScript page, a JSON Schema
//! for the data it draws, and an example of that data. Versions never change
//! once published, matching the legacy HTML template store.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use patterm_protocol::figures::{
    NativeTemplateExample, NativeTemplatePage, TemplatePageQuery, TemplatePublisher,
    TemplateVersion,
};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

use super::native::MAX_SCRIPT_CHARS;
use super::{MAX_DATA_CHARS, js_json, templates, utf16_len};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::Caller;

const MAX_SCHEMA_CHARS: usize = 64_000;

#[derive(sqlx::FromRow)]
struct Row {
    name: String,
    version: i64,
    description: String,
    script: String,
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
        "name, version, description, script, schema_json, example_json, sha256, published_by_role, published_by_name, published_at"
    };
}

pub struct PublishInput {
    pub name: String,
    pub description: String,
    pub script: String,
    pub schema: Map<String, Value>,
    pub example: Option<Value>,
}

/// A new native template version, unless it matches the latest one exactly.
pub async fn publish(
    db: &Database,
    input: PublishInput,
    caller: &Caller,
) -> AppResult<templates::Published> {
    let mut errors = Vec::new();
    if input.script.is_empty() {
        errors.push("script: send the page as script".to_owned());
    } else if utf16_len(&input.script) > MAX_SCRIPT_CHARS {
        errors.push(format!(
            "script: keep the script under {MAX_SCRIPT_CHARS} characters"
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
        match templates::compile(&schema) {
            Ok(validator) => {
                let example = input.example.as_ref().unwrap_or(&Value::Null);
                errors.extend(
                    templates::schema_errors(&validator, example)
                        .into_iter()
                        .map(|error| format!("example: {error}")),
                );
            }
            Err(error) => errors.push(format!("schema: {error}")),
        }
    }
    if !errors.is_empty() {
        return Err(AppError::refused(format!(
            "figure_template_publish: nothing was published. Fix these and call again:\n{}",
            templates::bullets(&errors)
        )));
    }
    let example_json = example_json.unwrap_or_default();
    let sha256 = hex::encode(Sha256::digest(js_json(&[
        &input.description,
        &input.script,
        &schema_json,
        &example_json,
    ])));
    let (role, name) = templates::publisher(caller);
    let mut tx = db.begin().await?;
    let latest = row_in(&mut tx, &input.name, None).await?;
    if let Some(latest) = latest.as_ref().filter(|latest| latest.sha256 == sha256) {
        return Ok(templates::Published {
            version: latest.version(),
            unchanged: true,
        });
    }
    let row = Row {
        name: input.name.clone(),
        version: latest.map_or(0, |latest| latest.version) + 1,
        description: input.description.clone(),
        script: input.script.clone(),
        schema_json: schema_json.clone(),
        example_json: example_json.clone(),
        sha256: sha256.clone(),
        published_by_role: role,
        published_by_name: name,
        published_at: crate::time::now_iso(),
    };
    sqlx::query(
        "insert into native_figure_templates (name, version, description, script, schema_json, example_json, sha256,
             published_by_role, published_by_name, published_by_session_id, published_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.name)
    .bind(row.version)
    .bind(&row.description)
    .bind(&row.script)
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
    Ok(templates::Published {
        version: row.version(),
        unchanged: false,
    })
}

/// Each native template's latest version, by name.
pub async fn list(db: &Database) -> AppResult<Vec<templates::Listed>> {
    let mut listed: Vec<templates::Listed> = Vec::new();
    for version in history(db).await? {
        match listed.last_mut() {
            Some(latest) if latest.version.name == version.name => latest.versions += 1,
            _ => listed.push(templates::Listed {
                version,
                versions: 1,
            }),
        }
    }
    Ok(listed)
}

/// Every native template version, newest first within each name.
pub async fn history(db: &Database) -> AppResult<Vec<TemplateVersion>> {
    let rows = sqlx::query_as::<_, Row>(concat!(
        "select ",
        template_columns!(),
        " from native_figure_templates order by name, version desc",
    ))
    .fetch_all(db.read())
    .await?;
    Ok(rows.iter().map(Row::version).collect())
}

/// The schema and example an agent needs to fill a native template.
pub async fn get(db: &Database, name: &str, version: Option<i64>) -> AppResult<templates::Fill> {
    let row = row(db, name, version)
        .await?
        .ok_or_else(|| AppError::refused(missing(name, version)))?;
    Ok(templates::Fill {
        version: row.version(),
        schema: serde_json::from_str(&row.schema_json)?,
        example: serde_json::from_str(&row.example_json)?,
    })
}

/// The PsychoScript module a saved native template version draws.
pub async fn page(
    db: &Database,
    query: &TemplatePageQuery,
) -> AppResult<Option<NativeTemplatePage>> {
    Ok(row(db, &query.name, Some(i64::from(query.version)))
        .await?
        .map(|row| NativeTemplatePage {
            script: row.script,
            sha256: row.sha256,
        }))
}

/// One version's saved example data and the page that draws it, for the
/// read-only Settings preview.
pub async fn example(
    db: &Database,
    name: &str,
    version: u32,
) -> AppResult<Option<NativeTemplateExample>> {
    let Some(row) = row(db, name, Some(i64::from(version))).await? else {
        return Ok(None);
    };
    Ok(Some(NativeTemplateExample {
        name: row.name.clone(),
        version: u32::try_from(row.version).unwrap_or_default(),
        script: row.script,
        sha256: row.sha256,
        data: serde_json::from_str(&row.example_json)?,
    }))
}

/// Checks data against a version's schema and says which version it was.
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
        Ok(validator) => templates::schema_errors(&validator, data),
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
                " from native_figure_templates where name = ? order by version desc limit 1",
            ))
            .bind(name)
            .fetch_optional(conn)
            .await?
        }
        Some(version) => {
            sqlx::query_as::<_, Row>(concat!(
                "select ",
                template_columns!(),
                " from native_figure_templates where name = ? and version = ?",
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
        None => format!(
            "template: no native figure template is saved as \"{name}\"; figure_template_list shows them"
        ),
        Some(version) => format!("template: \"{name}\" has no version {version}"),
    }
}

static VALIDATORS: LazyLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> =
    LazyLock::new(Mutex::default);

fn validator(row: &Row) -> Result<Arc<jsonschema::Validator>, String> {
    let cached = crate::util::lock(&VALIDATORS).get(&row.sha256).cloned();
    if let Some(validator) = cached {
        return Ok(validator);
    }
    let schema: Value =
        serde_json::from_str(&row.schema_json).map_err(|error| error.to_string())?;
    let validator = Arc::new(templates::compile(&schema)?);
    crate::util::lock(&VALIDATORS).insert(row.sha256.clone(), Arc::clone(&validator));
    Ok(validator)
}
