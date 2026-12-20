//! API router: mounts core and module routes under /api.
//!
//! Module routers live in a shared map and are dispatched to per request, so
//! modules can be mounted and unmounted while the server runs (module load,
//! unload and reload need no server restart). A module sees its own routes
//! relative to its root: `/api/<instance>/foo?x=1` reaches it as `/foo?x=1`,
//! without the `Authorization` header. The instance name `core` is reserved
//! for the built-in routes.
//!
//! Serving is plain HTTP when no certificate and key are configured, otherwise
//! HTTPS restricted to TLS 1.3 (HTTP/2 and HTTP/1.1 via ALPN). On the shutdown
//! signal the server stops accepting connections and lets in-flight requests
//! finish.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{Uri, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use rustworld_metrics::ApiMetrics;
use tokio::task::JoinHandle;
use tower::ServiceExt;

use crate::auth::{
    Access, Authenticator, AuthorizedModules, TokenSpec, instance_of, require_token,
};
use crate::core_routes::{ApiError, CoreApi, core_router};
use crate::serve::{self, ServeLimits};

/// API settings (mirrors the core's `[api]` config; the binary converts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiSettings {
    /// Socket address to listen on, e.g. `127.0.0.1:8443`.
    pub bind: String,
    /// Path to the PEM certificate chain. If it or `tls_key` is empty the server uses plain HTTP.
    pub tls_cert: String,
    /// Path to the PEM private key of `tls_cert`.
    pub tls_key: String,
    /// The bearer tokens the auth layer accepts.
    pub tokens: Vec<TokenSpec>,
}

impl ApiSettings {
    /// The TLS files, or `None` when either field is empty (plain HTTP).
    pub fn tls(&self) -> Option<TlsPaths> {
        if self.tls_cert.is_empty() || self.tls_key.is_empty() {
            None
        } else {
            Some(TlsPaths {
                cert: PathBuf::from(&self.tls_cert),
                key: PathBuf::from(&self.tls_key),
            })
        }
    }
}

/// PEM certificate chain and private key for HTTPS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPaths {
    /// The PEM certificate chain.
    pub cert: PathBuf,
    /// The PEM private key.
    pub key: PathBuf,
}

/// Over TLS, how long in-flight requests may still run after the shutdown signal before their connections are closed.
pub const TLS_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The TLS listener's connection bounds: 256 connections open at once (32 from one address), 10 s for the
/// handshake and 10 s more for the first request, each closed after 30 s without progress, and
/// [`TLS_SHUTDOWN_GRACE`] once shutdown fires or a connection is asked to close.
const TLS_LIMITS: ServeLimits = ServeLimits {
    max_connections: 256,
    max_connections_per_ip: 32,
    handshake_timeout: Duration::from_secs(10),
    first_request_timeout: Duration::from_secs(10),
    idle_timeout: Duration::from_secs(30),
    header_read_timeout: None,
    grace: TLS_SHUTDOWN_GRACE,
};

/// Errors starting the server.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The listen address could not be bound.
    #[error("cannot bind API on {addr}: {source}")]
    Bind {
        /// The configured `bind` address.
        addr: String,
        /// Why binding failed.
        source: io::Error,
    },
    /// A TLS file could not be read or holds no usable certificate or key.
    #[error("cannot load API TLS file {}: {reason}", path.display())]
    Tls {
        /// The file at fault.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

/// Who called a module route, as the dispatcher hands it to the module's router in a request extension: the label of
/// the token the request was accepted with and its access level. Never the bearer token or its hash. Take it with
/// `axum::Extension<ApiCaller>` to attribute a write or to show a read token less than a write token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiCaller {
    /// The token's configured name (`[[api.token]] name`), not the token itself.
    pub token: String,
    /// The token's access level.
    pub access: Access,
}

type Modules = Arc<RwLock<BTreeMap<String, Router>>>;

/// The API server: core routes, live module routes and token auth.
#[derive(Clone)]
pub struct ApiServer {
    modules: Modules,
    core: Arc<dyn CoreApi>,
    auth: Arc<Authenticator>,
    metrics: ApiMetrics,
}

impl ApiServer {
    /// Creates a server with no modules mounted and the tokens from `settings`.
    pub fn new(settings: &ApiSettings, core: Arc<dyn CoreApi>) -> Self {
        Self {
            modules: Arc::new(RwLock::new(BTreeMap::new())),
            core,
            auth: Arc::new(Authenticator::new(settings.tokens.clone())),
            metrics: ApiMetrics::default(),
        }
    }

