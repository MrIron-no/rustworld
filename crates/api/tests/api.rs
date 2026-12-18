//! In-process tests of the API engine via `tower::ServiceExt::oneshot`.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, RawQuery};
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use http_body_util::BodyExt;
use rustworld_api::auth::AuthorizedModules;
use rustworld_api::{
    Access, ApiCaller, ApiError, ApiServer, ApiSettings, BoxFuture, CoreApi, ModuleOp, TokenSpec,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const WRITE_ALL: &str = "write-all-token";
const READ_CORE: &str = "read-core-token";
const STAR: &str = "star-token";
const STAR_READ: &str = "star-read-token";
const AUDIT_READ: &str = "audit-read-token";

fn hash(token: &str) -> String {
    // Low-cost params keep the tests fast.
    let params = Params::new(8, 1, 1, None).unwrap();
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password_with_salt(token.as_bytes(), b"testsalt1234")
        .unwrap()
        .to_string()
}

#[derive(Default)]
struct FakeCore {
    ready: AtomicBool,
    log_calls: Mutex<Vec<(String, String)>>,
    ops: Mutex<Vec<(String, ModuleOp)>>,
    shutdowns: Mutex<Vec<String>>,
    /// Calls to any core handler other than readiness.
    core_calls: AtomicUsize,
    /// The core is stopped: `status`, `modules` and `log_levels` fail with 503.
    stopped: AtomicBool,
    /// Answers audit reads (otherwise the trait's default, 503).
    audit_configured: AtomicBool,
    /// `(instance, limit)` of every audit read.
    audit_calls: Mutex<Vec<(String, usize)>>,
}

impl FakeCore {
    fn running(&self) -> Result<(), ApiError> {
        if self.stopped.load(Ordering::SeqCst) {
            Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "core not running",
            ))
        } else {
            Ok(())
        }
    }
}

impl CoreApi for FakeCore {
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        self.core_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            self.running()?;
            Ok(json!({"state": "linked"}))
        })
    }
    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async {
            self.running()?;
            Ok(json!([{"instance": "debug"}]))
        })
    }
    fn module_op(&self, instance: String, op: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            self.ops.lock().unwrap().push((instance.clone(), op));
            Ok(json!({"instance": instance}))
        })
    }
    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        self.core_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(json!({"rehashed": true})) })
    }
    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async {
            self.running()?;
            Ok(json!({"rustworld::api": "info"}))
        })
    }
    fn set_log_level(
        &self,
        target: String,
        level: String,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            self.log_calls
                .lock()
                .unwrap()
                .push((target.clone(), level.clone()));
            Ok(json!({"target": target, "level": level}))
        })
    }
    fn shutdown(&self, reason: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            self.shutdowns.lock().unwrap().push(reason);
            Ok(json!({"shutting_down": true}))
        })
    }
    fn ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    fn audit(&self, instance: String, limit: usize) -> BoxFuture<'_, Result<Value, ApiError>> {
        if !self.audit_configured.load(Ordering::SeqCst) {
            return Box::pin(async {
                Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "audit log not configured",
                ))
            });
        }
        Box::pin(async move {
            self.audit_calls
                .lock()
                .unwrap()
                .push((instance.clone(), limit));
            Ok(json!([{"id": 1, "command": "KICK", "instance": instance}]))
        })
    }
}

/// A core that keeps the trait's default `audit` (no audit log).
struct NoAuditCore;

