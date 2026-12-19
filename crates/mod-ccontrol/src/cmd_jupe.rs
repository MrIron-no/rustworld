//! JUPE and UNJUPE: keep a server from linking to the network, and let it link again.
//!
//! GNUWorld jupes a server by introducing a fake server of that name. Here the jupe is the network's own: the module's
//! server sets it (`Source::Server`, scope `jupe`) and the mesh keeps any server of that name from linking until it
//! expires or is removed. A GNUWorld jupe lasts until it is removed; the network caps a jupe at seven days, so JUPE asks
//! for the longest one it allows.
//!
//! The checks and replies are GNUWorld's. A server name must be a full name (no wildcards) with at least one `.`, at
//! most 63 characters long. GNUWorld refuses to jupe its own uplink and squits any other linked server it jupes; the
//! mesh never jupes one of its members, so JUPE refuses this member ("kill me?") and every other member of the network
//! config, linked or not. Both commands are silent once the network confirms the change, as in GNUWorld, and say why
//! when it refuses or does not answer in time. The module goes on meanwhile: the answer is waited for as a G-line's is
//! (see [`crate::gline_ops`]), and the reply follows it.

use rustworld_core::BoxFuture;
use rustworld_mesh::{Action, Outcome, Source};
use rustworld_util::time::now_unix_ms;

use crate::commands::{CommandCtx, Reply};
use crate::gline_ops::{GlineOp, OpResult};

/// The longest server name accepted.
const MAX_SERVER_NAME: usize = 63;

/// How long a jupe lasts: the longest the network allows (seven days).
const JUPE_EXPIRE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The refusal of a malformed server name.
const BOGUS: &str = "Bogus server name";

/// The refusal of a server name with wildcards.
const NOT_FULL: &str = "Sorry, but you must give a full server name when juping!";

/// Checks the server name `name` after its length (see [`MAX_SERVER_NAME`], checked before the msgchan line as
/// JUPECommand.cc:50-56 does): `None` when it is usable, else the refusal to reply. Characters other than letters,
/// digits, `.`, `-` and `_` are refused too, which GNUWorld does not check.
fn check_name(name: &str) -> Option<&'static str> {
    if name.contains(['*', '?']) {
        return Some(NOT_FULL);
    }
    let chars_ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !name.contains('.') || !chars_ok {
        return Some(BOGUS);
    }
    None
}

/// The nick of the client running the command.
fn sender_nick<'a>(cx: &'a CommandCtx<'_>) -> &'a str {
    cx.net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str())
}

/// Submits `action` without waiting for the network; once it answers, replies nothing if it confirmed, else the line
/// saying why it failed.
fn submit(cx: &mut CommandCtx<'_>, server: &str, action: Action) -> Reply {
    let command = cx.command.name;
    let server = server.to_owned();
    cx.defer(vec![(action, GlineOp::Plain)], move |_, results| {
        let why = match results.into_iter().next() {
            Some(OpResult::Plain(Outcome::Confirmed)) => return Vec::new(),
            Some(OpResult::Plain(Outcome::Refused(reason))) => {
                format!("the network refused it ({reason})")
            }
            Some(OpResult::Plain(Outcome::TimedOut)) => {
                "the network did not answer in time".to_owned()
            }
            _ => "no answer was recorded".to_owned(),
        };
        vec![format!("{command} of {server} failed: {why}")]
    })
}

/// Whether `name` has an active jupe in the network state the command came with.
fn juped(cx: &CommandCtx<'_>, name: &str, now: u64) -> bool {
    cx.net
        .jupes
        .get(&name.to_ascii_lowercase())
        .is_some_and(|j| j.active && j.expire_ms > now)
}

/// JUPE <server> <reason>: keeps `server` from linking.
pub(crate) fn jupe_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(jupe(cx))
}

