//! JSON-RPC 2.0 framing for ACP. The schema crate supplies the typed
//! `session/update` and permission payloads; Patterm runs its own loop.

use agent_client_protocol_schema::v1::{RequestPermissionRequest, SessionNotification};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One line from the agent, sorted by JSON-RPC shape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Frame {
    Response {
        id: Value,
        outcome: Result<Value, String>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Deserialize)]
struct RawFrame {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

impl Frame {
    pub fn parse(line: &str) -> serde_json::Result<Self> {
        let raw: RawFrame = serde_json::from_str(line)?;
        let params = raw.params.unwrap_or(Value::Null);
        Ok(match (raw.method, raw.id) {
            (Some(method), Some(id)) if !id.is_null() => Self::Request { id, method, params },
            (Some(method), _) => Self::Notification { method, params },
            (None, id) => Self::Response {
                id: id.unwrap_or(Value::Null),
                outcome: match raw.error {
                    Some(error) => Err(error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ACP request failed")
                        .to_owned()),
                    None => Ok(raw
                        .result
                        .unwrap_or_else(|| Value::Object(Default::default()))),
                },
            },
        })
    }
}

/// A line to the agent.
#[derive(Debug, Serialize)]
pub(crate) struct Message<'a> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

#[derive(Debug, Serialize)]
struct RpcError {
    code: i64,
    message: &'static str,
}

impl<'a> Message<'a> {
    const fn empty() -> Self {
        Self {
            jsonrpc: "2.0",
            id: None,
            method: None,
            params: None,
            result: None,
            error: None,
        }
    }

    pub fn request(id: &'a Value, method: &'a str, params: &'a Value) -> Self {
        Self {
            id: Some(id),
            method: Some(method),
            params: Some(params),
            ..Self::empty()
        }
    }

    pub fn notification(method: &'a str, params: &'a Value) -> Self {
        Self {
            method: Some(method),
            params: Some(params),
            ..Self::empty()
        }
    }

    pub fn result(id: &'a Value, result: &'a Value) -> Self {
        Self {
            id: Some(id),
            result: Some(result),
            ..Self::empty()
        }
    }

    /// The reply to a method Patterm does not implement.
    pub fn unsupported(id: &'a Value) -> Self {
        Self {
            id: Some(id),
            error: Some(RpcError {
                code: -32601,
                message: "Client capability not supported by Patterm",
            }),
            ..Self::empty()
        }
    }
}

/// A `session/update` notification, typed when the schema knows it.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpUpdate {
    Typed(Box<SessionNotification>),
    /// An update this schema version does not describe, kept as sent.
    Unknown(Value),
}

/// An agent's `elicitation/create` form request. The schema stays JSON:
/// shaping answers to it lives in `patterm-server`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Elicitation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

pub(crate) fn permission_request(params: &Value) -> Option<RequestPermissionRequest> {
    serde_json::from_value(params.clone()).ok()
}
