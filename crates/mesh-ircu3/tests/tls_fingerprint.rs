//! A user's TLS client certificate fingerprint (rules 2) reaches the core's state only while the member's grant has
//! `user.tls.fingerprint`, as ircu3's `ServiceCore::tls_fingerprint` gives it only then: without the scope the
//! state the adapter hands over carries no fingerprint.
#![allow(clippy::unwrap_used)]

mod support;

use ircu3_core::event::Payload;
use ircu3_core::service::Scope;
use ircu3_irc::conn::PeerInfo;
use ircu3_irc::server::{ConnId, ServerInput};
use rustworld_mesh::{MeshUpdate, SessionId};
use support::*;

const FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Opens and registers a TLS client `nick` with certificate fingerprint [`FP`] on h1; its session.
async fn tls_client(mesh: &Mesh, id: u64, nick: &str) -> SessionId {
    let conn = ConnId(id);
    let nick2 = nick.to_string();
    ask(&mesh.h1, move |h: &mut TestHub, now| {
        h.handle(
            now,
            ServerInput::ClientOpen {
                conn,
                peer: PeerInfo {
                    ip: format!("192.0.2.{id}"),
                    tls: true,
                    cert_sha256: Some(FP.into()),
                    ..PeerInfo::default()
                },
            },
        );
        h.handle(
            now,
            ServerInput::ClientBytes {
                conn,
                data: format!("NICK {nick2}\r\nUSER {nick2} 0 * :Real {nick2}\r\n").into_bytes(),
            },
        );
    })
    .await;
    wait_until(&mesh.h1, "client welcome", move |h: &mut TestHub| {
        h.lines(conn).iter().any(|l| l.contains(" 001 "))
    })
    .await;
    ask(&mesh.h1, move |h: &mut TestHub, _| {
        h.server.session_of(conn)
    })
    .await
    .expect("registered")
}

/// With x granted `scopes`: the fingerprint of a TLS client in the first state the adapter sent that holds it, and
/// the fingerprints the hints sent so far carry.
async fn fingerprint_seen(scopes: &[Scope]) -> (Option<String>, Vec<String>) {
    let mesh = Mesh::start().await;
    let (handle, _status) = start_adapter(&mesh, 4096);
    let (updates, _) = Updates::collect(handle.updates);
    mesh.sign(grant(scopes)).await;
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    // The hubs activate rules 2 once a reachability timeout has passed; only then are fingerprints recorded.
    wait_until(&mesh.h1, "rules 2 on h1", |h: &mut TestHub| {
        h.server.state().rules_version >= 2
    })
    .await;
    let session = tls_client(&mesh, 1, "alice").await;
    let state = match updates
        .wait("alice in a state", |u| match u {
            MeshUpdate::Live { state, .. } | MeshUpdate::Snapshot { state } => {
                state.users.contains_key(&session)
            }
            _ => false,
        })
        .await
    {
        MeshUpdate::Live { state, .. } | MeshUpdate::Snapshot { state } => state,
        _ => unreachable!(),
    };
    // h1's own state has it whatever x's grant: the network runs rules 2.
    let on_h1 = ask(&mesh.h1, move |h: &mut TestHub, _| {
        h.server.state().tls_fingerprints.get(&session).cloned()
    })
    .await;
    assert_eq!(on_h1.as_deref(), Some(FP));
    mesh.stop();
    let hinted = updates
        .snapshot()
        .iter()
        .filter_map(|u| match u {
            MeshUpdate::Live { hints, .. } => Some(hints.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|h| match h.payload {
            Payload::UserTlsFingerprint { fingerprint, .. } => fingerprint,
            _ => None,
        })
        .collect();
    (state.tls_fingerprints.get(&session).cloned(), hinted)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_the_scope_the_state_carries_the_fingerprint() {
    let (fp, hinted) = fingerprint_seen(&[Scope::Pseudo, Scope::UserTlsFingerprint]).await;
    assert_eq!(fp.as_deref(), Some(FP));
    assert_eq!(hinted, vec![FP.to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_scope_the_state_carries_none() {
    assert_eq!(fingerprint_seen(&[Scope::Pseudo]).await, (None, Vec::new()));
}