async fn jupe(cx: &mut CommandCtx<'_>) -> Reply {
    let (Some(server), Some(_)) = (cx.args.first(), cx.rest(1)) else {
        return vec![cx.usage()];
    };
    if server.len() > MAX_SERVER_NAME {
        return vec![BOGUS.to_owned()];
    }
    // JUPECommand.cc:56.
    cx.chan_log_command();
    if let Some(refusal) = check_name(server) {
        return vec![refusal.to_owned()];
    }
    let nick = sender_nick(cx);
    if server.eq_ignore_ascii_case(cx.ctx.member_name()) {
        cx.chan_log(&format!("{nick} just tried to jupe my uplink!"));
        return vec!["What are you trying to do? kill me?".to_owned()];
    }
    let servers = cx.ctx.net().servers();
    if let Some(member) = servers.iter().find(|m| m.name.eq_ignore_ascii_case(server)) {
        return vec![format!(
            "{} is a member of the network, the network does not jupe its members",
            member.name
        )];
    }
    let now = now_unix_ms();
    // JUPECommand.cc:82-90: the reason is the words after the server, joined by single spaces.
    let reason = cx.args[1..].join(" ");
    cx.chan_log(&format!(
        "{nick} is asking me to jupe {server} because: {reason}"
    ));
    let action = Action::Jupe {
        source: Source::Server,
        server: server.clone(),
        reason,
        expire_ms: now.saturating_add(JUPE_EXPIRE_MS),
    };
    let server = server.clone();
    submit(cx, &server, action)
}

/// UNJUPE <server>: removes the jupe of `server`.
pub(crate) fn unjupe_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(unjupe(cx))
}

