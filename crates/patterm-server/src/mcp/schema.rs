//! Tool input schemas: generated from each tool's argument type, checked
//! against every call, and summarised as a code-mode signature.
//!
//! The schema is the one description of a tool's arguments. Serde reads
//! them, and [`validate`] enforces what serde can't, such as lengths and
//! ranges from `#[schemars(length(..))]` and `#[schemars(range(..))]`.

use std::fmt::Write as _;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value};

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
    // `null` among an enum's values comes from the `Option` too.
    if let Some(Value::Array(values)) = object.get_mut("enum") {
        values.retain(|value| !value.is_null());
    }
}

/// Checks `value` against `schema`, naming the first field that doesn't fit.
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    check(schema, value, "")
}

fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return Ok(());
    };
    let field = |problem: &str| {
        if at.is_empty() {
            format!("arguments {problem}")
        } else {
            format!("{at} {problem}")
        }
    };
    if let Some(kind) = schema.get("type") {
        let fits = match kind {
            Value::String(kind) => is_type(kind, value),
            Value::Array(kinds) => kinds
                .iter()
                .any(|kind| kind.as_str().is_some_and(|kind| is_type(kind, value))),
            _ => true,
        };
        if !fits {
            return Err(field(&format!("must be {}", describe_type(kind))));
        }
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        let list: Vec<String> = allowed.iter().map(Value::to_string).collect();
        return Err(field(&format!("must be one of {}", list.join(", "))));
    }
    if let Some(constant) = schema.get("const")
        && constant != value
    {
        return Err(field(&format!("must be {constant}")));
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(variants)) = schema.get(key)
            && !variants
                .iter()
                .any(|variant| check(variant, value, at).is_ok())
        {
            return Err(field("does not match any allowed form"));
        }
    }
    match value {
        Value::String(text) => check_string(schema, text).map_err(|problem| field(&problem)),
        Value::Number(_) => check_number(schema, value).map_err(|problem| field(&problem)),
        Value::Array(items) => {
            let count = items.len() as u64;
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
                && count < min
            {
                return Err(field(&format!(
                    "must have at least {min} {}",
                    plural(min, "item")
                )));
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && count > max
            {
                return Err(field(&format!(
                    "must have at most {max} {}",
                    plural(max, "item")
                )));
            }
            if let Some(item) = schema.get("items") {
                for (index, entry) in items.iter().enumerate() {
                    check(item, entry, &format!("{}[{index}]", display(at)))?;
                }
            }
            Ok(())
        }
        Value::Object(fields) => check_object(schema, fields, at),
        Value::Null | Value::Bool(_) => Ok(()),
    }
}

fn check_object(
    schema: &Map<String, Value>,
    fields: &Map<String, Value>,
    at: &str,
) -> Result<(), String> {
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                return Err(format!("{} is required", join(at, name)));
            }
        }
    }
    for (name, entry) in fields {
        match properties.and_then(|properties| properties.get(name)) {
            Some(property) => check(property, entry, &join(at, name))?,
            None => match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    return Err(format!("{} is not an accepted argument", join(at, name)));
                }
                Some(other @ Value::Object(_)) => check(other, entry, &join(at, name))?,
                _ => {}
            },
        }
    }
    Ok(())
}

fn check_string(schema: &Map<String, Value>, text: &str) -> Result<(), String> {
    // Lengths count UTF-16 units, as JSON Schema validators in JavaScript do.
    let length = text.encode_utf16().count() as u64;
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
        && length < min
    {
        return Err(format!(
            "must be at least {min} {}",
            plural(min, "character")
        ));
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
        && length > max
    {
        return Err(format!(
            "must be at most {max} {}",
            plural(max, "character")
        ));
    }
    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
        let fits = regex::Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(text));
        if !fits {
            return Err(format!("must match {pattern}"));
        }
    }
    Ok(())
}

fn check_number(schema: &Map<String, Value>, value: &Value) -> Result<(), String> {
    let Some(number) = value.as_f64() else {
        return Ok(());
    };
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
        && number < min
    {
        return Err(format!("must be at least {min}"));
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
        && number > max
    {
        return Err(format!("must be at most {max}"));
    }
    if let Some(min) = schema.get("exclusiveMinimum").and_then(Value::as_f64)
        && number <= min
    {
        return Err(format!("must be greater than {min}"));
    }
    if let Some(max) = schema.get("exclusiveMaximum").and_then(Value::as_f64)
        && number >= max
    {
        return Err(format!("must be less than {max}"));
    }
    Ok(())
}

fn plural(count: u64, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}

fn is_type(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        _ => true,
    }
}

fn describe_type(kind: &Value) -> String {
    let article = |kind: &str| match kind {
        "integer" | "object" | "array" => format!("an {kind}"),
        "null" => "null".to_owned(),
        _ => format!("a {kind}"),
    };
    match kind {
        Value::String(kind) => article(kind),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .map(article)
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "valid".to_owned(),
    }
}

fn display(at: &str) -> &str {
    if at.is_empty() { "arguments" } else { at }
}

fn join(at: &str, name: &str) -> String {
    if at.is_empty() {
        name.to_owned()
    } else {
        format!("{at}.{name}")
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
