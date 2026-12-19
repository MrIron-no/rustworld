//! Tests of the HTTP API, driven through the router against a module on a test database.

use std::collections::BTreeSet;
use std::sync::Arc;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::body::Body;
use axum::http::{Method, Request};
use http_body_util::BodyExt;
use rustworld_api::{
    Access, ApiError, ApiServer, ApiSettings, BoxFuture, CoreApi, ModuleOp, TokenSpec,
};
use rustworld_core::{HostRequest, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, Source, State as NetState};
use rustworld_util::time::now_unix_ms;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::*;
use crate::commands::tests::Fixture;
use crate::gline::{BAD_HOST, TOO_WIDE};
use crate::store::{NewGline, OperPatch};

/// `hub.example.net` (1) and `leaf.example.net` (2).
const NETWORK: &str = r#"
version = 1
name = "testnet"
admin_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
links = []

[[members]]
id = 1
name = "hub.example.net"
role = "hub"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"

[[members]]
id = 2
name = "leaf.example.net"
role = "leaf"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"
"#;

/// `alice` (session 1, account `alice`, IRC operator) on 10.0.0.1, `carol` (3) on 10.0.0.3, a network G-line on
/// `*@192.0.2.9`, and the members of [`NETWORK`].
fn net() -> NetState {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
        .user(3, "carol", "c", "c.example", "10.0.0.3")
        .gline("*@192.0.2.9", "live one")
        .netconfig(toml::from_str(NETWORK).unwrap())
        .build()
}

/// The caller of the requests of these tests: token `ops`, write access.
fn writer() -> ApiCaller {
    ApiCaller {
        token: "ops".to_owned(),
        access: Access::Write,
    }
}

fn reader() -> ApiCaller {
    ApiCaller {
        token: "watch".to_owned(),
        access: Access::Read,
    }
}

/// A module with a fresh database behind a router whose calls [`Api::call`] delivers to it.
struct Api {
    f: Fixture,
    router: Router,
    calls: mpsc::Receiver<HostRequest>,
    /// The instance the calls are delivered as coming from (the host fills in the caller's own instance).
    from: Option<String>,
}

impl Api {
    async fn new(test: &str) -> Option<Api> {
        Some(Api::with(Fixture::new(test).await?.with_net(net())))
    }

