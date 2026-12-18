//! A member that leaves the network says goodbye on its links: after the core's `MeshCommand::Shutdown` the hubs split
//! it and its pseudo-users off at once, not after their stage 2 timer (180 s at the defaults), and
//! `Ircu3Status::stopped` reports the backend stopped.
#![allow(clippy::unwrap_used)]

mod support;

use std::time::Duration;

use ircu3_core::service::Scope;
use ircu3_service::types::ServerId as IrcServerId;
use rustworld_mesh::{Action, ActionId, MeshCommand, MeshUpdate, Outcome, PseudoSpec};
use support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_that_shuts_down_is_split_off_at_once() {
    let mesh = Mesh::start().await;
    let (handle, status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    let commands = handle.commands;
    mesh.sign(grant(&[Scope::Pseudo])).await;
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;

    let (reply, rx) = tokio::sync::oneshot::channel();
    commands
        .send(MeshCommand::NewSession { reply })
        .await
        .unwrap();
    let bot = rx.await.unwrap();
    commands
        .send(MeshCommand::Submit {
            id: ActionId(1),
            action: Action::Introduce(PseudoSpec {
                tls: true,
                session: bot,
                nick: "Bot".into(),
                ident: "bot".into(),
                host: "services.testnet".into(),
                realname: "Bot".into(),
                umodes: "+i".into(),
                ip: None,
                account: None,
            }),
        })
        .await
        .unwrap();
    let introduced = updates
        .wait(
            "introduced",
            |u| matches!(u, MeshUpdate::Outcome { id, .. } if *id == ActionId(1)),
        )
        .await;
    assert!(matches!(
        introduced,
        MeshUpdate::Outcome {
            outcome: Outcome::Confirmed,
            ..
        }
    ));
    wait_until(&mesh.h1, "Bot on h1", move |h: &mut TestHub| {
        h.server.state().users.contains_key(&bot)
    })
    .await;

    commands
        .send(MeshCommand::Shutdown {
            reason: "test".into(),
        })
        .await
        .unwrap();
    assert!(
        status.stopped(Duration::from_secs(5)).await,
        "the backend did not stop"
    );
    // Without the goodbye h1 would keep x and Bot as a soft split until its stage 2 timer.
    let x = IrcServerId(X_ID);
    wait_until(
        &mesh.h1,
        "x and Bot gone from h1",
        move |h: &mut TestHub| {
            !h.server.state().users.contains_key(&bot) && !h.server.shown().contains(&x)
        },
    )
    .await;
    mesh.stop();
}
