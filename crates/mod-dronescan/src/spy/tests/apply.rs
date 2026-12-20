//! What the bookkeeping's effects become on the host channel (`wire::apply`): a join and a part by session, a quit
//! with its reason, an introduce with its spec, a console line from the pseudo-user; and what the core did not take.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use rustworld_core::{Ctx, CtxParts, HostRequest, SpawnError, UserSpec};
use rustworld_mesh::{Action, MsgKind, MsgTarget, SessionId, Source, State};
use tokio::sync::mpsc::Receiver;

use super::config;
use crate::spy::Effect;
use crate::spy::wire::{Failure, apply};

const SPY: SessionId = SessionId(1001);
const ME: SessionId = SessionId(99);

/// A state whose network grants the member `test.member` `max` pseudo-users.
fn granting(max: u16) -> State {
    let text = format!(
        r#"
version = 1
name = "testnet"
admin_key = "{}"
links = []
[[members]]
id = 7
name = "test.member"
role = "service"
votes = 1
cert_sha256 = "{}"
[[services]]
member = "test.member"
scopes = ["pseudo"]
max_pseudo_users = {max}
"#,
        "0123456789abcdef".repeat(4),
        "ab".repeat(32)
    );
    let network = toml::from_str::<toml::Value>(&text)
        .unwrap()
        .try_into()
        .unwrap();
    State {
        network: Some(network),
        ..State::new()
    }
}

/// A linked context of `dronescan` with its scopes, its pseudo-user [`ME`] and the spy [`SPY`] landed, on `state`.
fn ctx(state: State) -> (Ctx, Receiver<HostRequest>) {
    let (mut parts, rx) = CtxParts::for_test("dronescan");
    parts.granted = crate::grant::SCOPE_NOTES
        .iter()
        .map(|(s, _)| *s)
        .collect::<BTreeSet<_>>();
    parts.own_pseudo = Arc::new(RwLock::new(Some(ME)));
    parts.snapshot = Arc::new(RwLock::new(Arc::new(state)));
    parts.pool.set_linked(true);
    parts.pool.land_for_test("dronescan", SPY);
    (Ctx::new(parts), rx)
}

fn spec(tag: u64) -> UserSpec {
    UserSpec {
        tag,
        nick: "spyone".to_owned(),
        ident: "spy".to_owned(),
        host: "spy.example".to_owned(),
        ip: Some("10.9.0.1".parse().unwrap()),
        realname: "A spy".to_owned(),
        umodes: "+i".to_owned(),
        account: None,
        tls: false,
    }
}

#[tokio::test]
async fn effects_become_host_requests() {
    let (ctx, mut rx) = ctx(granting(5));
    let failed = apply(
        &ctx,
        &config(""),
        vec![
            Effect::Spawn(spec(4)),
            Effect::Join {
                session: SPY,
                channel: "#watch".to_owned(),
            },
            Effect::Part {
                session: SPY,
                channel: "#watch".to_owned(),
            },
            Effect::Quit {
                session: SPY,
                reason: "Ping timeout".to_owned(),
            },
            Effect::Console("[SpyClient] hello".to_owned()),
        ],
    );
    assert!(failed.is_empty(), "{failed:?}");
    let mut got = Vec::new();
    while let Ok(r) = rx.try_recv() {
        got.push(r);
    }
    assert!(
        matches!(&got[0], HostRequest::SpawnUsers { request, .. } if request.users == [spec(4)]),
        "{:?}",
        got[0]
    );
    let actions: Vec<Action> = got
        .iter()
        .filter_map(|r| match r {
            HostRequest::Submit { action, .. } => Some(action.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        actions,
        [
            Action::Join {
                session: SPY,
                channel: "#watch".to_owned()
            },
            Action::Part {
                session: SPY,
                channel: "#watch".to_owned(),
                reason: String::new()
            },
            Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::Channel("#ds.console".to_owned()),
                kind: MsgKind::Privmsg,
                text: "[SpyClient] hello".to_owned()
            },
        ]
    );
    assert!(got.iter().any(|r| matches!(
        r,
        HostRequest::QuitPoolUser { sessions, reason, .. } if sessions == &[SPY] && reason == "Ping timeout"
    )));
}

/// What the core does not take comes back: an introduce with no room, a join and a quit of a session that is no
/// pool user of the module.
#[tokio::test]
async fn refusals_come_back_as_failures() {
    let (ctx, _rx) = ctx(granting(0));
    let other = SessionId(5);
    let failed = apply(
        &ctx,
        &config(""),
        vec![
            Effect::Spawn(spec(9)),
            Effect::Join {
                session: other,
                channel: "#watch".to_owned(),
            },
            Effect::Quit {
                session: other,
                reason: "Quit".to_owned(),
            },
        ],
    );
    assert_eq!(
        failed,
        [
            Failure::Spawn(9, SpawnError::TooMany { fit: 0 }),
            Failure::Join(other, "#watch".to_owned()),
            Failure::Quit(other, "Quit".to_owned()),
        ]
    );
}
