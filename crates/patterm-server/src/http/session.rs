//! Signing in, signing out, and the password.
//!
//! Browsers hold an HMAC-SHA256 cookie signed with the secret in
//! `server-access.json`, byte-compatible with the TypeScript server's
//! `ServerAccess`. Changing the password rotates that secret (revoking every
//! earlier cookie) and closes live WebSocket connections.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::session::{PasswordChange, PasswordState, ServerSession, SignIn, SignedIn};

use super::ApiJson;
use crate::access::{self, AccessError, ServerAccess};
use crate::app::App;
use crate::config::ServerConfig;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::socket::PASSWORD_CHANGED;

/// What `require_sign_in` validated, carried to a WebSocket's admission so the
/// upgrade cannot be admitted under a password generation that replaced the
/// one it checked.
#[derive(Clone, Debug)]
pub struct OwnerAuth {
    pub signed_in: bool,
    pub password_version: Option<String>,
}

pub async fn show(State(app): State<App>, headers: axum::http::HeaderMap) -> Json<ServerSession> {
    let cookies = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    Json(session_state(&app.access, &app.config, cookies))
}

pub fn session_state(
    access: &ServerAccess,
    config: &ServerConfig,
    cookies: Option<&str>,
) -> ServerSession {
    let auth = validated_owner(access, cookies);
    ServerSession {
        password_set: access.password_set(),
        signed_in: auth.signed_in,
        tailnet: config.tailnet(),
    }
}

/// Atomically checks the browser cookie against the current password generation.
pub fn validated_owner(access: &ServerAccess, cookies: Option<&str>) -> OwnerAuth {
    let (signed_in, password_version) = access.authenticate(cookies);
    OwnerAuth {
        signed_in,
        password_version,
    }
}

pub async fn login(
    State(app): State<App>,
    ApiJson(input): ApiJson<SignIn>,
) -> AppResult<Response> {
    let token = app.access.sign_in(input.password).await.map_err(refused)?;
    let Some(token) = token else {
        return Err(AppError::http(StatusCode::UNAUTHORIZED, "Wrong password"));
    };
    let cookie = HeaderValue::from_str(&access::session_cookie(&token, app.config.secure()))
        .map_err(AppError::internal)?;
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(SignedIn { signed_in: true }),
    )
        .into_response())
}

pub async fn logout(State(app): State<App>) -> AppResult<Response> {
    let cookie = HeaderValue::from_str(&access::cleared_cookie(app.config.secure()))
        .map_err(AppError::internal)?;
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(SignedIn { signed_in: false }),
    )
        .into_response())
}

/// Changing the password rotates the HMAC key (invalidating every earlier
/// cookie) and closes live WebSocket connections; the caller receives a fresh
/// cookie (or a cleared cookie when removing the password).
pub async fn change_password(
    State(app): State<App>,
    ApiJson(input): ApiJson<PasswordChange>,
) -> AppResult<Response> {
    // The network listener runs until the server restarts, whatever is saved.
    if input.password.is_none() && app.config.listen.len() > 1 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Patterm is open to a network, which needs a password. Switch Remote access to this machine or Tailscale and let it restart first.",
        ));
    }
    let token = app
        .access
        .set_password(input.password, input.current)
        .await
        .map_err(refused)?;
    app.sockets.close_all(PASSWORD_CHANGED, "Password changed");
    let cookie = match &token {
        Some(token) => access::session_cookie(token, app.config.secure()),
        None => access::cleared_cookie(app.config.secure()),
    };
    let cookie = HeaderValue::from_str(&cookie).map_err(AppError::internal)?;
    // A password can lift or impose the pairing block.
    app.peers.refresh(&app).await;
    app.peers.wake_dialers();
    events::dispatch(
        &app,
        DataChanged {
            topics: vec![ChangeTopic::Settings],
        },
    )
    .await;
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(PasswordState {
            password_set: app.access.password_set(),
        }),
    )
        .into_response())
}

/// What the owner did wrong is shown; a failed file write is a server error
/// and goes to the log.
fn refused(error: AccessError) -> AppError {
    let status = match error {
        AccessError::TooManyAttempts => StatusCode::TOO_MANY_REQUESTS,
        AccessError::ChangedMeanwhile => StatusCode::CONFLICT,
        AccessError::WrongCurrentPassword
        | AccessError::TooShort
        | AccessError::TooLong
        | AccessError::NetworkNeedsPassword
        | AccessError::NoBindAddress
        | AccessError::NetworkWithoutPassword => StatusCode::UNPROCESSABLE_ENTITY,
        AccessError::Hash | AccessError::Read { .. } | AccessError::Write { .. } => {
            return AppError::internal(error);
        }
    };
    AppError::http(status, error.to_string())
}
