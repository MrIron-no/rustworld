//! Trust boundaries: scopes and pseudo-user ownership, stealth access through the whole stack, and the HTTP API.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use common::*;
use rustworld_core::{Scope, ScopeError, SubmitError};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, InboundTarget, MsgKind, MsgTarget, PseudoSpec, QueryId, SessionId, Source,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---------------------------------------------------------------------------------------------------------------------
// Scopes.
// ---------------------------------------------------------------------------------------------------------------------

/// The service scopes of ircu3 at the pinned commit, verbatim.
const IRCU3_SCOPES: [&str; 27] = [
    "pseudo",
    "channel.mode",
    "channel.opmode",
    "channel.clearmode",
    "channel.kick",
    "channel.topic",
    "channel.register",
    "account.set",
    "user.mode",
    "user.kill",
    "gline",
    "jupe",
    "broadcast",
    "wallops",
    "server.notice",
    "query.answer",
    "sasl.answer",
    "channel.invite",
    "sline",
    "user.opmode",
    "channel.join",
    "channel.burst",
    "channel.burst.ts",
    "query.xquery",
    "account.lookup",
    "channel.ts",
    "user.tls.fingerprint",
];

/// Every scope RustWorld accepts: exactly the ircu3 scopes.
fn known_scopes() -> impl Iterator<Item = &'static str> {
    IRCU3_SCOPES.into_iter()
}

/// The scope names RustWorld accepts are exactly the ircu3 service scopes.
#[test]
fn scope_strings_are_exactly_ircu3s() {
    let ours: Vec<&str> = Scope::ALL.iter().map(|s| s.as_str()).collect();
    let ours_set: std::collections::BTreeSet<&str> = ours.iter().copied().collect();
    let expected: std::collections::BTreeSet<&str> = known_scopes().collect();
    assert_eq!(ours_set.len(), ours.len(), "duplicate in Scope::ALL");
    assert_eq!(
        expected.len(),
        IRCU3_SCOPES.len(),
        "duplicate in IRCU3_SCOPES"
    );
    assert_eq!(ours_set, expected);
    for s in known_scopes() {
        assert_eq!(s.parse::<Scope>().unwrap().to_string(), s);
    }
    for bad in [
        "",
        "Pseudo",
        "PSEUDO",
        "pseudo ",
        "channel",
        "channel.*",
        "*",
        "admin",
    ] {
        assert!(bad.parse::<Scope>().is_err(), "{bad:?} parsed as a scope");
    }
}

fn all_scopes() -> Vec<String> {
    known_scopes().map(str::to_owned).collect()
}

fn all_but(scope: &str) -> Vec<String> {
    known_scopes()
        .filter(|s| *s != scope)
        .map(str::to_owned)
        .collect()
}

/// Actions that need no pseudo-user (server-sourced, or no actor), each with the scopes the ircu3 service grant requires.
/// `marker` is embedded in the action so a refused attempt can be told from the positive control.
fn server_actions(m: &str) -> Vec<(Action, Vec<&'static str>)> {
    let u = SessionId(5);
    vec![
        (
            Action::Message {
                source: Source::Server,
                target: MsgTarget::User(u),
                kind: MsgKind::Notice,
                text: m.into(),
            },
            vec!["server.notice"],
        ),
        (
            Action::Message {
                source: Source::Server,
                target: MsgTarget::Broadcast,
                kind: MsgKind::Notice,
                text: m.into(),
            },
            vec!["broadcast"],
        ),
        (
            Action::Mode {
                source: Source::Server,
                channel: format!("#{m}"),
                modes: "+m".into(),
                args: vec![],
            },
            vec!["channel.mode"],
        ),
        (
            Action::Mode {
                source: Source::Server,
                channel: format!("#{m}"),
                modes: "+R".into(),
                args: vec![],
            },
            vec!["channel.mode", "channel.register"],
        ),
        (
            Action::OpMode {
                source: Source::Server,
                channel: format!("#{m}"),
                modes: "+o".into(),
                args: vec!["x".into()],
            },
            vec!["channel.opmode"],
        ),
        (
            Action::OpMode {
                source: Source::Server,
                channel: format!("#{m}"),
                modes: "-R".into(),
                args: vec![],
            },
            vec!["channel.opmode", "channel.register"],
        ),
        (
            Action::ClearMode {
                source: Source::Server,
                channel: format!("#{m}"),
                modes: "b".into(),
            },
            vec!["channel.clearmode"],
        ),
        (
            Action::Kick {
                source: Source::Server,
                channel: format!("#{m}"),
                target: u,
                reason: m.into(),
            },
            vec!["channel.kick"],
        ),
        (
            Action::Topic {
                source: Source::Server,
                channel: format!("#{m}"),
                text: m.into(),
            },
            vec!["channel.topic"],
        ),
        (
            Action::Kill {
                source: Source::Server,
                target: u,
                reason: m.into(),
            },
            vec!["user.kill"],
        ),
        (
            Action::Gline {
                source: Source::Server,
                mask: format!("*@{m}"),
                reason: m.into(),
                expire_ms: 1000,
                lifetime_ms: None,
                active: Some(true),
            },
            vec!["gline"],
        ),
        (
            Action::GlineRemove {
                source: Source::Server,
                mask: format!("*@{m}"),
            },
            vec!["gline"],
        ),
        (
            Action::Jupe {
                source: Source::Server,
                server: format!("{m}.example"),
                reason: m.into(),
                expire_ms: 1000,
            },
            vec!["jupe"],
        ),
        (
            Action::Unjupe {
                source: Source::Server,
                server: format!("{m}.example"),
            },
            vec!["jupe"],
        ),
        (
            Action::Wallops {
                source: Source::Server,
                text: m.into(),
            },
            vec!["wallops"],
        ),
        (
            Action::AccountSet {
                target: u,
                account: m.into(),
                id: 1,
                flags: 0,
            },
            vec!["account.set"],
        ),
        (
            Action::CheckReply {
                query: QueryId(9),
                reply: format!("NO {m}"),
            },
            vec!["query.answer"],
        ),
    ]
}

