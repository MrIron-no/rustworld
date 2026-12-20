//! A member that joins from a seed (`[member]` without `network_config`): it starts from its network cache without
//! contacting a seed, waits for a seed when it has none, and its runners keep the cache current, also after a hot
//! upgrade's resume in place and in another backend.
#![allow(clippy::unwrap_used)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use ircu3_core::netconfig::{self, ChainEntry, NetRole, SignedNetConfig};
use ircu3_core::service::Scope;
use ircu3_irc::server::ServerInput;
use ircu3_node::io::{Input, RequestId};
use ircu3_service::bootstrap::Cache;
use ircu3_service::types::ServerId;
use rustworld_core::config::{MemberConfig, SeedConfig};
use rustworld_mesh::{MeshHandle, MeshUpdate};
use rustworld_mesh_ircu3::config::{
    SeedWait, check_network_cache_dir, pending_bootstrap, service_config,
};
use rustworld_mesh_ircu3::{Ircu3Mesh, StartOptions};
use support::*;

const CACHE: &str = "network-cache.json";

/// x's `[member]` joining from a seed: no `network_config`, the cache in the config's directory, `seeds`.
fn seed_member(seeds: &[&str]) -> MemberConfig {
    MemberConfig {
        network_config: None,
        network_cache: Some(CACHE.into()),
        seed: seeds
            .iter()
            .map(|a| SeedConfig {
                address: (*a).into(),
                name: None,
            })
            .collect(),
        ..member_config()
    }
}

/// [`network`] as signed config `version`, with `grant` for x.
fn signed(version: u64, scopes: &[Scope]) -> SignedNetConfig {
    let mut c = network().to_net_config(version, netconfig::public_key(&SECRET));
    for m in &mut c.members {
        if m.role == NetRole::Service {
            m.address = None;
        }
    }
    c.services = vec![grant(scopes)];
    assert_eq!(c.check(), Ok(()));
    SignedNetConfig {
        signature: c.sign(&SECRET),
        config: c,
        votes: 1,
    }
}

/// A verified network cache in `dir`: config version 1 with x as a service member.
fn write_cache(dir: &Path) -> PathBuf {
    let path = dir.join(CACHE);
    Cache {
        chain: netconfig::linear_chain(vec![signed(1, &[Scope::Pseudo])]),
        seeds: Vec::new(),
    }
    .write(&path)
    .unwrap();
    path
}

/// A self-signed certificate and key for x in `dir` (`x.crt`, `x.key`), so a bootstrap gets as far as dialling.
fn write_identity(dir: &Path) {
    let cert = rcgen::generate_simple_self_signed(vec![X.to_string()]).unwrap();
    std::fs::write(dir.join("x.crt"), cert.cert.pem()).unwrap();
    std::fs::write(dir.join("x.key"), cert.signing_key.serialize_pem()).unwrap();
}

/// Prepares `member`, fetching from a seed if needed, without minding the wait.
async fn prepare_or_bootstrap(
    member: &MemberConfig,
    dir: &Path,
) -> Result<rustworld_mesh_ircu3::Prepared, rustworld_mesh_ircu3::Ircu3Error> {
    let mut tick = || {};
    let wait = SeedWait {
        every: Duration::from_secs(10),
        tick: &mut tick,
    };
    Ircu3Mesh::prepare_or_bootstrap(member, dir, StartOptions::default(), wait).await
}

/// The synthesized service configs left in `dir` (none once the load or the bootstrap is over).
fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with(".rustworld-service-"))
        .collect()
}

/// An address nothing listens on.
fn closed_address() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().to_string()
}

#[tokio::test]
async fn a_member_with_a_network_cache_starts_from_it_without_a_seed() {
    let dir = temp_dir();
    let cache = write_cache(&dir);
    // The seed is never contacted: nothing listens there, and a bootstrap would wait forever.
    let seed = closed_address();
    let member = seed_member(&[&seed]);
    let cfg = service_config(&member, &dir).unwrap();
    assert_eq!(cfg.node.network.members.len(), 3);
    assert_eq!(cfg.node.admin_key, Some(netconfig::public_key(&SECRET)));
    assert!(!cfg.node.audit_own_events);
    assert_eq!(cfg.seed_mode.as_ref().unwrap().cache, cache);
    assert_eq!(cfg.network_cache().unwrap().path(), cache);
    assert_eq!(pending_bootstrap(&member, &dir).unwrap(), None);
    write_identity(&dir);
    let mut ticks = 0;
    let mut tick = || ticks += 1;
    let wait = SeedWait {
        every: Duration::from_millis(1),
        tick: &mut tick,
    };
    tokio::time::timeout(
        Duration::from_secs(5),
        Ircu3Mesh::prepare_or_bootstrap(&member, &dir, StartOptions::default(), wait),
    )
    .await
    .expect("no seed contacted")
    .expect("prepared from the cache");
    assert_eq!(ticks, 0, "no wait to tell");
    // A cache is enough without any seed.
    let cfg = service_config(&seed_member(&[]), &dir).unwrap();
    assert_eq!(cfg.network_cache().unwrap().path(), cache);
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
}

