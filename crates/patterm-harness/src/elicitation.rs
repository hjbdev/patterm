//! MCP `elicitation/create` forms, which reach agents through Claude's control
//! requests and agy's ACP requests. Both carry the MCP form schema, a flat
//! object of primitive properties, or a URL to open. This builds the form the
//! composer dock renders, so a paused MCP tool is answerable instead of
//! hanging, and shapes the answer back to the schema's own types.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::projection::{FormField, FormFieldType, FormOption, FormRequest};

/// What a harness relays of an elicitation.
#[derive(Debug, Clone, Default)]
pub struct Elicitation<'a> {
    pub id: &'a str,
    pub message: &'a str,
    /// A short heading; the message then becomes detail.
    pub title: Option<&'a str>,
    /// Who asked, such as "the docs MCP server".
    pub source: Option<String>,
    pub mode: Option<&'a str>,
    pub schema: Option<&'a Value>,
    pub url: Option<&'a str>,
    /// agy's ask_question pairs optional `<key>_other` text properties with
    /// its choices; standard MCP forms never do.
    pub pair_other_fields: bool,
}

/// A form and, for paired choices, the property a typed answer goes to.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationForm {
    pub view: FormRequest,
    custom_keys: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("Answer \"{0}\" before submitting")]
    Missing(String),
    #[error("\"{0}\" must be a whole number")]
    NotWhole(String),
}

