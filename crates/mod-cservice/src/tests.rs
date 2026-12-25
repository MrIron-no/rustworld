//! Crate-level tests: the factory, the manifest, the load and the reload.

use rustworld_core::{Module, ModuleError, Presence};

use super::*;

fn table(s: &str) -> toml::Table {
    toml::from_str(s).unwrap()
}

#[test]
fn kind_is_cservice() {
    assert_eq!(KIND, "cservice");
}

#[test]
fn factory_rejects_bad_config() {
    assert!(matches!(
        factory(&table("w_nick = \"W\"")),
        Err(ModuleError::Config(_))
    ));
}

#[test]
fn the_manifest_declares_the_pseudo_user() {
    let m = factory(&table("")).unwrap().manifest();
    assert!(matches!(&m.presence, Presence::Pseudo { nick, .. } if nick == "X"));
    assert_eq!(
        m.scopes,
        [
            Scope::Pseudo,
            Scope::ServerNotice,
            Scope::AccountSet,
            Scope::ChannelMode,
            Scope::ChannelKick,
            Scope::ChannelTopic,
            Scope::ChannelInvite,
            Scope::ChannelClearmode,
            Scope::ChannelRegister,
            Scope::ChannelBurst,
            Scope::ChannelBurstTs,
            Scope::UserOpmode,
        ]
        .into_iter()
        .collect()
    );
    for scope in &m.scopes {
        assert!(m.network.scope_notes.contains_key(scope), "{scope}");
    }
    for kind in [
        EventKind::Message,
        EventKind::UserConnected,
        EventKind::AccountChange,
        EventKind::UserQuit,
        EventKind::UserKilled,
        EventKind::Timer,
        EventKind::DbNotify,
    ] {
        assert!(m.subscription.kinds.contains(&kind), "{kind:?}");
    }
    assert!(!m.control);
    assert!(m.temp_nicks.is_empty());
    assert!(m.log_channels.is_empty());
    assert_eq!(m.network.extra_pseudo_users, 0);
    assert!(m.network.registration_check.is_none());
}

/// Without the `[core.database]` pool the load fails, naming `core.database`.
#[tokio::test]
async fn init_needs_core_database() {
    let mut m = Cservice::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = rustworld_core::Ctx::new_for_test("cservice", Default::default(), None);
    match m.init(&ctx).await {
        Err(ModuleError::Other(msg)) => assert!(msg.contains("core.database"), "{msg}"),
        other => panic!("expected the load to fail, got {other:?}"),
    }
}

#[test]
fn reload_accepts_only_an_unchanged_file() {
    let current = Config::parse(&table("")).unwrap();
    assert!(reload_config(&current, &table("nick = \"X\"")).is_ok());
    assert!(matches!(
        reload_config(&current, &table("nick = \"Y\"")),
        Err(ModuleError::Config(_))
    ));
}

/// A client that leaves the network loses its flood data (GNUWorld frees its `networkData`); its ignore mask stays
/// until the expiry lifts it, as GNUWorld's SILENCE does.
#[tokio::test]
async fn a_client_that_quits_is_forgotten() {
    use crate::testkit::{ALICE, module, send};
    let (mut m, ctx, _log, net) = module("");
    for _ in 0..12 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    assert!(m.flood().client(ALICE).ignored);
    let d = Delivery {
        event: rustworld_core::NetEvent::UserQuit {
            session: ALICE,
            nick: "alice".into(),
            reason: "Quit".into(),
            hinted: true,
        },
        snapshot: std::sync::Arc::clone(&net),
        seq: None,
    };
    m.handle(&ctx, d).await.unwrap();
    assert_eq!(m.flood().client(ALICE), crate::flood::ClientData::default());
    assert!(m.flood().is_ignored(ALICE, "alice!~al@host.example"));
}

/// An expiry timer the host refuses is an error, which fails the load (`init` returns it).
#[test]
fn a_refused_expiry_timer_is_an_error() {
    let mut m = Cservice::new(Config::parse(&table("")).unwrap());
    let (ctx, rx) = rustworld_core::Ctx::new_for_test("cservice", Default::default(), None);
    assert!(m.arm_expire(&ctx).is_ok());
    drop(rx);
    match m.arm_expire(&ctx) {
        Err(ModuleError::Other(msg)) => {
            assert!(msg.starts_with("arming the expiry timer"), "{msg}")
        }
        other => panic!("expected an error, got {other:?}"),
    }
}
