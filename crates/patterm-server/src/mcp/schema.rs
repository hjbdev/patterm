//! Tool input schemas: generated from each tool's argument type, checked
//! against every call, and summarised as a code-mode signature.
//!
//! The schema is the one description of a tool's arguments. Serde reads
//! them, and [`validate`] enforces what serde can't, such as lengths and
//! ranges from `#[schemars(length(..))]` and `#[schemars(range(..))]`.

use std::fmt::Write as _;

use jsonschema::error::ValidationErrorKind;
use jsonschema::{Draft, Validator};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::Value;

/// Marks an optional field that also takes `null`, as in
/// `#[schemars(extend("x-nullable" = true))]`. Other optional fields refuse
/// `null`, as the TypeScript server's did.
const NULLABLE: &str = "x-nullable";

/// `A`'s JSON Schema as agents see it: draft 7 without `$schema`, inlined,
/// with no titles or Rust number formats.
pub fn input_schema<A: JsonSchema>() -> Value {
    let generator = SchemaSettings::draft07()
        .with(|settings| {
            settings.inline_subschemas = true;
            settings.meta_schema = None;
        })
        .into_generator();
    let mut schema = generator.into_root_schema_for::<A>().to_value();
    if let Some(root) = schema.as_object_mut() {
        // The argument type's doc comment is for Rust readers.
        root.remove("description");
    }
    tidy(&mut schema);
    schema
}

fn tidy(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    object.remove("title");
    // Rust's number formats are schemars's; a format a field asks for,
    // such as `uuid`, is the TypeScript schema's.
    let rust_number = object
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|format| {
            matches!(
                format,
                "int"
                    | "int8"
                    | "int16"
                    | "int32"
                    | "int64"
                    | "int128"
                    | "uint"
                    | "uint8"
                    | "uint16"
                    | "uint32"
                    | "uint64"
                    | "uint128"
                    | "float"
                    | "double"
            )
        });
    if rust_number {
        object.remove("format");
    }
    if object
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        object.remove("required");
    }
    let required: Vec<String> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) {
        for (name, property) in properties.iter_mut() {
            if !required.contains(name) {
                optional(property);
            }
            tidy(property);
        }
    }
    for key in ["items", "additionalProperties"] {
        if let Some(inner) = object.get_mut(key) {
            tidy(inner);
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(inner)) = object.get_mut(key) {
            inner.iter_mut().for_each(tidy);
        }
    }
}

/// An `Option` field is optional rather than nullable, unless marked.
fn optional(property: &mut Value) {
    let Some(object) = property.as_object_mut() else {
        return;
    };
    if object.remove(NULLABLE).is_some_and(|marked| marked == true) {
        return;
    }
    // `null` among an enum's values comes from the `Option` too.
    if let Some(Value::Array(values)) = object.get_mut("enum") {
        values.retain(|value| !value.is_null());
    }
    if let Some(Value::Array(types)) = object.get_mut("type") {
        types.retain(|kind| kind != "null");
        if let [single] = types.as_slice() {
            let single = single.clone();
            object.insert("type".to_owned(), single);
        }
        // An optional enum lists `null` among its values too.
        if let Some(Value::Array(values)) = object.get_mut("enum") {
            values.retain(|value| !value.is_null());
        }
        return;
    }
    for key in ["anyOf", "oneOf"] {
        let Some(Value::Array(variants)) = object.get(key) else {
            continue;
        };
        let rest: Vec<Value> = variants
            .iter()
            .filter(|variant| variant.get("type") != Some(&Value::from("null")))
            .cloned()
            .collect();
        if rest.len() == variants.len() {
            continue;
        }
        object.remove(key);
        match rest.as_slice() {
            [Value::Object(only)] => {
                for (name, value) in only {
                    object.entry(name.clone()).or_insert_with(|| value.clone());
                }
            }
            _ => {
                object.insert(key.to_owned(), Value::Array(rest));
            }
        }
    }
}

/// Compiles `schema` as Draft 7 without format validation.
pub fn compile(schema: &Value) -> Result<Validator, String> {
    jsonschema::options()
        .with_draft(Draft::Draft7)
        .should_validate_formats(false)
        .build(schema)
        .map_err(|error| error.to_string())
}