/// Unsupported property shapes are dropped. A form whose every property was
/// dropped still shows its message, so it can be declined.
pub fn form(request: &Elicitation<'_>) -> ElicitationForm {
    let heading = request
        .title
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let detail = [
        heading.map(|_| request.message.to_owned()),
        request
            .source
            .as_ref()
            .map(|source| format!("Requested by {source}")),
    ]
    .into_iter()
    .flatten()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let detail = (!detail.is_empty()).then_some(detail);
    let message = heading.unwrap_or(request.message);
    let view = |title: &str, fields| FormRequest {
        id: request.id.to_owned(),
        title: title.to_owned(),
        detail: detail.clone(),
        declinable: Some(true),
        fields,
    };
    if request.mode == Some("url") || (request.url.is_some() && request.schema.is_none()) {
        let fields = request
            .url
            .map(|url| FormField {
                title: Some("Link".into()),
                url: Some(url.to_owned()),
                ..field("url", FormFieldType::External, false)
            })
            .into_iter()
            .collect();
        return ElicitationForm {
            view: view(nonempty_or(message, "Open the link to continue"), fields),
            custom_keys: HashMap::new(),
        };
    }
    let schema = request.schema.and_then(Value::as_object);
    let required: Vec<&str> = schema
        .and_then(|schema| schema.get("required"))
        .and_then(Value::as_array)
        .map(|keys| keys.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let empty = Map::new();
    let properties = schema
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let custom_keys = if request.pair_other_fields {
        paired_other_fields(properties, &required)
    } else {
        HashMap::new()
    };
    let others: Vec<&String> = custom_keys.values().collect();
    let fields = properties
        .iter()
        .filter(|(key, _)| !others.contains(key))
        .filter_map(|(key, property)| {
            let mut field = schema_field(key, property, required.contains(&key.as_str()))?;
            field.custom = custom_keys.contains_key(key);
            Some(field)
        })
        .collect();
    ElicitationForm {
        view: view(nonempty_or(message, "Input requested"), fields),
        custom_keys,
    }
}

impl ElicitationForm {
    /// The MCP content for an accepted answer, or none for a URL form.
    /// Integers are checked again because the editor accepts any number.
    pub fn content(
        &self,
        answer: &Map<String, Value>,
    ) -> Result<Option<Map<String, Value>>, AnswerError> {
        let mut content = Map::new();
        for field in &self.view.fields {
            if field.kind == FormFieldType::External {
                continue;
            }
            let label = || field.title.clone().unwrap_or_else(|| field.key.clone());
            let custom_key = self.custom_keys.get(&field.key);
            let Some(value) = answer.get(&field.key) else {
                if let Some(custom_key) = custom_key
                    && let Some(text) = answer.get(custom_key).and_then(Value::as_str)
                    && !text.trim().is_empty()
                {
                    content.insert(custom_key.clone(), Value::String(text.trim().to_owned()));
                    continue;
                }
                if field.required {
                    return Err(AnswerError::Missing(label()));
                }
                continue;
            };
            if field.kind == FormFieldType::Integer && !is_whole(value) {
                return Err(AnswerError::NotWhole(label()));
            }
            if let Some(custom_key) = custom_key {
                let listed = |item: &str| field.options.iter().any(|option| option.value == item);
                match field.kind {
                    FormFieldType::Multiselect => {
                        let selected: Vec<&str> = value
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .filter(|item| !item.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let (chosen, custom): (Vec<&str>, Vec<&str>) =
                            selected.into_iter().partition(|item| listed(item));
                        if !chosen.is_empty() {
                            content.insert(field.key.clone(), chosen.into());
                        }
                        if !custom.is_empty() {
                            content.insert(custom_key.clone(), Value::String(custom.join(", ")));
                        }
                        if field.required
                            && content.get(&field.key).is_none()
                            && content.get(custom_key).is_none()
                        {
                            return Err(AnswerError::Missing(label()));
                        }
                        continue;
                    }
                    FormFieldType::String => {
                        let text = value.as_str().map(str::trim).unwrap_or_default();
                        if text.is_empty() {
                            if field.required {
                                return Err(AnswerError::Missing(label()));
                            }
                        } else if value.as_str().is_some_and(listed) {
                            content.insert(field.key.clone(), value.clone());
                        } else {
                            content.insert(custom_key.clone(), Value::String(text.to_owned()));
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            content.insert(field.key.clone(), value.clone());
        }
        Ok(self
            .view
            .fields
            .iter()
            .any(|field| field.kind != FormFieldType::External)
            .then_some(content))
    }
}

fn paired_other_fields(
    properties: &Map<String, Value>,
    required: &[&str],
) -> HashMap<String, String> {
    let mut pairs = HashMap::new();
    for (key, property) in properties {
        let candidate = format!("{key}_other");
        if required.contains(&key.as_str()) || required.contains(&candidate.as_str()) {
            continue;
        }
        let Some(other) = properties.get(&candidate) else {
            continue;
        };
        let pairs_choice = schema_field(key, property, false).is_some_and(|field| {
            matches!(
                field.kind,
                FormFieldType::String | FormFieldType::Multiselect
            ) && !field.options.is_empty()
        });
        if pairs_choice && is_other_property(other) {
            pairs.insert(key.clone(), candidate);
        }
    }
    pairs
}

fn is_other_property(property: &Value) -> bool {
    if property.get("type").is_some_and(|kind| kind != "string")
        || ["enum", "oneOf", "anyOf"]
            .iter()
            .any(|key| property.get(*key).is_some_and(Value::is_array))
    {
        return false;
    }
    let text = |key: &str| {
        property
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
    };
    text("title") == "other" || text("description").starts_with("optional free-form answer")
}

fn schema_field(key: &str, property: &Value, required: bool) -> Option<FormField> {
    let text = |name: &str| {
        property
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let number = |name: &str| {
        property
            .get(name)
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite())
    };
    let count = |name: &str| {
        number(name).and_then(|number| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "item counts are small whole numbers"
            )]
            let count = number as u32;
            (number >= 0.0).then_some(count)
        })
    };
    let kind = match property.get("type").and_then(Value::as_str) {
        Some("boolean") => FormFieldType::Boolean,
        Some("number") => FormFieldType::Number,
        Some("integer") => FormFieldType::Integer,
        Some("array") => FormFieldType::Multiselect,
        Some("string") | None if property.get("type").is_none_or(Value::is_string) => {
            FormFieldType::String
        }
        _ => return None,
    };
    let mut field = FormField {
        title: text("title"),
        description: text("description"),
        default_value: property.get("default").cloned(),
        ..self::field(key, kind, required)
    };
    match kind {
        FormFieldType::Number | FormFieldType::Integer => {
            field.minimum = number("minimum");
            field.maximum = number("maximum");
        }
        FormFieldType::Multiselect => {
            let items = property.get("items").unwrap_or(&Value::Null);
            field.options = options(
                items.get("enum"),
                None,
                items.get("anyOf").or_else(|| items.get("oneOf")),
            );
            if field.options.is_empty() {
                return None;
            }
            field.min_items = count("minItems");
            field.max_items = count("maxItems");
        }
        FormFieldType::String => {
            field.options = options(
                property.get("enum"),
                property.get("enumNames"),
                property.get("oneOf").or_else(|| property.get("anyOf")),
            );
            field.format = property
                .get("format")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        _ => {}
    }
    Some(field)
}

fn field(key: &str, kind: FormFieldType, required: bool) -> FormField {
    FormField {
        key: key.to_owned(),
        kind,
        title: None,
        description: None,
        required,
        options: Vec::new(),
        custom: false,
        placeholder: None,
        format: None,
        minimum: None,
        maximum: None,
        min_items: None,
        max_items: None,
        default_value: None,
        when: Vec::new(),
        url: None,
    }
}

fn options(
    values: Option<&Value>,
    names: Option<&Value>,
    titled: Option<&Value>,
) -> Vec<FormOption> {
    let option = |value: &str, label: &str| FormOption {
        value: value.to_owned(),
        label: label.to_owned(),
        description: None,
    };
    if let Some(titled) = titled.and_then(Value::as_array) {
        return titled
            .iter()
            .filter_map(|entry| {
                let value = entry.get("const")?.as_str()?;
                Some(option(
                    value,
                    entry.get("title").and_then(Value::as_str).unwrap_or(value),
                ))
            })
            .collect();
    }
    let labels = names.and_then(Value::as_array);
    values
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .enumerate()
                .filter_map(|(index, value)| {
                    let value = value.as_str()?;
                    let label = labels
                        .and_then(|labels| labels.get(index))
                        .and_then(Value::as_str)
                        .unwrap_or(value);
                    Some(option(value, label))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn is_whole(value: &Value) -> bool {
    value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

fn nonempty_or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() { fallback } else { text }
}
