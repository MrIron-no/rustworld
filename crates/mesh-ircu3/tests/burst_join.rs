//! A pseudo-user's burst join reaches the network: it is a member of the channel with op, the channel has the modes
//! asked for, and an existing channel keeps its TS. Without `channel.burst` in the grant it is refused.
#![allow(clippy::unwrap_used)]

mod support;

use ircu3_core::service::Scope;
use rustworld_mesh::{
    Action, ActionId, MeshCommand, MeshHandle, MeshUpdate, Outcome, PseudoSpec, SessionId,
};
use support::*;

async fn act(commands: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
    commands
        .commands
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

/// The adapter linked with `scopes`, and a pseudo-user `Bot` introduced: the handle, the updates and the session.
async fn linked_with_bot(mesh: &Mesh, scopes: &[Scope]) -> (MeshHandle, Updates, SessionId) {
    let (handle, _status) = start_adapter(mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };
    mesh.sign(grant(scopes)).await;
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
    wait_until(&mesh.h1, "Bot on h1", move |h: &mut TestHub| {
        h.server.state().users.contains_key(&bot)
    })
    .await;
    (handle, updates, bot)
}

fn burst_join(session: SessionId, channel: &str, modes: &str) -> Action {
    Action::BurstJoin {
        session,
        channel: channel.into(),
        ts: None,
        modes: modes.into(),
        args: Vec::new(),
        op: true,
        voice: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_join_puts_the_pseudo_user_in_opped_with_the_modes() {
    let mesh = Mesh::start().await;
    let (handle, updates, bot) =
        linked_with_bot(&mesh, &[Scope::Pseudo, Scope::ChannelBurst]).await;

    // An existing channel: alice made it on h2. The bot joins it opped, the modes are added, the TS kept.
    let (alice_conn, alice) = client(&mesh.h2, 1, "alice").await;
    say(&mesh.h2, alice_conn, "JOIN #opers").await;
    wait_until(&mesh.h1, "#opers on h1", move |h: &mut TestHub| {
        h.server
            .state()
            .channels
            .get("#opers")
            .is_some_and(|c| c.members.contains_key(&alice))
    })
    .await;
    let created = ask(&mesh.h1, |h: &mut TestHub, _| {
        h.server.state().channels["#opers"].created
    })
    .await;
    assert_eq!(
        act(&handle, &updates, 2, burst_join(bot, "#opers", "+isn")).await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h1, "Bot opped in #opers", move |h: &mut TestHub| {
        let c = &h.server.state().channels["#opers"];
        c.members.get(&bot).is_some_and(|m| m.op)
            && c.modes.invite_only
            && c.modes.secret
            && c.modes.no_external
    })
    .await;
    let after = ask(&mesh.h1, |h: &mut TestHub, _| {
        h.server.state().channels["#opers"].created
    })
    .await;
    assert_eq!(after, created, "an existing channel keeps its TS");

    // A new channel: created with exactly the modes, the bot opped.
    assert_eq!(
        act(&handle, &updates, 3, burst_join(bot, "#new", "+nt")).await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h1, "#new", move |h: &mut TestHub| {
        h.server.state().channels.get("#new").is_some_and(|c| {
            c.members.get(&bot).is_some_and(|m| m.op)
                && c.modes.no_external
                && c.modes.topic_ops
                && !c.modes.secret
        })
    })
    .await;
    mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_join_without_channel_burst_is_refused() {
    let mesh = Mesh::start().await;
    let (handle, updates, bot) = linked_with_bot(&mesh, &[Scope::Pseudo]).await;
    assert!(matches!(
        act(&handle, &updates, 2, burst_join(bot, "#opers", "")).await,
        Outcome::Refused(_)
    ));
    mesh.stop();
}
