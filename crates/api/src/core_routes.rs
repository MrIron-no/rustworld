//! Core API routes under /api/core, plus /healthz and /readyz.
//!
//! The routes depend only on the [`CoreApi`] trait, implemented by the core's
//! handle in the binary, which keeps this crate independent of `rustworld-core`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::AuthorizedModules;

/// `/api/core/audit`: records returned when the request gives no `limit`.
pub const AUDIT_DEFAULT_LIMIT: usize = 20;
/// `/api/core/audit`: the most records one request returns; a larger `limit` is cut to it.
pub const AUDIT_MAX_LIMIT: usize = 100;

/// A boxed, sendable future (dyn-compatible async trait methods).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An API error: a status code and a message, rendered as `{"error": "<message>"}`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{status}: {message}")]
pub struct ApiError {
    /// The HTTP status of the response.
    pub status: StatusCode,
    /// The text of the response's `error` field.
    pub message: String,
}

impl ApiError {
    /// An error with any `status`.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    /// 400 Bad Request.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    /// 404 Not Found.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
    /// 409 Conflict.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
    /// 500 Internal Server Error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
    /// 501 Not Implemented.
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

/// A module lifecycle operation requested through the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleOp {
    /// Load a configured instance (`POST /api/core/modules/<instance>/load`).
    Load,
    /// Unload it gracefully (`.../unload`).
    Unload,
    /// Unload it, then load it again with its config file re-read (`.../reload`).
    Reload,
    /// Re-read its config file and apply it to the running module (`.../reload-config`).
    ReloadConfig,
}

/// What the core exposes to the API. Implemented by the core's handle in the binary.
///
/// `status`, `modules` and `log_levels` fail (typically 503 `core not running`) while the core is starting or stopped.
pub trait CoreApi: Send + Sync + 'static {
    /// The core status as JSON (`GET /api/core/status`).
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Every module instance and its status as JSON (`GET /api/core/modules`).
    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Runs `op` on module `instance`.
    fn module_op(&self, instance: String, op: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Re-reads and applies the config files (`POST /api/core/rehash`).
    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// The effective log levels as JSON (`GET /api/core/log/levels`).
    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Sets a runtime log level for `target` (`PUT /api/core/log/levels/<target>`); `level` is already checked to be
    /// a valid level name.
    fn set_log_level(
        &self,
        target: String,
        level: String,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Shuts the daemon down with `reason` (`POST /api/core/shutdown`).
    fn shutdown(&self, reason: String) -> BoxFuture<'_, Result<Value, ApiError>>;
    /// Linked and ready to serve (drives `/readyz`).
    fn ready(&self) -> bool;
    /// Starts a whole-process hot upgrade (`POST /api/core/upgrade`, answered with 202 and this value, typically
    /// the upgrade's id). The default answers 501; the binary overrides it when hot upgrade is available.
    fn upgrade(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Err(ApiError::not_implemented("upgrade not available")) })
    }
    /// Where the latest hot upgrade stands (`GET /api/core/upgrade/status`). The default answers 501.
    fn upgrade_status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Err(ApiError::not_implemented("upgrade not available")) })
    }
    /// The newest audit records of `instance`, newest first, at most `limit` (already capped at
    /// [`AUDIT_MAX_LIMIT`]), as a JSON array. The default answers 503 `audit log not configured`.
    fn audit(&self, instance: String, limit: usize) -> BoxFuture<'_, Result<Value, ApiError>> {
        let _ = (instance, limit);
        Box::pin(async {
            Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "audit log not configured",
            ))
        })
    }
}

type Core = State<Arc<dyn CoreApi>>;
type JsonResult = Result<Json<Value>, ApiError>;

#[derive(Deserialize)]
struct LevelBody {
    level: String,
}

#[derive(Deserialize)]
struct ShutdownBody {
    reason: String,
}

fn body<T>(b: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    b.map(|Json(v)| v)
        .map_err(|e| ApiError::bad_request(e.body_text()))
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(core): Core) -> (StatusCode, &'static str) {
    if core.ready() {
        (StatusCode::OK, "ready")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready")
    }
}

async fn status(State(core): Core) -> JsonResult {
    core.status().await.map(Json)
}

async fn modules(State(core): Core) -> JsonResult {
    core.modules().await.map(Json)
}

async fn module_op(core: &Arc<dyn CoreApi>, instance: String, op: ModuleOp) -> JsonResult {
    tracing::info!(target: "rustworld::api", ?instance, ?op, "module operation requested");
    core.module_op(instance, op).await.map(Json)
}

