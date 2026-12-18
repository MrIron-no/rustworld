//! The metrics listener (`GET /metrics` only, optional bearer token) and the API's request metrics.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use http_body_util::BodyExt;
use rustworld_api::metrics::{CONTENT_TYPE, MetricsLimits, Render};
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

/// A render that counts its calls and takes `delay`, or never finishes without one.
fn counting(delay: Option<Duration>) -> (Render, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let render: Render = Arc::new(move || {
        let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            match delay {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending::<()>().await,
            }
            format!("calls {n}\n# EOF\n")
        })
    });
    (render, calls)
}

#[tokio::test]
async fn concurrent_scrapes_share_one_render() {
    let (render, calls) = counting(Some(Duration::from_millis(50)));
    let app = MetricsServer::new(None, render)
        .with_limits(MetricsLimits {
            cache_ttl: Duration::from_millis(300),
            ..MetricsLimits::default()
        })
        .router();
    let mut scrapes = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let app = app.clone();
        scrapes.spawn(async move { send(&app, Method::GET, "/metrics", None).await });
    }
    while let Some(r) = scrapes.join_next().await {
        let (status, _, body) = r.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "calls 1\n# EOF\n");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Once the cached body is older than its lifetime the next scrape renders again.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (_, _, body) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(body, "calls 2\n# EOF\n");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_cached_body_still_needs_the_token() {
    let (render, calls) = counting(Some(Duration::ZERO));
    let app = MetricsServer::new(Some(hash("scrape")), render).router();
    let (status, _, _) = send(&app, Method::GET, "/metrics", Some("scrape")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!body.contains("calls"), "{body}");
    let (status, _, _) = send(&app, Method::GET, "/metrics", Some("wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn requests_past_the_concurrency_limit_are_refused() {
    let (render, calls) = counting(None);
    let app = MetricsServer::new(None, render)
        .with_limits(MetricsLimits {
            max_concurrent: 2,
            ..MetricsLimits::default()
        })
        .router();
    let mut held = Vec::new();
    for _ in 0..2 {
        let app = app.clone();
        held.push(tokio::spawn(async move {
            send(&app, Method::GET, "/metrics", None).await
        }));
    }
    while calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // Let the second request reach the cache too.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (status, _, body) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("busy"), "{body}");
    for h in held {
        h.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_past_its_timeout_is_answered_503() {
    let (render, _) = counting(None);
    let app = MetricsServer::new(None, render)
        .with_limits(MetricsLimits {
            request_timeout: Duration::from_secs(3),
            ..MetricsLimits::default()
        })
        .router();
    let (status, _, body) = send(&app, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("timeout"), "{body}");
}

#[tokio::test]
async fn a_connection_that_never_finishes_its_headers_is_closed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = MetricsServer::new(None, render())
        .with_limits(MetricsLimits {
            header_read_timeout: Duration::from_millis(200),
            ..MetricsLimits::default()
        })
        .serve_listener(listener, async move {
            let _ = stopped.await;
        })
        .unwrap();
    let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
    conn.write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), conn.read_to_end(&mut rest))
        .await
        .expect("the server closes the connection")
        .ok();
    assert!(!String::from_utf8_lossy(&rest).contains("200 OK"));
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
