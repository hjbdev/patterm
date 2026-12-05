//! Signing in, signing out, and the password.
//!
//! A signed-in browser is a Laravel session in the private `owner_sessions`
//! table. The password itself is still the TypeScript server's scrypt hash in
//! `server-access.json`; only the cookie that remembers a successful sign-in
//! changed.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode, header};
use laravel::container::Inject;
use laravel::db;
use laravel::http::{Json, Next, Request, Response, middleware};
use laravel::session::{Session, StartSession};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::session::{PasswordChange, PasswordState, ServerSession, SignIn, SignedIn};

use super::body::MAX_BODY_BYTES;
use super::{ApiJson, SESSION_COOKIE};
use crate::access::{AccessError, ServerAccess};
use crate::config::ServerConfig;
use crate::database::APP;
use crate::events::DataChanged;
use crate::socket::{PASSWORD_CHANGED, Sockets};

/// How long a browser may stay signed in from one sign-in, as the TypeScript
/// server's cookie did, however active it is.
const SESSION_SECONDS: u64 = 365 * 24 * 60 * 60;
/// The future clock skew a stored issue time may have.
const CLOCK_SKEW_SECONDS: u64 = 60;

/// When this browser signed in, in Unix seconds. Its presence, plus a current
/// password generation, marks the session as signed in.
pub const OWNER_ISSUED_AT: &str = "patterm.owner.issued_at";
/// The password generation this session signed in under. A password change,
/// including one written by the installer while the server was stopped, makes
/// every older session fail even before its row is deleted.
pub const OWNER_PASSWORD_VERSION: &str = "patterm.owner.password_version";

/// What `require_sign_in` validated, carried to a WebSocket's admission so the
/// upgrade cannot be admitted under a password generation that replaced the
/// one it checked.
#[derive(Clone, Debug)]
pub struct OwnerAuth {
    pub signed_in: bool,
    pub password_version: Option<String>,
}

/// Set on a login request by [`login_session`] after the password was checked,
/// so the handler never verifies it twice or reads a newer generation.
#[derive(Clone, Debug)]
pub(crate) struct VerifiedLogin {
    version: String,
}

/// Asks [`owner_session`] to keep the session cookie a lifecycle handler set.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeepSessionCookie;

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
    let auth = validated_owner(access, session);
    ServerSession {
        password_set: access.password_set(),
        signed_in: access.allows(auth.signed_in),
        tailnet: config.tailnet(),
    }
}

/// The auth state of this request, from one read of the current password
/// generation.
pub fn validated_owner(access: &ServerAccess, session: Option<&Session>) -> OwnerAuth {
    let password_version = access.password_version();
    let signed_in = match (&password_version, session) {
        (Some(version), Some(session)) => signed_in_with(session, version),
        _ => false,
    };
    OwnerAuth {
        signed_in,
        password_version,
    }
}

/// Whether this session signed in under `version`, is still within its
/// absolute year, and has not passed it.
fn signed_in_with(session: &Session, version: &str) -> bool {
    let Some(issued_at) = session.get::<u64>(OWNER_ISSUED_AT) else {
        return false;
    };
    let now = now_seconds();
    issued_at <= now + CLOCK_SKEW_SECONDS
        && now.saturating_sub(issued_at) <= SESSION_SECONDS
        && session.get::<String>(OWNER_PASSWORD_VERSION).as_deref() == Some(version)
}

/// Verifies the password before Laravel starts a session, so a refused login
/// creates no anonymous row and sends no cookie. On success the verified
/// generation travels to the handler and then to the new session.
#[middleware]
pub async fn login_session(
    access: Inject<ServerAccess>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    if !access.password_set() {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Wrong password",
        ));
    }
    let json = request
        .header(header::CONTENT_TYPE)
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return Err(laravel::abort_with(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected application/json",
        ));
    }
    let (parts, body) = request.into_http().into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            laravel::abort_with(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
        })?;
    let input: SignIn = serde_json::from_slice(&bytes).map_err(|error| {
        laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
    })?;
    let Some(version) = access.sign_in(input.password).await.map_err(refused)? else {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Wrong password",
        ));
    };
    let mut request = Request::from_http(HttpRequest::from_parts(parts, Body::empty()));
    request.extensions_mut().insert(VerifiedLogin { version });
    let mut response = StartSession.handle(request, next).await?;
    if !response.status().is_success() {
        strip_session_cookie(&mut response);
    }
    Ok(response)
}

/// The password was already checked by [`login_session`].
pub async fn login(session: Session, request: Request) -> laravel::Result<Response> {
    let Some(VerifiedLogin { version }) = request.extension::<VerifiedLogin>().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Sign-in was not verified",
        ));
    };
    // A new ID on sign-in prevents session fixation; the middleware sends the
    // cookie for it.
    session.regenerate()?;
    session.put(OWNER_ISSUED_AT, now_seconds());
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
    let mut response = Response::new(Json(SignedIn { signed_in: false }));
    response.extensions_mut().insert(KeepSessionCookie);
    Ok(response)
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
    // Close what is already live before any fallible or slow work. A socket
    // that authenticates after this point is refused at registration by its
    // carried generation.
    sockets.close_all(PASSWORD_CHANGED, "Password changed");
    session.regenerate()?;
    session.put(OWNER_ISSUED_AT, now_seconds());
    match version {
        Some(version) => session.put(OWNER_PASSWORD_VERSION, version),
        None => session.forget(OWNER_PASSWORD_VERSION),
    }
    // The old rows are already unusable because their generation is stale.
    // Deleting them is housekeeping, so a failure must not report the
    // password change as failed or strand the changing browser.
    if let Err(error) = revoke_other_sessions(&session.id()).await {
        tracing::warn!(
            %error,
            "deleting old browser sessions failed; their password generation is already stale"
        );
    }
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

/// The password route's session. With a password set, an unauthenticated
/// request without a session cookie is refused before a row is created; the
/// first password (passwordless mode) still needs a session to mark the
/// browser that sets it.
#[middleware]
pub async fn change_password_session(
    access: Inject<ServerAccess>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let uses_session = !access.password_set()
        || request
            .cookie(SESSION_COOKIE)
            .is_some_and(|value| plausible_session_id(&value));
    if !uses_session {
        return Ok(next.run(request).await);
    }
    let mut response = StartSession.handle(request, next).await?;
    if !response.status().is_success() {
        strip_session_cookie(&mut response);
    }
    Ok(response)
}

/// Laravel's stored session IDs are 40 ASCII letters and digits. Skipping
/// anything else, such as a TypeScript HMAC cookie, avoids a pointless store
/// read and a new anonymous row.
pub(crate) fn plausible_session_id(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Removes just Patterm's session cookie from a response, leaving any other
/// cookie alone.
pub(crate) fn strip_session_cookie(response: &mut Response) {
    if !response.headers().contains_key(header::SET_COOKIE) {
        return;
    }
    let prefix = format!("{SESSION_COOKIE}=");
    let kept: Vec<_> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|value| {
            !value
                .to_str()
                .is_ok_and(|text| text.trim_start().starts_with(&prefix))
        })
        .cloned()
        .collect();
    response.headers_mut().remove(header::SET_COOKIE);
    for value in kept {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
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

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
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