#[tokio::test]
async fn a_cache_that_does_not_verify_is_refused() {
    let dir = temp_dir();
    std::fs::write(dir.join(CACHE), "{\"chain\": []}").unwrap();
    let e = service_config(&seed_member(&[]), &dir)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("delete it to bootstrap from a seed again"),
        "{e}"
    );
    assert!(e.contains("[member] in"), "{e}");
    assert!(!e.contains(".rustworld-service-"), "{e}");
}

/// An empty cache (its last write lost) is removed and the config fetched from a seed again, as at a first start.
#[tokio::test]
async fn an_empty_cache_is_fetched_again_from_a_seed() {
    let dir = temp_dir();
    write_identity(&dir);
    std::fs::write(dir.join(CACHE), b"").unwrap();
    let member = seed_member(&[&closed_address()]);
    assert_eq!(
        pending_bootstrap(&member, &dir).unwrap(),
        Some(std::path::absolute(dir.join(CACHE)).unwrap())
    );
    let mut ticks = 0;
    let mut tick = || ticks += 1;
    let wait = SeedWait {
        every: Duration::from_millis(10),
        tick: &mut tick,
    };
    let waited = tokio::time::timeout(
        Duration::from_millis(300),
        Ircu3Mesh::prepare_or_bootstrap(&member, &dir, StartOptions::default(), wait),
    )
    .await;
    assert!(waited.is_err(), "did not wait for a seed");
    assert!(ticks > 0);
    assert!(!dir.join(CACHE).exists(), "the empty cache is still there");
}

/// A cache that is not empty but cannot be read fails the start, saying how to fetch it again.
#[tokio::test]
async fn a_damaged_cache_fails_the_start_with_the_way_out() {
    let dir = temp_dir();
    write_identity(&dir);
    std::fs::write(dir.join(CACHE), b"{").unwrap();
    let member = seed_member(&[&closed_address()]);
    let mut tick = || {};
    let wait = SeedWait {
        every: Duration::from_millis(10),
        tick: &mut tick,
    };
    let e = tokio::time::timeout(
        Duration::from_secs(5),
        Ircu3Mesh::prepare_or_bootstrap(&member, &dir, StartOptions::default(), wait),
    )
    .await
    .expect("no seed is contacted")
    .err()
    .expect("a damaged cache is refused")
    .to_string();
    assert!(e.contains("cannot read"), "{e}");
    assert!(e.contains("delete it: the next start fetches"), "{e}");
    assert!(
        dir.join(CACHE).exists(),
        "a damaged cache is kept for the operator"
    );
}

#[tokio::test]
async fn without_a_cache_the_member_waits_for_a_seed() {
    let dir = temp_dir();
    write_identity(&dir);
    let member = seed_member(&[&closed_address()]);
    // Loading alone never fetches: it says the config comes from a seed at start.
    let e = service_config(&member, &dir).unwrap_err().to_string();
    assert!(e.contains("no network config yet"), "{e}");
    assert!(e.contains("[member] in"), "{e}");
    assert!(
        Ircu3Mesh::prepare(&member, &dir, StartOptions::default()).is_err(),
        "prepared without a network config"
    );
    assert_eq!(
        pending_bootstrap(&member, &dir).unwrap(),
        Some(std::path::absolute(dir.join(CACHE)).unwrap())
    );
    // The bootstrap retries while no seed answers, saying so at once and then every round; dropping it stops it and
    // removes the synthesized config.
    let mut ticks = 0;
    let mut tick = || ticks += 1;
    let wait = SeedWait {
        every: Duration::from_millis(100),
        tick: &mut tick,
    };
    let waited = tokio::time::timeout(
        Duration::from_secs(3),
        Ircu3Mesh::prepare_or_bootstrap(&member, &dir, StartOptions::default(), wait),
    )
    .await;
    assert!(waited.is_err(), "the bootstrap ended without a seed");
    assert!(ticks >= 10, "{ticks} rounds told");
    assert!(!dir.join(CACHE).exists());
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
}