impl CoreApi for NoAuditCore {
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!([])) })
    }
    fn module_op(&self, _: String, _: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn set_log_level(&self, _: String, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn shutdown(&self, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn ready(&self) -> bool {
        true
    }
}

fn setup() -> (ApiServer, Arc<FakeCore>) {
    let core = Arc::new(FakeCore::default());
    let settings = ApiSettings {
        bind: "127.0.0.1:0".to_string(),
        tls_cert: String::new(),
        tls_key: String::new(),
        tokens: vec![
            TokenSpec {
                name: "ops".to_string(),
                hash: hash(WRITE_ALL),
                modules: vec!["*".to_string(), "core".to_string()],
                access: Access::Write,
            },
            TokenSpec {
                name: "reader".to_string(),
                hash: hash(READ_CORE),
                modules: vec!["core".to_string()],
                access: Access::Read,
            },
            TokenSpec {
                name: "star".to_string(),
                hash: hash(STAR),
                modules: vec!["*".to_string()],
                access: Access::Write,
            },
            TokenSpec {
                name: "star-reader".to_string(),
                hash: hash(STAR_READ),
                modules: vec!["*".to_string()],
                access: Access::Read,
            },
            TokenSpec {
                name: "audit-reader".to_string(),
                hash: hash(AUDIT_READ),
                modules: vec!["core".to_string(), "ops".to_string()],
                access: Access::Read,
            },
        ],
    };
    let server = ApiServer::new(&settings, core.clone());
    (server, core)
}

fn req(method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    }
}

async fn send(app: &Router, r: Request<Body>) -> (StatusCode, String) {
    let resp = app.clone().oneshot(r).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn as_json(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

fn debug_router() -> Router {
    Router::new()
        .route(
            "/user/{nick}",
            get(|Path(nick): Path<String>| async move { axum::Json(json!({"nick": nick})) }),
        )
        .route(
            "/q",
            get(|RawQuery(q): RawQuery| async move { axum::Json(json!({"query": q})) }),
        )
}

#[tokio::test]
async fn no_token_is_401() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/core/status", None, None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(as_json(&body), json!({"error": "unauthorized"}));
}

#[tokio::test]
async fn wrong_token_is_401() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/core/status", Some("nope"), None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(as_json(&body), json!({"error": "unauthorized"}));
}

#[tokio::test]
async fn valid_token_reads_status() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"state": "linked"}));
}

#[tokio::test]
async fn read_token_on_post_is_403() {
    let (server, core) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::POST, "/api/core/rehash", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body), json!({"error": "forbidden"}));
    assert!(core.shutdowns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn star_token_cannot_reach_core_but_reaches_modules() {
    let (server, _) = setup();
    server.mount("debug", debug_router());
    let app = server.router();
    let (st, body) = send(&app, req(Method::GET, "/api/core/status", Some(STAR), None)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&body), json!({"error": "forbidden"}));

    let (st, body) = send(
        &app,
        req(Method::GET, "/api/debug/user/alice", Some(STAR), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"nick": "alice"}));
}

