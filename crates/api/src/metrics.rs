//! The metrics listener: plain HTTP serving `GET /metrics` (OpenMetrics text) and nothing else.
//!
//! It is a server of its own, on its own address (`[metrics] bind`), so a Prometheus scraper never reaches the admin
//! API. Without a token hash every client may scrape; with one (an argon2 PHC string, like `[[api.token]] hash`) a
//! scrape needs `Authorization: Bearer <token>` and gets 401 otherwise. Successful verifications are cached as in the
//! API ([`crate::CACHE_TTL`]). Every other path is 404, every other method on `/metrics` 405.

use std::future::Future;
use std::io;
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::task::JoinHandle;

use crate::auth::{Access, Authenticator, TokenSpec, VerifyError, bearer, error, unauthorized};
use crate::core_routes::BoxFuture;
use crate::router::ServeError;

/// Renders the scrape body (OpenMetrics text, ending with `# EOF`).
pub type Render = Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>;

/// The `Content-Type` of a scrape.
pub use rustworld_metrics::CONTENT_TYPE;

#[derive(Clone)]
struct Shared {
    render: Render,
    /// `None`: scrapes need no token.
    auth: Arc<RwLock<Option<Arc<Authenticator>>>>,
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
    /// A server answering scrapes with `render`; with `token_hash`, only for that bearer token.
    pub fn new(token_hash: Option<String>, render: Render) -> MetricsServer {
        MetricsServer {
            shared: Shared {
                render,
                auth: Arc::new(RwLock::new(authenticator(token_hash))),
            },
        }
    }

    /// Replaces the token hash (`None`: no token needed); cached verifications of the old one are dropped.
    pub fn set_token_hash(&self, token_hash: Option<String>) {
        *self.shared.auth.write().unwrap_or_else(|e| e.into_inner()) = authenticator(token_hash);
    }

    /// The app: `GET /metrics` and nothing else.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/metrics", get(scrape))
            .with_state(self.shared.clone())
    }

    /// Serves the app over plain HTTP on `listener` (bound beforehand, or handed over by the process before this
    /// one) until `shutdown` completes; requests in flight then finish. Must be called within a tokio runtime.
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
        tracing::info!(target: "rustworld::api", addr = %addr, "metrics listening (http)");
        Ok(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
        }))
    }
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
    let body = (shared.render)().await;
    let mut resp = body.into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    resp
}