fn mentions(a: &Action, marker: &str) -> bool {
    format!("{a:?}").contains(marker)
}

/// Every action a module lacks the scope for is refused locally with `NotGranted` and never reaches the mesh; with
/// the scope it goes through (so the harness really sees submissions).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actions_without_the_scope_are_refused_locally_and_never_submitted() {
    let mut mods = Vec::new();
    let mut tags = Vec::new();
    // One module per needed scope, granted everything except that scope.
    let needed: Vec<&str> = {
        let mut v: Vec<&str> = server_actions("x")
            .into_iter()
            .flat_map(|(_, s)| s)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    for (i, scope) in needed.iter().enumerate() {
        let (mut m, tag) = probe_mod(&format!("lack{i}"), &[], "normal");
        m.scopes = all_but(scope);
        mods.push(m);
        tags.push((*scope, tag));
    }
    let (mut full, full_tag) = probe_mod("full", &[], "normal");
    full.scopes = all_scopes();
    mods.push(full);
    // A module with an empty grant refuses everything.
    let (nothing, nothing_tag) = probe_mod("nothing", &[], "normal");
    mods.push(nothing);

    let (_core, fake, _) = start(&mods);
    fake.link();
    for (_, tag) in &tags {
        until("module up", || ctx_of(tag).is_some()).await;
    }
    until("full up", || ctx_of(&full_tag).is_some()).await;
    until("nothing up", || ctx_of(&nothing_tag).is_some()).await;
    until("ready", || ready(&full_tag)).await;

    // Granted scopes are what the config says.
    for (scope, tag) in &tags {
        let ctx = ctx_of(tag).unwrap();
        assert!(!ctx.granted().iter().any(|g| g.as_str() == *scope));
        assert_eq!(ctx.granted().len(), known_scopes().count() - 1);
    }

    // Negative: every action with each module that lacks one of its scopes.
    let mut refused = 0;
    for (scope, tag) in &tags {
        let ctx = ctx_of(tag).unwrap();
        for (action, needs) in server_actions("NEGMARK") {
            if !needs.contains(scope) {
                continue;
            }
            match ctx.submit(action.clone()) {
                Err(SubmitError::Scope(ScopeError::NotGranted { scope: s, instance })) => {
                    assert_eq!(s.as_str(), *scope, "{action:?}");
                    assert_eq!(instance, ctx.instance());
                    refused += 1;
                }
                other => panic!("{action:?} without {scope}: expected NotGranted, got {other:?}"),
            }
        }
    }
    let expected: usize = server_actions("x").iter().map(|(_, n)| n.len()).sum();
    assert_eq!(
        refused, expected,
        "every (action, missing scope) pair must be exercised"
    );
    let nothing_ctx = ctx_of(&nothing_tag).unwrap();
    for (action, _) in server_actions("NEGMARK") {
        assert!(
            matches!(
                nothing_ctx.submit(action.clone()),
                Err(SubmitError::Scope(_))
            ),
            "{action:?} accepted from an empty grant"
        );
        // The waiting variant maps the refusal to an outcome, not a submission.
        let outcome = nothing_ctx
            .submit_wait(action, Some(Duration::from_secs(1)))
            .await;
        assert!(matches!(outcome, rustworld_mesh::Outcome::Refused(r) if r.starts_with("scope:")));
    }

    // Positive control: with every scope the same actions are submitted.
    let full_ctx = ctx_of(&full_tag).unwrap();
    // But never an invite from the server: an invite comes from a user, whatever the grant.
    assert!(matches!(
        full_ctx.submit(Action::Invite {
            source: Source::Server,
            channel: "#NEGMARK".into(),
            target: SessionId(5),
        }),
        Err(SubmitError::Scope(ScopeError::ServerInvite))
    ));
    let positives = server_actions("POSMARK");
    for (action, _) in &positives {
        full_ctx.submit(action.clone()).unwrap();
    }
    until("positives submitted", || {
        actions(&fake)
            .iter()
            .filter(|a| mentions(a, "POSMARK"))
            .count()
            == positives.len()
            || actions(&fake)
                .iter()
                .filter(|a| mentions(a, "POSMARK") || matches!(a, Action::CheckReply { .. }))
                .count()
                >= positives.len()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let leaked: Vec<Action> = actions(&fake)
        .into_iter()
        .filter(|a| mentions(a, "NEGMARK"))
        .collect();
    assert!(
        leaked.is_empty(),
        "refused actions reached the mesh: {leaked:?}"
    );
}

/// Pseudo-sourced actions need the pseudo-user to be the module's own, plus the scope of the action itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pseudo_actions_need_ownership_and_their_own_scopes() {
    let (v, v_tag) = probe_mod("victim", &["pseudo", "server.notice"], "normal");
    let (mut a, a_tag) = probe_mod("attacker", &[], "normal");
    a.scopes = all_scopes();
    // Holds `pseudo` only: acts as its own pseudo-user, nothing more.
    let (p, p_tag) = probe_mod("pawn", &["pseudo"], "normal");
    let (_core, fake, _) = start(&[
        pseudo(v, "Victim", &[]),
        pseudo(a, "Attacker", &[]),
        pseudo(p, "Pawn", &[]),
    ]);
    fake.link();
    until("ready", || ready(&v_tag) && ready(&a_tag) && ready(&p_tag)).await;
    until("pseudos", || {
        [&v_tag, &a_tag, &p_tag]
            .iter()
            .all(|t| ctx_of(t).unwrap().my_pseudo().is_some())
    })
    .await;
    let victim = ctx_of(&v_tag).unwrap().my_pseudo().unwrap();
    let attacker_ctx = ctx_of(&a_tag).unwrap();
    let own = attacker_ctx.my_pseudo().unwrap();
    assert_ne!(victim, own);

    // Using someone else's pseudo-user (or an arbitrary user) as the actor is refused for every action shape.
    let nobody = SessionId(1);
    let not_mine = [victim, nobody, SessionId(0), SessionId(u128::MAX)];
    let mut tried = 0;
    for s in not_mine {
        let src = Source::Pseudo(s);
        let ch = || "#NEGMARK".to_owned();
        let attempts = vec![
            Action::Message {
                source: src.clone(),
                target: MsgTarget::User(SessionId(5)),
                kind: MsgKind::Privmsg,
                text: "NEGMARK".into(),
            },
            Action::Message {
                source: src.clone(),
                target: MsgTarget::Channel(ch()),
                kind: MsgKind::Notice,
                text: "NEGMARK".into(),
            },
            Action::Mode {
                source: src.clone(),
                channel: ch(),
                modes: "+m".into(),
                args: vec![],
            },
            Action::OpMode {
                source: src.clone(),
                channel: ch(),
                modes: "+m".into(),
                args: vec![],
            },
            Action::ClearMode {
                source: src.clone(),
                channel: ch(),
                modes: "b".into(),
            },
            Action::Kick {
                source: src.clone(),
                channel: ch(),
                target: SessionId(5),
                reason: "NEGMARK".into(),
            },
            Action::Topic {
                source: src.clone(),
                channel: ch(),
                text: "NEGMARK".into(),
            },
            Action::Kill {
                source: src.clone(),
                target: SessionId(5),
                reason: "NEGMARK".into(),
            },
            Action::Gline {
                source: src.clone(),
                mask: "*@NEGMARK".into(),
                reason: "NEGMARK".into(),
                expire_ms: 1,
                lifetime_ms: None,
                active: Some(true),
            },
            Action::GlineRemove {
                source: src.clone(),
                mask: "*@NEGMARK".into(),
            },
            Action::Jupe {
                source: src.clone(),
                server: "NEGMARK.example".into(),
                reason: "NEGMARK".into(),
                expire_ms: 1,
            },
            Action::Unjupe {
                source: src.clone(),
                server: "NEGMARK.example".into(),
            },
            Action::Invite {
                source: src.clone(),
                channel: ch(),
                target: SessionId(5),
            },
            Action::Wallops {
                source: src.clone(),
                text: "NEGMARK".into(),
            },
            Action::Quit {
                session: s,
                reason: "NEGMARK".into(),
            },
            Action::Join {
                session: s,
                channel: ch(),
            },
            Action::Part {
                session: s,
                channel: ch(),
                reason: "NEGMARK".into(),
            },
        ];
        for action in attempts {
            match attacker_ctx.submit(action.clone()) {
                Err(SubmitError::Scope(ScopeError::NotOwned { session, .. })) => {
                    assert_eq!(session, s);
                    tried += 1;
                }
                other => panic!("{action:?}: expected NotOwned, got {other:?}"),
            }
        }
    }
    assert_eq!(tried, 4 * 17);

    // Introduce and DirectedReply are core-only: refused even with every scope.
    let intro = Action::Introduce(PseudoSpec {
        tls: true,
        session: SessionId(1 << 63),
        nick: "NEGMARK".into(),
        ident: "x".into(),
        host: "h".into(),
        realname: "r".into(),
        umodes: "+i".into(),
        ip: None,
        account: None,
    });
    assert!(matches!(
        attacker_ctx.submit(intro),
        Err(SubmitError::Scope(ScopeError::CoreOnly(_)))
    ));
    let directed = Action::DirectedReply {
        message: rustworld_mesh::MessageId(77),
        known: false,
    };
    assert!(matches!(
        attacker_ctx.submit(directed),
        Err(SubmitError::Scope(ScopeError::CoreOnly(_)))
    ));

    // A pseudo-only grant cannot do what needs another scope, even as its own pseudo-user.
    let pawn = ctx_of(&p_tag).unwrap();
    let me = Source::Pseudo(pawn.my_pseudo().unwrap());
    for (action, scope) in [
        (
            Action::Kill {
                source: me.clone(),
                target: SessionId(5),
                reason: "NEGMARK".into(),
            },
            "user.kill",
        ),
        (
            Action::Gline {
                source: me.clone(),
                mask: "*@NEGMARK".into(),
                reason: "r".into(),
                expire_ms: 1,
                lifetime_ms: None,
                active: Some(true),
            },
            "gline",
        ),
        (
            Action::GlineRemove {
                source: me.clone(),
                mask: "*@NEGMARK".into(),
            },
            "gline",
        ),
        (
            Action::Jupe {
                source: me.clone(),
                server: "NEGMARK.example".into(),
                reason: "r".into(),
                expire_ms: 1,
            },
            "jupe",
        ),
        (
            Action::Unjupe {
                source: me.clone(),
                server: "NEGMARK.example".into(),
            },
            "jupe",
        ),
        (
            Action::Wallops {
                source: me.clone(),
                text: "NEGMARK".into(),
            },
            "wallops",
        ),
        (
            Action::Message {
                source: me.clone(),
                target: MsgTarget::Broadcast,
                kind: MsgKind::Notice,
                text: "NEGMARK".into(),
            },
            "broadcast",
        ),
        (
            Action::Mode {
                source: me.clone(),
                channel: "#NEGMARK".into(),
                modes: "+R".into(),
                args: vec![],
            },
            "channel.register",
        ),
        (
            Action::OpMode {
                source: me.clone(),
                channel: "#NEGMARK".into(),
                modes: "+m".into(),
                args: vec![],
            },
            "channel.opmode",
        ),
        (
            Action::ClearMode {
                source: me.clone(),
                channel: "#NEGMARK".into(),
                modes: "b".into(),
            },
            "channel.clearmode",
        ),
        (
            Action::AccountSet {
                target: SessionId(5),
                account: "NEGMARK".into(),
                id: 1,
                flags: 0,
            },
            "account.set",
        ),
    ] {
        match pawn.submit(action.clone()) {
            Err(SubmitError::Scope(ScopeError::NotGranted { scope: s, .. })) => {
                assert_eq!(s.as_str(), scope, "{action:?}");
            }
            other => panic!("{action:?}: expected NotGranted({scope}), got {other:?}"),
        }
    }
    // ... and a pseudo-user may not speak as the server without `server.notice`.
    assert!(matches!(
        pawn.submit(Action::Message {
            source: Source::Server,
            target: MsgTarget::User(SessionId(5)),
            kind: MsgKind::Notice,
            text: "NEGMARK".into()
        }),
        Err(SubmitError::Scope(ScopeError::NotGranted { .. }))
    ));

    // Positive controls: the owner can act as itself.
    pawn.submit(Action::Message {
        source: me.clone(),
        target: MsgTarget::User(SessionId(5)),
        kind: MsgKind::Privmsg,
        text: "POSMARK".into(),
    })
    .unwrap();
    pawn.submit(Action::Join {
        session: pawn.my_pseudo().unwrap(),
        channel: "#POSMARK".into(),
    })
    .unwrap();
    // A pseudo-sourced invite needs only `pseudo`, as any other act of the module's own pseudo-user in a channel.
    pawn.submit(Action::Invite {
        source: me.clone(),
        channel: "#POSMARK".into(),
        target: SessionId(5),
    })
    .unwrap();
    until("positive submitted", || {
        actions(&fake)
            .iter()
            .filter(|a| mentions(a, "POSMARK"))
            .count()
            >= 3
    })
    .await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    let leaked: Vec<Action> = actions(&fake)
        .into_iter()
        .filter(|a| mentions(a, "NEGMARK"))
        .collect();
    // The `NoPseudo` nick must not show up either (it contains no marker: checked above), and nothing refused leaked.
    assert!(
        leaked.is_empty(),
        "refused actions reached the mesh: {leaked:?}"
    );
}

/// A module whose manifest asks for a pseudo-user but whose grant lacks `pseudo` cannot use that user at all (every
/// action as it needs `pseudo`), so the core does not put a visible, unusable user on the network for it: such a
/// configuration is refused at load time and the module is not loaded at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pseudo_module_without_the_pseudo_grant_is_not_introduced() {
    let (np, np_tag) = probe_mod("nopseudo", &["server.notice"], "normal");
    // Positive control: a correctly granted pseudo module next to it is loaded and introduced.
    let (ok, ok_tag) = probe_mod("withpseudo", &["pseudo"], "normal");
    let (core, fake, _) = start(&[pseudo(np, "NoPseudo", &[]), pseudo(ok, "WithPseudo", &[])]);
    fake.link();
    until("ready", || ready(&ok_tag)).await;
    until("positive control introduced", || {
        actions(&fake).iter().any(
            |a| matches!(a, Action::Introduce(PseudoSpec { nick, .. }) if nick == "WithPseudo"),
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    // The load was refused: the module never started and is not listed.
    assert!(ctx_of(&np_tag).is_none(), "the refused module was started");
    let status = core.status().await.unwrap();
    assert!(
        status.modules.iter().all(|m| m.instance != "nopseudo"),
        "the refused module is listed: {:?}",
        status.modules
    );
    let introduced: Vec<String> = actions(&fake)
        .into_iter()
        .filter_map(|a| match a {
            Action::Introduce(PseudoSpec { nick, .. }) => Some(nick),
            _ => None,
        })
        .collect();
    assert!(
        !introduced.iter().any(|n| n == "NoPseudo"),
        "introduced: {introduced:?}"
    );
}

/// A `Ctx` kept past its module's unload or reload cannot act, and core control needs the manifest to declare it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_contexts_and_control_are_gated() {
    let (mut m, tag) = probe_mod("stale", &["server.notice"], "normal");
    m.control = false;
    let (mut c, c_tag) = probe_mod("ctl", &[], "normal");
    c.control = true;
    let (core, fake, _) = start(&[m, c]);
    fake.link();
    until("ready", || ready(&tag) && ready(&c_tag)).await;

    assert!(
        ctx_of(&tag).unwrap().control().is_none(),
        "control without the manifest declaring it"
    );
    assert!(ctx_of(&c_tag).unwrap().control().is_some());

    let old = ctx_of(&tag).unwrap();
    let notice = |t: &str| Action::Message {
        source: Source::Server,
        target: MsgTarget::User(SessionId(5)),
        kind: MsgKind::Notice,
        text: t.into(),
    };
    old.submit(notice("LIVE1")).unwrap();
    until("live1", || {
        actions(&fake).iter().any(|a| mentions(a, "LIVE1"))
    })
    .await;

    core.unload("stale").await.unwrap();
    // `Stopping` may still say goodbye; once `Unloaded` the old context is dead.
    for _ in 0..2000 {
        let mods = core.modules().await.unwrap();
        if mods
            .iter()
            .any(|m| m.instance == "stale" && m.state == rustworld_core::ModuleState::Unloaded)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let _ = old.submit(notice("AFTERUNLOAD"));
    core.load("stale").await.unwrap();
    until("reloaded", || {
        ctx_of(&tag).is_some_and(|c| c.generation() != old.generation())
    })
    .await;
    let _ = old.submit(notice("STALECTX"));
    ctx_of(&tag).unwrap().submit(notice("FRESHCTX")).unwrap();
    until("fresh", || {
        actions(&fake).iter().any(|a| mentions(a, "FRESHCTX"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let all = actions(&fake);
    assert!(
        !all.iter().any(|a| mentions(a, "AFTERUNLOAD")),
        "stale ctx acted after unload"
    );
    assert!(
        !all.iter().any(|a| mentions(a, "STALECTX")),
        "stale ctx acted for its successor"
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// Stealth access through the whole stack (core actor + mod.debug on the fake mesh).
// ---------------------------------------------------------------------------------------------------------------------

fn users_state() -> rustworld_mesh::State {
    let mut b = StateBuilder::new();
    for i in 1..=4u128 {
        b = b.user(
            i,
            &format!("user{i}"),
            "id",
            "host.example",
            &format!("10.0.0.{i}"),
        );
    }
    b.build()
}

/// A stealth module answers permitted accounts only; everyone else gets no reply that shows it exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stealth_access_is_silent_for_everyone_but_permitted_accounts() {
    let dbg = debug_mod("debug", &["Admin", "a[b"], &[]);
    let (core, fake, _) = start(&[dbg]);
    fake.push_live(users_state(), vec![]);
    fake.link();
    wait_core_ready(&core).await;

    // (sender session, account, secure, target, kind, name for the DirectedReply check, expect a reply)
    struct Case {
        from: u128,
        account: Option<&'static str>,
        secure: bool,
        target: InboundTarget,
        kind: MsgKind,
        text: &'static str,
        reply: bool,
        /// `Some(known)` when the message is stealth and must get exactly one DirectedReply.
        directed: Option<bool>,
    }
    let stealth_to = |n: &str| InboundTarget::Stealth(n.to_owned());
    let case =
        |from: u128, account: Option<&'static str>, name: &str, reply: bool, known: bool| Case {
            from,
            account,
            secure: true,
            target: stealth_to(name),
            kind: MsgKind::Privmsg,
            text: "USERINFO user1",
            reply,
            directed: Some(known),
        };
    let cases = vec![
        // Permitted: case-insensitive account and name.
        case(11, Some("admin"), "debug", true, true),
        case(12, Some("ADMIN"), "DeBuG", true, true),
        case(13, Some("AdMiN"), "DEBUG", true, true),
        case(14, Some("A[B"), "debug", true, true),
        // Not permitted.
        case(21, None, "debug", false, true),
        case(22, Some("stranger"), "debug", false, true),
        case(23, Some(""), "debug", false, true),
        case(24, Some("A{B"), "debug", false, true), // rfc1459 fold is not the gate's fold
        case(25, Some("ADM\u{130}N"), "debug", false, true), // non-ASCII look-alike
        case(26, Some("admin "), "debug", false, true),
        case(27, Some(" admin"), "debug", false, true),
        case(28, Some("admin\0"), "debug", false, true),
        case(29, Some("adm"), "debug", false, true),
        case(30, Some("administrator"), "debug", false, true),
        // A permitted account, but not a private PRIVMSG.
        Case {
            kind: MsgKind::Notice,
            ..case(31, Some("admin"), "debug", false, true)
        },
        Case {
            target: InboundTarget::Channel("#c".into()),
            secure: false,
            directed: None,
            ..case(32, Some("admin"), "debug", false, true)
        },
        // Secure with no account (what an unauthenticated /msg debug@member looks like).
        case(33, None, "DEBUG", false, true),
        // Unknown names: DirectedReply known=false and nothing else, even for a permitted account.
        case(41, Some("admin"), "nosuch", false, false),
        case(42, Some("admin"), "", false, false),
        case(43, Some("admin"), "debug@rw.test", false, false),
        case(44, Some("admin"), "debug ", false, false),
        case(45, Some("admin"), "d\u{0065}bug\0", false, false),
        case(46, None, "nosuch", false, false),
        // Degenerate texts from a permitted account: silence or a reply, never a crash.
        Case {
            text: "",
            ..case(51, Some("admin"), "debug", false, true)
        },
        Case {
            text: "   ",
            ..case(52, Some("admin"), "debug", false, true)
        },
    ];

    let mut ids = Vec::new();
    for c in &cases {
        let m = inbound(
            c.from,
            &format!("n{}", c.from),
            c.account,
            c.secure,
            c.target.clone(),
            c.kind.clone(),
            c.text,
        );
        ids.push(m.id);
        fake.deliver(m);
    }
    // Canary: after this one is answered, the module has processed everything before it.
    let canary = stealth_msg(99, "canary", Some("admin"), "debug", "USERINFO user1");
    let canary_id = canary.id;
    fake.deliver(canary);
    until("canary answered", || !messages_to(&fake, 99).is_empty()).await;

    for (c, id) in cases.iter().zip(&ids) {
        let replies = messages_to(&fake, c.from);
        match c.directed {
            Some(known) => assert_eq!(
                directed_reply(&fake, *id),
                vec![known],
                "sender {} account {:?} target {:?}: expected exactly one DirectedReply",
                c.from,
                c.account,
                c.target
            ),
            None => assert!(
                directed_reply(&fake, *id).is_empty(),
                "channel message got a DirectedReply"
            ),
        }
        if c.reply {
            assert!(
                !replies.is_empty(),
                "sender {} {:?} should have been answered",
                c.from,
                c.account
            );
            for r in &replies {
                match r {
                    Action::Message { source, kind, .. } => {
                        assert_eq!(*source, Source::Server);
                        assert_eq!(*kind, MsgKind::Notice);
                    }
                    _ => unreachable!(),
                }
            }
        } else {
            assert!(
                replies.is_empty(),
                "sender {} account {:?} target {:?} kind {:?} text {:?} got a reply: {replies:?}",
                c.from,
                c.account,
                c.target,
                c.kind,
                c.text
            );
        }
    }
    assert_eq!(directed_reply(&fake, canary_id), vec![true]);

    // Whoever got a message is a permitted sender; nothing else was said to anybody.
    let permitted: Vec<u128> = cases
        .iter()
        .filter(|c| c.reply)
        .map(|c| c.from)
        .chain([99])
        .collect();
    for a in actions(&fake) {
        if let Action::Message {
            target: MsgTarget::User(s),
            ..
        } = a
        {
            assert!(permitted.contains(&s.0), "message to unpermitted {s:?}");
        }
        assert!(
            !matches!(a, Action::Introduce(_)),
            "a stealth module must never cause an Introduce"
        );
    }
    assert!(fake.pseudo_users().is_empty());
}

/// A pseudo-user mod.debug answers private messages only, and ignores channel and stealth-name traffic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pseudo_debug_answers_private_messages_only_and_ignores_channel_and_stealth() {
    let dbg = debug_mod(
        "debug",
        &["admin"],
        &[
            ("presence", "pseudo".into()),
            ("nick", "dbg".into()),
            ("channels", vec!["#c".to_owned()].into()),
        ],
    );
    let (core, fake, _) = start(&[dbg]);
    fake.push_live(users_state(), vec![]);
    fake.link();
    let mut pseudo_session = None;
    for _ in 0..1500 {
        let st = core.status().await.unwrap();
        pseudo_session = st.modules.first().and_then(|m| m.pseudo);
        if pseudo_session.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let ps = pseudo_session.expect("pseudo-user introduced");
    // Make the pseudo-user a member of #c in the state so channel messages are routed to it.
    let mut b = StateBuilder::new().user(ps.0, "dbg", "dbg", "h", "0.0.0.0");
    for i in 1..=4u128 {
        b = b.user(
            i,
            &format!("user{i}"),
            "id",
            "host.example",
            &format!("10.0.0.{i}"),
        );
    }
    fake.push_live(b.member("#c", ps.0, false, false).build(), vec![]);

    let to_pseudo = InboundTarget::Pseudo(ps);
    let send =
        |from: u128, acct: Option<&str>, target: InboundTarget, kind: MsgKind, secure: bool| {
            let m = inbound(
                from,
                &format!("n{from}"),
                acct,
                secure,
                target,
                kind,
                "USERINFO user1",
            );
            let id = m.id;
            fake.deliver(m);
            id
        };
    send(21, Some("admin"), to_pseudo.clone(), MsgKind::Notice, false); // NOTICE
    send(22, None, to_pseudo.clone(), MsgKind::Privmsg, false); // no account
    send(
        23,
        Some("nobody"),
        to_pseudo.clone(),
        MsgKind::Privmsg,
        false,
    ); // not permitted
    send(
        24,
        Some("admin"),
        InboundTarget::Channel("#c".into()),
        MsgKind::Privmsg,
        false,
    ); // channel
    send(
        25,
        Some("admin"),
        InboundTarget::Channel("#nosuch".into()),
        MsgKind::Privmsg,
        false,
    );
    send(
        26,
        Some("admin"),
        InboundTarget::Pseudo(SessionId(0xBAD)),
        MsgKind::Privmsg,
        false,
    ); // unknown pseudo
    let unknown_stealth = send(
        27,
        Some("admin"),
        InboundTarget::Stealth("debug".into()),
        MsgKind::Privmsg,
        true,
    );
    let ok = send(
        28,
        Some("admin"),
        to_pseudo.clone(),
        MsgKind::Privmsg,
        false,
    );
    let _ = ok;
    until("permitted answered", || !messages_to(&fake, 28).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    for who in [21, 22, 23, 24, 25, 26, 27] {
        assert!(
            messages_to(&fake, who).is_empty(),
            "sender {who} was answered"
        );
    }
    // This pseudo module has no stealth name: the name is unknown.
    assert_eq!(directed_reply(&fake, unknown_stealth), vec![false]);
    // The answer comes from the pseudo-user as a NOTICE.
    for r in messages_to(&fake, 28) {
        assert!(
            matches!(r, Action::Message { source: Source::Pseudo(s), kind: MsgKind::Notice, .. } if s == ps),
            "{r:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// API end to end (the real binary on the fake backend).
// ---------------------------------------------------------------------------------------------------------------------

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn fast_hash(token: &str) -> String {
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(token.as_bytes(), b"sectestsalt12345")
        .unwrap()
        .to_string()
}

const OPS: &str = "ops-token-1";
const DBG: &str = "debug-only-token-2";
const RO: &str = "read-only-token-3";

fn write_api_config(port: u16) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-sec-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    std::fs::write(
        dir.join("modules/debug.toml"),
        "presence = \"stealth\"\nstealth_names = [\"debug\"]\npermit_user = []\n",
    )
    .unwrap();
    let text = format!(
        r#"[member]
name = "uworld.undernet.org"
id = 900
cert = "member.crt"
key = "member.key"
network_config = "network.toml"
backend = "fake"

[logging]
default = "info"
[[logging.sink]]
kind = "console"
format = "text"

[api]
bind = "127.0.0.1:{port}"
[[api.token]]
name = "ops"
hash = "{ops}"
modules = ["*", "core"]
access = "write"
[[api.token]]
name = "dbg"
hash = "{dbg}"
modules = ["debug"]
access = "write"
[[api.token]]
name = "ro"
hash = "{ro}"
modules = ["*", "core"]
access = "read"

[upgrade]
max_freeze_ms = 500

[[module]]
instance = "debug"
kind = "debug"
config = "modules/debug.toml"
"#,
        ops = fast_hash(OPS),
        dbg = fast_hash(DBG),
        ro = fast_hash(RO),
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, text).unwrap();
    path
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_daemon(path: &Path) -> Daemon {
    Daemon(
        Command::new(BIN)
            .args(["run", "--config", path.to_str().unwrap()])
            .env("RUSTWORLD_ALLOW_FAKE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// One raw HTTP/1.1 request (no client-side path normalisation); returns the status code and the body.
async fn raw(
    port: u16,
    method: &str,
    path: &str,
    auth: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(a) = auth {
        req.push_str(&format!("Authorization: {a}\r\n"));
    }
    match body {
        Some(b) => req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        )),
        None => req.push_str("Content-Length: 0\r\n\r\n"),
    }
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .strip_prefix("HTTP/1.1 ")
        .and_then(|r| r.get(..3))
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no status line for {method} {path}: {text:?}"));
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
    (status, body)
}

fn bearer(t: &str) -> String {
    format!("Bearer {t}")
}

async fn wait_up(daemon: &mut Daemon, port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Ok(mut s)) = tokio::time::timeout(
            Duration::from_secs(1),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        {
            drop(s.shutdown().await);
            let (code, _) = raw(port, "GET", "/healthz", None, None).await;
            if code == 200 {
                return;
            }
        }
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon exited early"
        );
        assert!(tokio::time::Instant::now() < deadline, "API not up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every `/api/core/*` route as (method, path, body).
fn core_routes() -> Vec<(&'static str, &'static str, Option<&'static str>)> {
    vec![
        ("GET", "/api/core/status", None),
        ("GET", "/api/core/modules", None),
        ("GET", "/api/core/log/levels", None),
        ("POST", "/api/core/modules/debug/load", None),
        ("POST", "/api/core/modules/debug/unload", None),
        ("POST", "/api/core/modules/debug/reload", None),
        ("POST", "/api/core/modules/debug/reload-config", None),
        ("POST", "/api/core/rehash", None),
        (
            "PUT",
            "/api/core/log/levels/rustworld::core",
            Some(r#"{"level":"debug"}"#),
        ),
        ("POST", "/api/core/upgrade", None),
        ("POST", "/api/core/shutdown", Some(r#"{"reason":"attack"}"#)),
    ]
}

/// HTTP API tokens are limited by scope and method, and path tricks never widen a token's access.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_tokens_scopes_methods_and_path_tricks() {
    let port = free_port();
    let path = write_api_config(port);
    let mut daemon = spawn_daemon(&path);
    wait_up(&mut daemon, port).await;

    // Public probes need no token.
    assert_eq!(raw(port, "GET", "/healthz", None, None).await.0, 200);
    assert_ne!(raw(port, "GET", "/readyz", None, None).await.0, 401);

    for (method, path, body) in core_routes() {
        // No token, a wrong token, a malformed header, a token in the query string: always 401.
        assert_eq!(
            raw(port, method, path, None, body).await.0,
            401,
            "{method} {path} without a token"
        );
        assert_eq!(
            raw(port, method, path, Some(&bearer("wrong")), body)
                .await
                .0,
            401,
            "{method} {path} wrong token"
        );
        assert_eq!(
            raw(port, method, path, Some("Bearer"), body).await.0,
            401,
            "{method} {path} empty bearer"
        );
        assert_eq!(
            raw(port, method, path, Some("Basic b3BzOm9wcw=="), body)
                .await
                .0,
            401,
            "{method} {path} basic auth"
        );
        assert_eq!(
            raw(port, method, path, Some(OPS), body).await.0,
            401,
            "{method} {path} token without scheme"
        );
        let q = format!("{path}?token={OPS}&access_token={OPS}");
        assert_eq!(
            raw(port, method, &q, None, body).await.0,
            401,
            "{method} {path} token in query"
        );
        // A token scoped to the debug module is forbidden on every core route.
        assert_eq!(
            raw(port, method, path, Some(&bearer(DBG)), body).await.0,
            403,
            "{method} {path} with the debug token"
        );
    }
    // A read token reads core but cannot change anything.
    for (method, path, body) in core_routes() {
        let (code, _) = raw(port, method, path, Some(&bearer(RO)), body).await;
        if method == "GET" {
            assert_eq!(code, 200, "{method} {path} with a read token");
        } else {
            assert_eq!(code, 403, "{method} {path} with a read token");
        }
    }
    // None of the above changed anything: the daemon still runs and the ops token still works.
    assert!(daemon.0.try_wait().unwrap().is_none(), "daemon died");
    let (code, body) = raw(port, "GET", "/api/core/status", Some(&bearer(OPS)), None).await;
    assert_eq!(code, 200, "{body}");
    let (_, mods) = raw(port, "GET", "/api/core/modules", Some(&bearer(OPS)), None).await;
    assert!(mods.contains("debug") && mods.contains("running"), "{mods}");

    // mod.debug routes: GET only.
    for p in [
        "/api/debug/servers",
        "/api/debug/netconfig",
        "/api/debug/user/nobody",
        "/api/debug/channel/%23x",
    ] {
        assert_eq!(
            raw(port, "GET", p, None, None).await.0,
            401,
            "GET {p} without a token"
        );
        let (code, _) = raw(port, "GET", p, Some(&bearer(DBG)), None).await;
        assert!(code == 200 || code == 404, "GET {p}: {code}");
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            for token in [DBG, OPS] {
                let (code, _) = raw(port, method, p, Some(&bearer(token)), Some("{}")).await;
                assert_eq!(code, 405, "{method} {p} with a write token");
            }
            let (code, _) = raw(port, method, p, Some(&bearer(RO)), Some("{}")).await;
            assert!(
                !(200..300).contains(&code),
                "{method} {p} with a read token: {code}"
            );
        }
    }
    // A module that does not exist, and a module the token is not scoped to.
    let (code, _) = raw(port, "GET", "/api/nosuch/x", Some(&bearer(DBG)), None).await;
    assert!(code == 403 || code == 404, "{code}");

    // Path tricks must never turn a debug-scoped (or missing) token into core access.
    let tricks = [
        "//api/core/status",
        "/api//core/status",
        "/api/CORE/status",
        "/API/core/status",
        "/api/%63ore/status",
        "/api/%43ORE/status",
        "/api/core%2Fstatus",
        "/api/core%2fstatus",
        "/api/./core/status",
        "/api/core/./status",
        "/api/core/status/",
        "/api/core/status%00",
        "/api/core/status;x=1",
        "/api/core/status#frag",
        "/api/debug/../core/status",
        "/api/debug/%2e%2e/core/status",
        "/api/debug/%2e%2e%2fcore/status",
        "/api/debug%2f..%2fcore/status",
        "/api/debug/..%2fcore%2fstatus",
        "/api/debug/user/..%2f..%2fcore%2fstatus",
        "/api/core/modules/debug/%75nload",
        "/api/%2e%2e/api/core/status",
        "/api/core/status?/../",
        "/api/ core/status",
        "/api/core\\status",
        "/api/c%6fre/status",
        "/api/core%00/status",
        "/api/core%20/status",
        "/api/%e2%80%8bcore/status",
        "/%61pi/core/status",
        "/healthz/../api/core/status",
    ];
    for t in tricks {
        for token in [Some(bearer(DBG)), None] {
            for method in ["GET", "POST"] {
                let (code, body) = raw(port, method, t, token.as_deref(), None).await;
                assert!(
                    !(200..300).contains(&code),
                    "{method} {t} with {} answered {code}: {body}",
                    if token.is_some() {
                        "the debug token"
                    } else {
                        "no token"
                    }
                );
            }
        }
    }
    // The tricks did not shut anything down or unload debug.
    assert!(daemon.0.try_wait().unwrap().is_none(), "daemon died");
    let (_, mods) = raw(port, "GET", "/api/core/modules", Some(&bearer(OPS)), None).await;
    assert!(mods.contains("running"), "{mods}");
}
