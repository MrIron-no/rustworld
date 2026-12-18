//! `[member]`: the two ways to get the network config (a copied `network_config`, or joining from a seed) and the
//! errors that name the keys at fault.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::config::{ConfigError, SeedConfig, load};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "rustworld-member-config-{}-{tag}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const HEAD: &str = "[member]\nname = \"uworld.undernet.org\"\nid = 900\ncert = \"member.crt\"\nkey = \"member.key\"\n";
const ADMIN_KEY: &str =
    "network_admin_key = \"0707070707070707070707070707070707070707070707070707070707070707\"\n";
const SEEDS: &str = "[[member.seed]]\naddress = \"hub1.undernet.org:7000\"\nname = \"hub1.undernet.org\"\n\
                     [[member.seed]]\naddress = \"192.0.2.2:7000\"\n";

/// Writes `rustworld.toml` with `[member]` keys `member` (after the head) and loads it.
fn load_member(
    dir: &Path,
    member: &str,
) -> Result<rustworld_core::config::LoadedConfig, ConfigError> {
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, format!("{HEAD}{member}")).unwrap();
    load(&path)
}

fn invalid_key(err: &ConfigError) -> (&str, &str) {
    match err {
        ConfigError::Invalid { key, message, .. } => (key, message),
        other => panic!("expected Invalid, got {other}"),
    }
}

#[test]
fn a_copied_network_config_loads() {
    let dir = temp_dir("file");
    let member = load_member(&dir, "network_config = \"network.toml\"\n")
        .unwrap()
        .core
        .member;
    assert_eq!(member.network_config, Some(PathBuf::from("network.toml")));
    assert_eq!(member.network_cache, None);
    assert!(member.seed.is_empty());
    assert_eq!(member.network_cache_path(&dir), None);
}

#[test]
fn the_seed_form_loads() {
    let dir = temp_dir("seed");
    let loaded = load_member(
        &dir,
        &format!("{ADMIN_KEY}network_cache = \"state/network-cache.json\"\n{SEEDS}"),
    )
    .unwrap();
    let member = loaded.core.member;
    assert_eq!(member.network_config, None);
    assert_eq!(
        member.network_cache,
        Some(PathBuf::from("state/network-cache.json"))
    );
    assert_eq!(
        member.seed,
        [
            SeedConfig {
                address: "hub1.undernet.org:7000".into(),
                name: Some("hub1.undernet.org".into()),
            },
            SeedConfig {
                address: "192.0.2.2:7000".into(),
                name: None,
            },
        ]
    );
    // Relative to the core file's directory, as `cert`; an absolute path is kept.
    assert_eq!(
        member.network_cache_path(&loaded.base_dir),
        Some(dir.join("state/network-cache.json"))
    );
    let mut abs = member.clone();
    abs.network_cache = Some("/var/lib/rustworld/network-cache.json".into());
    assert_eq!(
        abs.network_cache_path(&dir),
        Some(PathBuf::from("/var/lib/rustworld/network-cache.json"))
    );
}

#[test]
fn seed_keys_next_to_network_config_are_refused() {
    let dir = temp_dir("mixed");
    let err =
        load_member(&dir, &format!("network_config = \"network.toml\"\n{SEEDS}")).unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.seed");
    assert!(message.contains("network_config"), "{message}");
    let err = load_member(
        &dir,
        "network_config = \"network.toml\"\nnetwork_cache = \"c.json\"\n",
    )
    .unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.network_cache");
    assert!(message.contains("network_config"), "{message}");
}

#[test]
fn neither_form_is_refused() {
    let dir = temp_dir("neither");
    let err = load_member(&dir, ADMIN_KEY).unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.network_config");
    assert!(message.contains("[[member.seed]]"), "{message}");
    assert!(message.contains("network_cache"), "{message}");
}

#[test]
fn the_seed_form_needs_its_keys() {
    let dir = temp_dir("keys");
    let err = load_member(&dir, &format!("{ADMIN_KEY}{SEEDS}")).unwrap_err();
    assert_eq!(invalid_key(&err).0, "member.network_cache");
    let err = load_member(&dir, &format!("network_cache = \"c.json\"\n{SEEDS}")).unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.network_admin_key");
    assert!(message.contains("verified"), "{message}");
}

#[test]
fn without_seeds_the_cache_must_exist() {
    let dir = temp_dir("noseed");
    let text = format!("{ADMIN_KEY}network_cache = \"network-cache.json\"\n");
    let err = load_member(&dir, &text).unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.seed");
    assert!(
        message.contains(&dir.join("network-cache.json").display().to_string()),
        "{message}"
    );
    // Once the cache exists, the member starts from it and needs no seed.
    std::fs::write(dir.join("network-cache.json"), "{}").unwrap();
    assert!(
        load_member(&dir, &text)
            .unwrap()
            .core
            .member
            .seed
            .is_empty()
    );
}

#[test]
fn an_unknown_seed_key_is_refused() {
    let dir = temp_dir("seed-unknown");
    let err = load_member(
        &dir,
        &format!(
            "{ADMIN_KEY}network_cache = \"c.json\"\n[[member.seed]]\naddress = \"h:1\"\nport = 1\n"
        ),
    )
    .unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
    assert!(err.to_string().contains("port"), "{err}");
}

#[test]
fn a_cache_that_cannot_be_looked_up_is_named_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("locked");
    let locked = dir.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let cache = locked.join("network-cache.json");
    // Root looks through any directory: nothing to see then.
    let blocked = cache.try_exists().is_err();
    let text = format!("{ADMIN_KEY}network_cache = \"locked/network-cache.json\"\n");
    let result = load_member(&dir, &text);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !blocked {
        return;
    }
    let err = result.unwrap_err();
    let (key, message) = invalid_key(&err);
    assert_eq!(key, "member.network_cache");
    assert!(message.contains(&cache.display().to_string()), "{message}");
    assert!(message.contains("cannot be read"), "{message}");
    assert!(!message.contains("[[member.seed]]"), "{message}");
}

#[test]
fn the_channel_service_is_one_server_name() {
    let dir = temp_dir("channel-service");
    let net = "network_config = \"network.toml\"\n";
    let member = load_member(&dir, net).unwrap().core.member;
    assert_eq!(member.channel_service, None);
    let member = load_member(
        &dir,
        &format!("{net}channel_service = \"channels.undernet.org\"\n"),
    )
    .unwrap()
    .core
    .member;
    assert_eq!(
        member.channel_service.as_deref(),
        Some("channels.undernet.org")
    );
    for bad in ["", "two words", "x:y"] {
        let err = load_member(&dir, &format!("{net}channel_service = \"{bad}\"\n")).unwrap_err();
        let (key, message) = invalid_key(&err);
        assert_eq!(key, "member.channel_service", "{bad:?}");
        assert!(message.contains("server name"), "{message}");
    }
}
