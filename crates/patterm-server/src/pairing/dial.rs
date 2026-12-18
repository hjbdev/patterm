use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use patterm_protocol::hosts::PeerLinkState;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;

use super::link::{Expected, LinkEnd};
use super::transport::{self, Transport};
use super::{
    BACKOFF_MS, CLOSE_INCOMPATIBLE, CLOSE_PROTOCOL, CLOSE_UNPAIRED, HELLO_TIMEOUT, MAX_FRAME_BYTES,
    PEER_LINK_PATH, Peers, UNREACHABLE_STEP, hosts, incompatible_reason, pairing_blocked,
    peer_name,
};
use crate::app::App;

pub(super) struct Dialer {
    pub(super) wake: Notify,
    pub(super) task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Peers {
    /// Dials an outbound peer until it's no longer paired, with backoff.
    pub(super) async fn dial_loop(&self, app: App, host_id: String, dialer: Arc<Dialer>) {
        let mut attempt = 0usize;
        let mut error: Option<String> = None;
        loop {
            if self.stopping() {
                return;
            }
            match pairing_blocked(&app).await {
                Ok(None) => {}
                Ok(Some(_)) => {
                    dialer.wake.notified().await;
                    continue;
                }
                Err(failure) => {
                    tracing::error!(%failure, "pairing admission check failed");
                    tokio::time::sleep(Duration::from_millis(BACKOFF_MS[5])).await;
                    continue;
                }
            }
            if self.connected(&host_id) {
                // The peer dialled this host; look again later in case it
                // stops.
                wait(&dialer, Duration::from_millis(BACKOFF_MS[5])).await;
                continue;
            }
            self.set_status(&app, &host_id, PeerLinkState::Connecting, error.clone())
                .await;
            let outcome = self.dial_once(&app, &host_id).await;
            // It's there, but won't have this host. A 5xx is more likely a
            // restart.
            let turned_away = matches!(outcome, Dialled::Refused(400..=499));
            let (failure, refused, jump) = match outcome {
                Dialled::Unpaired => return,
                Dialled::Refused(401) => {
                    let name = peer_name(&app.db, &host_id).await;
                    (
                        Some(format!("{name} no longer accepts this host. Pair again.")),
                        true,
                        false,
                    )
                }
                Dialled::Refused(status) => (
                    Some(format!("The host answered HTTP {status}.")),
                    false,
                    false,
                ),
                Dialled::Failed(message) => (Some(message), false, false),
                Dialled::Linked(end) => {
                    if end.installed {
                        attempt = 0;
                    }
                    match end.code {
                        Some(CLOSE_INCOMPATIBLE) => (
                            Some(incompatible_reason(&app.db, &host_id, end.peer_version).await),
                            true,
                            true,
                        ),
                        Some(CLOSE_UNPAIRED) => (
                            Some(
                                "The other host no longer has this host paired. Pair again."
                                    .to_owned(),
                            ),
                            true,
                            false,
                        ),
                        Some(CLOSE_PROTOCOL) => (
                            Some(format!(
                                "The link failed: {}.",
                                if end.reason.is_empty() {
                                    "protocol error"
                                } else {
                                    &end.reason
                                }
                            )),
                            false,
                            false,
                        ),
                        _ if end.installed => (None, false, false),
                        _ => (Some("Could not connect.".to_owned()), false, false),
                    }
                }
            };
            error = failure;
            if let Some(failure) = &error {
                if let Err(problem) =
                    hosts::record_connection(&app.db, &host_id, Some(failure)).await
                {
                    tracing::error!(%problem, "recording peer connection failure failed");
                }
                if refused {
                    self.refused(&app, &host_id, failure).await;
                }
            }
            if jump {
                attempt = attempt.max(BACKOFF_MS.len() - 1);
            }
            let last = if refused || turned_away {
                BACKOFF_MS.len() - 1
            } else {
                UNREACHABLE_STEP
            };
            let step = BACKOFF_MS[attempt.min(last)];
            attempt += 1;
            let jitter = 0.8 + rand::random::<f64>() * 0.4;
            if !self.connected(&host_id) {
                self.set_status(&app, &host_id, PeerLinkState::Connecting, error.clone())
                    .await;
            }
            wait(
                &dialer,
                Duration::from_millis((step as f64 * jitter) as u64),
            )
            .await;
        }
    }

    async fn dial_once(&self, app: &App, host_id: &str) -> Dialled {
        let target = match hosts::dial_target(&app.db, &app.secrets, host_id).await {
            Ok(Some(target)) => target,
            Ok(None) => return Dialled::Unpaired,
            Err(error) => return Dialled::Failed(error.to_string()),
        };
        match tokio::time::timeout(
            HELLO_TIMEOUT,
            connect(&target.url, &target.credential, self.charges(host_id)),
        )
        .await
        {
            Err(_) => Dialled::Failed("Could not connect.".to_owned()),
            Ok(Err(dial)) => dial,
            Ok(Ok(transport)) => Dialled::Linked(
                self.serve(
                    app,
                    transport,
                    Expected::Outbound {
                        host_id: host_id.to_owned(),
                        sealed: target.sealed,
                    },
                )
                .await,
            ),
        }
    }
}

enum Dialled {
    Unpaired,
    /// The other host answered the upgrade with this HTTP status.
    Refused(u16),
    Failed(String),
    Linked(LinkEnd),
}

async fn wait(dialer: &Dialer, delay: Duration) {
    tokio::select! {
        () = tokio::time::sleep(delay) => {}
        () = dialer.wake.notified() => {}
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Opens the WebSocket to a stored address, following no redirects.
async fn connect(
    url: &str,
    credential: &str,
    charges: transport::Charge,
) -> Result<Transport, Dialled> {
    use tokio_tungstenite::tungstenite::Error as WsError;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

    let parsed =
        url::Url::parse(url).map_err(|_| Dialled::Failed("Could not connect.".to_owned()))?;
    let secure = parsed.scheme() == "https";
    let host = parsed
        .host_str()
        .ok_or_else(|| Dialled::Failed("Could not connect.".to_owned()))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let socket = format!(
        "{}{}",
        url.replacen("http", "ws", 1).trim_end_matches('/'),
        PEER_LINK_PATH
    );
    let mut request = socket
        .into_client_request()
        .map_err(|error| Dialled::Failed(error.to_string()))?;
    let bearer = axum::http::HeaderValue::from_str(&format!("Bearer {credential}"))
        .map_err(|_| Dialled::Failed("Could not connect.".to_owned()))?;
    request
        .headers_mut()
        .insert(axum::http::header::AUTHORIZATION, bearer);
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|error| Dialled::Failed(error.to_string()))?;
    // Small frames, such as the pongs that let more output through, go at once.
    let _ = tcp.set_nodelay(true);
    let stream: Box<dyn Io> = if secure {
        use rustls_platform_verifier::ConfigVerifierExt as _;
        let config = rustls::ClientConfig::with_platform_verifier()
            .map_err(|error| Dialled::Failed(error.to_string()))?;
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|error| Dialled::Failed(error.to_string()))?;
        Box::new(
            tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(name, tcp)
                .await
                .map_err(|error| Dialled::Failed(error.to_string()))?,
        )
    } else {
        Box::new(tcp)
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES));
    match tokio_tungstenite::client_async_with_config(request, stream, Some(config)).await {
        Ok((socket, _)) => Ok(transport::split(socket, charges)),
        Err(WsError::Http(response)) => Err(Dialled::Refused(response.status().as_u16())),
        Err(error) => Err(Dialled::Failed(error.to_string())),
    }
}