async fn load(State(core): Core, Path(instance): Path<String>) -> JsonResult {
    module_op(&core, instance, ModuleOp::Load).await
}

async fn unload(State(core): Core, Path(instance): Path<String>) -> JsonResult {
    module_op(&core, instance, ModuleOp::Unload).await
}

async fn reload(State(core): Core, Path(instance): Path<String>) -> JsonResult {
    module_op(&core, instance, ModuleOp::Reload).await
}

async fn reload_config(State(core): Core, Path(instance): Path<String>) -> JsonResult {
    module_op(&core, instance, ModuleOp::ReloadConfig).await
}

async fn rehash(State(core): Core) -> JsonResult {
    tracing::info!(target: "rustworld::api", "rehash requested");
    core.rehash().await.map(Json)
}

async fn log_levels(State(core): Core) -> JsonResult {
    core.log_levels().await.map(Json)
}

async fn set_log_level(
    State(core): Core,
    Path(target): Path<String>,
    b: Result<Json<LevelBody>, JsonRejection>,
) -> JsonResult {
    let LevelBody { level } = body(b)?;
    if level
        .parse::<tracing::level_filters::LevelFilter>()
        .is_err()
    {
        return Err(ApiError::bad_request(
            "invalid level (trace, debug, info, warn, error or off)",
        ));
    }
    tracing::info!(target: "rustworld::api", log_target = ?target, ?level, "log level change requested");
    core.set_log_level(target, level).await.map(Json)
}

#[derive(Deserialize)]
struct AuditQuery {
    instance: Option<String>,
    limit: Option<String>,
}

/// `GET /api/core/audit?instance=<i>&limit=<n>`. Reaching it already needs a token with `core`; the token must also
/// cover `instance` (by name or `*`), as it would to reach that module's own routes.
async fn audit(
    State(core): Core,
    token: Option<Extension<AuthorizedModules>>,
    q: Result<Query<AuditQuery>, QueryRejection>,
) -> JsonResult {
    let Query(AuditQuery { instance, limit }) =
        q.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let instance = instance
        .filter(|i| !i.is_empty())
        .ok_or_else(|| ApiError::bad_request("missing instance"))?;
    let limit = match limit {
        None => AUDIT_DEFAULT_LIMIT,
        Some(l) => l
            .parse::<usize>()
            .map_err(|_| ApiError::bad_request("invalid limit"))?
            .min(AUDIT_MAX_LIMIT),
    };
    // Fail closed: without the auth layer's token there is nothing to authorise against.
    let Some(Extension(token)) = token else {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    };
    if !token.allows_instance(&instance) {
        tracing::warn!(target: "rustworld::api", token = %token.token, ?instance, "forbidden audit read");
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }
    core.audit(instance, limit).await.map(Json)
}

async fn upgrade(State(core): Core) -> Result<(StatusCode, Json<Value>), ApiError> {
    tracing::info!(target: "rustworld::api", "upgrade requested");
    core.upgrade()
        .await
        .map(|v| (StatusCode::ACCEPTED, Json(v)))
}

async fn upgrade_status(State(core): Core) -> JsonResult {
    core.upgrade_status().await.map(Json)
}

async fn shutdown(State(core): Core, b: Result<Json<ShutdownBody>, JsonRejection>) -> JsonResult {
    let ShutdownBody { reason } = body(b)?;
    tracing::info!(target: "rustworld::api", ?reason, "shutdown requested");
    core.shutdown(reason).await.map(Json)
}

/// `/healthz`, `/readyz` and every `/api/core/...` route.
pub fn core_router(core: Arc<dyn CoreApi>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/core/status", get(status))
        .route("/api/core/modules", get(modules))
        .route("/api/core/modules/{instance}/load", post(load))
        .route("/api/core/modules/{instance}/unload", post(unload))
        .route("/api/core/modules/{instance}/reload", post(reload))
        .route(
            "/api/core/modules/{instance}/reload-config",
            post(reload_config),
        )
        .route("/api/core/rehash", post(rehash))
        .route("/api/core/log/levels", get(log_levels))
        .route("/api/core/log/levels/{target}", put(set_log_level))
        .route("/api/core/audit", get(audit))
        .route("/api/core/upgrade", post(upgrade))
        .route("/api/core/upgrade/status", get(upgrade_status))
        .route("/api/core/shutdown", post(shutdown))
        .with_state(core)
}
