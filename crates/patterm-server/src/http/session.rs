//! Signing in, signing out, and the password.
//!
//! A signed-in browser is a Laravel session in the private `owner_sessions`
//! table. The password itself is still the TypeScript server's scrypt hash in
//! `server-access.json`; only the cookie that remembers a successful sign-in
//! changed.

use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::db;
use laravel::http::{Json, Request, Response};
use laravel::session::Session;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::session::{PasswordChange, PasswordState, ServerSession, SignIn, SignedIn};

use super::ApiJson;
use crate::access::{AccessError, ServerAccess};
use crate::config::ServerConfig;
use crate::database::APP;
use crate::events::DataChanged;
use crate::socket::{PASSWORD_CHANGED, Sockets};

/// The session value that marks the browser as signed in. A session without it
/// is only a visitor, such as one that loaded the page before signing in.
pub const OWNER_SIGNED_IN: &str = "patterm.owner.signed_in";
/// The password generation this session signed in under. A password change,
/// including one written by the installer while the server was stopped, makes
/// every older session fail even before its row is deleted.
pub const OWNER_PASSWORD_VERSION: &str = "patterm.owner.password_version";

pub async fn show(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    request: Request,
) -> Json<ServerSession> {
    Json(session_state(
        &access,
        &config,
        request.extension::<Session>(),
    ))
}

pub fn session_state(
    access: &ServerAccess,
    config: &ServerConfig,
    session: Option<&Session>,
) -> ServerSession {
    let signed_in = session.is_some_and(|session| is_signed_in(access, session));
    ServerSession {
        password_set: access.password_set(),
        signed_in: access.allows(signed_in),
        tailnet: config.tailnet(),
    }
}

/// Whether this session came from a successful sign-in under the password
/// that is current now.
pub fn is_signed_in(access: &ServerAccess, session: &Session) -> bool {
    let Some(version) = access.password_version() else {
        return false;
    };
    session.get::<bool>(OWNER_SIGNED_IN).unwrap_or(false)
        && session.get::<String>(OWNER_PASSWORD_VERSION).as_deref() == Some(version.as_str())
}

pub async fn login(
    access: Inject<ServerAccess>,
    session: Session,
    ApiJson(input): ApiJson<SignIn>,
) -> laravel::Result<Response> {
    let Some(version) = access.sign_in(input.password).await.map_err(refused)? else {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Wrong password",
        ));
    };
    // A new ID on sign-in prevents session fixation; the middleware sends the
    // cookie for it. The version captured with the password check keeps this
    // session invalid if the password changes before it is stored.
    session.regenerate()?;
    session.put(OWNER_SIGNED_IN, true);
    session.put(OWNER_PASSWORD_VERSION, version);
    Ok(Response::new(Json(SignedIn { signed_in: true })))
}

/// Invalidates the session itself, so a copy of the old cookie no longer
/// works. The middleware gives this browser a fresh, empty session cookie.
/// A browser with no session cookie has nothing to invalidate.
pub async fn logout(request: Request) -> laravel::Result<Response> {
    if let Some(session) = request.extension::<Session>() {
        session.invalidate()?;
    }
    Ok(Response::new(Json(SignedIn { signed_in: false })))
}

/// Changing the password signs out every browser and closes open sockets.
/// The browser that made the change keeps a new session, so it stays signed in.
pub async fn change_password(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    sockets: Inject<Sockets>,
    session: Session,
    ApiJson(input): ApiJson<PasswordChange>,
) -> laravel::Result<Response> {
    // The network listener runs until the server restarts, whatever is saved.
    if input.password.is_none() && config.listen.len() > 1 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Patterm is open to a network, which needs a password. Switch Remote access to this machine or Tailscale and let it restart first.",
        ));
    }
    let version = access
        .set_password(input.password, input.current)
        .await
        .map_err(refused)?;
    session.regenerate()?;
    session.put(OWNER_SIGNED_IN, true);
    match version {
        Some(version) => session.put(OWNER_PASSWORD_VERSION, version),
        None => session.forget(OWNER_PASSWORD_VERSION),
    }
    revoke_other_sessions(&session.id()).await?;
    sockets.close_all(PASSWORD_CHANGED, "Password changed");
    // A password can lift or impose the pairing block.
    let peers = laravel::resolve::<crate::pairing::Peers>().await?;
    peers.refresh().await;
    peers.wake_dialers();
    DataChanged {
        topics: vec![ChangeTopic::Settings],
    }
    .dispatch()
    .await?;
    Ok(Response::new(Json(PasswordState {
        password_set: access.password_set(),
    })))
}

/// Deletes every stored browser session except this request's new one. The
/// database driver updates an existing row only, so a request already in
/// flight cannot write a deleted session back.
async fn revoke_other_sessions(current: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query("delete from owner_sessions where id <> ?")
        .bind(current)
        .statement()
        .await?;
    Ok(())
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
        | AccessError::NetworkNeedsPassword
        | AccessError::NoBindAddress
        | AccessError::NetworkWithoutPassword => StatusCode::UNPROCESSABLE_ENTITY,
        AccessError::Hash | AccessError::Read { .. } | AccessError::Write { .. } => {
            return laravel::Error::new(StatusCode::INTERNAL_SERVER_ERROR, error);
        }
    };
    laravel::abort_with(status, error.to_string())
}