    /// Counts requests and their duration into `metrics` (by route template and status class).
    pub fn with_metrics(mut self, metrics: ApiMetrics) -> Self {
        self.metrics = metrics;
        self
    }

    /// Mount (or replace) a module's router under `/api/<instance>/`. The router
    /// defines its routes relative to its root. Returns `false` for the reserved
    /// instance name `core`.
    pub fn mount(&self, instance: impl Into<String>, router: Router) -> bool {
        let instance = instance.into();
        if instance == "core" {
            tracing::warn!(target: "rustworld::api", "refusing to mount module routes as reserved instance `core`");
            return false;
        }
        tracing::info!(target: "rustworld::api", %instance, "module routes mounted");
        let mut map = self.modules.write().unwrap_or_else(|e| e.into_inner());
        map.insert(instance, router);
        true
    }

    /// Remove a module's routes. Returns whether it was mounted.
    pub fn unmount(&self, instance: &str) -> bool {
        let mut map = self.modules.write().unwrap_or_else(|e| e.into_inner());
        let removed = map.remove(instance).is_some();
        if removed {
            tracing::info!(target: "rustworld::api", %instance, "module routes unmounted");
        }
        removed
    }

    /// Number of argon2 verifications run so far (lets tests observe the cache).
    pub fn argon2_verifications(&self) -> u64 {
        self.auth.argon2_verifications()
    }

    /// Highest number of argon2 verifications seen running at once.
    pub fn peak_argon2_concurrency(&self) -> usize {
        self.auth.peak_argon2_concurrency()
    }

    /// Atomically replace the API tokens. Cached verifications are dropped, so a
    /// removed token is refused from the next request on.
    pub fn set_tokens(&self, tokens: Vec<TokenSpec>) {
        self.auth.set_tokens(tokens);
    }

    /// The full app: core routes, module dispatch and auth.
    pub fn router(&self) -> Router {
        let modules = Router::new()
            .fallback(dispatch)
            .with_state(Arc::clone(&self.modules));
        let observed = Observed {
            metrics: self.metrics.clone(),
            modules: Arc::clone(&self.modules),
        };
        core_router(Arc::clone(&self.core))
            .fallback_service(modules)
            .layer(from_fn_with_state(Arc::clone(&self.auth), require_token))
            .layer(from_fn_with_state(observed, observe))
    }

    /// Bind `bind` and serve the app, over TLS when `tls` is given, until `shutdown` completes: [`bind`],
    /// [`ApiTls::load`] and [`ApiServer::serve_listener`] in one.
    pub async fn serve(
        &self,
        bind: &str,
        tls: Option<TlsPaths>,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<JoinHandle<io::Result<()>>, ServeError> {
        let tls = tls.as_ref().map(ApiTls::load).transpose()?;
        let listener = self::bind(bind)?;
        self.serve_listener(listener, tls, shutdown)
    }

    /// Serves the app on `listener`, bound beforehand (by [`bind`], or handed over by the process before this one),
    /// over TLS when `tls` is given, until `shutdown` completes. Must be called within a tokio runtime.
    ///
    /// Once `shutdown` completes the server stops accepting connections and lets requests in flight finish (over TLS
    /// for at most [`TLS_SHUTDOWN_GRACE`]); the returned task then ends.
    pub fn serve_listener(
        &self,
        listener: std::net::TcpListener,
        tls: Option<ApiTls>,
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
        match tls {
            None => {
                let listener = tokio::net::TcpListener::from_std(listener).map_err(listen_err)?;
                tracing::info!(target: "rustworld::api", addr = %addr, "API listening (http)");
                Ok(tokio::spawn(async move {
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown)
                        .await
                }))
            }
            Some(ApiTls(config)) => {
                let listener = tokio::net::TcpListener::from_std(listener).map_err(listen_err)?;
                let acceptor = tokio_rustls::TlsAcceptor::from(config);
                tracing::info!(target: "rustworld::api", addr = %addr, "API listening (https)");
                Ok(serve::spawn(
                    listener,
                    app,
                    move |stream| acceptor.accept(stream),
                    TLS_LIMITS,
                    shutdown,
                ))
            }
        }
    }
}

/// Binds the API's listen address `bind` (a socket address such as `127.0.0.1:8095`, or `host:port`).
pub fn bind(bind: &str) -> Result<std::net::TcpListener, ServeError> {
    std::net::TcpListener::bind(bind).map_err(|source| ServeError::Bind {
        addr: bind.to_string(),
        source,
    })
}

/// The API's TLS server config, loaded from its files ([`ApiTls::load`]) before serving.
#[derive(Clone)]
pub struct ApiTls(Arc<rustls::ServerConfig>);