    fn with(f: Fixture) -> Api {
        let (ctx, calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
        Api {
            f,
            router: router(ctx),
            calls,
            from: None,
        }
    }

    /// Sends `method uri` with `body` through the router, delivering each call it makes to the module as the
    /// host would; returns the status and the JSON body.
    async fn call(
        &mut self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.call_as(writer(), method, uri, body).await
    }

    /// [`Api::call`] by `caller`.
    async fn call_as(
        &mut self,
        caller: ApiCaller,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let req = request_as(caller, method, uri, body);
        let res = self.router.clone().oneshot(req);
        tokio::pin!(res);
        let res = loop {
            tokio::select! {
                res = &mut res => break res.unwrap(),
                Some(req) = self.calls.recv() => {
                    if let HostRequest::Call { from, topic, envelope, .. } = req {
                        let from = self.from.clone().unwrap_or(from);
                        self.f.deliver(NetEvent::Custom { from, topic, payload: envelope }).await;
                    }
                }
            }
        };
        decode(res).await
    }

    /// The actions the module submitted since the last call.
    async fn actions(&self) -> Vec<Action> {
        self.f.host().take().await.0
    }

    /// The audit records (actor, command, args, outcome) since the last call.
    fn audits(&self) -> Vec<(String, String, String, String)> {
        self.f
            .take_logs()
            .0
            .into_iter()
            .map(|a| {
                (
                    a["actor"].clone(),
                    a["command"].clone(),
                    a["args"].clone(),
                    a["outcome"].clone(),
                )
            })
            .collect()
    }
}

/// A request by [`writer`], as the API layer hands it to the module's router.
fn request(method: Method, uri: &str, body: Option<Value>) -> Request<Body> {
    request_as(writer(), method, uri, body)
}

fn request_as(caller: ApiCaller, method: Method, uri: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder().method(method).uri(uri).extension(caller);
    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn decode(res: Response) -> (StatusCode, Value) {
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn error(body: &Value) -> &str {
    body["error"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn opers_lists_accounts_levels_and_flags_with_email_only_for_write_tokens() {
    let Some(mut api) = Api::new("routes_opers").await else {
        return;
    };
    let patch = OperPatch {
        email: Some(Some("alice@example.org".to_owned())),
        ..OperPatch::default()
    };
    api.f
        .store_mut()
        .update_oper("alice", &patch, "test", 0)
        .await
        .unwrap();
    let (status, body) = api.call_as(reader(), Method::GET, "/opers", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let opers = body["opers"].as_array().unwrap();
    assert_eq!(opers.len(), 2);
    let alice = opers.iter().find(|o| o["account"] == "alice").unwrap();
    assert_eq!(alice["level"], 5);
    assert_eq!(alice["level_name"], "CODER");
    assert_eq!(
        alice["account_id"], 1,
        "the account ID the oper is identified by"
    );
    assert_eq!(alice["flags"]["use_notice"], true);
    assert_eq!(alice["suspended"], Value::Null);
    let bob = opers.iter().find(|o| o["account"] == "bob").unwrap();
    assert_eq!(bob["level_name"], "OPER");
    assert_eq!(bob["flags"]["use_notice"], false);
    assert!(!body.to_string().contains("alice@example.org"), "{body}");
    assert!(opers.iter().all(|o| o.get("email").is_none()));
    // A write token sees the addresses.
    let (status, body) = api.call(Method::GET, "/opers", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let opers = body["opers"].as_array().unwrap();
    let alice = opers.iter().find(|o| o["account"] == "alice").unwrap();
    assert_eq!(alice["email"], "alice@example.org");
    let bob = opers.iter().find(|o| o["account"] == "bob").unwrap();
    assert_eq!(bob["email"], Value::Null);
    // Reads are not audited.
    assert!(api.audits().is_empty());
}

#[tokio::test]
async fn glines_merge_the_stored_and_the_network_glines() {
    let Some(mut api) = Api::new("routes_glines").await else {
        return;
    };
    api.f
        .store()
        .upsert_gline(&NewGline {
            mask: "*@198.51.100.1".to_owned(),
            reason: "[0] stored".to_owned(),
            set_by: "alice!a@a.example".to_owned(),
            set_at: 1_000,
            expires_at: Some(2_000),
            tracking_id: "U1-1".to_owned(),
            updated_at: 1_000,
        })
        .await
        .unwrap();
    let (status, body) = api.call(Method::GET, "/glines", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let glines = body["glines"].as_array().unwrap();
    assert_eq!(glines.len(), 2, "{body}");
    let stored = glines
        .iter()
        .find(|g| g["mask"] == "*@198.51.100.1")
        .unwrap();
    assert_eq!(stored["stored"], true);
    assert_eq!(stored["reason"], "[0] stored");
    assert_eq!(stored["expires_at"], 2_000);
    assert_eq!(stored["tracking_id"], "U1-1");
    assert_eq!(stored["network"], Value::Null);
    let live = glines.iter().find(|g| g["mask"] == "*@192.0.2.9").unwrap();
    assert_eq!(live["stored"], false);
    assert_eq!(live["reason"], "live one");
    assert_eq!(live["tracking_id"], Value::Null);
    assert_eq!(live["network"]["active"], true);
    assert_eq!(live["network"]["set_by"], "testkit");
}

#[tokio::test]
async fn limits_lists_groups_and_netblocks() {
    let Some(mut api) = Api::new("routes_limits").await else {
        return;
    };
    let (status, body) = api.call(Method::GET, "/limits", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&str> = body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["default32", "default24", "default48", "default64"]);
    assert_eq!(body["groups"][0]["max_clones"], 5);
    assert_eq!(body["groups"][0]["max_ident"], 5);
    assert!(body["groups"][0].get("email").is_none());
    let blocks: Vec<(&str, &str)> = body["netblocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["cidr"].as_str().unwrap(), n["group"].as_str().unwrap()))
        .collect();
    assert!(blocks.contains(&("0.0.0.0/0", "default32")), "{blocks:?}");
    assert!(blocks.contains(&("0.0.0.0/0", "default24")), "{blocks:?}");
    assert!(blocks.contains(&("::/0", "default64")), "{blocks:?}");
}

#[tokio::test]
async fn servers_shows_tracked_servers_with_their_link_state() {
    let Some(mut api) = Api::new("routes_servers").await else {
        return;
    };
    api.f
        .store()
        .add_server("hub.example.net", true, 5)
        .await
        .unwrap();
    api.f
        .store()
        .add_server("gone.example.net", false, 6)
        .await
        .unwrap();
    let (status, body) = api.call(Method::GET, "/servers", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let servers = body["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0]["name"], "gone.example.net");
    assert_eq!(servers[0]["member"], false);
    assert_eq!(servers[0]["linked"], false);
    assert_eq!(servers[0]["report_missing"], false);
    assert_eq!(servers[1]["name"], "hub.example.net");
    assert_eq!(servers[1]["member"], true);
    assert_eq!(servers[1]["linked"], true);
    assert_eq!(servers[1]["role"], "hub");
    assert_eq!(servers[1]["added_at"], 5);
}

#[tokio::test]
async fn a_gline_post_is_checked_sent_from_the_server_stored_and_audited() {
    let Some(mut api) = Api::new("routes_gline_post").await else {
        return;
    };
    let body = json!({ "mask": "*@10.0.0.3", "duration": "1h", "reason": "spam | private note" });
    let (status, body) = api.call(Method::POST, "/glines", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["mask"], "*@10.0.0.3");
    let sent = format!("[1] spam - ID: {}", body["tracking_id"].as_str().unwrap());
    assert_eq!(body["reason"], sent.as_str());
    assert_eq!(body["affected"], 1);
    assert_eq!(body["confirmed"], true);
    let actions = api.actions().await;
    assert_eq!(actions.len(), 1, "{actions:?}");
    let Action::Gline {
        source,
        mask,
        reason,
        expire_ms,
        active,
        ..
    } = &actions[0]
    else {
        panic!("{actions:?}");
    };
    assert_eq!(*source, Source::Server);
    assert_eq!(mask, "*@10.0.0.3");
    assert_eq!(*reason, sent);
    assert_eq!(*active, Some(true));
    let hour_from_now = now_unix_ms() + 3_600_000;
    assert!(expire_ms.abs_diff(hour_from_now) < 5_000, "{expire_ms}");
    let row = api.f.store().gline("*@10.0.0.3").await.unwrap().unwrap();
    assert_eq!(row.set_by, "api:ops");
    assert_eq!(row.reason, sent);
    assert_eq!(body["tracking_id"], row.tracking_id.as_str());
    assert_eq!(
        api.audits(),
        [(
            "api:ops".to_owned(),
            "GLINE".to_owned(),
            "*@10.0.0.3 1h spam | private note".to_owned(),
            "ok".to_owned()
        )]
    );
}

#[tokio::test]
async fn a_gline_without_duration_takes_the_default_length() {
    let Some(mut api) = Api::new("routes_gline_default").await else {
        return;
    };
    let body = json!({ "mask": "@10.0.0.3", "reason": "spam" });
    let (status, body) = api.call(Method::POST, "/glines", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["mask"], "*@10.0.0.3");
    let Action::Gline { expire_ms, .. } = &api.actions().await[0] else {
        panic!();
    };
    // The config's `default_gline` is 1h.
    let hour_from_now = now_unix_ms() + 3_600_000;
    assert!(expire_ms.abs_diff(hour_from_now) < 5_000, "{expire_ms}");
}

#[tokio::test]
async fn unsafe_glines_are_refused_by_the_gline_checks() {
    let Some(mut api) = Api::new("routes_gline_refused").await else {
        return;
    };
    let cases = [
        (
            json!({ "mask": "*@*", "duration": "1h", "reason": "all" }),
            TOO_WIDE,
        ),
        (
            json!({ "mask": "*@10.0.0.3", "duration": "4d", "reason": "long" }),
            "Please use FORCEGLINE to gline for that amount of time",
        ),
        (
            json!({ "mask": "*@10.*", "duration": "1h", "reason": "wide" }),
            TOO_WIDE,
        ),
        (
            json!({ "mask": "*@10.0.0.3", "duration": "soon", "reason": "x" }),
            "invalid duration: soon",
        ),
        (
            json!({ "mask": "*@10.0.0.3", "reason": " | only a note" }),
            "a reason is required",
        ),
        (
            json!({ "mask": "#channel", "reason": "x" }),
            "Please use the CHANGLINE command to gline channels",
        ),
        (
            json!({ "mask": "$Rbot*", "reason": "x" }),
            "Please use SGLINE to set this gline",
        ),
        (
            json!({ "mask": "u@#host", "reason": "x" }),
            "Nice try, but i dont think glining that host is such a good idea",
        ),
        (json!({ "mask": "u!x@host", "reason": "x" }), BAD_HOST),
        (
            json!({ "mask": "*@10.0.0.3", "reason": "spam\r\nKILL carol" }),
            "the reason must not contain control characters",
        ),
        (
            json!({ "mask": "*@10.0.0.3", "reason": "tab\there" }),
            "the reason must not contain control characters",
        ),
        (
            json!({ "mask": "carol", "reason": "x" }),
            "the mask must be user@host",
        ),
    ];
    for (req, want) in cases {
        let (status, body) = api.call(Method::POST, "/glines", Some(req.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req} {body}");
        assert_eq!(error(&body), want, "{req}");
    }
    assert!(api.actions().await.is_empty());
    let audits = api.audits();
    assert_eq!(audits.len(), 12);
    assert_eq!(audits[0].3, TOO_WIDE);
    assert!(api.f.store().glines().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_gline_on_an_address_an_oper_used_is_refused() {
    let Some(mut api) = Api::new("routes_gline_oper_ip").await else {
        return;
    };
    let now = i64::try_from(now_unix_ms()).unwrap();
    api.f
        .module_mut()
        .oper_ips
        .record("10.0.0.1".parse().unwrap(), now);
    let req = json!({ "mask": "*@10.0.0.1", "duration": "1h", "reason": "x" });
    let (status, body) = api.call(Method::POST, "/glines", Some(req)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error(&body), crate::gline::OPER_IP);
    assert!(api.actions().await.is_empty());
}

#[tokio::test]
async fn malformed_bodies_are_400_without_reaching_the_module() {
    let (ctx, _calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    let app = router(ctx);
    for (uri, body) in [
        ("/glines", "{not json"),
        ("/glines", r#"{"mask":"*@h","reason":"x","force":true}"#),
        ("/glines", r#"{"reason":"x"}"#),
        ("/limits/groups", r#"{"name":"isp"}"#),
        ("/limits/netblocks", r#"{"cidr":"10.0.0.0/8"}"#),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .extension(writer())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let (status, json) = decode(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {body}");
        assert!(!error(&json).is_empty(), "{json}");
    }
}

#[tokio::test]
async fn a_gline_the_network_refuses_is_502_and_not_stored() {
    let Some(f) = Fixture::new("routes_gline_net_refused").await else {
        return;
    };
    let f = f
        .with_net(net())
        .with_policy(|_| Outcome::Refused("no gline scope".to_owned()));
    let mut api = Api::with(f);
    let req = json!({ "mask": "*@10.0.0.3", "duration": "1h", "reason": "x" });
    let (status, body) = api.call(Method::POST, "/glines", Some(req)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(
        error(&body),
        "the network refused the G-line on *@10.0.0.3: no gline scope"
    );
    assert!(api.f.store().gline("*@10.0.0.3").await.unwrap().is_none());
}

#[tokio::test]
async fn a_gline_delete_removes_it_from_the_network_and_the_table() {
    let Some(mut api) = Api::new("routes_gline_delete").await else {
        return;
    };
    let remove = |mask: &str| Action::GlineRemove {
        source: Source::Server,
        mask: mask.to_owned(),
    };
    // On the network.
    let (status, body) = api.call(Method::DELETE, "/glines/*@192.0.2.9", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], "*@192.0.2.9");
    assert_eq!(api.actions().await, [remove("*@192.0.2.9")]);
    // Only stored, an address block percent-encoded: the removal is sent all the same (as REMGLINE does), and
    // the row goes once the network confirms.
    api.f
        .store()
        .upsert_gline(&NewGline {
            mask: "*@10.1.2.0/24".to_owned(),
            reason: "[0] x".to_owned(),
            set_by: "api".to_owned(),
            set_at: 0,
            expires_at: Some(4_000_000_000_000),
            tracking_id: "U0-0".to_owned(),
            updated_at: 0,
        })
        .await
        .unwrap();
    let (status, body) = api
        .call(Method::DELETE, "/glines/*@10.1.2.0%2F24", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(api.actions().await, [remove("*@10.1.2.0/24")]);
    assert!(
        api.f
            .store()
            .gline("*@10.1.2.0/24")
            .await
            .unwrap()
            .is_none()
    );
    // Refused by REMGLINE's checks, with its answers.
    let (status, body) = api.call(Method::DELETE, "/glines/*@*", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error(&body), "Please use REMSGLINE to remove a this gline");
    let (status, body) = api.call(Method::DELETE, "/glines/%23chan", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        error(&body),
        "Please use REMGCHAN to remove a BADCHAN gline"
    );
    assert!(api.actions().await.is_empty());
    let audits = api.audits();
    assert_eq!(audits.len(), 4);
    assert_eq!(
        audits[0],
        (
            "api:ops".to_owned(),
            "REMGLINE".to_owned(),
            "*@192.0.2.9".to_owned(),
            "ok".to_owned()
        )
    );
    assert_eq!(audits[2].3, "Please use REMSGLINE to remove a this gline");
}

#[tokio::test]
async fn an_unanswered_gline_is_stored_and_answered_202() {
    let Some(f) = Fixture::new("routes_gline_timeout").await else {
        return;
    };
    let f = f.with_net(net()).with_policy(|_| Outcome::TimedOut);
    let mut api = Api::with(f);
    let req = json!({ "mask": "*@10.0.0.3", "duration": "1h", "reason": "x" });
    let (status, body) = api.call(Method::POST, "/glines", Some(req)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["confirmed"], false);
    let row = api.f.store().gline("*@10.0.0.3").await.unwrap().unwrap();
    assert_eq!(row.set_by, "api:ops");
    assert_eq!(body["tracking_id"], row.tracking_id.as_str());
}

#[tokio::test]
async fn an_unanswered_gline_delete_is_504_and_keeps_the_row() {
    let Some(f) = Fixture::new("routes_gline_delete_timeout").await else {
        return;
    };
    let f = f.with_net(net()).with_policy(|_| Outcome::TimedOut);
    let mut api = Api::with(f);
    api.f
        .store()
        .upsert_gline(&NewGline {
            mask: "*@192.0.2.9".to_owned(),
            reason: "[0] x".to_owned(),
            set_by: "api:ops".to_owned(),
            set_at: 0,
            expires_at: Some(4_000_000_000_000),
            tracking_id: "U0-0".to_owned(),
            updated_at: 0,
        })
        .await
        .unwrap();
    let (status, body) = api.call(Method::DELETE, "/glines/*@192.0.2.9", None).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{body}");
    assert_eq!(
        error(&body),
        "no answer from the network about removing the G-line on *@192.0.2.9; it may or may not be removed"
    );
    assert!(api.f.store().gline("*@192.0.2.9").await.unwrap().is_some());
}

#[tokio::test]
async fn a_call_from_another_instance_is_ignored() {
    let Some(mut api) = Api::new("routes_forged_from").await else {
        return;
    };
    api.from = Some("intruder".to_owned());
    let req = json!({ "mask": "*@10.0.0.3", "duration": "1h", "reason": "x" });
    let (status, body) = api.call(Method::POST, "/glines", Some(req)).await;
    // The module drops the call unanswered, so the route sees no module answering.
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(api.actions().await.is_empty());
    assert!(api.audits().is_empty());
    assert!(api.f.store().gline("*@10.0.0.3").await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_module_that_does_not_answer_in_time_is_504() {
    let (ctx, mut calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    let app = router(ctx);
    // Hold on to the call without answering it.
    let held = tokio::spawn(async move {
        let call = calls.recv().await;
        tokio::time::sleep(CALL_TIMEOUT * 2).await;
        drop(call);
    });
    let started = tokio::time::Instant::now();
    let (status, body) = decode(
        app.oneshot(request(Method::GET, "/opers", None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{body}");
    assert_eq!(
        error(&body),
        "the module did not answer in time; the outcome is unknown"
    );
    assert!(started.elapsed() >= CALL_TIMEOUT);
    held.abort();
}

#[tokio::test]
async fn a_stopped_module_is_503() {
    let (ctx, calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    drop(calls);
    let app = router(ctx);
    let (status, body) = decode(
        app.oneshot(request(Method::GET, "/opers", None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(error(&body), "module not running");
}

#[tokio::test]
async fn a_request_without_a_caller_is_refused() {
    let (ctx, _calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    let app = router(ctx);
    let req = Request::builder()
        .method(Method::GET)
        .uri("/opers")
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn limit_groups_are_created_and_removed() {
    let Some(mut api) = Api::new("routes_limit_groups").await else {
        return;
    };
    let req = json!({ "name": "isp", "max_clones": 10, "max_ident": 4, "clone_cidr_v4": 24, "no_gline": true });
    let (status, body) = api
        .call(Method::POST, "/limits/groups", Some(req.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "isp");
    assert_eq!(body["clone_cidr_v4"], 24);
    assert_eq!(body["clone_cidr_v6"], 64);
    assert_eq!(body["no_gline"], true);
    assert_eq!(body["added_by"], "api:ops");
    // The module's cache sees it at once.
    let group = api.f.store().limit_group_by_name("isp").unwrap().clone();
    assert_eq!(group.max_clones, 10);
    // A taken name, values out of range, a bad name.
    let (status, _) = api.call(Method::POST, "/limits/groups", Some(req)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let bad = json!({ "name": "zero", "max_clones": 0, "max_ident": 1 });
    let (status, body) = api.call(Method::POST, "/limits/groups", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let bad = json!({ "name": "wide", "max_clones": 1, "max_ident": 1, "clone_cidr_v4": 33 });
    let (status, _) = api.call(Method::POST, "/limits/groups", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for name in ["two words".to_owned(), "x".repeat(33), "a\u{1}b".to_owned()] {
        let bad = json!({ "name": name, "max_clones": 1, "max_ident": 1 });
        let (status, body) = api.call(Method::POST, "/limits/groups", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
        assert_eq!(
            error(&body),
            "invalid group name: 1 to 32 characters, no spaces or control characters"
        );
    }
    // Removal.
    let (status, body) = api.call(Method::DELETE, "/limits/groups/isp", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(api.f.store().limit_group_by_name("isp").is_none());
    let (status, body) = api.call(Method::DELETE, "/limits/groups/isp", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error(&body), "no such group");
    let audits = api.audits();
    assert_eq!(audits.len(), 9);
    assert_eq!(audits[0].0, "api:ops");
    assert_eq!(audits[0].1, "LIMITS");
    assert_eq!(audits[0].2, "addgroup isp 10 4");
    assert_eq!(audits[7].2, "delgroup isp");
}

#[tokio::test]
async fn the_api_and_the_limits_commands_share_one_group_name_rule() {
    let Some(mut api) = Api::new("routes_group_name_rule").await else {
        return;
    };
    // The longest name the API accepts, not all ASCII, is reachable by CHLIMIT.
    let name = format!("{}\u{e9}", "x".repeat(31));
    let req = json!({ "name": name, "max_clones": 10, "max_ident": 4 });
    let (status, body) = api.call(Method::POST, "/limits/groups", Some(req)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        api.f.notices(1, &format!("LIMITS chlimit {name} 5")).await,
        [format!("New limit for {name} is now 5")]
    );
    // One character more is refused by both.
    let long = format!("{name}x");
    let req = json!({ "name": long, "max_clones": 10, "max_ident": 4 });
    let (status, _) = api.call(Method::POST, "/limits/groups", Some(req)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        api.f
            .notices(1, &format!("LIMITS addisp {long} 5 24"))
            .await,
        ["Isp name cannot exceeed 32 characters"]
    );
    assert!(api.f.store().limit_group_by_name(&long).is_none());
}

#[tokio::test]
async fn a_gline_delete_of_an_unknown_mask_is_404() {
    let Some(mut api) = Api::new("routes_gline_delete_unknown").await else {
        return;
    };
    let (status, body) = api
        .call(Method::DELETE, "/glines/*@198.51.100.1", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(error(&body), "no G-line on *@198.51.100.1");
    assert!(api.actions().await.is_empty());
}

#[tokio::test]
async fn netblocks_are_assigned_and_removed() {
    let Some(mut api) = Api::new("routes_netblocks").await else {
        return;
    };
    let req = json!({ "name": "isp", "max_clones": 10, "max_ident": 4 });
    api.call(Method::POST, "/limits/groups", Some(req)).await;
    let req = json!({ "cidr": "192.0.2.0/24", "group": "isp" });
    let (status, body) = api
        .call(Method::POST, "/limits/netblocks", Some(req.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body,
        json!({ "cidr": "192.0.2.0/24", "group": "isp", "added_by": "api:ops", "added_at": body["added_at"] })
    );
    assert!(
        api.f
            .store()
            .netblocks()
            .iter()
            .any(|n| n.cidr.to_string() == "192.0.2.0/24")
    );
    let (status, _) = api.call(Method::POST, "/limits/netblocks", Some(req)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let req = json!({ "cidr": "198.51.100.0/24", "group": "nope" });
    let (status, body) = api.call(Method::POST, "/limits/netblocks", Some(req)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error(&body), "no such group");
    let req = json!({ "cidr": "300.1.2.3/8", "group": "isp" });
    let (status, _) = api.call(Method::POST, "/limits/netblocks", Some(req)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = api
        .call(Method::DELETE, "/limits/netblocks/192.0.2.0%2F24", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], "192.0.2.0/24");
    assert!(
        !api.f
            .store()
            .netblocks()
            .iter()
            .any(|n| n.cidr.to_string() == "192.0.2.0/24")
    );
    let (status, _) = api
        .call(Method::DELETE, "/limits/netblocks/192.0.2.0%2F24", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api
        .call(Method::DELETE, "/limits/netblocks/bogus", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A block other groups hold is shared; removing it then names the group, as `delnetblock <group> <cidr>` does.
    let req = json!({ "cidr": "0.0.0.0/0", "group": "isp" });
    let (status, body) = api.call(Method::POST, "/limits/netblocks", Some(req)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = api
        .call(Method::DELETE, "/limits/netblocks/0.0.0.0%2F0", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        error(&body),
        "netblock 0.0.0.0/0 is shared by the groups default32, default24, isp: name one as <group>/0.0.0.0/0"
    );
    let (status, body) = api
        .call(Method::DELETE, "/limits/netblocks/isp%2F0.0.0.0%2F0", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "removed": "0.0.0.0/0", "group": "isp" }));
    let holders: Vec<i32> = api
        .f
        .store()
        .netblocks()
        .iter()
        .filter(|n| n.cidr.to_string() == "0.0.0.0/0")
        .map(|n| n.group_id)
        .collect();
    assert_eq!(holders.len(), 2, "{holders:?}");
    let (status, _) = api
        .call(Method::DELETE, "/limits/netblocks/nope%2F0.0.0.0%2F0", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The group's own route names the group in the path.
    let req = json!({ "cidr": "0.0.0.0/0", "group": "isp" });
    let (status, body) = api.call(Method::POST, "/limits/netblocks", Some(req)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = api
        .call(
            Method::DELETE,
            "/limits/groups/isp/netblocks/0.0.0.0%2F0",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "removed": "0.0.0.0/0", "group": "isp" }));
    let (status, _) = api
        .call(
            Method::DELETE,
            "/limits/groups/isp/netblocks/0.0.0.0%2F0",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api
        .call(
            Method::DELETE,
            "/limits/groups/nope/netblocks/0.0.0.0%2F0",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api
        .call(Method::DELETE, "/limits/groups/isp/netblocks/bogus", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // The group in the path is the group: a `<group>/<cidr>` there is no block.
    let (status, _) = api
        .call(
            Method::DELETE,
            "/limits/groups/isp/netblocks/isp%2F0.0.0.0%2F0",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn only_the_listed_methods_are_routed() {
    let (ctx, _calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    let app = router(ctx);
    for (method, uri) in [
        (Method::POST, "/opers"),
        (Method::DELETE, "/opers"),
        (Method::PUT, "/glines"),
        (Method::GET, "/glines/*@h"),
        (Method::POST, "/limits"),
        (Method::GET, "/limits/groups"),
        (Method::PUT, "/limits/netblocks/1.2.3.4"),
        (Method::GET, "/limits/groups/isp/netblocks/1.2.3.4"),
        (Method::POST, "/servers"),
    ] {
        let res = app
            .clone()
            .oneshot(request(method.clone(), uri, None))
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {uri}"
        );
    }
}

/// A core for the API server that answers nothing; only module routes are used.
struct NoCore;

impl CoreApi for NoCore {
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn module_op(&self, _: String, _: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn set_log_level(&self, _: String, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn shutdown(&self, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn ready(&self) -> bool {
        true
    }
}

fn token(name: &str, access: Access) -> TokenSpec {
    let params = Params::new(8, 1, 1, None).unwrap();
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    TokenSpec {
        name: name.to_owned(),
        hash: argon
            .hash_password_with_salt(name.as_bytes(), b"testsalt1234")
            .unwrap()
            .to_string(),
        modules: vec!["ccontrol".to_owned()],
        access,
    }
}

#[tokio::test]
async fn a_read_token_may_read_but_not_write() {
    let settings = ApiSettings {
        bind: String::new(),
        tls_cert: String::new(),
        tls_key: String::new(),
        tokens: vec![
            token("reader", Access::Read),
            token("writer", Access::Write),
        ],
    };
    let server = ApiServer::new(&settings, Arc::new(NoCore));
    // No module task answers: a request the API layer lets through reaches the route and is a 503.
    let (ctx, calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
    drop(calls);
    assert!(server.mount("ccontrol", router(ctx)));
    let app = server.router();
    let gline = json!({ "mask": "*@10.0.0.3", "reason": "x" });
    for (tok, method, uri, body, want) in [
        (
            "reader",
            Method::GET,
            "/api/ccontrol/opers",
            None,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "reader",
            Method::POST,
            "/api/ccontrol/glines",
            Some(gline.clone()),
            StatusCode::FORBIDDEN,
        ),
        (
            "reader",
            Method::DELETE,
            "/api/ccontrol/glines/*@h",
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            "reader",
            Method::DELETE,
            "/api/ccontrol/limits/groups/isp",
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            "writer",
            Method::POST,
            "/api/ccontrol/glines",
            Some(gline.clone()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "writer",
            Method::GET,
            "/api/ccontrol/glines",
            None,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let mut req = request(method.clone(), uri, body);
        req.headers_mut()
            .insert("authorization", format!("Bearer {tok}").parse().unwrap());
        let (status, json) = decode(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, want, "{tok} {method} {uri} {json}");
        if want == StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(error(&json), "module not running");
        }
    }
}
