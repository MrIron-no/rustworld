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
    assert!(m.scopes.contains(&Scope::Pseudo));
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