#[tokio::test]
async fn a_bootstrap_that_cannot_load_the_identity_fails_at_once() {
    let dir = temp_dir();
    let member = seed_member(&[&closed_address()]);
    let e = tokio::time::timeout(Duration::from_secs(5), prepare_or_bootstrap(&member, &dir))
        .await
        .expect("fails at once")
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("bootstrap from a seed"), "{e}");
    assert!(e.contains("x.crt"), "{e}");
}

#[tokio::test]
async fn the_cache_directory_must_exist_and_be_writable_before_any_seed_is_asked() {
    let dir = temp_dir();
    write_identity(&dir);
    std::fs::write(dir.join("a-file"), "").unwrap();
    for (cache, what) in [
        ("missing/network-cache.json", "does not exist"),
        ("a-file/network-cache.json", "not a directory"),
    ] {
        let member = MemberConfig {
            network_cache: Some(cache.into()),
            ..seed_member(&[&closed_address()])
        };
        let parent = dir.join(cache).parent().unwrap().display().to_string();
        let e = check_network_cache_dir(&member, &dir)
            .unwrap_err()
            .to_string();
        assert!(e.contains("member.network_cache"), "{e}");
        assert!(e.contains(&parent) && e.contains(what), "{e}");
        // A fresh start fails at once, before it waits for a seed.
        let e = tokio::time::timeout(Duration::from_secs(5), prepare_or_bootstrap(&member, &dir))
            .await
            .expect("fails at once")
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("member.network_cache"), "{e}");
        assert!(e.contains(&parent) && e.contains(what), "{e}");
    }
    // A directory that cannot be written.
    use std::os::unix::fs::PermissionsExt;
    let locked = dir.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let member = MemberConfig {
        network_cache: Some("locked/network-cache.json".into()),
        ..seed_member(&[&closed_address()])
    };
    let result = check_network_cache_dir(&member, &dir);
    // Root writes anywhere: nothing to see then.
    let root = std::fs::write(locked.join("probe"), "").is_ok();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !root {
        let e = result.unwrap_err().to_string();
        assert!(e.contains("member.network_cache"), "{e}");
        assert!(e.contains("cannot be written"), "{e}");
    }
    // An existing, writable directory passes, and the probe is gone again.
    check_network_cache_dir(&seed_member(&[]), &dir).unwrap();
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

#[tokio::test]
async fn a_fresh_start_removes_the_service_configs_an_earlier_process_left() {
    let dir = temp_dir();
    write_cache(&dir);
    write_identity(&dir);
    let stale = [
        ".rustworld-service-4242-0.toml",
        ".rustworld-service-0123456789abcdef.toml",
    ];
    let kept = [
        ".rustworld-service-notes.toml",
        ".rustworld-service-1.txt",
        "rustworld-service-1.toml",
        ".rustworld-service-.toml",
        "network.toml",
    ];
    for name in stale.iter().chain(&kept) {
        std::fs::write(dir.join(name), "").unwrap();
    }
    std::fs::create_dir(dir.join(".rustworld-service-99.toml")).unwrap();
    // Another daemon sharing the directory, waiting for a seed: it holds its service config locked.
    let live = ".rustworld-service-00000000000000aa.toml";
    std::fs::write(dir.join(live), "").unwrap();
    let held = std::fs::File::open(dir.join(live)).unwrap();
    held.try_lock().unwrap();
    prepare_or_bootstrap(&seed_member(&[]), &dir).await.unwrap();
    for name in stale {
        assert!(!dir.join(name).exists(), "{name} left");
    }
    for name in kept.iter().chain(&[".rustworld-service-99.toml", live]) {
        assert!(dir.join(name).exists(), "{name} removed");
    }
    // Once its owner is gone (the lock released), the next start removes it.
    drop(held);
    prepare_or_bootstrap(&seed_member(&[]), &dir).await.unwrap();
    assert!(!dir.join(live).exists(), "{live} left");
}

#[tokio::test]
async fn pending_bootstrap_writes_nothing_and_names_the_keys_at_fault() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    let member = seed_member(&[&closed_address()]);
    // A directory nothing can be written to: the check needs no file.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let pending = pending_bootstrap(&member, &dir);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        pending.unwrap(),
        Some(std::path::absolute(dir.join(CACHE)).unwrap())
    );
    let mut bad = member.clone();
    bad.network_admin_key = Some("zz".into());
    let e = pending_bootstrap(&bad, &dir).unwrap_err().to_string();
    assert!(
        e.contains("network_admin_key") && e.contains("[member] in"),
        "{e}"
    );
    let bad = seed_member(&["hub1.example.net"]);
    let e = pending_bootstrap(&bad, &dir).unwrap_err().to_string();
    assert!(
        e.contains("seed.address") && e.contains("[member] in"),
        "{e}"
    );
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
}

