//! The metrics listener (`GET /metrics` only, optional bearer token) and the API's request metrics.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use http_body_util::BodyExt;
use rustworld_api::metrics::{CONTENT_TYPE, Render};
use rustworld_api::{
    Access, ApiError, ApiServer, ApiSettings, BoxFuture, CoreApi, MetricsServer, ModuleOp,
    TokenSpec,
};
use rustworld_metrics::{Metrics, ScrapeView};
use serde_json::{Value, json};
use tower::ServiceExt;

fn hash(token: &str) -> String {
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(token.as_bytes(), b"testsalt1234")
        .unwrap()
        .to_string()
}

fn render() -> Render {
    Arc::new(|| Box::pin(async { "# TYPE x gauge\nx 1\n# EOF\n".to_owned() }))
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, String, String) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let ctype = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, ctype, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn without_a_token_anyone_scrapes() {
    let app = MetricsServer::new(None, render()).router();
    let (status, ctype, body) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ctype, CONTENT_TYPE);
    assert!(body.ends_with("# EOF\n"), "{body}");
}

#[tokio::test]
async fn with_a_token_a_scrape_needs_it() {
    let server = MetricsServer::new(Some(hash("scrape")), render());
    let app = server.router();
    let (status, _, _) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(&app, Method::GET, "/metrics", Some("wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = send(&app, Method::GET, "/metrics", Some("scrape")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("x 1"), "{body}");
    // A new hash takes effect at once; none opens it.
    server.set_token_hash(Some(hash("other")));
    let (status, _, _) = send(&app, Method::GET, "/metrics", Some("scrape")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    server.set_token_hash(None);
    let (status, _, _) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn only_get_metrics_is_served() {
    let app = MetricsServer::new(None, render()).router();
    for path in [
        "/",
        "/healthz",
        "/readyz",
        "/api/core/status",
        "/metrics/",
        "/metricsx",
    ] {
        let (status, _, _) = send(&app, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _, _) = send(&app, Method::POST, "/metrics", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn the_listener_serves_over_tcp() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = MetricsServer::new(None, render())
        .serve_listener(listener, async move {
            let _ = stopped.await;
        })
        .unwrap();
    let resp = reqwest::get(format!("http://{addr}/metrics"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("x 1"));
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

struct Core;

impl CoreApi for Core {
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

#[tokio::test]
async fn api_requests_are_counted_by_route_template() {
    let metrics = Metrics::default();
    let settings = ApiSettings {
        bind: "127.0.0.1:0".to_string(),
        tls_cert: String::new(),
        tls_key: String::new(),
        tokens: vec![TokenSpec {
            name: "ops".into(),
            hash: hash("ops"),
            modules: vec!["*".into(), "core".into()],
            access: Access::Write,
        }],
    };
    let api = ApiServer::new(&settings, Arc::new(Core)).with_metrics(metrics.api().clone());
    api.mount(
        "dbg",
        Router::new().route("/thing/{id}", get(|| async { "ok" })),
    );
    let app = api.router();
    send(&app, Method::GET, "/healthz", None).await;
    send(&app, Method::GET, "/api/core/status", Some("ops")).await;
    send(&app, Method::GET, "/api/core/status", None).await;
    send(
        &app,
        Method::POST,
        "/api/core/modules/secret-name/reload",
        Some("ops"),
    )
    .await;
    send(&app, Method::GET, "/api/dbg/thing/42", Some("ops")).await;
    send(&app, Method::GET, "/no/such/path/for-anyone", Some("ops")).await;
    let text = metrics.render(ScrapeView::default());
    for want in [
        r#"rustworld_api_requests_total{route="/healthz",status="2xx"} 1"#,
        r#"rustworld_api_requests_total{route="/api/core/status",status="2xx"} 1"#,
        r#"rustworld_api_requests_total{route="/api/core/status",status="4xx"} 1"#,
        r#"rustworld_api_requests_total{route="/api/core/modules/{instance}/reload",status="2xx"} 1"#,
        r#"rustworld_api_requests_total{route="/api/dbg/*",status="2xx"} 1"#,
        r#"rustworld_api_requests_total{route="unmatched",status="4xx"} 1"#,
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    // Raw paths never become labels.
    assert!(!text.contains("secret-name"), "{text}");
    assert!(!text.contains("for-anyone"), "{text}");
    assert!(!text.contains("/42"), "{text}");
}