/// Checks `value` against a pre-compiled schema, naming the first field that
/// doesn't fit.
pub fn validate_compiled(validator: &Validator, value: &Value) -> Result<(), String> {
    validator
        .validate(value)
        .map_err(|error| format_validation_error(&error))
}

/// Checks `value` against `schema`, naming the first field that doesn't fit.
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    let validator = compile(schema)?;
    validate_compiled(&validator, value)
}

fn format_validation_error(error: &jsonschema::ValidationError<'_>) -> String {
    let pointer = error.instance_path().as_str();
    match error.kind() {
        ValidationErrorKind::Required { property } => {
            let prop = property
                .as_str()
                .map_or_else(|| property.to_string(), str::to_owned);
            format!(
                "{} is required",
                format_instance_path(pointer, Some(&prop), "arguments")
            )
        }
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            if let Some(field) = unexpected.first() {
                format!(
                    "{} is not an accepted argument",
                    format_instance_path(pointer, Some(field), "arguments")
                )
            } else {
                format!(
                    "{} has unexpected fields",
                    format_instance_path(pointer, None, "arguments")
                )
            }
        }
        _ => format!(
            "{} {error}",
            format_instance_path(pointer, None, "arguments")
        ),
    }
}

/// A JSON Pointer path rendered in JS dot/bracket notation, falling back to
/// `empty` at the root.
pub fn format_instance_path(pointer: &str, child: Option<&str>, empty: &str) -> String {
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
        if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            let _ = write!(path, "[{part}]");
        } else if is_identifier(&part) {
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(&part);
        } else {
            let _ = write!(path, "[{}]", Value::from(part));
        }
    }
    if path.is_empty() {
        empty.to_owned()
    } else {
        path
    }
}

/// How code mode shows a call, such as
/// `patterm.whoami({ include_tools?: boolean })`: up to 12 arguments, in
/// declaration order, optional ones marked.
pub fn signature(namespace: &str, tool: &str, schema: &Value) -> String {
    let call = if is_identifier(tool) {
        format!("{namespace}.{tool}")
    } else {
        format!("{namespace}[{}]", Value::from(tool))
    };
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .filter(|properties| !properties.is_empty());
    let Some(properties) = properties else {
        return format!("{call}()");
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let fields: Vec<String> = properties
        .iter()
        .take(12)
        .map(|(name, property)| {
            let mark = if required.contains(&name.as_str()) {
                ""
            } else {
                "?"
            };
            format!("{name}{mark}: {}", type_of(property))
        })
        .collect();
    let mut text = format!("{call}({{ {}", fields.join(", "));
    if properties.len() > 12 {
        text.push_str(", ...");
    }
    text.push_str(" })");
    text
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// A property's type as code mode writes it.
fn type_of(property: &Value) -> String {
    let Some(property) = property.as_object() else {
        return "unknown".to_owned();
    };
    if let Some(Value::Array(values)) = property.get("enum")
        && !values.is_empty()
    {
        let mut text = values
            .iter()
            .take(6)
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
        if values.len() > 6 {
            text.push_str(" | ...");
        }
        return text;
    }
    match property.get("type") {
        Some(Value::Array(kinds)) => {
            return kinds
                .iter()
                .map(|kind| {
                    kind.as_str()
                        .map_or_else(|| kind.to_string(), str::to_owned)
                })
                .collect::<Vec<_>>()
                .join(" | ");
        }
        Some(Value::String(kind)) if kind == "array" => {
            return format!(
                "{}[]",
                property
                    .get("items")
                    .map_or_else(|| "unknown".to_owned(), type_of)
            );
        }
        Some(Value::String(kind)) => return kind.clone(),
        _ => {}
    }
    for (key, limit) in [("anyOf", 4), ("oneOf", 4)] {
        if let Some(Value::Array(variants)) = property.get(key)
            && !variants.is_empty()
        {
            let mut text = String::new();
            for (index, variant) in variants.iter().take(limit).enumerate() {
                if index > 0 {
                    text.push_str(" | ");
                }
                let _ = write!(text, "{}", type_of(variant));
            }
            return text;
        }
    }
    "unknown".to_owned()
}