async fn unjupe(cx: &mut CommandCtx<'_>) -> Reply {
    let Some(server) = cx.args.first() else {
        return vec![cx.usage()];
    };
    if server.len() > MAX_SERVER_NAME {
        return vec![BOGUS.to_owned()];
    }
    // UNJUPECommand.cc:52.
    cx.chan_log_command();
    if let Some(refusal) = check_name(server) {
        return vec![refusal.to_owned()];
    }
    if !juped(cx, server, now_unix_ms()) {
        // GNUWorld tells a server it knows of but did not jupe from one it cannot find.
        let known = cx.net.jupes.contains_key(&server.to_ascii_lowercase())
            || cx
                .ctx
                .net()
                .servers()
                .iter()
                .any(|m| m.name.eq_ignore_ascii_case(server));
        let refusal = if known {
            "Sorry, but the server is not juped!"
        } else {
            "Sorry, but i can't find that server!"
        };
        return vec![refusal.to_owned()];
    }
    let action = Action::Unjupe {
        source: Source::Server,
        server: server.clone(),
    };
    let server = server.clone();
    submit(cx, &server, action)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::State;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;
    use crate::commands::tests::Fixture;

    /// The network config: `hub.example.net` (1) and RustWorld's own member `test.member` (2), the member name of a
    /// test context.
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
name = "test.member"
role = "service"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"
"#;

    /// `alice` (a CODER) and `bob` (an OPER), both IRC operators, on the network of [`NETWORK`], with an active jupe
    /// of `juped.example.net`, an inactive one of `old.example.net` and an expired one of `gone.example.net`.
    fn net() -> State {
        let mut state = StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .oper(2, "opers")
            .netconfig(toml::from_str(NETWORK).unwrap())
            .build();
        let later = now_unix_ms() + 3_600_000;
        for (server, active, expire_ms) in [
            ("Juped.Example.Net", true, later),
            ("old.example.net", false, later),
            ("gone.example.net", true, 1_000),
        ] {
            let jupe = serde_json::json!({
                "server": server,
                "reason": "test",
                "expire_ms": expire_ms,
                "lastmod": serde_json::to_value(rustworld_mesh::Stamp::ZERO).unwrap(),
                "active": active,
            });
            state.jupes.insert(
                server.to_ascii_lowercase(),
                serde_json::from_value(jupe).unwrap(),
            );
        }
        state
    }

    async fn fixture(test: &str) -> Option<Fixture> {
        Some(Fixture::new(test).await?.with_net(net()))
    }

    #[test]
    fn server_names() {
        assert_eq!(check_name("evil.example.net"), None);
        assert_eq!(check_name("Evil-1_x.Example"), None);
        assert_eq!(check_name("evil"), Some(BOGUS));
        assert_eq!(check_name("*.example.net"), Some(NOT_FULL));
        assert_eq!(check_name("evil?.example.net"), Some(NOT_FULL));
        assert_eq!(check_name("evil@x.example.net"), Some(BOGUS));
    }

    #[tokio::test]
    async fn jupe_sets_a_seven_day_jupe_and_logs_it() {
        let Some(mut f) = fixture("jupe_sets_a_seven_day_jupe_and_logs_it").await else {
            return;
        };
        f.take_logs();
        let before = now_unix_ms();
        let reply = f.notices(1, "JUPE Evil.Example.Net  rogue  server").await;
        let after = now_unix_ms();
        assert!(reply.is_empty(), "{reply:?}");
        let sent = f.sent().0;
        assert_eq!(sent.len(), 1, "{sent:?}");
        let Action::Jupe {
            source,
            server,
            reason,
            expire_ms,
        } = &sent[0]
        else {
            panic!("{sent:?}");
        };
        assert_eq!(*source, Source::Server);
        assert_eq!(server, "Evil.Example.Net");
        assert_eq!(reason, "rogue server");
        assert!((before + JUPE_EXPIRE_MS..=after + JUPE_EXPIRE_MS).contains(expire_ms));
        let (audit, logged) = f.take_logs();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["command"], "JUPE");
        assert_eq!(audit[0]["args"], "Evil.Example.Net rogue server");
        assert_eq!(
            logged,
            // JUPECommand.cc:56, 82.
            [
                "JUPE Evil.Example.Net rogue server",
                "alice is asking me to jupe Evil.Example.Net because: rogue server",
            ]
        );
    }

    #[tokio::test]
    async fn jupe_refusals() {
        let Some(mut f) = fixture("jupe_refusals").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "JUPE evil.example.net").await,
            ["Usage:  JUPE <server> <reason>"]
        );
        assert_eq!(f.notices(1, "JUPE evil reason").await, [BOGUS]);
        assert_eq!(f.notices(1, "JUPE *.example.net reason").await, [NOT_FULL]);
        assert_eq!(
            f.notices(1, "JUPE HUB.example.net reason").await,
            ["hub.example.net is a member of the network, the network does not jupe its members"]
        );
        // JUPECommand.cc:50-53: longer than 63 characters.
        let long = format!("JUPE {}.net reason", "a".repeat(60));
        assert_eq!(f.notices(1, &long).await, [BOGUS]);
        f.take_logs();
        assert_eq!(
            f.notices(1, "JUPE Test.Member reason").await,
            ["What are you trying to do? kill me?"]
        );
        let (_, logged) = f.take_logs();
        assert_eq!(logged[1], "alice just tried to jupe my uplink!");
        assert!(f.sent().0.is_empty());
        // A jupe is set again whatever the network holds, as GNUWorld attaches its server again.
        assert!(f.notices(1, "JUPE juped.example.net back").await.is_empty());
        assert!(f.notices(1, "JUPE gone.example.net back").await.is_empty());
        assert!(f.notices(1, "JUPE old.example.net back").await.is_empty());
        assert_eq!(f.sent().0.len(), 3);
    }

    #[tokio::test]
    async fn jupe_is_for_admins() {
        let Some(mut f) = fixture("jupe_is_for_admins").await else {
            return;
        };
        let reply = f.send(2, "JUPE evil.example.net reason").await;
        assert_eq!(reply.len(), 1, "{reply:?}");
        assert!(f.sent().0.is_empty());
    }

    #[tokio::test]
    async fn a_refused_jupe_is_reported() {
        let Some(f) = fixture("a_refused_jupe_is_reported").await else {
            return;
        };
        let mut f = f.with_policy(|_| Outcome::Refused("nope".to_owned()));
        assert_eq!(
            f.notices(1, "JUPE evil.example.net reason").await,
            ["JUPE of evil.example.net failed: the network refused it (nope)"]
        );
        let mut f = f.with_policy(|_| Outcome::TimedOut);
        assert_eq!(
            f.notices(1, "UNJUPE juped.example.net").await,
            ["UNJUPE of juped.example.net failed: the network did not answer in time"]
        );
    }

    /// The module task goes on while the network has not answered a JUPE: another oper's command is answered
    /// meanwhile, and the JUPE's reply comes with the answer.
    #[tokio::test]
    async fn other_commands_run_while_a_jupe_waits_for_the_network() {
        use rustworld_core::HostRequest;
        use rustworld_mesh::{MsgTarget, SessionId};

        let Some(f) = fixture("other_commands_run_while_a_jupe_waits_for_the_network").await else {
            return;
        };
        let (mut f, mut host) = f.with_held_host();
        // The text of a request that is a message to `to` (bob takes PRIVMSGs, alice NOTICEs).
        let told = |req: &HostRequest, to: u128| match req {
            HostRequest::Submit {
                action:
                    Action::Message {
                        target: MsgTarget::User(target),
                        text,
                        ..
                    },
                ..
            } if *target == SessionId(to) => Some(text.clone()),
            _ => None,
        };
        let quick = std::time::Duration::from_secs(1);
        tokio::time::timeout(quick, f.start(1, "JUPE evil.example.net rogue"))
            .await
            .expect("JUPE held up the module task");
        let Some(HostRequest::Submit {
            action: Action::Jupe { server, .. },
            reply: Some(answer),
            ..
        }) = host.recv().await
        else {
            panic!("JUPE submitted no jupe");
        };
        assert_eq!(server, "evil.example.net");

        // Meanwhile bob's command runs and is answered.
        tokio::time::timeout(quick, f.start(2, "UNJUPE nowhere.example.net"))
            .await
            .expect("UNJUPE waited for the JUPE");
        let req = host.try_recv().unwrap();
        assert_eq!(
            told(&req, 2).as_deref(),
            Some("Sorry, but i can't find that server!")
        );
        assert!(host.try_recv().is_err(), "alice was answered early");

        // The answer comes: alice hears of it.
        answer.send(Outcome::Refused("nope".to_owned())).unwrap();
        let ctx = f.ctx().clone();
        f.module_mut().settle(&ctx).await;
        let req = host.try_recv().unwrap();
        assert_eq!(
            told(&req, 1).as_deref(),
            Some("JUPE of evil.example.net failed: the network refused it (nope)")
        );
    }

    #[tokio::test]
    async fn unjupe_removes_an_active_jupe() {
        let Some(mut f) = fixture("unjupe_removes_an_active_jupe").await else {
            return;
        };
        // UNJUPE is an OPER command.
        assert!(f.send(2, "UNJUPE JUPED.example.net").await.is_empty());
        assert_eq!(
            f.sent().0,
            [Action::Unjupe {
                source: Source::Server,
                server: "JUPED.example.net".to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn unjupe_refusals() {
        let Some(mut f) = fixture("unjupe_refusals").await else {
            return;
        };
        assert_eq!(f.notices(1, "UNJUPE").await, ["Usage:  UNJUPE <server>"]);
        assert_eq!(f.notices(1, "UNJUPE evil").await, [BOGUS]);
        assert_eq!(f.notices(1, "UNJUPE *.example.net").await, [NOT_FULL]);
        assert_eq!(
            f.notices(1, "UNJUPE nowhere.example.net").await,
            ["Sorry, but i can't find that server!"]
        );
        for server in ["hub.example.net", "old.example.net", "gone.example.net"] {
            assert_eq!(
                f.notices(1, &format!("UNJUPE {server}")).await,
                ["Sorry, but the server is not juped!"],
                "{server}"
            );
        }
        assert!(f.sent().0.is_empty());
    }
}
