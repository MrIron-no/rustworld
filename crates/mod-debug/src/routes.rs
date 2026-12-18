//! mod.debug HTTP API routes: read-only JSON views of the latest live state, mounted by the core under
//! `/api/<instance>/`.
//!
//! Every route answers `{"lines":[...]}` with exactly the lines the IRC command replies, from the same formatter
//! ([`userinfo_lines`], [`chaninfo_lines`], [`servers_lines`], [`netconfig_lines`]). An unknown nick or channel is a
//! 404 with `{"error":"no such nick"}` or `{"error":"no such channel"}`; any other not-found (no network config yet)
//! answers its IRC line, as the command would. Only GET is routed, so any other method is a 405.

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rustworld_core::Ctx;
use rustworld_util::time::now_unix_ms;
use serde::Deserialize;
use serde_json::json;

use crate::chaninfo::chaninfo_lines;
use crate::format::NotFound;
use crate::netconfig::netconfig_lines;
use crate::servers::servers_lines;
use crate::userinfo::userinfo_lines;

/// The routes, relative to `/api/<instance>/`, reading state through `ctx`.
pub fn router(ctx: Ctx) -> Router {
    Router::new()
        .route("/user/{nick}", get(user))
        .route("/channel/{name}", get(channel))
        .route("/servers", get(servers))
        .route("/netconfig", get(netconfig))
        .with_state(ctx)
}

/// `?section=` of `GET /netconfig`.
#[derive(Debug, Deserialize)]
struct NetconfigQuery {
    section: Option<String>,
}

async fn user(State(ctx): State<Ctx>, Path(nick): Path<String>) -> Response {
    lines(userinfo_lines(&ctx.snapshot(), &nick, now_unix_ms()))
}

/// `name` arrives percent-decoded: `/channel/%23rust` is `#rust`.
async fn channel(State(ctx): State<Ctx>, Path(name): Path<String>) -> Response {
    lines(chaninfo_lines(&ctx.snapshot(), &name, now_unix_ms()))
}

async fn servers(State(ctx): State<Ctx>) -> Response {
    lines(servers_lines(&ctx.snapshot()))
}

async fn netconfig(State(ctx): State<Ctx>, Query(q): Query<NetconfigQuery>) -> Response {
    lines(Ok(netconfig_lines(&ctx.snapshot(), q.section.as_deref())))
}

/// `{"lines":[...]}`, or the 404 of an unknown nick or channel. Other not-found errors answer their IRC line.
fn lines(result: Result<Vec<String>, NotFound>) -> Response {
    match result {
        Ok(lines) => Json(json!({ "lines": lines })).into_response(),
        Err(NotFound::Nick(_)) => not_found("no such nick"),
        Err(NotFound::Channel(_)) => not_found("no such channel"),
        Err(e) => Json(json!({ "lines": [e.to_string()] })).into_response(),
    }
}

fn not_found(error: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": error }))).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{Arc, RwLock};

    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use rustworld_core::CtxParts;
    use rustworld_mesh::testkit::StateBuilder;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;

    fn state() -> rustworld_mesh::State {
        StateBuilder::new()
            .user(5, "Alice", "alice", "a.host", "192.0.2.1")
            .member("#rust", 5, true, false)
            .netconfig(
                serde_json::from_value(json!({
                    "version": 3,
                    "name": "net",
                    "admin_key": "ff".repeat(32),
                    "members": [{
                        "id": 1,
                        "name": "hub.example.net",
                        "role": "hub",
                        "votes": 1,
                        "cert_sha256": "00".repeat(32),
                    }],
                    "links": [],
                    "services": [{ "member": "x.services.org", "scopes": ["pseudo"] }],
                }))
                .unwrap(),
            )
            .build()
    }

    fn ctx(state: rustworld_mesh::State) -> Ctx {
        let (mut parts, _rx) = CtxParts::for_test("debug");
        parts.snapshot = Arc::new(RwLock::new(Arc::new(state)));
        Ctx::new(parts)
    }

    async fn call(method: Method, uri: &str, state: rustworld_mesh::State) -> (StatusCode, Value) {
        let res = router(ctx(state))
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn get_lines(uri: &str) -> Vec<String> {
        let (status, body) = call(Method::GET, uri, state()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_value(body["lines"].clone()).unwrap()
    }

    /// The age lines depend on the clock; compare everything else.
    fn without_ages(lines: Vec<String>) -> Vec<String> {
        lines.into_iter().filter(|l| !l.contains(" ago)")).collect()
    }

    #[tokio::test]
    async fn user_matches_the_irc_lines() {
        let lines = get_lines("/user/alice").await;
        let irc = userinfo_lines(&state(), "alice", now_unix_ms()).unwrap();
        assert_eq!(lines.len(), irc.len());
        assert_eq!(without_ages(lines.clone()), without_ages(irc));
        assert_eq!(lines[0], "USERINFO Alice!alice@a.host [192.0.2.1]");
        assert_eq!(lines.last().unwrap(), "End of USERINFO");
    }

    #[tokio::test]
    async fn unknown_nick_and_channel_are_404() {
        let (status, body) = call(Method::GET, "/user/bob", state()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({ "error": "no such nick" }));
        let (status, body) = call(Method::GET, "/channel/%23none", state()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({ "error": "no such channel" }));
    }

    #[tokio::test]
    async fn channel_name_is_url_decoded() {
        let lines = get_lines("/channel/%23rust").await;
        let irc = chaninfo_lines(&state(), "#rust", now_unix_ms()).unwrap();
        assert_eq!(without_ages(lines.clone()), without_ages(irc));
        assert_eq!(lines[0], "CHANINFO #rust Modes: +");
    }

    #[tokio::test]
    async fn servers_and_netconfig() {
        assert_eq!(
            get_lines("/servers").await,
            servers_lines(&state()).unwrap()
        );
        assert_eq!(
            get_lines("/netconfig?section=scopes").await,
            vec![
                "x.services.org scopes pseudo nicks - max_pseudo_users 4 umodes - gline_max_ms 0 oper_classes -",
                "End of NETCONFIG",
            ]
        );
        assert_eq!(
            get_lines("/netconfig").await,
            netconfig_lines(&state(), None)
        );
    }

    #[tokio::test]
    async fn no_network_config_answers_the_irc_line() {
        let (status, body) = call(Method::GET, "/servers", StateBuilder::new().build()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "lines": ["No network config"] }));
    }

    #[tokio::test]
    async fn only_get_is_routed() {
        for (method, uri) in [
            (Method::POST, "/user/alice"),
            (Method::PUT, "/channel/%23rust"),
            (Method::DELETE, "/servers"),
            (Method::POST, "/netconfig"),
        ] {
            let (status, _) = call(method.clone(), uri, state()).await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {uri}");
        }
    }
}
