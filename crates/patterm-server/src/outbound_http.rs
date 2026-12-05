//! Outbound HTTP client with per-application test faking.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::header::{HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use bytes::Bytes;
use futures_util::Stream;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Outbound HTTP client wrapper for services (`telemetry`, `updates`, `browser`,
/// `usage::prices`, `history::model_installer`). Each [`crate::app::AppState`] holds
/// its own instance so parallel tests can install isolated fakes.
#[derive(Clone)]
pub struct OutboundHttp {
    client: reqwest::Client,
    fake: Arc<Mutex<Option<Arc<FakeState>>>>,
}

impl Default for OutboundHttp {
    fn default() -> Self {
        Self {
            client: reqwest::Client::new(),
            fake: Arc::new(Mutex::new(None)),
        }
    }
}

struct FakeState {
    handler: Box<dyn Fn(&FakeRequest) -> FakeResponse + Send + Sync>,
    sent: Mutex<Vec<FakeRequest>>,
}

/// Drop guard that uninstalls a test HTTP fake when it leaves scope.
pub struct FakeHttpGuard {
    slot: Arc<Mutex<Option<Arc<FakeState>>>>,
    state: Arc<FakeState>,
}

impl FakeHttpGuard {
    /// Returns every outbound request intercepted while this fake is active.
    pub fn sent(&self) -> Vec<FakeRequest> {
        self.state
            .sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for FakeHttpGuard {
    fn drop(&mut self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|active| Arc::ptr_eq(active, &self.state)) {
            *slot = None;
        }
    }
}

/// Recorded outbound request passed to a test fake handler and returned by [`FakeHttpGuard::sent`].
#[derive(Clone, Debug)]
pub struct FakeRequest {
    method: Method,
    url: String,
    headers: HeaderMap,
    body: Bytes,
}

impl FakeRequest {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn method(&self) -> &str {
        self.method.as_str()
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

/// Response builder returned from test fake callbacks.
#[derive(Clone, Debug)]
pub struct FakeResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Default for FakeResponse {
    fn default() -> Self {
        Self {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: Bytes::new(),
        }
    }
}

impl FakeResponse {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(mut self, status: u16) -> Self {
        self.status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        self
    }

    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            self.headers.insert(name, value);
        }
        self
    }

    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OutboundError {
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
    #[error("serializing request JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

impl OutboundHttp {
    pub fn get(&self, url: impl Into<String>) -> OutboundRequest {
        self.request(Method::GET, url)
    }

    pub fn post(&self, url: impl Into<String>) -> OutboundRequest {
        self.request(Method::POST, url)
    }

    pub fn request(&self, method: Method, url: impl Into<String>) -> OutboundRequest {
        OutboundRequest {
            http: self.clone(),
            method,
            url: url.into(),
            headers: Vec::new(),
            timeout: None,
            body: Ok(Bytes::new()),
        }
    }

    /// Installs a request interceptor for tests until the returned guard drops.
    pub fn fake(
        &self,
        handler: impl Fn(&FakeRequest) -> FakeResponse + Send + Sync + 'static,
    ) -> FakeHttpGuard {
        let state = Arc::new(FakeState {
            handler: Box::new(handler),
            sent: Mutex::new(Vec::new()),
        });
        let mut slot = self.fake.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(Arc::clone(&state));
        FakeHttpGuard {
            slot: Arc::clone(&self.fake),
            state,
        }
    }

    /// Convenience builder for a 200 OK fake response.
    pub fn response() -> FakeResponse {
        FakeResponse::new()
    }

    fn current_fake(&self) -> Option<Arc<FakeState>> {
        self.fake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Pending outbound HTTP request.
pub struct OutboundRequest {
    http: OutboundHttp,
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    timeout: Option<Duration>,
    body: Result<Bytes, serde_json::Error>,
}

impl OutboundRequest {
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn accept(self, value: impl Into<String>) -> Self {
        self.header("accept", value)
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn total_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn json<T: Serialize>(mut self, value: T) -> Self {
        self.headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        self.body = serde_json::to_vec(&value).map(Bytes::from);
        self
    }

    fn build_reqwest(self) -> Result<reqwest::RequestBuilder, OutboundError> {
        let body = self.body?;
        let req_method = reqwest::Method::from_bytes(self.method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::GET);
        let mut builder = self.http.client.request(req_method, &self.url);
        for (name, value) in self.headers {
            builder = builder.header(name, value);
        }
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
        }
        if !body.is_empty() {
            builder = builder.body(body);
        }
        Ok(builder)
    }

    pub async fn send(self) -> Result<OutboundResponse, OutboundError> {
        if let Some(fake) = self.http.current_fake() {
            let body = self.body?;
            let req = FakeRequest {
                method: self.method,
                url: self.url,
                headers: build_headers(&self.headers),
                body,
            };
            let reply = (fake.handler)(&req);
            fake.sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(req);
            return Ok(OutboundResponse {
                status: reply.status,
                headers: reply.headers,
                body: reply.body,
            });
        }
        let response = self.build_reqwest()?.send().await?;
        let status = StatusCode::from_u16(response.status().as_u16())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let headers = copy_headers(response.headers());
        let body = response.bytes().await?;
        Ok(OutboundResponse {
            status,
            headers,
            body,
        })
    }

    pub async fn stream(self) -> Result<OutboundStreamResponse, OutboundError> {
        if let Some(fake) = self.http.current_fake() {
            let body = self.body?;
            let req = FakeRequest {
                method: self.method,
                url: self.url,
                headers: build_headers(&self.headers),
                body,
            };
            let reply = (fake.handler)(&req);
            fake.sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(req);
            let bytes = reply.body;
            let stream: ByteStream = if bytes.is_empty() {
                Box::pin(futures_util::stream::empty())
            } else {
                Box::pin(futures_util::stream::once(async move { Ok(bytes) }))
            };
            return Ok(OutboundStreamResponse {
                status: reply.status,
                headers: reply.headers,
                stream,
            });
        }
        let response = self.build_reqwest()?.send().await?;
        let status = StatusCode::from_u16(response.status().as_u16())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let headers = copy_headers(response.headers());
        let stream: ByteStream = Box::pin(futures_util::StreamExt::map(
            response.bytes_stream(),
            |chunk| chunk.map_err(OutboundError::Reqwest),
        ));
        Ok(OutboundStreamResponse {
            status,
            headers,
            stream,
        })
    }
}

fn build_headers(pairs: &[(String, String)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.append(name, value);
        }
    }
    headers
}

fn copy_headers(source: &reqwest::header::HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in source {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            out.append(name, value);
        }
    }
    out
}

/// Buffered HTTP response.
pub struct OutboundResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl OutboundResponse {
    pub fn successful(&self) -> bool {
        self.status.is_success()
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn bytes(&self) -> &[u8] {
        &self.body
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, OutboundError>> + Send>>;

/// Streaming HTTP response.
pub struct OutboundStreamResponse {
    status: StatusCode,
    headers: HeaderMap,
    stream: ByteStream,
}

impl OutboundStreamResponse {
    pub fn successful(&self) -> bool {
        self.status.is_success()
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn chunks(self) -> ByteStream {
        self.stream
    }
}
