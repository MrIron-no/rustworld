//! The metrics listener: plain HTTP serving `GET /metrics` (OpenMetrics text) and nothing else.
//!
//! It is a server of its own, on its own address (`[metrics] bind`), so a Prometheus scraper never reaches the admin
//! API. Without a token hash every client may scrape; with one (an argon2 PHC string, like `[[api.token]] hash`) a
//! scrape needs `Authorization: Bearer <token>` and gets 401 otherwise. Successful verifications are cached as in the
//! API ([`crate::CACHE_TTL`]). Every other path is 404, every other method on `/metrics` 405.
//!
//! Scrapes are bounded ([`MetricsLimits`]): only so many connections are open at once (one more is closed at once), a
//! connection without a request in flight is closed after a while, a client must send its request headers within a
//! time limit, only so many requests run at once (the others get 503 at once), and each must be answered within a
//! time limit (503 otherwise).
//! A rendered body is reused for a short while, and concurrent scrapes wait for a single render, so a burst of scrapes
//! costs one render (one query to the core); the token is still checked on every request.

use std::future::Future;
use std::io;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::auth::{Access, Authenticator, TokenSpec, VerifyError, bearer, error, unauthorized};
use crate::core_routes::BoxFuture;
use crate::router::ServeError;
use crate::serve::{self, ServeLimits};

/// Renders the scrape body (OpenMetrics text, ending with `# EOF`).
pub type Render = Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>;

/// The `Content-Type` of a scrape.
pub use rustworld_metrics::CONTENT_TYPE;

/// How long requests in flight may still run once the listener stops accepting.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The bounds a metrics listener puts on its clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricsLimits {
    /// Requests served at once; one more is answered 503 at once.
    pub max_concurrent: usize,
    /// How long a request may take to be answered; past it, 503.
    pub request_timeout: Duration,
    /// How long a client may take to send its request headers; past it, the connection is closed.
    pub header_read_timeout: Duration,
    /// How long a rendered body is reused for later scrapes.
    pub cache_ttl: Duration,
    /// Connections open at once; one more is closed as soon as it is accepted.
    pub max_connections: usize,
    /// Connections open at once from one address; one more is closed as soon as it is accepted.
    pub max_connections_per_ip: usize,
    /// How long a connection may go without its first request before it is closed.
    pub first_request_timeout: Duration,
    /// How long a connection (HTTP/1.1 or HTTP/2) may go without progress (a request starting or ending, a response
    /// body frame taken) before it is closed, unless a scrape is being rendered.
    pub idle_timeout: Duration,
}

impl Default for MetricsLimits {
    /// 8 requests at once, 10 s per request (Prometheus' default scrape timeout), 5 s for the headers, a body reused
    /// for 1 s, 256 connections open at once (32 from one address), each closed after 10 s without a first request or
    /// 30 s without progress.
    fn default() -> MetricsLimits {
        MetricsLimits {
            max_concurrent: 8,
            request_timeout: Duration::from_secs(10),
            header_read_timeout: Duration::from_secs(5),
            cache_ttl: Duration::from_secs(1),
            max_connections: 256,
            max_connections_per_ip: 32,
            first_request_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Clone)]
struct Shared {
    render: Render,
    /// `None`: scrapes need no token.
    auth: Arc<RwLock<Option<Arc<Authenticator>>>>,
    limits: MetricsLimits,
    permits: Arc<Semaphore>,
    /// The last rendered body and when it was rendered. Held across a render, so concurrent scrapes wait for one.
    cache: Arc<Mutex<Option<(Instant, String)>>>,
}

/// The metrics listener's app and its token. Cheap to clone; clones share the token.
#[derive(Clone)]
pub struct MetricsServer {
    shared: Shared,
}

impl std::fmt::Debug for MetricsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricsServer").finish_non_exhaustive()
    }
}

fn authenticator(token_hash: Option<String>) -> Option<Arc<Authenticator>> {
    token_hash.map(|hash| {
        Arc::new(Authenticator::new(vec![TokenSpec {
            name: "metrics".to_owned(),
            hash,
            modules: Vec::new(),
            access: Access::Read,
        }]))
    })
}

