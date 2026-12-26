//! Unified application error and HTTP response conversion.

use std::collections::BTreeMap;
use std::fmt;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use patterm_protocol::error::ApiError;
use serde_json::json;

pub type AppResult<T> = Result<T, AppError>;

const GONE_MEANWHILE: &str =
    "Something this needs, such as its project, has been deleted. Refresh and try again.";

/// Whether a write was refused because a record it names is gone, such as a
/// project deleted after the request checked it.
fn names_a_missing_record(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|error| error.is_foreign_key_violation())
}

/// Errors returned by HTTP handlers, services, and background listeners.
#[derive(Debug)]
pub enum AppError {
    /// Expected domain or client error with explicit HTTP status and user message.
    Http {
        status: StatusCode,
        message: Option<String>,
    },
    /// Field-level validation refusal (`422 Unprocessable Entity`).
    Validation(BTreeMap<String, Vec<String>>),
    /// Unhandled SQLite / SQLx error (`500` on HTTP boundaries).
    Database(sqlx::Error),
    /// Unexpected internal failure (`500` on HTTP boundaries).
    Internal(anyhow::Error),
}

impl AppError {
    /// Constructs an HTTP error with a status and message rendered as `{ "message": ... }`.
    pub fn http(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Http {
            status,
            message: Some(message.into()),
        }
    }

    /// Constructs a bare HTTP status error without a custom message.
    pub fn status(status: StatusCode) -> Self {
        Self::Http {
            status,
            message: None,
        }
    }

    /// Constructs a 422 Unprocessable Entity refusal with a message.
    pub fn refused(message: impl Into<String>) -> Self {
        Self::http(StatusCode::UNPROCESSABLE_ENTITY, message)
    }

    /// Constructs a single-field 422 validation error.
    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        let mut errors = BTreeMap::new();
        errors.insert(field.into(), vec![message.into()]);
        Self::Validation(errors)
    }

    /// Constructs a multi-field 422 validation error.
    pub fn validation_errors(errors: BTreeMap<String, Vec<String>>) -> Self {
        Self::Validation(errors)
    }

    /// Wraps an unexpected internal message.
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Internal(anyhow::Error::msg(message.into()))
    }

    /// Wraps any error as an internal 500 error.
    pub fn internal(error: impl Into<anyhow::Error>) -> Self {
        Self::Internal(error.into())
    }

    /// HTTP status code this error maps to.
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Http { status, .. } => *status,
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Database(error) if names_a_missing_record(error) => StatusCode::CONFLICT,
            Self::Database(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Client-facing message, hiding internal details on 500s.
    pub fn client_message(&self) -> String {
        match self {
            Self::Http {
                status,
                message: None,
            } => status
                .canonical_reason()
                .unwrap_or("Request failed")
                .to_owned(),
            Self::Http {
                message: Some(message),
                ..
            } => message.clone(),
            Self::Validation(errors) => errors
                .values()
                .flatten()
                .next()
                .cloned()
                .unwrap_or_else(|| "Validation failed".to_owned()),
            Self::Database(error) if names_a_missing_record(error) => GONE_MEANWHILE.to_owned(),
            Self::Database(_) | Self::Internal(_) => "Internal server error".to_owned(),
        }
    }

    /// Returns true if this error is an internal failure rather than an explicit HTTP status.
    pub fn is_server_error(&self) -> bool {
        self.status_code().is_server_error()
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http {
                status,
                message: None,
            } => write!(f, "HTTP {}", status.as_u16()),
            Self::Http {
                message: Some(message),
                ..
            } => f.write_str(message),
            Self::Validation(errors) => {
                let first = errors
                    .values()
                    .flatten()
                    .next()
                    .map_or("Validation failed", String::as_str);
                f.write_str(first)
            }
            Self::Database(error) => fmt::Display::fmt(error, f),
            Self::Internal(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Internal(error) => Some(error.as_ref()),
            Self::Http { .. } | Self::Validation(_) => None,
        }
    }
}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<sqlx::migrate::MigrateError> for AppError {
    fn from(error: sqlx::migrate::MigrateError) -> Self {
        Self::Internal(error.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<patterm_history::Error> for AppError {
    fn from(error: patterm_history::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<patterm_harness::auto_summary::SummaryError> for AppError {
    fn from(error: patterm_harness::auto_summary::SummaryError) -> Self {
        Self::Internal(error.into())
    }
}

impl From<regex::Error> for AppError {
    fn from(error: regex::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<std::convert::Infallible> for AppError {
    fn from(never: std::convert::Infallible) -> Self {
        match never {}
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            Self::Http {
                status,
                message: Some(message),
            } => (status, Json(ApiError { message })).into_response(),
            Self::Http {
                status,
                message: None,
            } => status.into_response(),
            Self::Validation(errors) => {
                let message = errors
                    .values()
                    .flatten()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "Validation failed".to_owned());
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "message": message, "errors": errors })),
                )
                    .into_response()
            }
            Self::Database(error) if names_a_missing_record(&error) => {
                tracing::warn!(%error, "a write named a missing record");
                (
                    StatusCode::CONFLICT,
                    Json(ApiError {
                        message: GONE_MEANWHILE.to_owned(),
                    }),
                )
                    .into_response()
            }
            Self::Database(error) => {
                tracing::error!(%error, "database request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiError {
                        message: "Internal server error".to_owned(),
                    }),
                )
                    .into_response()
            }
            Self::Internal(error) => {
                tracing::error!(error = ?error, "internal request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiError {
                        message: "Internal server error".to_owned(),
                    }),
                )
                    .into_response()
            }
        }
    }
}
