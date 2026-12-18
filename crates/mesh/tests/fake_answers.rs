//! The fake mesh's answers to account lookups and `XQUERY`s, as scripted.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustworld_mesh::fake::{FakeMesh, NO_POLICY_BACKEND, OutcomePolicy};
use rustworld_mesh::*;
use tokio::sync::mpsc;

const X: &str = "channels.undernet.org";

async fn recv(rx: &mut mpsc::Receiver<MeshUpdate>) -> MeshUpdate {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for an update")
        .expect("update channel closed")
}

async fn assert_quiet(rx: &mut mpsc::Receiver<MeshUpdate>) {
    if let Ok(u) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
        panic!("unexpected update: {u:?}");
    }
}

async fn send(commands: &mpsc::Sender<MeshCommand>, command: MeshCommand) {
    commands.send(command).await.unwrap();
}

async fn submit(commands: &mpsc::Sender<MeshCommand>, id: u64, action: Action) {
    send(
        commands,
        MeshCommand::Submit {
            id: ActionId(id),
            action,
        },
    )
    .await;
}

/// The next update, which must be the outcome of `id`.
async fn outcome(rx: &mut mpsc::Receiver<MeshUpdate>, id: u64) -> Outcome {
    match recv(rx).await {
        MeshUpdate::Outcome { id: got, outcome } if got == ActionId(id) => outcome,
        other => panic!("expected the outcome of {id}, got {other:?}"),
    }
}

/// The next update, which must be an answer to `id`.
async fn answer(rx: &mut mpsc::Receiver<MeshUpdate>, id: u64) -> Answer {
    match recv(rx).await {
        MeshUpdate::Answer { id: got, answer } if got == ActionId(id) => answer,
        other => panic!("expected an answer to {id}, got {other:?}"),
    }
}

fn lookup(name: &str) -> Action {
    Action::AccountLookup { name: name.into() }
}

fn xquery(target: &str, query: &str) -> Action {
    Action::XQuery {
        target: target.into(),
        routing: "rw1".into(),
        query: query.into(),
    }
}

fn reply_from(from: &str, text: &str) -> Answer {
    Answer::XReply {
        from: from.into(),
        text: text.into(),
    }
}

#[tokio::test]
async fn account_lookups_answer_as_scripted() {
    let (mut handle, fake) = FakeMesh::new("rw.test", ServerId(7));
    fake.script_account(
        "Alice",
        Some(AccountLookupResult::Found {
            name: "Alice".into(),
            id: 42,
        }),
    );
    fake.script_account("bob", Some(AccountLookupResult::NotFound));
    fake.script_account("silent", None);
    let cmds = handle.commands.clone();
    let rx = &mut handle.updates;
    for (id, name, want) in [
        (
            1,
            "ALICE",
            AccountLookupResult::Found {
                name: "Alice".into(),
                id: 42,
            },
        ),
        (2, "bob", AccountLookupResult::NotFound),
        (
            3,
            "carol",
            AccountLookupResult::Unavailable(NO_POLICY_BACKEND.into()),
        ),
    ] {
        submit(&cmds, id, lookup(name)).await;
        assert_eq!(outcome(rx, id).await, Outcome::Confirmed);
        assert_eq!(answer(rx, id).await, Answer::Account(want));
    }
    submit(&cmds, 4, lookup("silent")).await;
    assert_eq!(outcome(rx, 4).await, Outcome::Confirmed);
    assert_quiet(rx).await;
}

#[tokio::test]
async fn xqueries_answer_as_scripted_and_are_closed() {
    let (mut handle, fake) = FakeMesh::new("rw.test", ServerId(7));
    fake.script_xquery(
        X,
        "ISUSER +alice",
        vec!["ISUSER YES Alice:42:0".into(), "ISUSER EOL".into()],
    );
    let cmds = handle.commands.clone();
    let rx = &mut handle.updates;
    submit(&cmds, 1, xquery("Channels.Undernet.org", "isuser +ALICE")).await;
    assert_eq!(outcome(rx, 1).await, Outcome::Confirmed);
    assert_eq!(
        answer(rx, 1).await,
        reply_from("Channels.Undernet.org", "ISUSER YES Alice:42:0")
    );
    assert_eq!(
        answer(rx, 1).await,
        reply_from("Channels.Undernet.org", "ISUSER EOL")
    );
    // A query the server has no script for gets no reply.
    submit(&cmds, 2, xquery(X, "ISUSER +bob")).await;
    assert_eq!(outcome(rx, 2).await, Outcome::Confirmed);
    assert_quiet(rx).await;
    // A server with no script is unknown.
    submit(&cmds, 3, xquery("nosuch.example", "ISUSER +bob")).await;
    assert_eq!(
        outcome(rx, 3).await,
        Outcome::Refused("no such server: nosuch.example".into())
    );
    assert_quiet(rx).await;
    send(&cmds, MeshCommand::XQueryDone { id: ActionId(1) }).await;
    send(&cmds, MeshCommand::XQueryDone { id: ActionId(2) }).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while fake.xqueries_done().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fake.xqueries_done(), [ActionId(1), ActionId(2)]);
}

#[tokio::test]
async fn failing_xqueries_and_refused_questions() {
    let (mut handle, fake) = FakeMesh::new("rw.test", ServerId(7));
    fake.fail_xqueries(X, "Server not online");
    let cmds = handle.commands.clone();
    let rx = &mut handle.updates;
    submit(&cmds, 1, xquery(X, "ISUSER +alice")).await;
    assert_eq!(outcome(rx, 1).await, Outcome::Confirmed);
    assert_eq!(
        answer(rx, 1).await,
        Answer::XQueryFailed {
            reason: "Server not online".into()
        }
    );
    // A question the policy refuses gets no answer.
    fake.set_policy(OutcomePolicy::RefuseScope {
        scope: "account.lookup".into(),
        reason: "missing scope account.lookup".into(),
    });
    submit(&cmds, 2, lookup("alice")).await;
    assert_eq!(
        outcome(rx, 2).await,
        Outcome::Refused("missing scope account.lookup".into())
    );
    assert_quiet(rx).await;
    assert_eq!(fake.submitted().len(), 2);
}