impl ApiTls {
    /// Loads the certificate chain and key of `paths` (TLS 1.3 only, HTTP/2 and HTTP/1.1 by ALPN). The error names
    /// the file at fault.
    pub fn load(paths: &TlsPaths) -> Result<ApiTls, ServeError> {
        rustls_config(paths).map(|c| ApiTls(Arc::new(c)))
    }
}

impl std::fmt::Debug for ApiTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiTls")
    }
}

/// Build the rustls server config with an explicit aws-lc-rs provider, so no
/// process-wide default provider needs to be installed (ring is compiled in too,
/// which would make `ServerConfig::builder()` panic). Only TLS 1.3 is offered:
/// other crates enable the rustls `tls12` feature, so the safe defaults would
/// include TLS 1.2.
fn rustls_config(paths: &TlsPaths) -> Result<rustls::ServerConfig, ServeError> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let tls_err = |path: &PathBuf, reason: String| ServeError::Tls {
        path: path.clone(),
        reason,
    };
    let certs = CertificateDer::pem_file_iter(&paths.cert)
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .map_err(|e| tls_err(&paths.cert, e.to_string()))?;
    if certs.is_empty() {
        return Err(tls_err(&paths.cert, "no certificates found".to_string()));
    }
    let key =
        PrivateKeyDer::from_pem_file(&paths.key).map_err(|e| tls_err(&paths.key, e.to_string()))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| tls_err(&paths.cert, e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| {
            tls_err(
                &paths.key,
                format!("does not match {}: {e}", paths.cert.display()),
            )
        })?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

/// What the request metrics need: where to count, and which module routes are mounted.
#[derive(Clone)]
struct Observed {
    metrics: ApiMetrics,
    modules: Modules,
}

/// The route template a request is counted under: the matched core route (`/api/core/modules/{instance}/load`),
/// `/api/<instance>/*` for a mounted module, or `unmatched`. Never the raw path, which the client chooses.
fn route_of(req: &Request, modules: &Modules) -> String {
    if let Some(matched) = req.extensions().get::<MatchedPath>() {
        return matched.as_str().to_owned();
    }
    let path = req.uri().path();
    match instance_of(path) {
        Some(instance)
            if modules
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(instance) =>
        {
            format!("/api/{instance}/*")
        }
        _ => "unmatched".to_owned(),
    }
}

/// axum middleware (outermost): counts every request by route template and status class, and its duration.
async fn observe(State(o): State<Observed>, req: Request, next: Next) -> Response {
    let route = route_of(&req, &o.modules);
    let started = tokio::time::Instant::now();
    let resp = next.run(req).await;
    o.metrics.request(
        &route,
        resp.status().as_u16(),
        started.elapsed().as_secs_f64(),
    );
    resp
}

/// Dispatch `/api/<instance>/<rest>` to the module's router as `/<rest>?<query>`.
async fn dispatch(State(modules): State<Modules>, mut req: Request) -> Response {
    let path = req.uri().path().to_owned();
    let Some(instance) = instance_of(&path) else {
        return ApiError::not_found("not found").into_response();
    };
    // Clone the router out; never hold the lock across `.await`.
    let router = {
        let map = modules.read().unwrap_or_else(|e| e.into_inner());
        map.get(instance).cloned()
    };
    let Some(router) = router else {
        // Unknown `/api/core/...` routes land here too; core is not a module.
        let msg = if instance == "core" {
            "not found"
        } else {
            "no such module"
        };
        return ApiError::not_found(msg).into_response();
    };
    let rest = &path[("/api/".len() + instance.len())..];
    let mut pq = if rest.is_empty() {
        "/".to_string()
    } else {
        rest.to_string()
    };
    if let Some(q) = req.uri().query() {
        pq.push('?');
        pq.push_str(q);
    }
    let uri = PathAndQuery::try_from(pq)
        .ok()
        .and_then(|pq| Uri::builder().path_and_query(pq).build().ok());
    let Some(uri) = uri else {
        return ApiError::bad_request("invalid uri").into_response();
    };
    *req.uri_mut() = uri;
    // The bearer token was checked by the auth layer; modules never see it, nor what the auth layer attached, only
    // who called (the token's name and access level).
    req.headers_mut().remove(header::AUTHORIZATION);
    if let Some(reach) = req.extensions_mut().remove::<AuthorizedModules>() {
        req.extensions_mut().insert(ApiCaller {
            token: reach.token,
            access: reach.access,
        });
    }
    req.extensions_mut().remove::<Arc<TokenSpec>>();
    match router.oneshot(req).await {
        Ok(resp) => resp,
        Err(never) => match never {},
    }
}
