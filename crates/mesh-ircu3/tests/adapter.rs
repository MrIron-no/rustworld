//! The ircu3 adapter against an in-process ircu3 mesh (`support.rs`): hubs h1 and h2 and the service member x, the
//! adapter under test, linked to h1. Clients are real IRC connections on h2.
#![allow(clippy::unwrap_used)]

mod support;

use std::time::Duration;

use ircu3_core::service::{Scope, ServiceGrant};
use rustworld_mesh::{
    Action, ActionId, InboundTarget, MeshCommand, MeshHandle, MeshUpdate, MessageId, MsgKind,
    MsgTarget, Outcome, PseudoSpec, QueryId, SessionId, Source, UserOpMode,
};
use support::*;

const GRANT: &[Scope] = &[
    Scope::Pseudo,
    Scope::ServerNotice,
    Scope::ChannelMode,
    Scope::ChannelOpmode,
    Scope::ChannelClearmode,
    Scope::Wallops,
    Scope::UserKill,
    Scope::Gline,
    Scope::AccountSet,
];

async fn new_session(mesh: &MeshHandle) -> SessionId {
    let (reply, rx) = tokio::sync::oneshot::channel();
    mesh.commands
        .send(MeshCommand::NewSession { reply })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .expect("NewSession answered")
        .unwrap()
}

async fn submit(mesh: &MeshHandle, id: u64, action: Action) {
    mesh.commands
        .send(MeshCommand::Submit {
            id: ActionId(id),
            action,
        })
        .await
        .unwrap();
}

