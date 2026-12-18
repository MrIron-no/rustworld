//! Freezing the ircu3 member for a hot upgrade and restoring it, against the in-process mesh of `support.rs`: in
//! another backend (the new process's side) and in place (the old process's rollback). The member keeps its
//! incarnation, so its pseudo-users stay on the network; its links are redialled.
#![allow(clippy::unwrap_used)]

mod support;

use std::time::Duration;

use ircu3_core::service::Scope;
use rustworld_mesh::{
    Action, ActionId, MeshCommand, MeshHandle, MeshUpdate, MsgKind, MsgTarget, Outcome, PseudoSpec,
    SessionId, Source,
};
use rustworld_mesh_ircu3::{FrozenMember, Ircu3Mesh, StartOptions};
use support::*;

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

async fn act(mesh: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
    mesh.commands
        .send(MeshCommand::Submit {
            id: ActionId(id),
            action,
        })
        .await
        .unwrap();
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

fn spec(session: SessionId, nick: &str) -> PseudoSpec {
    PseudoSpec {
        tls: true,
        session,
        nick: nick.into(),
        ident: "bot".into(),
        host: "services.testnet".into(),
        realname: "Bot".into(),
        umodes: "+i".into(),
        ip: None,
        account: None,
    }
}

fn snapshots(updates: &Updates) -> usize {
    updates
        .snapshot()
        .iter()
        .filter(|u| matches!(u, MeshUpdate::Snapshot { .. }))
        .count()
}

/// A linked member with pseudo-user `Bot` on `#chan`, which alice (a client on h2) shares.
struct Setup {
    mesh: Mesh,
    handle: MeshHandle,
    status: rustworld_mesh_ircu3::Ircu3Status,
    updates: Updates,
    bot: SessionId,
    alice_conn: ircu3_irc::server::ConnId,
    alice: SessionId,
}

async fn setup() -> Setup {
    let mesh = Mesh::start().await;
    let (handle, status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(&[Scope::Pseudo])).await;
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    let bot = new_session(&handle).await;
    assert_eq!(
        act(&handle, &updates, 1, Action::Introduce(spec(bot, "Bot"))).await,
        Outcome::Confirmed
    );
    let (alice_conn, alice) = client(&mesh.h2, 1, "alice").await;
    say(&mesh.h2, alice_conn, "JOIN #chan").await;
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
    wait_line(&mesh.h2, alice_conn, "JOIN #chan").await;
    Setup {
        mesh,
        handle,
        status,
        updates,
        bot,
        alice_conn,
        alice,
    }
}

/// Bot is in h2's state, and alice saw no QUIT.
async fn bot_stayed(s: &Setup) {
    let bot = s.bot;
    let on_h2 = ask(&s.mesh.h2, move |h: &mut TestHub, _| {
        h.server.state().users.contains_key(&bot)
    })
    .await;
    assert!(on_h2, "Bot is gone from h2");
    let conn = s.alice_conn;
    let lines = ask(&s.mesh.h2, move |h: &mut TestHub, _| h.lines(conn)).await;
    assert!(
        !lines.iter().any(|l| l.contains("QUIT")),
        "alice saw a QUIT: {lines:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frozen_member_restored_in_another_backend_keeps_its_pseudo_users() {
    let s = setup().await;
    let frozen = s.status.freeze().await.expect("freeze");
    // A second freeze is refused: the member is frozen already.
    assert!(s.status.freeze().await.is_err());
    // Through bytes, as between two processes.
    let bytes = frozen.to_bytes().unwrap();
    let frozen = FrozenMember::from_bytes(&bytes).unwrap();
    assert!(FrozenMember::from_bytes(&bytes[..bytes.len() / 2]).is_err());

    let prepared = Ircu3Mesh::prepare(
        &member_config(),
        &temp_dir(),
        StartOptions {
            connector: Some(s.mesh.connector()),
            ..StartOptions::default()
        },
    )
    .expect("prepare");
    let restored = prepared.restore(frozen).expect("restore");
    let (handle2, _status2) = restored.start();
    let (updates2, _) = Updates::collect(handle2.updates);
    let handle2 = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle2
    };
    // `Ready` comes again: `Linked`, then a `Snapshot` that still holds Bot under its session.
    let snap = updates2
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    assert!(
        matches!(updates2.snapshot()[0], MeshUpdate::Linked),
        "{:?}",
        updates2.kinds()
    );
    let MeshUpdate::Snapshot { state } = snap else {
        unreachable!()
    };
    assert_eq!(
        state.users.get(&s.bot).map(|u| u.nick.as_str()),
        Some("Bot")
    );

    // Bot speaks through the restored member at once.
    assert_eq!(
        act(
            &handle2,
            &updates2,
            3,
            Action::Message {
                source: Source::Pseudo(s.bot),
                target: MsgTarget::User(s.alice),
                kind: MsgKind::Privmsg,
                text: "still here".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&s.mesh.h2, s.alice_conn, "PRIVMSG alice :still here").await;
    // Past the peers' reachability timeout (2 s): the restored member's own timers keep it reachable.
    tokio::time::sleep(Duration::from_secs(3)).await;
    bot_stayed(&s).await;
    // The restored member is ready before it has a link (its node state says so), but links only once a hub link is
    // up: no `Linked` that a `Lost` takes back.
    assert!(
        !updates2
            .snapshot()
            .iter()
            .any(|u| matches!(u, MeshUpdate::Lost { .. })),
        "{:?}",
        updates2.kinds()
    );
    // A new pseudo-user gets a session that does not collide with Bot's.
    let other = new_session(&handle2).await;
    assert_ne!(other, s.bot);
    assert_eq!(
        act(
            &handle2,
            &updates2,
            4,
            Action::Introduce(spec(other, "Bot2"))
        )
        .await,
        Outcome::Confirmed
    );
    drop(s.handle);
    s.mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frozen_member_resumes_in_place() {
    let s = setup().await;
    let before = snapshots(&s.updates);
    let frozen = s.status.freeze().await.expect("freeze");
    // A command sent while frozen waits for the resume.
    let (reply, session) = tokio::sync::oneshot::channel();
    s.handle
        .commands
        .send(MeshCommand::NewSession { reply })
        .await
        .unwrap();
    s.status.resume(frozen.clone()).await.expect("resume");
    // Resuming a running member is refused.
    assert!(s.status.resume(frozen).await.is_err());
    let session = tokio::time::timeout(Duration::from_secs(10), session)
        .await
        .expect("NewSession answered after the resume")
        .unwrap();
    assert_ne!(session, s.bot);
    // The same update channel sees `Lost` (the member is unlinked until it redials), then `Linked` and a `Snapshot`
    // that still holds Bot.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while snapshots(&s.updates) < before + 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no Snapshot after the resume: {:?}",
            s.updates.kinds()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let all = s.updates.snapshot();
    let lost = all
        .iter()
        .position(|u| matches!(u, MeshUpdate::Lost { .. }))
        .expect("Lost after the resume");
    let relinked = all
        .iter()
        .rposition(|u| matches!(u, MeshUpdate::Linked))
        .unwrap();
    assert!(lost < relinked, "{:?}", s.updates.kinds());
    let MeshUpdate::Snapshot { state } = all
        .iter()
        .rev()
        .find(|u| matches!(u, MeshUpdate::Snapshot { .. }))
        .unwrap()
    else {
        unreachable!()
    };
    assert!(state.users.contains_key(&s.bot));
    assert_eq!(
        act(
            &s.handle,
            &s.updates,
            4,
            Action::Message {
                source: Source::Pseudo(s.bot),
                target: MsgTarget::User(s.alice),
                kind: MsgKind::Privmsg,
                text: "after the resume".into()
            }
        )
        .await,
        Outcome::Confirmed
    );
    wait_line(&s.mesh.h2, s.alice_conn, "PRIVMSG alice :after the resume").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    bot_stayed(&s).await;
    s.mesh.stop();
}