impl MetricsServer {
    /// A server answering scrapes with `render`, within the default [`MetricsLimits`]; with `token_hash`, only for
    /// that bearer token.
    pub fn new(token_hash: Option<String>, render: Render) -> MetricsServer {
        let limits = MetricsLimits::default();
        MetricsServer {
            shared: Shared {
                render,
                auth: Arc::new(RwLock::new(authenticator(token_hash))),
                limits,
                permits: Arc::new(Semaphore::new(limits.max_concurrent)),
                cache: Arc::new(Mutex::new(None)),
            },
        }
    }

    /// The same server within `limits` instead.
    pub fn with_limits(mut self, limits: MetricsLimits) -> MetricsServer {
        self.shared.limits = limits;
        self.shared.permits = Arc::new(Semaphore::new(limits.max_concurrent));
        self
    }

    /// Replaces the token hash (`None`: no token needed); cached verifications of the old one are dropped.
    pub fn set_token_hash(&self, token_hash: Option<String>) {
        *self.shared.auth.write().unwrap_or_else(|e| e.into_inner()) = authenticator(token_hash);
    }

    /// The app: `GET /metrics` and nothing else, within the concurrency limit and the request timeout.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/metrics", get(scrape))
            .layer(from_fn_with_state(self.shared.clone(), limit))
            .with_state(self.shared.clone())
    }

    /// Serves the app over plain HTTP on `listener` (bound beforehand, or handed over by the process before this
    /// one) until `shutdown` completes; requests in flight then have 5 s to finish. Must be called
    /// within a tokio runtime.
    pub fn serve_listener(
        &self,
        listener: std::net::TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<JoinHandle<io::Result<()>>, ServeError> {
        let app = self.router();
        let addr = listener
            .local_addr()
            .map_or_else(|_| "?".to_string(), |a| a.to_string());
        let listen_err = |source| ServeError::Bind {
            addr: addr.clone(),
            source,
        };
        listener.set_nonblocking(true).map_err(listen_err)?;
        let listener = tokio::net::TcpListener::from_std(listener).map_err(listen_err)?;
        let limits = self.shared.limits;
        tracing::info!(target: "rustworld::api", addr = %addr, "metrics listening (http)");
        Ok(serve::spawn(
            listener,
            app,
            |stream| std::future::ready(Ok(stream)),
            ServeLimits {
                max_connections: limits.max_connections,
                max_connections_per_ip: limits.max_connections_per_ip,
                // Plain HTTP: no handshake to wait for.
                handshake_timeout: Duration::from_secs(10),
                first_request_timeout: limits.first_request_timeout,
                idle_timeout: limits.idle_timeout,
                header_read_timeout: Some(limits.header_read_timeout),
                grace: SHUTDOWN_GRACE,
            },
            shutdown,
        ))
    }
}

/// Refuses requests past the concurrency limit and answers those past the request timeout with 503.
async fn limit(State(shared): State<Shared>, req: Request, next: Next) -> Response {
    let Ok(_permit) = Arc::clone(&shared.permits).try_acquire_owned() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "busy");
    };
    match tokio::time::timeout(shared.limits.request_timeout, next.run(req)).await {
        Ok(resp) => resp,
        Err(_) => {
            tracing::debug!(target: "rustworld::api", "metrics: scrape timed out");
            error(StatusCode::SERVICE_UNAVAILABLE, "timeout")
        }
    }
}

/// The body to serve: the cached one while it is fresh, a new render otherwise.
async fn body(shared: &Shared) -> String {
    let mut cache = shared.cache.lock().await;
    if let Some((at, body)) = &*cache
        && at.elapsed() < shared.limits.cache_ttl
    {
        return body.clone();
    }
    let body = (shared.render)().await;
    *cache = Some((Instant::now(), body.clone()));
    body
}

async fn scrape(State(shared): State<Shared>, req: Request) -> Response {
    let auth = shared
        .auth
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(auth) = auth {
        let Some(token) = bearer(&req) else {
            return unauthorized();
        };
        match auth.verify(token).await {
            Ok(_) => {}
            Err(VerifyError::Busy) => return error(StatusCode::SERVICE_UNAVAILABLE, "busy"),
            Err(VerifyError::Invalid) => {
                tracing::debug!(target: "rustworld::api", "metrics: invalid bearer token");
                return unauthorized();
            }
        }
    }
    let mut resp = body(&shared).await.into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    resp
}
