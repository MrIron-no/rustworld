//! A pseudo-user's `MsgKind::Wallchops` to a channel reaches the channel's operators only, as ircu3 renders a
//! `WALLCHOPS` (`NOTICE @#chan :@ text`), on the sender's own hub and on another. ircu3 asks neither membership nor op
//! of the sender: the bot here is in no channel.
#![allow(clippy::unwrap_used)]

mod support;

use ircu3_core::service::Scope;
use rustworld_mesh::{
    Action, ActionId, MeshCommand, MeshHandle, MeshUpdate, MsgKind, MsgTarget, Outcome, PseudoSpec,
    SessionId, Source,
};
use support::*;

async fn submit(handle: &MeshHandle, id: u64, action: Action) {
    handle
        .commands
        .send(MeshCommand::Submit {
            id: ActionId(id),
            action,
        })
        .await
        .unwrap();
}

async fn act(handle: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
    submit(handle, id, action).await;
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

fn message(bot: SessionId, target: MsgTarget, kind: MsgKind, text: &str) -> Action {
    Action::Message {
        source: Source::PseudoAct(bot),
        target,
        kind,
        text: text.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wallchops_reaches_the_channel_operators_only() {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(&[Scope::Pseudo])).await;
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    let (reply, rx) = tokio::sync::oneshot::channel();
    handle
        .commands
        .send(MeshCommand::NewSession { reply })
        .await
        .unwrap();
    let bot = rx.await.unwrap();
    let spec = PseudoSpec {
        tls: true,
        session: bot,
        nick: "Bot".into(),
        ident: "bot".into(),
        host: "services.testnet".into(),
        realname: "Bot".into(),
        umodes: "+i".into(),
        ip: None,
        account: None,
    };
    assert_eq!(
        act(&handle, &updates, 1, Action::Introduce(spec)).await,
        Outcome::Confirmed
    );

    // alice creates #ops on h1 (op); bob (h1) and carol (h2) join it without op, dave (h2) opped by alice.
    let (alice_conn, _) = client(&mesh.h1, 1, "alice").await;
    let (bob_conn, _) = client(&mesh.h1, 2, "bob").await;
    let (carol_conn, carol) = client(&mesh.h2, 3, "carol").await;
    let (dave_conn, dave) = client(&mesh.h2, 4, "dave").await;
    say(&mesh.h1, alice_conn, "JOIN #ops").await;
    wait_line(&mesh.h1, alice_conn, "JOIN").await;
    say(&mesh.h1, bob_conn, "JOIN #ops").await;
    say(&mesh.h2, carol_conn, "JOIN #ops").await;
    say(&mesh.h2, dave_conn, "JOIN #ops").await;
    wait_until(
        &mesh.h1,
        "carol and dave in #ops",
        move |h: &mut TestHub| {
            h.server
                .state()
                .channels
                .get("#ops")
                .is_some_and(|c| c.members.contains_key(&carol) && c.members.contains_key(&dave))
        },
    )
    .await;
    say(&mesh.h1, alice_conn, "MODE #ops +o dave").await;
    wait_until(&mesh.h2, "dave opped on h2", move |h: &mut TestHub| {
        h.server.state().channels["#ops"].members[&dave].op
    })
    .await;
    wait_until(&mesh.h1, "Bot on h1", move |h: &mut TestHub| {
        h.server.state().users.contains_key(&bot)
    })
    .await;

    let chan = || MsgTarget::Channel("#Ops".into());
    submit(
        &handle,
        2,
        message(bot, chan(), MsgKind::Wallchops, "for ops"),
    )
    .await;
    // A fence: a plain channel notice sent after it, which every member gets.
    submit(&handle, 3, message(bot, chan(), MsgKind::Notice, "for all")).await;
    wait_line(&mesh.h1, alice_conn, "NOTICE @#ops :@ for ops").await;
    wait_line(&mesh.h2, dave_conn, "NOTICE @#ops :@ for ops").await;
    for (hub, conn) in [(&mesh.h1, bob_conn), (&mesh.h2, carol_conn)] {
        wait_line(hub, conn, "for all").await;
        let lines = ask(hub, move |h: &mut TestHub, _| h.lines(conn)).await;
        assert!(
            !lines.iter().any(|l| l.contains("for ops")),
            "a plain member got the WALLCHOPS: {lines:#?}"
        );
    }
    mesh.stop();
}
