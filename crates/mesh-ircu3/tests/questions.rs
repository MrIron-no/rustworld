//! Account lookups and `XQUERY`s through the adapter against the in-process ircu3 mesh: sent at once (`Confirmed`),
//! answered as `MeshUpdate::Answer` under the action's id. The test hubs have no policy backend, so a lookup is
//! `Unavailable`; an `XQUERY` to a server that is not on the network is refused at once; without the scopes both are.
#![allow(clippy::unwrap_used)]

mod support;

use ircu3_core::service::Scope;
use rustworld_mesh::{
    AccountLookupResult, Action, ActionId, Answer, MeshCommand, MeshHandle, MeshUpdate, Outcome,
};
use support::*;

async fn submit(handle: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
    handle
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

/// The adapter linked with `scopes`: its handle (commands only) and its updates.
async fn linked(mesh: &Mesh, scopes: &[Scope]) -> (MeshHandle, Updates) {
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
    (handle, updates)
}

fn lookup(name: &str) -> Action {
    Action::AccountLookup { name: name.into() }
}

fn xquery(target: &str) -> Action {
    Action::XQuery {
        target: target.into(),
        routing: "rw1".into(),
        query: "ISUSER +alice".into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lookup_without_a_policy_backend_is_unavailable() {
    let mesh = Mesh::start().await;
    let (handle, updates) = linked(
        &mesh,
        &[Scope::Pseudo, Scope::AccountLookup, Scope::QueryXquery],
    )
    .await;
    assert_eq!(
        submit(&handle, &updates, 1, lookup("alice")).await,
        Outcome::Confirmed
    );
    let answer = updates
        .wait(
            "the lookup's answer",
            |u| matches!(u, MeshUpdate::Answer { id, .. } if *id == ActionId(1)),
        )
        .await;
    assert!(
        matches!(
            answer,
            MeshUpdate::Answer {
                answer: Answer::Account(AccountLookupResult::Unavailable(_)),
                ..
            }
        ),
        "{answer:?}"
    );
    // An XQUERY to a server that is not on the network is refused at once; closing one never sent is harmless.
    assert!(matches!(
        submit(&handle, &updates, 2, xquery("nosuch.testnet")).await,
        Outcome::Refused(_)
    ));
    handle
        .commands
        .send(MeshCommand::XQueryDone { id: ActionId(2) })
        .await
        .unwrap();
    assert_eq!(
        submit(&handle, &updates, 3, lookup("bob")).await,
        Outcome::Confirmed
    );
    mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_need_their_scopes() {
    let mesh = Mesh::start().await;
    let (handle, updates) = linked(&mesh, &[Scope::Pseudo]).await;
    for (id, action, scope) in [
        (1, lookup("alice"), "account.lookup"),
        (2, xquery("h2"), "query.xquery"),
    ] {
        match submit(&handle, &updates, id, action).await {
            Outcome::Refused(reason) => assert!(reason.contains(scope), "{reason}"),
            other => panic!("{other:?}"),
        }
    }
    assert!(
        !updates
            .snapshot()
            .iter()
            .any(|u| matches!(u, MeshUpdate::Answer { .. }))
    );
    mesh.stop();
}