async fn outcome(updates: &Updates, id: u64) -> Outcome {
    match updates
        .wait(
            &format!("outcome {id}"),
            |u| matches!(u, MeshUpdate::Outcome { id: i, .. } if *i == ActionId(id)),
        )
        .await
    {
        MeshUpdate::Outcome { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}

async fn act(mesh: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
    submit(mesh, id, action).await;
    outcome(updates, id).await
}

fn spec(session: SessionId, nick: &str, umodes: &str) -> PseudoSpec {
    PseudoSpec {
        tls: true,
        session,
        nick: nick.into(),
        ident: "bot".into(),
        host: "services.testnet".into(),
        realname: "Bot".into(),
        umodes: umodes.into(),
        ip: None,
        account: None,
    }
}

/// The adapter linked: `Linked` then a `Snapshot` came first.
async fn linked(updates: &Updates) {
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    let all = updates.snapshot();
    assert!(
        matches!(all[0], MeshUpdate::Linked),
        "{:?}",
        updates.kinds()
    );
    assert!(
        matches!(all[1], MeshUpdate::Snapshot { .. }),
        "{:?}",
        updates.kinds()
    );
}

/// Waits for a `Live` whose state satisfies `f`.
async fn live_where(updates: &Updates, what: &str, f: impl Fn(&rustworld_mesh::State) -> bool) {
    updates
        .wait(
            what,
            |u| matches!(u, MeshUpdate::Live { state, .. } if f(state)),
        )
        .await;
}

/// The index of the first update that satisfies `f`.
fn index_of(updates: &Updates, f: impl Fn(&MeshUpdate) -> bool) -> Option<usize> {
    updates.snapshot().iter().position(f)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_updates_and_every_action_reach_ircu3() {
    let mesh = Mesh::start().await;
    let (handle, status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(GRANT)).await;
    linked(&updates).await;
    let scopes = status.grant_scopes().expect("grant known at Ready");
    assert!(scopes.contains("pseudo") && scopes.contains("gline"));
    assert!(!scopes.contains("broadcast"));

    // Introduce + Join: the pseudo-user and a client's join appear in `Live` updates.
    let bot = new_session(&handle).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            1,
            Action::Introduce(spec(bot, "Bot", "+iko"))
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "Bot live", |s| s.users.contains_key(&bot)).await;
    // The act's own `Live` came before its outcome.
    let live = index_of(
        &updates,
        |u| matches!(u, MeshUpdate::Live { state, .. } if state.users.contains_key(&bot)),
    );
    let confirmed = index_of(
        &updates,
        |u| matches!(u, MeshUpdate::Outcome { id, .. } if *id == ActionId(1)),
    );
    assert!(live < confirmed, "{:?}", updates.kinds());
    let (alice_conn, alice) = client(&mesh.h2, 1, "alice").await;
    say(&mesh.h2, alice_conn, "JOIN #chan").await;
    say(&mesh.h2, alice_conn, "MODE alice +w").await;
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            Action::Join {
                session: bot,
                channel: "#chan".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "both on #chan", |s| {
        s.channels
            .get("#chan")
            .is_some_and(|c| c.members.contains_key(&bot) && c.members.contains_key(&alice))
    })
    .await;
    // The pseudo-user's `+o` is ircu3's shown operator mode (no operator grant), `+ik` kept.
    let bot_user = ask(&mesh.h2, move |h: &mut TestHub, _| {
        h.server.state().users.get(&bot).cloned()
    })
    .await
    .expect("Bot on h2");
    assert!(bot_user.invisible && bot_user.umodes.chserv && bot_user.oper.is_none());
    assert!(bot_user.umodes.pseudo_oper && bot_user.shows_oper());

    // Message from a pseudo-user: confirmed at once, delivered to alice.
    assert_eq!(
        act(
            &handle,
            &updates,
            3,
            Action::Message {
                source: Source::Pseudo(bot),
                target: MsgTarget::User(alice),
                kind: MsgKind::Privmsg,
                text: "hi alice".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&mesh.h2, alice_conn, "PRIVMSG alice :hi alice").await;
    // A server notice.
    assert_eq!(
        act(
            &handle,
            &updates,
            4,
            Action::Message {
                source: Source::Server,
                target: MsgTarget::User(alice),
                kind: MsgKind::Notice,
                text: "server says".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(
        &mesh.h2,
        alice_conn,
        &format!(":{X_SERVER} NOTICE alice :server says"),
    )
    .await;
    // Server WALLOPS.
    assert_eq!(
        act(
            &handle,
            &updates,
            5,
            Action::Wallops {
                source: Source::Server,
                text: "wall".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&mesh.h2, alice_conn, "WALLOPS :* wall").await;

    // Server-sourced MODE, OPMODE, CLEARMODE (`server_act`).
    let chan = |f: fn(&ircu3_core::state::Channel) -> bool| {
        move |h: &mut TestHub| h.server.state().channels.get("#chan").is_some_and(f)
    };
    let mode = |modes: &str, args: Vec<String>| Action::Mode {
        source: Source::Server,
        channel: "#chan".into(),
        modes: modes.into(),
        args,
    };
    assert_eq!(
        act(&handle, &updates, 6, mode("+m", vec![])).await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h2, "#chan +m", chan(|c| c.modes.moderated)).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            7,
            Action::OpMode {
                source: Source::Server,
                channel: "#chan".into(),
                modes: "-o".into(),
                args: vec!["alice".into()]
            }
        )
        .await,
        Outcome::Confirmed
    );
    let alice_c = alice;
    wait_until(&mesh.h2, "alice deopped", move |h: &mut TestHub| {
        h.server
            .state()
            .channels
            .get("#chan")
            .is_some_and(|c| c.members.get(&alice_c).is_some_and(|m| !m.op))
    })
    .await;
    assert_eq!(
        act(
            &handle,
            &updates,
            8,
            Action::ClearMode {
                source: Source::Server,
                channel: "#chan".into(),
                modes: "m".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h2, "#chan -m", chan(|c| !c.modes.moderated)).await;
    // A mode string that does not parse is refused at once.
    assert_eq!(
        act(&handle, &updates, 9, mode("+o", vec!["nobody".into()])).await,
        Outcome::Refused("no such nick nobody".into())
    );

    // Inbound: a private message to the pseudo-user and a channel message.
    say(&mesh.h2, alice_conn, "PRIVMSG Bot :hello bot").await;
    let m = updates
        .wait(
            "private message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "hello bot"),
        )
        .await;
    let MeshUpdate::Message(m) = m else {
        unreachable!()
    };
    assert_eq!(m.target, InboundTarget::Pseudo(bot));
    assert_eq!((m.from, m.from_nick.as_str()), (alice, "alice"));
    assert_eq!(
        (m.kind, m.secure, m.from_account),
        (MsgKind::Privmsg, false, None)
    );
    say(&mesh.h2, alice_conn, "PRIVMSG #chan :hello chan").await;
    let m = updates
        .wait(
            "channel message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "hello chan"),
        )
        .await;
    let MeshUpdate::Message(m) = m else {
        unreachable!()
    };
    assert_eq!(m.target, InboundTarget::Channel("#chan".into()));
    // `nick@server` to the pseudo-user: secure.
    say(
        &mesh.h2,
        alice_conn,
        &format!("PRIVMSG Bot@{X_SERVER} :secure hi"),
    )
    .await;
    let m = updates
        .wait(
            "secure message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "secure hi"),
        )
        .await;
    let MeshUpdate::Message(m) = m else {
        unreachable!()
    };
    assert_eq!((m.target, m.secure), (InboundTarget::Pseudo(bot), true));

    // Stealth: `debug@x.testnet` is no pseudo-user → `Stealth("debug")`; unknown → 401 for the sender.
    say(
        &mesh.h2,
        alice_conn,
        &format!("PRIVMSG debug@{X_SERVER} :stealth hi"),
    )
    .await;
    let m = updates
        .wait(
            "stealth message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "stealth hi"),
        )
        .await;
    let MeshUpdate::Message(stealth) = m else {
        unreachable!()
    };
    assert_eq!(stealth.target, InboundTarget::Stealth("debug".into()));
    assert!(stealth.secure);
    assert_eq!((stealth.from, stealth.from_nick.as_str()), (alice, "alice"));
    assert_eq!(
        act(
            &handle,
            &updates,
            10,
            Action::DirectedReply {
                message: stealth.id,
                known: false
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&mesh.h2, alice_conn, " 401 alice ").await;
    // Known: answered, no numeric.
    say(
        &mesh.h2,
        alice_conn,
        &format!("PRIVMSG other@{X_SERVER} :stealth two"),
    )
    .await;
    let m = updates
        .wait(
            "stealth two",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "stealth two"),
        )
        .await;
    let MeshUpdate::Message(two) = m else {
        unreachable!()
    };
    assert_eq!(
        act(
            &handle,
            &updates,
            11,
            Action::DirectedReply {
                message: two.id,
                known: true
            }
        )
        .await,
        Outcome::Confirmed
    );
    // TAGMSG to a stealth name: ircu3 does not route it to the service (`commands/relay.rs`) but answers `401` at
    // once; the adapter declines a directed TAGMSG itself (`member.rs` unit tests). Either way, never a `402`.
    let (dave_conn, _) = client_with_caps(&mesh.h2, 3, "dave", &["message-tags"]).await;
    let tagmsg_ns = mesh.clock.now().mono_ns;
    say(&mesh.h2, dave_conn, &format!("TAGMSG debug@{X_SERVER}")).await;
    wait_line(&mesh.h2, dave_conn, &format!(" 401 dave debug@{X_SERVER} ")).await;
    assert!(
        updates
            .snapshot()
            .iter()
            .all(|u| !matches!(u, MeshUpdate::Message(m) if m.from_nick == "dave")),
        "{:?}",
        updates.kinds()
    );
    // A message id the adapter never gave out (or already answered).
    assert_eq!(
        act(
            &handle,
            &updates,
            12,
            Action::DirectedReply {
                message: MessageId(9999),
                known: true
            }
        )
        .await,
        Outcome::Refused("unknown message 9999".into())
    );
    // A registration check reply for a query never asked (registration checks need a `[[registration.check]]`
    // naming x and a client registering through it; the mapping of the reply is covered here).
    assert_eq!(
        act(
            &handle,
            &updates,
            13,
            Action::CheckReply {
                query: QueryId(77),
                reply: "OK".into()
            }
        )
        .await,
        Outcome::Refused("unknown query 77".into())
    );

    let (carol_conn, carol) = client(&mesh.h2, 2, "carol").await;
    // SubmitError → Refused at once: the grant has no `broadcast`.
    assert_eq!(
        act(
            &handle,
            &updates,
            15,
            Action::Message {
                source: Source::Pseudo(bot),
                target: MsgTarget::Broadcast,
                kind: MsgKind::Notice,
                text: "all".into()
            }
        )
        .await,
        Outcome::Refused("missing scope broadcast".into())
    );
    // A nick in use is refused with "nick" in the reason (the core retries with `<nick>_`).
    let dup = new_session(&handle).await;
    match act(
        &handle,
        &updates,
        16,
        Action::Introduce(spec(dup, "alice", "+i")),
    )
    .await
    {
        Outcome::Refused(r) => assert!(r.contains("nick"), "{r}"),
        o => panic!("{o:?}"),
    }

    // KILL and GLINE through the pseudo-user.
    assert_eq!(
        act(
            &handle,
            &updates,
            17,
            Action::Kill {
                source: Source::Pseudo(bot),
                target: carol,
                reason: "bye carol".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h2, "carol killed", move |h: &mut TestHub| {
        !h.server.state().users.contains_key(&carol) && h.closed.contains(&carol_conn)
    })
    .await;
    let expire_ms = mesh.clock.now().wall_ms + 60_000;
    assert_eq!(
        act(
            &handle,
            &updates,
            18,
            Action::Gline {
                source: Source::Pseudo(bot),
                mask: "*@bad.example".into(),
                reason: "bad".into(),
                expire_ms,
                lifetime_ms: None,
                active: Some(true)
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h2, "G-line on h2", |h: &mut TestHub| {
        !h.server.state().glines.is_empty()
    })
    .await;
    // AccountSet on alice.
    assert_eq!(
        act(
            &handle,
            &updates,
            19,
            Action::AccountSet {
                target: alice,
                account: "alice".into(),
                id: 42,
                flags: 0
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "alice's account live", move |s| {
        s.users
            .get(&alice)
            .is_some_and(|u| u.account.as_deref() == Some("alice"))
    })
    .await;

    // Quit: the pseudo-user leaves the live state.
    assert_eq!(
        act(
            &handle,
            &updates,
            20,
            Action::Quit {
                session: bot,
                reason: "done".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "Bot gone", |s| !s.users.contains_key(&bot)).await;
    // Past ircu3's 10 s directed-message expiry since dave's TAGMSG: still no `402`.
    let expiry = Duration::from_secs(11);
    let elapsed = Duration::from_nanos(mesh.clock.now().mono_ns.saturating_sub(tagmsg_ns));
    tokio::time::sleep(expiry.saturating_sub(elapsed)).await;
    let dave_lines = ask(&mesh.h2, move |h: &mut TestHub, _| h.lines(dave_conn)).await;
    assert!(
        dave_lines.iter().all(|l| !l.contains(" 402 ")),
        "{dave_lines:#?}"
    );

    // After `Linked`+`Snapshot`, the state comes in `Live`s only: each with hints unless `full`, and the final
    // frontier (diagnostic) known by the end.
    let all = updates.snapshot();
    let mut frontier = None;
    for u in &all[2..] {
        match u {
            MeshUpdate::Live {
                hints,
                full,
                frontier: f,
                ..
            } => {
                assert!(!hints.is_empty() || *full, "{:?}", updates.kinds());
                frontier = *f;
            }
            MeshUpdate::Snapshot { .. } => panic!("second snapshot: {:?}", updates.kinds()),
            MeshUpdate::Lost { reason } => panic!("lost: {reason}"),
            _ => {}
        }
    }
    assert!(frontier.is_some(), "{:?}", updates.kinds());
    assert_eq!(
        all.iter()
            .filter(|u| matches!(u, MeshUpdate::Linked))
            .count(),
        1
    );

    handle
        .commands
        .send(MeshCommand::Shutdown {
            reason: "test".into(),
        })
        .await
        .unwrap();
    mesh.stop();
}

/// Jupe, unjupe, G-line set and removal, and invite from a pseudo-user, observed in the live state. The service
/// pseudo-user holds no operator grant: the `gline` and `jupe` scopes are its authority.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pseudo_user_bans_and_invites_reach_the_live_state() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(&[Scope::Pseudo, Scope::Gline, Scope::Jupe]))
        .await;
    linked(&updates).await;
    let bot = new_session(&handle).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            1,
            Action::Introduce(spec(bot, "Bot", "+i"))
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "Bot live", |s| s.users.contains_key(&bot)).await;
    let pseudo = Source::Pseudo(bot);
    let expire_ms = mesh.clock.now().wall_ms + 60_000;

    // Unjupe of a server never juped: applied, creates nothing (checked once the jupe after it is live).
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            Action::Unjupe {
                source: pseudo.clone(),
                server: "never.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    // Jupe of a server that is not a mesh member: active in the live state.
    assert_eq!(
        act(
            &handle,
            &updates,
            3,
            Action::Jupe {
                source: pseudo.clone(),
                server: "old.example".into(),
                reason: "gone".into(),
                expire_ms
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "jupe active", |s| {
        s.jupes.get("old.example").is_some_and(|j| j.active)
    })
    .await;
    let last = last_state(&updates);
    assert!(
        !last.jupes.contains_key("never.example"),
        "{:?}",
        last.jupes
    );
    // Unjupe: inactive, reason and expiry unchanged.
    assert_eq!(
        act(
            &handle,
            &updates,
            4,
            Action::Unjupe {
                source: pseudo.clone(),
                server: "old.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "jupe inactive", |s| {
        s.jupes.get("old.example").is_some_and(|j| !j.active)
    })
    .await;
    let j = last_state(&updates).jupes["old.example"].clone();
    assert_eq!(
        (j.reason.as_str(), j.expire_ms, j.active),
        ("gone", expire_ms, false)
    );

    // G-line removal of a mask with no G-line: applied, creates nothing (checked once the G-line after it is live).
    let gline_of = |s: &rustworld_mesh::State, host: &str| {
        s.glines
            .values()
            .find(|g| g.host.as_deref() == Some(host))
            .cloned()
    };
    assert_eq!(
        act(
            &handle,
            &updates,
            5,
            Action::GlineRemove {
                source: pseudo.clone(),
                mask: "*@never.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    // G-line set: present and active.
    assert_eq!(
        act(
            &handle,
            &updates,
            6,
            Action::Gline {
                source: pseudo.clone(),
                mask: "*@bad.example".into(),
                reason: "bad".into(),
                expire_ms,
                lifetime_ms: None,
                active: Some(true)
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "G-line active", move |s| {
        gline_of(s, "bad.example").is_some_and(|g| g.active)
    })
    .await;
    assert!(gline_of(&last_state(&updates), "never.example").is_none());
    // G-line removal: present and inactive, reason and times unchanged.
    assert_eq!(
        act(
            &handle,
            &updates,
            7,
            Action::GlineRemove {
                source: pseudo.clone(),
                mask: "*@bad.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "G-line inactive", move |s| {
        gline_of(s, "bad.example").is_some_and(|g| !g.active)
    })
    .await;
    let g = gline_of(&last_state(&updates), "bad.example").unwrap();
    assert_eq!(
        (g.reason.as_str(), g.expire_ms, g.lifetime_ms, g.active),
        ("bad", expire_ms, expire_ms, false)
    );

    // Invite: the pseudo-user creates #rw (and so is its operator), then invites alice, who is not on it.
    let (_alice_conn, alice) = client(&mesh.h2, 1, "alice").await;
    assert_eq!(
        act(
            &handle,
            &updates,
            8,
            Action::Join {
                session: bot,
                channel: "#rw".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    assert_eq!(
        act(
            &handle,
            &updates,
            9,
            Action::Invite {
                source: pseudo.clone(),
                channel: "#rw".into(),
                target: alice
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "alice invited to #rw", move |s| {
        s.channels
            .get("#rw")
            .is_some_and(|c| c.invites.contains(&alice))
    })
    .await;

    handle
        .commands
        .send(MeshCommand::Shutdown {
            reason: "test".into(),
        })
        .await
        .unwrap();
    mesh.stop();
}

/// Every server-sourced act ircu3 offers besides the modes (`server_act`, `send_as_server` to a channel), observed in
/// the live state or by a client: no pseudo-user, the scopes are the authority.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_sourced_acts_reach_the_live_state() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(&[
        Scope::Pseudo,
        Scope::ServerNotice,
        Scope::UserKill,
        Scope::Gline,
        Scope::Jupe,
        Scope::ChannelKick,
        Scope::ChannelTopic,
        Scope::ChannelInvite,
    ]))
    .await;
    linked(&updates).await;
    let server = Source::Server;
    let expire_ms = mesh.clock.now().wall_ms + 60_000;

    // alice creates #rw (its operator), carol joins it.
    let (alice_conn, alice) = client(&mesh.h2, 1, "alice").await;
    let (carol_conn, carol) = client(&mesh.h2, 2, "carol").await;
    let (dave_conn, dave) = client(&mesh.h2, 3, "dave").await;
    say(&mesh.h2, alice_conn, "JOIN #rw").await;
    say(&mesh.h2, carol_conn, "JOIN #rw").await;
    live_where(&updates, "alice and carol on #rw", move |s| {
        s.channels
            .get("#rw")
            .is_some_and(|c| c.members.contains_key(&alice) && c.members.contains_key(&carol))
    })
    .await;

    // TOPIC.
    assert_eq!(
        act(
            &handle,
            &updates,
            1,
            Action::Topic {
                source: server.clone(),
                channel: "#rw".into(),
                text: "server topic".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "#rw topic", |s| {
        s.channels
            .get("#rw")
            .and_then(|c| c.topic.as_ref())
            .is_some_and(|t| t.text == "server topic")
    })
    .await;
    // KICK carol, then INVITE her back past nothing but the invite list.
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            Action::Kick {
                source: server.clone(),
                channel: "#rw".into(),
                target: carol,
                reason: "out".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "carol kicked", move |s| {
        s.channels
            .get("#rw")
            .is_some_and(|c| !c.members.contains_key(&carol))
    })
    .await;
    assert_eq!(
        act(
            &handle,
            &updates,
            3,
            Action::Invite {
                source: server.clone(),
                channel: "#rw".into(),
                target: carol
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "carol invited", move |s| {
        s.channels
            .get("#rw")
            .is_some_and(|c| c.invites.contains(&carol))
    })
    .await;
    // A server notice to a channel.
    assert_eq!(
        act(
            &handle,
            &updates,
            4,
            Action::Message {
                source: server.clone(),
                target: MsgTarget::Channel("#rw".into()),
                kind: MsgKind::Notice,
                text: "to the channel".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&mesh.h2, alice_conn, "NOTICE #rw :to the channel").await;
    // KILL dave.
    assert_eq!(
        act(
            &handle,
            &updates,
            5,
            Action::Kill {
                source: server.clone(),
                target: dave,
                reason: "bye dave".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "dave killed", move |s| {
        !s.users.contains_key(&dave)
    })
    .await;
    wait_until(
        &mesh.h2,
        "dave's connection closed",
        move |h: &mut TestHub| h.closed.contains(&dave_conn),
    )
    .await;

    // G-line set (the lifetime defaults to the expiry), then removed: inactive, reason and times kept.
    let gline_of = |s: &rustworld_mesh::State, host: &str| {
        s.glines
            .values()
            .find(|g| g.host.as_deref() == Some(host))
            .cloned()
    };
    assert_eq!(
        act(
            &handle,
            &updates,
            6,
            Action::Gline {
                source: server.clone(),
                mask: "*@bad.example".into(),
                reason: "bad".into(),
                expire_ms,
                lifetime_ms: None,
                active: Some(true)
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "G-line active", move |s| {
        gline_of(s, "bad.example").is_some_and(|g| g.active)
    })
    .await;
    assert_eq!(
        act(
            &handle,
            &updates,
            7,
            Action::GlineRemove {
                source: server.clone(),
                mask: "*@bad.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "G-line inactive", move |s| {
        gline_of(s, "bad.example").is_some_and(|g| !g.active)
    })
    .await;
    let g = gline_of(&last_state(&updates), "bad.example").unwrap();
    assert_eq!(
        (g.reason.as_str(), g.expire_ms, g.lifetime_ms, g.active),
        ("bad", expire_ms, expire_ms, false)
    );

    // Unjupe of a server never juped creates nothing; jupe, then unjupe: inactive, reason and expiry kept.
    assert_eq!(
        act(
            &handle,
            &updates,
            8,
            Action::Unjupe {
                source: server.clone(),
                server: "never.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    assert_eq!(
        act(
            &handle,
            &updates,
            9,
            Action::Jupe {
                source: server.clone(),
                server: "old.example".into(),
                reason: "gone".into(),
                expire_ms
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "jupe active", |s| {
        s.jupes.get("old.example").is_some_and(|j| j.active)
    })
    .await;
    assert!(!last_state(&updates).jupes.contains_key("never.example"));
    assert_eq!(
        act(
            &handle,
            &updates,
            10,
            Action::Unjupe {
                source: server.clone(),
                server: "old.example".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "jupe inactive", |s| {
        s.jupes.get("old.example").is_some_and(|j| !j.active)
    })
    .await;
    let j = last_state(&updates).jupes["old.example"].clone();
    assert_eq!(
        (j.reason.as_str(), j.expire_ms, j.active),
        ("gone", expire_ms, false)
    );

    // ircu3 still refuses what IRCu forbids: a channel service (`+k`) is never killed.
    let bot = new_session(&handle).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            11,
            Action::Introduce(spec(bot, "Bot", "+k"))
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "Bot live", move |s| s.users.contains_key(&bot)).await;
    match act(
        &handle,
        &updates,
        12,
        Action::Kill {
            source: server,
            target: bot,
            reason: "no".into(),
        },
    )
    .await
    {
        Outcome::Refused(_) => {}
        o => panic!("{o:?}"),
    }

    handle
        .commands
        .send(MeshCommand::Shutdown {
            reason: "test".into(),
        })
        .await
        .unwrap();
    mesh.stop();
}

/// The state of the latest `Live` (or `Snapshot`) received.
fn last_state(updates: &Updates) -> std::sync::Arc<rustworld_mesh::State> {
    updates
        .snapshot()
        .iter()
        .rev()
        .find_map(|u| match u {
            MeshUpdate::Live { state, .. } | MeshUpdate::Snapshot { state } => Some(state.clone()),
            _ => None,
        })
        .unwrap()
}

/// A user `OPMODE` from the member's server opers a client user with the class it names, re-classes the grant with
/// the next `Oper` (no class: the grant's first) and deopers; a class the grant does not list is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_opmodes_oper_re_class_and_deoper_a_user() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(ircu3_core::service::ServiceGrant {
        oper_classes: vec!["oper".into(), "admin".into()],
        ..grant(&[Scope::Pseudo, Scope::UserOpmode])
    })
    .await;
    linked(&updates).await;
    let (_conn, alice) = client(&mesh.h2, 1, "alice").await;
    live_where(&updates, "alice live", |s| s.users.contains_key(&alice)).await;
    let opmode = |mode| Action::UserOpMode {
        target: alice,
        mode,
    };
    match act(
        &handle,
        &updates,
        1,
        opmode(UserOpMode::Oper {
            class: Some("helper".into()),
        }),
    )
    .await
    {
        Outcome::Refused(r) => assert!(r.contains("operator class not granted"), "{r}"),
        other => panic!("a class not granted: {other:?}"),
    }
    let operator_of = |want: &'static str| {
        move |s: &ircu3_core::state::State| {
            s.users.get(&alice).is_some_and(|u| {
                matches!(&u.oper, Some(ircu3_core::oper::OperGrant::ServiceMember { class, .. }) if class == want)
            })
        }
    };
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            opmode(UserOpMode::Oper {
                class: Some("admin".into())
            })
        )
        .await,
        Outcome::Confirmed
    );
    live_where(
        &updates,
        "alice an operator of class admin",
        operator_of("admin"),
    )
    .await;
    assert_eq!(
        act(
            &handle,
            &updates,
            3,
            opmode(UserOpMode::Oper { class: None })
        )
        .await,
        Outcome::Confirmed
    );
    live_where(&updates, "alice re-classed to oper", operator_of("oper")).await;
    assert_eq!(
        act(&handle, &updates, 4, opmode(UserOpMode::Deoper)).await,
        Outcome::Confirmed
    );
    live_where(&updates, "alice no operator", |s| {
        s.users.get(&alice).is_some_and(|u| u.oper.is_none())
    })
    .await;
    mesh.stop();
}

/// An action submitted before the member is ready is held, not refused, and goes through once ircu3 is ready.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_submitted_before_ready_goes_through_once_ready() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    // No grant is signed yet, so ircu3 cannot take the introduction.
    let bot = new_session(&handle).await;
    submit(&handle, 1, Action::Introduce(spec(bot, "Early", "+i"))).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        index_of(&updates, |u| matches!(u, MeshUpdate::Outcome { .. })).is_none(),
        "{:?}",
        updates.kinds()
    );
    mesh.sign(grant(&[Scope::Pseudo])).await;
    linked(&updates).await;
    assert_eq!(outcome(&updates, 1).await, Outcome::Confirmed);
    live_where(&updates, "Early live", |s| s.users.contains_key(&bot)).await;
    mesh.stop();
}

/// An introduce with `+o` sets ircu3's `pseudo_oper`: every server shows the pseudo-user as an operator, without an
/// operator grant. Without `o` in the grant's `umodes` ircu3 refuses the introduction. Every pseudo-user is `+z`
/// unless its spec opts out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_introduce_with_o_shows_the_pseudo_user_as_an_operator_and_tls_by_default() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(&[Scope::Pseudo])).await;
    linked(&updates).await;
    let oper = new_session(&handle).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            1,
            Action::Introduce(spec(oper, "Oper", "+o"))
        )
        .await,
        Outcome::Confirmed
    );
    let plain = new_session(&handle).await;
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            Action::Introduce(PseudoSpec {
                tls: false,
                ..spec(plain, "Plain", "+i")
            })
        )
        .await,
        Outcome::Confirmed
    );
    let users = ask(&mesh.h2, move |h: &mut TestHub, _| {
        let users = &h.server.state().users;
        (users.get(&oper).cloned(), users.get(&plain).cloned())
    })
    .await;
    let (oper_user, plain_user) = (users.0.expect("Oper on h2"), users.1.expect("Plain on h2"));
    assert!(oper_user.umodes.pseudo_oper && oper_user.shows_oper() && oper_user.oper.is_none());
    assert!(!plain_user.umodes.pseudo_oper && !plain_user.shows_oper());
    // A pseudo-user is shown as a TLS user (`+z`) unless its spec opts out.
    assert!(oper_user.umodes.tls, "+z by default");
    assert!(!plain_user.umodes.tls, "opted out");
    mesh.stop();

    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(ServiceGrant {
        umodes: "ik".into(),
        ..grant(&[Scope::Pseudo])
    })
    .await;
    linked(&updates).await;
    let oper = new_session(&handle).await;
    let refused = act(
        &handle,
        &updates,
        1,
        Action::Introduce(spec(oper, "Oper", "+o")),
    )
    .await;
    assert!(
        matches!(&refused, Outcome::Refused(r) if r.contains("user mode")),
        "{refused:?}"
    );
    mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_loss_is_reported_as_lost() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    mesh.sign(grant(&[Scope::Pseudo])).await;
    linked(&updates).await;
    // h1, x's only hub, goes away.
    mesh.h1.stop();
    let lost = tokio::time::timeout(
        Duration::from_secs(15),
        updates.wait("Lost", |u| matches!(u, MeshUpdate::Lost { .. })),
    )
    .await
    .expect("Lost within 15 s");
    assert!(
        matches!(&lost, MeshUpdate::Lost { reason } if reason == "no hub link"),
        "{lost:?}"
    );
    mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_with_sasl_answer_is_refused() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, closed) = Updates::collect(handle.updates);
    mesh.sign(grant(&[Scope::Pseudo, Scope::SaslAnswer])).await;
    let reason = "sasl.answer is not supported by RustWorld";
    updates
        .wait(
            "Lost",
            |u| matches!(u, MeshUpdate::Lost { reason: r } if r == reason),
        )
        .await;
    let all = updates.snapshot();
    assert!(
        all.iter()
            .any(|u| matches!(u, MeshUpdate::Warning(w) if w == reason)),
        "{:?}",
        updates.kinds()
    );
    assert!(
        !all.iter().any(|u| matches!(u, MeshUpdate::Linked)),
        "{:?}",
        updates.kinds()
    );
    // The adapter stopped: the update channel closes.
    for _ in 0..100 {
        if *closed.lock().unwrap() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(*closed.lock().unwrap(), "update channel still open");
    mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_adapter_never_blocks_on_an_undrained_receiver() {
    let mesh = Mesh::start().await;
    // Capacity 2: `Linked` and the `Snapshot` fill it; nobody reads.
    let (mut handle, _status) = start_adapter(&mesh, 2);
    mesh.sign(grant(&[Scope::Pseudo])).await;
    wait_until(&mesh.h1, "x linked", |h: &mut TestHub| {
        h.server
            .node()
            .linked_peers()
            .contains(&ircu3_core::ids::ServerId(X_ID))
    })
    .await;
    // Fill the channel (wait until `Linked` and `Snapshot` are in it), without reading.
    for _ in 0..300 {
        if handle.updates.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(handle.updates.len(), 2);
    // Pseudo-users come and go: each change makes `Live`s, every outcome an update; all are buffered.
    let mut sessions = Vec::new();
    for i in 0..3u64 {
        let s = new_session(&handle).await;
        sessions.push(s);
        submit(
            &handle,
            i,
            Action::Introduce(spec(s, &format!("Bot{i}"), "+i")),
        )
        .await;
    }
    for (i, s) in sessions.iter().enumerate() {
        let s = *s;
        wait_until(
            &mesh.h2,
            &format!("Bot{i} on h2"),
            move |h: &mut TestHub| h.server.state().users.contains_key(&s),
        )
        .await;
    }
    // Several seconds of history while the channel stays full; the command path still answers at once.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let s = tokio::time::timeout(Duration::from_secs(5), new_session(&handle))
        .await
        .expect("NewSession answered while the update channel is full");
    assert!(!sessions.contains(&s));

    // Drain: everything arrives in order, the buffered live states coalesced.
    let mut got = Vec::new();
    while let Ok(Some(u)) =
        tokio::time::timeout(Duration::from_secs(3), handle.updates.recv()).await
    {
        got.push(u);
    }
    assert!(matches!(got[0], MeshUpdate::Linked));
    assert!(matches!(got[1], MeshUpdate::Snapshot { .. }));
    let outcomes = got
        .iter()
        .filter(|u| {
            matches!(
                u,
                MeshUpdate::Outcome {
                    outcome: Outcome::Confirmed,
                    ..
                }
            )
        })
        .count();
    assert_eq!(outcomes, 3);
    let last_state = got
        .iter()
        .rev()
        .find_map(|u| match u {
            MeshUpdate::Live { state, .. } | MeshUpdate::Snapshot { state } => Some(state.clone()),
            _ => None,
        })
        .unwrap();
    for s in &sessions {
        assert!(last_state.users.contains_key(s));
    }
    mesh.stop();
}