/// check-config cannot know the network's name, so it holds a dotless member name (which clients see as
/// `<member>.<network>`, at most 63 bytes) only to what the shortest network name allows: up to 61 bytes passes,
/// whatever the stand-in's name, and the real network decides at start.
#[test]
fn pending_bootstrap_holds_a_dotless_name_only_to_what_every_network_allows() {
    let dir = temp_dir();
    for len in [55, 56, 60, 61] {
        let member = MemberConfig {
            name: "x".repeat(len),
            ..seed_member(&[&closed_address()])
        };
        let pending = pending_bootstrap(&member, &dir);
        assert!(pending.is_ok(), "{len}: {pending:?}");
    }
    let member = MemberConfig {
        name: "x".repeat(62),
        ..seed_member(&[&closed_address()])
    };
    let e = pending_bootstrap(&member, &dir).unwrap_err().to_string();
    assert!(e.contains("server name"), "{e}");
}

/// Proposes `config` on h1 once h1 is ready and linked to h2 and x.
async fn propose(mesh: &Mesh, config: SignedNetConfig) {
    wait_until(
        &mesh.h1,
        "h1 ready and linked to h2 and x",
        |h: &mut TestHub| {
            let node = h.server.node();
            let peers = node.linked_peers();
            node.ready() && peers.contains(&ServerId(2)) && peers.contains(&ServerId(X_ID))
        },
    )
    .await;
    let request = RequestId(config.config.version);
    ask(&mesh.h1, move |h: &mut TestHub, now| {
        h.handle(
            now,
            ServerInput::Node(Input::ProposeNetworkConfig {
                request,
                config: config.config,
                signature: config.signature,
                expect_head: None,
            }),
        );
    })
    .await;
}

/// Waits until the cache at `path` holds config `version` with x's grant of `scopes`.
async fn cache_reaches(path: &Path, version: u64, scopes: &[Scope]) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let head = Cache::read(path)
            .unwrap()
            .and_then(|c| c.chain.last().cloned());
        let done = head.as_ref().is_some_and(|h: &ChainEntry| {
            h.version() == version
                && h.signed_config().is_some_and(|c| {
                    c.services
                        .iter()
                        .any(|g| g.member == X && g.scopes == grant(scopes).scopes)
                })
        });
        if done {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the cache did not reach version {version}: head {:?}",
            head.map(|h| h.version())
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runners_keep_the_network_cache_current() {
    let mesh = Mesh::start().await;
    let dir = temp_dir();
    let cache = write_cache(&dir);
    let member = seed_member(&[]);
    let opts = || StartOptions {
        connector: Some(mesh.connector()),
        ..StartOptions::default()
    };
    let (handle, status) = Ircu3Mesh::prepare(&member, &dir, opts()).unwrap().start();
    let (updates, _) = Updates::collect(handle.updates);
    let _handle = MeshHandle {
        updates: tokio::sync::mpsc::channel(1).1,
        ..handle
    };

    // The network signs a newer config: the cache follows.
    mesh.sign(grant(&[Scope::Pseudo, Scope::Jupe])).await;
    updates
        .wait("Snapshot", |u| matches!(u, MeshUpdate::Snapshot { .. }))
        .await;
    cache_reaches(&cache, 1, &[Scope::Pseudo, Scope::Jupe]).await;

    // Resumed in place after a hot upgrade's freeze: the new runner keeps it too.
    let frozen = status.freeze().await.unwrap();
    status.resume(frozen).await.unwrap();
    propose(&mesh, signed(2, &[Scope::Pseudo])).await;
    cache_reaches(&cache, 2, &[Scope::Pseudo]).await;

    // Restored in another backend (the new process), prepared from the cache.
    let frozen = status.freeze().await.unwrap();
    let restored = Ircu3Mesh::prepare(&member, &dir, opts())
        .unwrap()
        .restore(frozen)
        .unwrap();
    let (handle2, _status2) = restored.start();
    let (_updates2, _) = Updates::collect(handle2.updates);
    propose(&mesh, signed(3, &[Scope::Jupe])).await;
    cache_reaches(&cache, 3, &[Scope::Jupe]).await;
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    mesh.stop();
}
