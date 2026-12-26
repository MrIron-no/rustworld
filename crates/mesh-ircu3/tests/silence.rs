//! A pseudo-user's `Action::Silence` changes its own SILENCE list, replicated across the mesh: a silenced client's
//! messages to it are dropped by the client's own server, wherever the pseudo-user is; a removal lets them through
//! again. An addition past ircu3's cap (25 entries) is refused, with the masks named, and the list stays as it was.
#![allow(clippy::unwrap_used)]

mod support;

use ircu3_core::service::Scope;
use rustworld_mesh::{
    Action, ActionId, MeshCommand, MeshHandle, MeshUpdate, Outcome, PseudoSpec, SessionId,
    SilenceChange, Source,
};
use support::*;

async fn act(handle: &MeshHandle, updates: &Updates, id: u64, action: Action) -> Outcome {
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

fn silence(bot: SessionId, changes: Vec<SilenceChange>) -> Action {
    Action::Silence {
        source: Source::Pseudo(bot),
        changes,
    }
}

/// Whether the pseudo-user got a message with `text`.
fn got(updates: &Updates, text: &str) -> bool {
    updates
        .snapshot()
        .iter()
        .any(|u| matches!(u, MeshUpdate::Message(m) if m.text == text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silence_keeps_a_client_from_the_pseudo_user() {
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
    // alice (192.0.2.1) on h1, carol (192.0.2.3) on h2.
    let (alice_conn, _) = client(&mesh.h1, 1, "alice").await;
    let (carol_conn, _) = client(&mesh.h2, 3, "carol").await;
    wait_until(&mesh.h2, "Bot on h2", move |h: &mut TestHub| {
        h.server.state().users.contains_key(&bot)
    })
    .await;

    let mask = "*!*@192.0.2.1";
    assert_eq!(
        act(
            &handle,
            &updates,
            2,
            silence(bot, vec![SilenceChange::add(mask)])
        )
        .await,
        Outcome::Confirmed
    );
    // The list is replicated: alice's own server has it.
    wait_until(&mesh.h1, "the silence on h1", move |h: &mut TestHub| {
        h.server.state().users[&bot].silence == [mask]
    })
    .await;
    say(&mesh.h1, alice_conn, "PRIVMSG Bot :from alice").await;
    // A fence: carol's message, sent after alice's, arrives; alice's does not.
    say(&mesh.h2, carol_conn, "PRIVMSG Bot :from carol").await;
    updates
        .wait(
            "carol's message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "from carol"),
        )
        .await;
    assert!(
        !got(&updates, "from alice"),
        "a silenced client got through"
    );

    // Past the cap: 24 more entries fill the list, the 26th is refused and changes nothing.
    let fill = (0..24)
        .map(|i| SilenceChange::add(&format!("*!*@fill{i}.example")))
        .collect();
    assert_eq!(
        act(&handle, &updates, 3, silence(bot, fill)).await,
        Outcome::Confirmed
    );
    wait_until(&mesh.h1, "25 entries on h1", move |h: &mut TestHub| {
        h.server.state().users[&bot].silence.len() == 25
    })
    .await;
    let refused = act(
        &handle,
        &updates,
        4,
        silence(bot, vec![SilenceChange::add("*!*@one.more")]),
    )
    .await;
    assert!(
        matches!(&refused, Outcome::Refused(r) if r.contains("silence list full") && r.contains("*!*@one.more")),
        "{refused:?}"
    );

    // The removal lets alice through again.
    assert_eq!(
        act(
            &handle,
            &updates,
            5,
            silence(bot, vec![SilenceChange::remove(mask)])
        )
        .await,
        Outcome::Confirmed
    );
    wait_until(
        &mesh.h1,
        "the silence lifted on h1",
        move |h: &mut TestHub| {
            !h.server.state().users[&bot]
                .silence
                .iter()
                .any(|m| m == mask)
        },
    )
    .await;
    say(&mesh.h1, alice_conn, "PRIVMSG Bot :alice again").await;
    updates
        .wait(
            "alice's message",
            |u| matches!(u, MeshUpdate::Message(m) if m.text == "alice again"),
        )
        .await;
    mesh.stop();
}
