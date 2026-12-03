//! Signing in, signing out, and the password.

use axum::http::{StatusCode, header};
use laravel::container::Inject;
use laravel::http::{Json, Request, Response};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::session::{PasswordChange, PasswordState, ServerSession, SignIn, SignedIn};

use super::ApiJson;
use crate::access::{self, AccessError, ServerAccess};
use crate::config::ServerConfig;
use crate::events::DataChanged;

pub async fn show(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    request: Request,
) -> Json<ServerSession> {
    Json(session_state(
        &access,
        &config,
        request.header(header::COOKIE),
    ))
}

pub fn session_state(
    access: &ServerAccess,
    config: &ServerConfig,
    cookies: Option<&str>,
) -> ServerSession {
    ServerSession {
        password_set: access.password_set(),
        signed_in: access.allows(cookies),
        tailnet: config.tailnet(),
    }
}

pub async fn login(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    ApiJson(input): ApiJson<SignIn>,
) -> laravel::Result<Response> {
    let token = access.sign_in(input.password).await.map_err(refused)?;
    let Some(token) = token else {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Wrong password",
        ));
    };
    Ok(
        Response::new(Json(SignedIn { signed_in: true })).with_header(
            header::SET_COOKIE,
            access::session_cookie(&token, config.secure()),
        ),
    )
}

pub async fn logout(config: Inject<ServerConfig>) -> Response {
    Response::new(Json(SignedIn { signed_in: false }))
        .with_header(header::SET_COOKIE, access::cleared_cookie(config.secure()))
}

/// Changing the password signs out every browser, so this one gets a new
/// cookie to stay signed in.
pub async fn change_password(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    ApiJson(input): ApiJson<PasswordChange>,
) -> laravel::Result<Response> {
    // The network listener runs until the server restarts, whatever is saved.
    if input.password.is_none() && config.listen.len() > 1 {
        return Err(refused(AccessError::NetworkNeedsPassword));
    }
    let token = access
        .set_password(input.password, input.current)
        .await
        .map_err(refused)?;
    let cookie = match &token {
        Some(token) => access::session_cookie(token, config.secure()),
        None => access::cleared_cookie(config.secure()),
    };
    DataChanged {
        topics: vec![ChangeTopic::Settings],
    }
    .dispatch()
    .await?;
    Ok(Response::new(Json(PasswordState {
        password_set: access.password_set(),
    }))
    .with_header(header::SET_COOKIE, cookie))
}

/// What the owner did wrong is shown; a failed file write is a server error
/// and goes to the log.
fn refused(error: AccessError) -> laravel::Error {
    let status = match error {
        AccessError::TooManyAttempts => StatusCode::TOO_MANY_REQUESTS,
        AccessError::ChangedMeanwhile => StatusCode::CONFLICT,
        AccessError::WrongCurrentPassword
        | AccessError::TooShort
        | AccessError::TooLong
        | AccessError::NetworkNeedsPassword => StatusCode::UNPROCESSABLE_ENTITY,
        AccessError::Hash | AccessError::Read { .. } | AccessError::Write { .. } => {
            return laravel::Error::new(StatusCode::INTERNAL_SERVER_ERROR, error);
        }
    };
    laravel::abort_with(status, error.to_string())
}