#[tokio::test]
async fn module_scoped_token_cannot_reach_other_module() {
    let (server, _) = setup();
    server.mount("debug", debug_router());
    let (st, _) = send(
        &server.router(),
        req(Method::GET, "/api/debug/user/alice", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mount_request_unmount_then_404() {
    let (server, _) = setup();
    // The app is built once; mounting afterwards must still take effect.
    let app = server.router();
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/debug/user/bob", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(as_json(&body), json!({"error": "no such module"}));

    server.mount("debug", debug_router());
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/debug/user/bob", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"nick": "bob"}));

    assert!(server.unmount("debug"));
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/debug/user/bob", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(as_json(&body), json!({"error": "no such module"}));
}

#[tokio::test]
async fn query_string_passes_through() {
    let (server, _) = setup();
    server.mount("debug", debug_router());
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/debug/q?a=1&b=two", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"query": "a=1&b=two"}));
}

/// A module route that reports the caller it was handed and whether the auth layer's own extensions reached it.
fn whoami_router() -> Router {
    Router::new().route(
        "/whoami",
        get(
            |caller: Option<axum::Extension<ApiCaller>>,
             spec: Option<axum::Extension<Arc<TokenSpec>>>,
             reach: Option<axum::Extension<AuthorizedModules>>| async move {
                axum::Json(json!({
                    "token": caller.as_ref().map(|c| c.token.clone()),
                    "write": caller.as_ref().map(|c| c.access == Access::Write),
                    "spec": spec.is_some(),
                    "reach": reach.is_some(),
                }))
            },
        ),
    )
}

#[tokio::test]
async fn module_routes_get_the_caller_but_not_the_token_spec() {
    let (server, _) = setup();
    server.mount("debug", whoami_router());
    let app = server.router();
    for (token, name, write) in [(WRITE_ALL, "ops", true), (STAR_READ, "star-reader", false)] {
        let (st, body) = send(
            &app,
            req(Method::GET, "/api/debug/whoami", Some(token), None),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            as_json(&body),
            json!({"token": name, "write": write, "spec": false, "reach": false})
        );
        assert!(!body.contains("argon2"), "{body}");
    }
}

#[test]
fn the_caller_carries_no_secret() {
    let caller = ApiCaller {
        token: "ops".to_string(),
        access: Access::Read,
    };
    // Only the label and the access level: a debug print of it shows nothing else.
    assert_eq!(
        format!("{caller:?}"),
        r#"ApiCaller { token: "ops", access: Read }"#
    );
}

#[tokio::test]
async fn module_router_never_sees_the_authorization_header() {
    let (server, _) = setup();
    server.mount(
        "debug",
        Router::new().route(
            "/auth",
            get(|headers: axum::http::HeaderMap| async move {
                axum::Json(json!({
                    "authorization": headers
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_string())
                }))
            }),
        ),
    );
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/debug/auth", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"authorization": null}));
}

#[tokio::test]
async fn healthz_needs_no_token() {
    let (server, _) = setup();
    let (st, body) = send(&server.router(), req(Method::GET, "/healthz", None, None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn readyz_follows_core_ready() {
    let (server, core) = setup();
    let app = server.router();
    let (st, body) = send(&app, req(Method::GET, "/readyz", None, None)).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, "not ready");
    core.ready.store(true, Ordering::SeqCst);
    let (st, body) = send(&app, req(Method::GET, "/readyz", None, None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, "ready");
}

#[tokio::test]
async fn log_level_put_calls_through() {
    let (server, core) = setup();
    let (st, body) = send(
        &server.router(),
        req(
            Method::PUT,
            "/api/core/log/levels/module::debug",
            Some(WRITE_ALL),
            Some(json!({"level": "debug"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        as_json(&body),
        json!({"target": "module::debug", "level": "debug"})
    );
    assert_eq!(
        *core.log_calls.lock().unwrap(),
        vec![("module::debug".to_string(), "debug".to_string())]
    );
}

#[tokio::test]
async fn log_level_put_rejects_an_invalid_level() {
    let (server, core) = setup();
    let (st, body) = send(
        &server.router(),
        req(
            Method::PUT,
            "/api/core/log/levels/module::debug",
            Some(WRITE_ALL),
            Some(json!({"level": "loud\nforged line"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(as_json(&body)["error"].as_str().unwrap().contains("level"));
    assert!(core.log_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn log_levels_get() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/core/log/levels", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"rustworld::api": "info"}));
}

#[tokio::test]
async fn reads_are_503_while_the_core_is_not_running() {
    let (server, core) = setup();
    core.stopped.store(true, Ordering::SeqCst);
    let app = server.router();
    for path in [
        "/api/core/status",
        "/api/core/modules",
        "/api/core/log/levels",
    ] {
        let (st, body) = send(&app, req(Method::GET, path, Some(READ_CORE), None)).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(
            as_json(&body),
            json!({"error": "core not running"}),
            "{path}"
        );
    }
}

#[tokio::test]
async fn module_ops_call_through() {
    let (server, core) = setup();
    let app = server.router();
    for (path, op) in [
        ("load", ModuleOp::Load),
        ("unload", ModuleOp::Unload),
        ("reload", ModuleOp::Reload),
        ("reload-config", ModuleOp::ReloadConfig),
    ] {
        let (st, body) = send(
            &app,
            req(
                Method::POST,
                &format!("/api/core/modules/debug/{path}"),
                Some(WRITE_ALL),
                None,
            ),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{path}");
        assert_eq!(as_json(&body), json!({"instance": "debug"}));
        assert_eq!(
            core.ops.lock().unwrap().last().unwrap(),
            &("debug".to_string(), op)
        );
    }
}

#[tokio::test]
async fn modules_rehash_and_shutdown() {
    let (server, core) = setup();
    let app = server.router();
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/core/modules", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!([{"instance": "debug"}]));

    let (st, body) = send(
        &app,
        req(Method::POST, "/api/core/rehash", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"rehashed": true}));

    let (st, _) = send(
        &app,
        req(
            Method::POST,
            "/api/core/shutdown",
            Some(WRITE_ALL),
            Some(json!({"reason": "maintenance"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        *core.shutdowns.lock().unwrap(),
        vec!["maintenance".to_string()]
    );
}

#[tokio::test]
async fn upgrade_is_501() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::POST, "/api/core/upgrade", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(as_json(&body), json!({"error": "upgrade not available"}));
    let (st, body) = send(
        &server.router(),
        req(
            Method::GET,
            "/api/core/upgrade/status",
            Some(READ_CORE),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(as_json(&body), json!({"error": "upgrade not available"}));
}

/// A core whose hot upgrade is available: `upgrade` starts one, a second is refused while it runs.
#[derive(Default)]
struct UpgradeCore {
    running: AtomicBool,
}

impl CoreApi for UpgradeCore {
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!([])) })
    }
    fn module_op(&self, _: String, _: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn set_log_level(&self, _: String, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn shutdown(&self, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(json!({})) })
    }
    fn ready(&self) -> bool {
        true
    }
    fn upgrade(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async {
            if self.running.swap(true, Ordering::SeqCst) {
                return Err(ApiError::conflict("upgrade u1 is already running"));
            }
            Ok(json!({"id": "u1"}))
        })
    }
    fn upgrade_status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async {
            let state = if self.running.load(Ordering::SeqCst) {
                "running"
            } else {
                "idle"
            };
            Ok(json!({"state": state}))
        })
    }
}

#[tokio::test]
async fn upgrade_answers_202_and_its_status_is_a_core_read() {
    let core = Arc::new(UpgradeCore::default());
    let settings = ApiSettings {
        bind: "127.0.0.1:0".to_string(),
        tls_cert: String::new(),
        tls_key: String::new(),
        tokens: vec![
            TokenSpec {
                name: "ops".to_string(),
                hash: hash(WRITE_ALL),
                modules: vec!["*".to_string(), "core".to_string()],
                access: Access::Write,
            },
            TokenSpec {
                name: "reader".to_string(),
                hash: hash(READ_CORE),
                modules: vec!["core".to_string()],
                access: Access::Read,
            },
            TokenSpec {
                name: "star".to_string(),
                hash: hash(STAR),
                modules: vec!["*".to_string()],
                access: Access::Write,
            },
        ],
    };
    let app = ApiServer::new(&settings, core).router();
    let status = |token| req(Method::GET, "/api/core/upgrade/status", Some(token), None);
    let (st, body) = send(&app, status(READ_CORE)).await;
    assert_eq!(
        (st, as_json(&body)),
        (StatusCode::OK, json!({"state": "idle"}))
    );
    // Starting one needs write access to core.
    let start = |token| req(Method::POST, "/api/core/upgrade", Some(token), None);
    assert_eq!(send(&app, start(READ_CORE)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, start(STAR)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, status(STAR)).await.0, StatusCode::FORBIDDEN);
    let (st, body) = send(&app, start(WRITE_ALL)).await;
    assert_eq!(
        (st, as_json(&body)),
        (StatusCode::ACCEPTED, json!({"id": "u1"}))
    );
    let (st, body) = send(&app, start(WRITE_ALL)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        as_json(&body),
        json!({"error": "upgrade u1 is already running"})
    );
    let (st, body) = send(&app, status(READ_CORE)).await;
    assert_eq!(
        (st, as_json(&body)),
        (StatusCode::OK, json!({"state": "running"}))
    );
}

#[tokio::test]
async fn core_errors_render_as_json() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(
            Method::PUT,
            "/api/core/log/levels/x",
            Some(WRITE_ALL),
            Some(json!({"nope": 1})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(as_json(&body)["error"].is_string());
}

#[tokio::test]
async fn verification_is_cached() {
    let (server, _) = setup();
    let app = server.router();
    assert_eq!(server.argon2_verifications(), 0);
    let (st, _) = send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let after_first = server.argon2_verifications();
    assert!(after_first > 0);
    let (st, _) = send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(server.argon2_verifications(), after_first);
}

#[tokio::test]
async fn failed_verification_is_not_cached() {
    let (server, _) = setup();
    let app = server.router();
    send(
        &app,
        req(Method::GET, "/api/core/status", Some("bad"), None),
    )
    .await;
    let after_first = server.argon2_verifications();
    send(
        &app,
        req(Method::GET, "/api/core/status", Some("bad"), None),
    )
    .await;
    assert!(server.argon2_verifications() > after_first);
}

#[tokio::test]
async fn module_routes_need_a_token() {
    let (server, _) = setup();
    server.mount("debug", debug_router());
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/debug/user/x", None, None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(as_json(&body), json!({"error": "unauthorized"}));
}

#[tokio::test]
async fn core_cannot_be_mounted() {
    let (server, _) = setup();
    assert!(!server.mount("core", debug_router()));
}

#[tokio::test(start_paused = true)]
async fn cache_expires_after_ttl() {
    let (server, _) = setup();
    let app = server.router();
    send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    let n = server.argon2_verifications();
    tokio::time::advance(rustworld_api::CACHE_TTL + std::time::Duration::from_secs(1)).await;
    let (st, _) = send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(server.argon2_verifications() > n);
}

#[tokio::test]
async fn serves_plain_http() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (server, _) = setup();
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let handle = server
        .serve(&addr.to_string(), None, std::future::pending())
        .await
        .unwrap();
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(out.ends_with("ok"), "{out}");
    handle.abort();
}

/// The API serves a listener bound beforehand (the daemon's own, or one handed over by a hot upgrade).
#[tokio::test]
async fn serves_a_listener_bound_beforehand() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (server, _) = setup();
    let listener = rustworld_api::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = server
        .serve_listener(listener, None, std::future::pending())
        .unwrap();
    // The TLS files are loaded on their own, before serving; a missing one is named.
    let missing = rustworld_api::TlsPaths {
        cert: "/nonexistent/c.pem".into(),
        key: "/nonexistent/k.pem".into(),
    };
    let err = rustworld_api::ApiTls::load(&missing).err().unwrap();
    assert!(err.to_string().contains("/nonexistent/c.pem"), "{err}");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    handle.abort();
    // A bind error names the address.
    let err = rustworld_api::bind("256.0.0.1:1").unwrap_err();
    assert!(err.to_string().contains("256.0.0.1:1"), "{err}");
}

#[tokio::test]
async fn non_canonical_paths_fail_closed_for_star_token() {
    let (server, core) = setup();
    server.mount("debug", debug_router());
    let app = server.router();
    for path in [
        "//api/core/status",
        "/api//core/status",
        "/api/core",
        "/api/CORE/status",
        "/api/%63ore/status",
    ] {
        let (st, body) = send(&app, req(Method::GET, path, Some(STAR_READ), None)).await;
        assert!(!st.is_success(), "{path}: {st} {body}");
        assert_eq!(core.core_calls.load(Ordering::SeqCst), 0, "{path}");
    }
}

#[tokio::test]
async fn paths_outside_api_need_core_scope() {
    let (server, core) = setup();
    let app = server.router();
    for path in ["//api/core/status", "/api//core/status", "/other"] {
        let (st, body) = send(&app, req(Method::GET, path, Some(STAR_READ), None)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(as_json(&body), json!({"error": "forbidden"}));
    }
    assert_eq!(core.core_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn head_on_write_route_does_not_execute() {
    let (server, core) = setup();
    let (st, _) = send(
        &server.router(),
        req(Method::HEAD, "/api/core/rehash", Some(READ_CORE), None),
    )
    .await;
    assert!(!st.is_success(), "{st}");
    assert_eq!(core.core_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unknown_core_route_is_plain_not_found() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(Method::GET, "/api/core/nonexistent", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(as_json(&body), json!({"error": "not found"}));
}

#[tokio::test]
async fn token_with_inner_whitespace_is_401() {
    let (server, _) = setup();
    let r = Request::builder()
        .uri("/api/core/status")
        .header("authorization", format!("Bearer {READ_CORE} extra"))
        .body(Body::empty())
        .unwrap();
    let (st, body) = send(&server.router(), r).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(as_json(&body), json!({"error": "unauthorized"}));
}

#[tokio::test]
async fn rotation_revokes_cached_token_at_once() {
    let (server, _) = setup();
    let app = server.router();
    let (st, _) = send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Cached now: a second request runs no argon2.
    let n = server.argon2_verifications();
    send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(server.argon2_verifications(), n);

    server.set_tokens(vec![TokenSpec {
        name: "new".to_string(),
        hash: hash("new-token"),
        modules: vec!["core".to_string()],
        access: Access::Read,
    }]);
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/core/status", Some(READ_CORE), None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(as_json(&body), json!({"error": "unauthorized"}));
    let (st, _) = send(
        &app,
        req(Method::GET, "/api/core/status", Some("new-token"), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn argon2_concurrency_is_bounded() {
    let (server, _) = setup();
    let app = server.router();
    let mut tasks = Vec::new();
    for i in 0..32 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            // Distinct wrong tokens: none is cached, each runs argon2.
            let token = format!("wrong-{i}");
            send(
                &app,
                req(Method::GET, "/api/core/status", Some(&token), None),
            )
            .await
        }));
    }
    for t in tasks {
        let (st, body) = t.await.unwrap();
        match st {
            StatusCode::UNAUTHORIZED => {}
            StatusCode::SERVICE_UNAVAILABLE => assert_eq!(as_json(&body), json!({"error": "busy"})),
            other => panic!("unexpected {other}: {body}"),
        }
    }
    assert!(server.peak_argon2_concurrency() <= rustworld_api::MAX_CONCURRENT_VERIFICATIONS);
    assert!(server.peak_argon2_concurrency() >= 1);
}

#[tokio::test]
async fn tls_error_names_the_missing_file() {
    let (server, _) = setup();
    let dir = std::env::temp_dir().join(format!("rw-api-tls-missing-{}", std::process::id()));
    let tls = rustworld_api::TlsPaths {
        cert: dir.join("missing-cert.pem"),
        key: dir.join("missing-key.pem"),
    };
    let err = server
        .serve("127.0.0.1:0", Some(tls), std::future::pending())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("missing-cert.pem"), "{err}");
}

fn write_self_signed(tag: &str) -> rustworld_api::TlsPaths {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let dir = std::env::temp_dir().join(format!("rw-api-tls-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = rustworld_api::TlsPaths {
        cert: dir.join("cert.pem"),
        key: dir.join("key.pem"),
    };
    std::fs::write(&paths.cert, cert.cert.pem()).unwrap();
    std::fs::write(&paths.key, cert.signing_key.serialize_pem()).unwrap();
    paths
}

#[tokio::test]
async fn tls_error_names_the_bad_key_file() {
    let (server, _) = setup();
    let mut tls = write_self_signed("badkey");
    tls.key = tls.cert.with_file_name("absent-key.pem");
    let err = server
        .serve("127.0.0.1:0", Some(tls), std::future::pending())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("absent-key.pem"), "{err}");
}

#[tokio::test]
async fn serves_healthz_over_tls() {
    let (server, _) = setup();
    let tls = write_self_signed("smoke");
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let handle = server
        .serve(&addr.to_string(), Some(tls), std::future::pending())
        .await
        .unwrap();
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let url = format!("https://{addr}/healthz");
    let mut last = None;
    for _ in 0..50 {
        match client.get(&url).send().await {
            Ok(resp) => {
                assert_eq!(resp.status(), reqwest::StatusCode::OK);
                assert_eq!(resp.text().await.unwrap(), "ok");
                handle.abort();
                return;
            }
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("TLS request failed: {last:?}");
}

#[tokio::test]
async fn tls_1_2_handshake_is_refused() {
    let (server, _) = setup();
    let tls = write_self_signed("tls12");
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let handle = server
        .serve(&addr.to_string(), Some(tls), std::future::pending())
        .await
        .unwrap();
    let url = format!("https://{addr}/healthz");
    // Wait until a TLS 1.3 client gets through, so a later failure is the handshake, not a cold listener.
    let tls13 = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let mut up = false;
    for _ in 0..50 {
        if tls13.get(&url).send().await.is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(up, "TLS 1.3 client never connected");
    let tls12 = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .max_tls_version(reqwest::tls::Version::TLS_1_2)
        .build()
        .unwrap();
    let err = tls12.get(&url).send().await.err();
    handle.abort();
    let err = err.expect("a TLS 1.2-only client must not get a response");
    assert!(err.is_connect(), "{err:?}");
}

/// Serves with a slow module route, starts a request, triggers shutdown while it is in flight, and checks that the
/// request still completes and the server task then ends.
async fn in_flight_request_completes_during_shutdown(tls: Option<rustworld_api::TlsPaths>) {
    use std::time::Duration;
    use tokio::sync::{Notify, oneshot};

    let (server, _) = setup();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (e, r) = (Arc::clone(&entered), Arc::clone(&release));
    server.mount(
        "slow",
        Router::new().route(
            "/",
            get(move || {
                let (e, r) = (Arc::clone(&e), Arc::clone(&r));
                async move {
                    e.notify_one();
                    r.notified().await;
                    "done"
                }
            }),
        ),
    );
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let handle = server
        .serve(&addr.to_string(), tls, async move {
            let _ = stop_rx.await;
        })
        .await
        .unwrap();
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let url = format!("{scheme}://{addr}/api/slow/");
    let request = tokio::spawn(async move {
        let resp = client.get(&url).bearer_auth(WRITE_ALL).send().await?;
        let status = resp.status();
        resp.text().await.map(|t| (status, t))
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("request reached the handler");

    stop_tx.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !handle.is_finished(),
        "server ended with a request in flight"
    );
    release.notify_one();

    let (status, text) = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .expect("request finished")
        .unwrap()
        .unwrap();
    assert_eq!((status, text.as_str()), (reqwest::StatusCode::OK, "done"));
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("server ended after shutdown")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn in_flight_request_completes_during_http_shutdown() {
    in_flight_request_completes_during_shutdown(None).await;
}

#[tokio::test]
async fn in_flight_request_completes_during_tls_shutdown() {
    in_flight_request_completes_during_shutdown(Some(write_self_signed("graceful"))).await;
}

#[tokio::test]
async fn audit_reads_with_a_read_token_for_the_instance() {
    let (server, core) = setup();
    core.audit_configured.store(true, Ordering::SeqCst);
    let app = server.router();
    let (st, body) = send(
        &app,
        req(
            Method::GET,
            "/api/core/audit?instance=ops",
            Some(AUDIT_READ),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        as_json(&body),
        json!([{"id": 1, "command": "KICK", "instance": "ops"}])
    );
    // A `*` token with core covers every instance; the limit is capped at 100.
    let (st, _) = send(
        &app,
        req(
            Method::GET,
            "/api/core/audit?instance=other&limit=5000",
            Some(WRITE_ALL),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send(
        &app,
        req(
            Method::GET,
            "/api/core/audit?limit=7&instance=ops",
            Some(AUDIT_READ),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        *core.audit_calls.lock().unwrap(),
        [
            ("ops".to_string(), 20),
            ("other".to_string(), 100),
            ("ops".to_string(), 7)
        ]
    );
}

#[tokio::test]
async fn audit_is_403_for_a_token_without_the_instance() {
    let (server, core) = setup();
    core.audit_configured.store(true, Ordering::SeqCst);
    let app = server.router();
    for (token, uri) in [
        (READ_CORE, "/api/core/audit?instance=ops"),
        (AUDIT_READ, "/api/core/audit?instance=other"),
        // `*` never covers core, so a `*`-only token cannot reach /api/core at all.
        (STAR_READ, "/api/core/audit?instance=ops"),
    ] {
        let (st, body) = send(&app, req(Method::GET, uri, Some(token), None)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{token} {uri}");
        assert_eq!(as_json(&body), json!({"error": "forbidden"}));
    }
    assert!(core.audit_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn audit_rejects_a_missing_instance_or_bad_limit() {
    let (server, core) = setup();
    core.audit_configured.store(true, Ordering::SeqCst);
    let app = server.router();
    for uri in [
        "/api/core/audit",
        "/api/core/audit?instance=",
        "/api/core/audit?instance=ops&limit=x",
        "/api/core/audit?instance=ops&limit=-1",
    ] {
        let (st, body) = send(&app, req(Method::GET, uri, Some(WRITE_ALL), None)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(as_json(&body)["error"].is_string());
    }
    assert!(core.audit_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn audit_is_503_when_not_configured() {
    let (server, _) = setup();
    let (st, body) = send(
        &server.router(),
        req(
            Method::GET,
            "/api/core/audit?instance=ops",
            Some(AUDIT_READ),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(as_json(&body), json!({"error": "audit log not configured"}));

    // The trait's default answer.
    let settings = ApiSettings {
        bind: "127.0.0.1:0".to_string(),
        tls_cert: String::new(),
        tls_key: String::new(),
        tokens: vec![TokenSpec {
            name: "r".to_string(),
            hash: hash(AUDIT_READ),
            modules: vec!["core".to_string(), "ops".to_string()],
            access: Access::Read,
        }],
    };
    let server = ApiServer::new(&settings, Arc::new(NoAuditCore));
    let (st, body) = send(
        &server.router(),
        req(
            Method::GET,
            "/api/core/audit?instance=ops",
            Some(AUDIT_READ),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(as_json(&body), json!({"error": "audit log not configured"}));
}

#[tokio::test]
async fn audit_is_read_only() {
    let (server, core) = setup();
    core.audit_configured.store(true, Ordering::SeqCst);
    let (st, _) = send(
        &server.router(),
        req(
            Method::POST,
            "/api/core/audit?instance=ops",
            Some(WRITE_ALL),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
}

/// The auth layer's view of the token (and the token spec with its hash) stays with the core: a module route that
/// asks for either extension does not get it.
#[tokio::test]
async fn module_router_never_sees_the_token_extensions() {
    use axum::Extension;
    use rustworld_api::auth::AuthorizedModules;
    let (server, _) = setup();
    server.mount(
        "debug",
        Router::new()
            .route(
                "/ext",
                get(
                    |spec: Option<Extension<Arc<TokenSpec>>>,
                     authz: Option<Extension<AuthorizedModules>>| async move {
                        axum::Json(json!({"spec": spec.is_some(), "authz": authz.is_some()}))
                    },
                ),
            )
            .route(
                "/spec",
                get(|Extension(spec): Extension<Arc<TokenSpec>>| async move { spec.hash.clone() }),
            )
            .route(
                "/authz",
                get(|Extension(_): Extension<AuthorizedModules>| async move { "seen" }),
            ),
    );
    let app = server.router();
    let (st, body) = send(
        &app,
        req(Method::GET, "/api/debug/ext", Some(WRITE_ALL), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&body), json!({"spec": false, "authz": false}));
    for uri in ["/api/debug/spec", "/api/debug/authz"] {
        let (st, body) = send(&app, req(Method::GET, uri, Some(WRITE_ALL), None)).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {body}");
        assert!(body.contains("Missing request extension"), "{uri}: {body}");
        assert!(!body.contains("argon2"), "{uri}: {body}");
    }
}
