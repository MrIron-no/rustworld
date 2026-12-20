//! `[member]` of `rustworld.toml` → ircu3's `ServiceConfig`.
//!
//! The adapter writes the `service.toml` that says the same as `[member]` ([`service_toml`]) and lets ircu3 read it,
//! so ircu3 validates it exactly as it validates its own file: the member must be a service member with that id in
//! the network config, the admin key 64 hex digits, the seed addresses `host:port`, the rules bound within what ircu3
//! can run.
//!
//! - With `network_config` (a copy of the signed network config) the text is parsed with `ServiceConfig::parse`
//!   against the network config read here. Nothing is written to disk.
//! - Joining from a seed (no `network_config`), ircu3's own loaders verify the network cache and fetch the network
//!   config from a seed. They read `service.toml` from a path, so the text goes to a private temporary file (mode
//!   0600, next to the network cache, with a random name), removed when the load is over: at once when the cache is
//!   read, after the wait for a seed when there is none yet. Each is locked while it exists; a fresh start removes the
//!   ones a killed process left (unlocked), not those of another daemon sharing the directory.
//!   The network cache's directory must exist and be writable ([`check_network_cache_dir`]); it is checked before any
//!   seed is contacted.
//! - [`pending_bootstrap`] (for `check-config`) checks the seed keys with `ServiceConfig::parse` and writes nothing.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ircu3_core::ids::ServerId;
use ircu3_node::config::{Member, NetworkConfig, Role};
use ircu3_service::ServiceConfig;
use ircu3_service::config::ConfigError;
use rustworld_core::config::MemberConfig;

use crate::{Ircu3Error, TARGET};

/// The `service.toml` text equivalent to `member`, with every path resolved against `base_dir` (the directory of
/// `rustworld.toml`; absolute paths are kept).
pub fn service_toml(member: &MemberConfig, base_dir: &Path) -> Result<String, Ircu3Error> {
    let path = |p: &Path, key: &str| {
        resolve(base_dir, p)
            .to_str()
            .map(|s| toml::Value::String(s.to_string()))
            .ok_or_else(|| Ircu3Error::Config(format!("[member] {key}: path is not UTF-8")))
    };
    let string = |s: &str| toml::Value::String(s.to_string());
    let mut t = toml::Table::new();
    t.insert("server_name".into(), string(&member.name));
    t.insert("server_id".into(), toml::Value::Integer(member.id.into()));
    if let Some(p) = &member.network_config {
        t.insert("network_config".into(), path(p, "network_config")?);
    }
    if let Some(p) = &member.network_cache {
        t.insert("network_cache".into(), path(p, "network_cache")?);
    }
    t.insert("cert".into(), path(&member.cert, "cert")?);
    t.insert("key".into(), path(&member.key, "key")?);
    if let Some(k) = &member.network_admin_key {
        t.insert("network_admin_key".into(), string(k));
    }
    if let Some(v) = member.max_rules_version {
        t.insert("max_rules_version".into(), toml::Value::Integer(v.into()));
    }
    t.insert(
        "allow_unreleased_rules".into(),
        toml::Value::Boolean(member.allow_unreleased_rules),
    );
    if !member.peer.is_empty() {
        let peers = member
            .peer
            .iter()
            .map(|p| {
                let mut e = toml::Table::new();
                e.insert("name".into(), string(&p.name));
                e.insert("address".into(), string(&p.address));
                toml::Value::Table(e)
            })
            .collect();
        t.insert("peer".into(), toml::Value::Array(peers));
    }
    if !member.seed.is_empty() {
        let seeds = member
            .seed
            .iter()
            .map(|s| {
                let mut e = toml::Table::new();
                e.insert("address".into(), string(&s.address));
                if let Some(name) = &s.name {
                    e.insert("name".into(), string(name));
                }
                toml::Value::Table(e)
            })
            .collect();
        t.insert("seed".into(), toml::Value::Array(seeds));
    }
    toml::to_string(&t).map_err(|e| Ircu3Error::Config(format!("[member]: {e}")))
}

/// The resolved path of `p` (relative to `base_dir` unless absolute).
fn resolve(base_dir: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

/// `base_dir` made absolute against the working directory, so the paths in the synthesized text do not depend on
/// where it is read from.
fn absolute(base_dir: &Path) -> Result<PathBuf, Ircu3Error> {
    std::path::absolute(base_dir)
        .map_err(|e| Ircu3Error::Config(format!("{}: {e}", base_dir.display())))
}

/// How ircu3's errors name the config: `[member]` of the `rustworld.toml` in `base_dir`.
fn label(base_dir: &Path) -> PathBuf {
    PathBuf::from(format!("[member] in {}", base_dir.display()))
}

/// Builds ircu3's `ServiceConfig` from `[member]` (relative paths against `base_dir`, the directory of
/// `rustworld.toml`). Never contacts a seed: joining from a seed, the network config comes from the network cache,
/// and a member with no cache yet is refused ([`service_config_or_bootstrap`] fetches it first). Then:
///
/// - with no `max_rules_version`, takes the highest version ircu3 can run (`NodeConfig::runnable_max_rules`, which
///   counts the unreleased ones only under `allow_unreleased_rules`) and validates again. No rules number is named here.
/// - turns off `audit_own_events`: `NodeConfig::with_defaults` keeps every own event for tests, which a long-running
///   member must not (it grows without bound).
pub fn service_config(member: &MemberConfig, base_dir: &Path) -> Result<ServiceConfig, Ircu3Error> {
    let base_dir = absolute(base_dir)?;
    let label = label(&base_dir);
    let cfg = match &member.network_config {
        Some(network_config) => {
            let net_path = resolve(&base_dir, network_config);
            let text = std::fs::read_to_string(&net_path)
                .map_err(|e| Ircu3Error::Config(format!("{}: {e}", net_path.display())))?;
            let network = ircu3_service::config::parse_network(&net_path, &text)
                .map_err(|e| Ircu3Error::Config(e.to_string()))?;
            ServiceConfig::parse(
                &label,
                &base_dir,
                &service_toml(member, &base_dir)?,
                network,
            )
            .map_err(|e| Ircu3Error::Config(e.to_string()))?
        }
        None => {
            let file = ServiceFile::write(member, &base_dir)?;
            ServiceConfig::load(file.path()).map_err(|e| file.error(e))?
        }
    };
    finish(member, &label, cfg)
}

/// How a fresh start that waits for a seed says so.
pub struct SeedWait<'a> {
    /// How often `tick` is called while the wait lasts.
    pub every: Duration,
    /// Called when the wait begins and then every `every` until it ends; never when no seed is contacted.
    pub tick: &'a mut (dyn FnMut() + Send),
}

/// [`service_config`], after fetching the network config from a seed when the member joins from one and there is no
/// network cache yet. The fetch retries until a seed answers with a config signed under `network_admin_key` that
/// lists this member (1 s doubling to 30 s; ircu3 logs each seed's reason at WARN), then writes the cache; `wait` is
/// told meanwhile. Dropping the future stops it. With a cache, or with `network_config`, no seed is contacted.
///
/// Joining from a seed, the network cache's directory is checked first ([`check_network_cache_dir`]), so a cache that
/// could not be written fails the start at once rather than once a seed has answered; and the synthesized service
/// configs a process that was killed left there are removed.
pub async fn service_config_or_bootstrap(
    member: &MemberConfig,
    base_dir: &Path,
    wait: SeedWait<'_>,
) -> Result<ServiceConfig, Ircu3Error> {
    if member.network_config.is_some() {
        return service_config(member, base_dir);
    }
    let base_dir = absolute(base_dir)?;
    check_network_cache_dir(member, &base_dir)?;
    if let Some(dir) = cache_dir(member, &base_dir) {
        remove_stale_service_files(&dir);
    }
    if let Some(cache) = member.network_cache_path(&base_dir) {
        discard_empty_cache(&cache)?;
    }
    let file = ServiceFile::write(member, &base_dir)?;
    let plan = ServiceConfig::seed_plan(file.path()).map_err(|e| file.error(e))?;
    let load = ServiceConfig::load_or_bootstrap(file.path());
    let cfg = match &plan {
        Some(plan) => {
            let seeds: Vec<&str> = plan.seeds.iter().map(|s| s.address.as_str()).collect();
            tracing::info!(
                target: TARGET,
                cache = %plan.cache.display(),
                seeds = %seeds.join(", "),
                "no network cache yet: fetching the signed network config from a seed (retried until one answers)"
            );
            let cfg = told(load, wait).await.map_err(|e| file.error(e))?;
            tracing::info!(
                target: TARGET,
                cache = %plan.cache.display(),
                "network config fetched from a seed, verified and cached"
            );
            cfg
        }
        None => load.await.map_err(|e| cache_hint(file.error(e)))?,
    };
    finish(member, &label(&base_dir), cfg)
}

/// Removes the network cache `cache` when it is empty, with a warning, so the start fetches the config from a seed
/// again. An empty file cannot hold a network config: the last write was lost, typically to a crash or power loss
/// between writing the cache and the data reaching the disk. Fetching again is as safe as a first start: the config is
/// verified under the admin key. A cache that is not empty but cannot be read still fails the start ([`cache_hint`]).
fn discard_empty_cache(cache: &Path) -> Result<(), Ircu3Error> {
    match std::fs::metadata(cache) {
        Ok(m) if m.is_file() && m.len() == 0 => {
            tracing::warn!(
                target: TARGET,
                cache = %cache.display(),
                "the network cache is empty (its last write was lost); fetching the network config from a seed again"
            );
            std::fs::remove_file(cache).map_err(|e| {
                Ircu3Error::Config(format!(
                    "member.network_cache: {}: empty, and cannot be removed: {e}",
                    cache.display()
                ))
            })
        }
        _ => Ok(()),
    }
}

/// `e` with the way out when the network cache cannot be read: deleting it makes the next start fetch the config
/// from a seed.
fn cache_hint(e: Ircu3Error) -> Ircu3Error {
    match e {
        Ircu3Error::Config(text)
            if text.contains("network_cache") && text.contains("cannot read") =>
        {
            Ircu3Error::Config(format!(
                "{text} (if the file is damaged, delete it: the next start fetches the network config from a seed)"
            ))
        }
        other => other,
    }
}

/// Awaits `fut`, calling `wait.tick` at once and then every `wait.every` until it is done.
async fn told<T>(fut: impl Future<Output = T>, wait: SeedWait<'_>) -> T {
    let mut fut = std::pin::pin!(fut);
    let mut every = tokio::time::interval(wait.every);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            out = &mut fut => return out,
            _ = every.tick() => (wait.tick)(),
        }
    }
}

/// The network cache a member joining from a seed fetches at start: `Some` when `[member]` has no `network_config`
/// and its cache does not exist yet, or is empty (an empty cache is fetched again). Validates the seed keys (admin key, seed addresses) as ircu3 does, without
/// contacting a seed, reading the cache or writing anything.
pub fn pending_bootstrap(
    member: &MemberConfig,
    base_dir: &Path,
) -> Result<Option<PathBuf>, Ircu3Error> {
    if member.network_config.is_some() {
        return Ok(None);
    }
    let base_dir = absolute(base_dir)?;
    // ircu3 checks the seed keys as it parses. The network config is not known yet: a stand-in that lists this
    // member, alone, takes its place.
    ServiceConfig::parse(
        &label(&base_dir),
        &base_dir,
        &service_toml(member, &base_dir)?,
        stand_in_network(member),
    )
    .map_err(|e| Ircu3Error::Config(e.to_string()))?;
    let cache = member
        .network_cache_path(&base_dir)
        .ok_or_else(|| Ircu3Error::Config(NO_CACHE.into()))?;
    match cache.try_exists() {
        // An empty cache is removed at start and fetched again (`discard_empty_cache`).
        Ok(true) if std::fs::metadata(&cache).is_ok_and(|m| m.is_file() && m.len() == 0) => {
            Ok(Some(cache))
        }
        Ok(true) => Ok(None),
        Ok(false) => Ok(Some(cache)),
        Err(e) => Err(Ircu3Error::Config(format!(
            "member.network_cache: {}: cannot be read: {e}",
            cache.display()
        ))),
    }
}

/// The error for a member that joins from a seed without `network_cache` (which config validation refuses first).
const NO_CACHE: &str = "member.network_cache: required without member.network_config";

/// The name of the stand-in network: as short as a network name can be. Clients see a dotless member name as
/// `<member>.<network>`, which must fit 63 bytes; the real name is not known yet, so the check holds the member name
/// only to what every network allows (61 bytes) and leaves the rest to the start, which knows the network.
const STAND_IN_NETWORK: &str = "n";

/// A network config that lists `member` alone, as a service member, for [`pending_bootstrap`].
fn stand_in_network(member: &MemberConfig) -> NetworkConfig {
    NetworkConfig {
        name: STAND_IN_NETWORK.into(),
        casemapping: "rfc1459".into(),
        members: vec![Member {
            name: member.name.clone(),
            id: ServerId(member.id),
            role: Role::Service,
            address: None,
            cert_sha256: vec!["0".repeat(64)],
            key_sha256: Vec::new(),
            votes: None,
            client_address: None,
        }],
        links: Vec::new(),
    }
}

/// The directory of the network cache of a member that joins from a seed (`base_dir` absolute).
fn cache_dir(member: &MemberConfig, base_dir: &Path) -> Option<PathBuf> {
    if member.network_config.is_some() {
        return None;
    }
    member
        .network_cache_path(base_dir)
        .and_then(|c| c.parent().map(Path::to_path_buf))
}

/// Checks that the network cache of a member that joins from a seed can be written: its directory exists and a file
/// can be created there (a probe, removed again). ircu3 creates no directory, and the cache is first written only
/// once a seed has answered. The error names `member.network_cache` and the directory. Nothing to check with
/// `network_config`.
pub fn check_network_cache_dir(member: &MemberConfig, base_dir: &Path) -> Result<(), Ircu3Error> {
    let Some(dir) = cache_dir(member, &absolute(base_dir)?) else {
        return Ok(());
    };
    let bad = |what: String| {
        Err(Ircu3Error::Config(format!(
            "member.network_cache: {}: {what}",
            dir.display()
        )))
    };
    match std::fs::metadata(&dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return bad("not a directory; the network cache is written in it".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return bad(
                "the directory does not exist; create it, writable by the daemon, for the network cache".into(),
            );
        }
        Err(e) => return bad(format!("cannot be read: {e}")),
    }
    let probe = dir.join(format!(".rustworld-probe-{}", random_hex()));
    match write_private(&probe, b"") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => bad(format!("the network cache cannot be written there: {e}")),
    }
}

/// The prefix and suffix of the synthesized service configs' names (`.rustworld-service-<hex>.toml`).
const SERVICE_FILE_PREFIX: &str = ".rustworld-service-";
const SERVICE_FILE_SUFFIX: &str = ".toml";

/// Whether `name` is that of a synthesized service config: the prefix, hex digits and dashes, the suffix.
fn is_service_file_name(name: &str) -> bool {
    name.strip_prefix(SERVICE_FILE_PREFIX)
        .and_then(|rest| rest.strip_suffix(SERVICE_FILE_SUFFIX))
        .is_some_and(|middle| {
            !middle.is_empty() && middle.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        })
}

/// Takes the lock of the service configs in `dir`, a lock on the directory itself (blocking: it is held only for a
/// few file operations): held while one is created and locked, and while stale ones are removed, so a removal never
/// sees a config between its creation and its lock. Released when the returned handle is dropped; `None` when it
/// cannot be taken.
fn lock_service_dir(dir: &Path) -> Option<std::fs::File> {
    let handle = std::fs::File::open(dir).ok()?;
    handle.lock().ok()?;
    Some(handle)
}

/// Whether nobody holds the service config at `path`: its owner keeps it locked while it exists.
fn unlocked(path: &Path) -> bool {
    std::fs::File::open(path).is_ok_and(|f| f.try_lock().is_ok())
}

/// Removes the synthesized service configs in `dir` left by a process that was killed while it waited for a seed:
/// regular files whose names are such a config's and that no process holds locked, nothing else. A config of another
/// daemon sharing the directory is locked by it, and kept.
fn remove_stale_service_files(dir: &Path) {
    let Some(_guard) = lock_service_dir(dir) else {
        tracing::debug!(target: TARGET, dir = %dir.display(), "cannot lock the service configs; none removed");
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        let named = entry.file_name().to_str().is_some_and(is_service_file_name);
        if is_file && named && unlocked(&entry.path()) {
            let path = entry.path();
            match std::fs::remove_file(&path) {
                Ok(()) => tracing::info!(
                    target: TARGET,
                    path = %path.display(),
                    "removed a service config an earlier process left"
                ),
                Err(e) => tracing::warn!(
                    target: TARGET,
                    path = %path.display(),
                    error = %e,
                    "cannot remove a service config an earlier process left"
                ),
            }
        }
    }
}

/// 16 random hex digits, for a file name nobody else picks.
fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher};
    // `RandomState` is seeded from the OS's randomness; the pid and a counter keep names apart within a process.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    format!("{:016x}", h.finish())
}

/// The settings ircu3 leaves to the host (see [`service_config`]).
fn finish(
    member: &MemberConfig,
    label: &Path,
    mut cfg: ServiceConfig,
) -> Result<ServiceConfig, Ircu3Error> {
    if member.max_rules_version.is_none() {
        cfg.node.max_rules_version = cfg.node.runnable_max_rules();
        cfg.node
            .validate()
            .map_err(|e| Ircu3Error::Config(format!("{}: {e}", label.display())))?;
    }
    cfg.node.audit_own_events = false;
    Ok(cfg)
}

/// The synthesized `service.toml` on disk for ircu3's path-based loaders: owner-only, locked while it exists (so a
/// sibling daemon's cleanup leaves it), removed on drop.
struct ServiceFile {
    path: PathBuf,
    label: PathBuf,
    /// The open file, holding its lock.
    _held: std::fs::File,
}

impl ServiceFile {
    /// Writes `[member]`'s `service.toml` (`base_dir` absolute) next to the network cache, with a random name.
    fn write(member: &MemberConfig, base_dir: &Path) -> Result<ServiceFile, Ircu3Error> {
        let text = service_toml(member, base_dir)?;
        let dir = cache_dir(member, base_dir).ok_or_else(|| Ircu3Error::Config(NO_CACHE.into()))?;
        let path = dir.join(format!(
            "{SERVICE_FILE_PREFIX}{}{SERVICE_FILE_SUFFIX}",
            random_hex()
        ));
        let cannot = |e: std::io::Error| {
            Ircu3Error::Config(format!(
                "member.network_cache: cannot write the service config for ircu3 next to the network cache: {}: {e}",
                path.display()
            ))
        };
        // Created and locked under the directory's lock, so a cleanup never finds it unlocked.
        let guard = lock_service_dir(&dir);
        let held = write_private(&path, text.as_bytes()).map_err(cannot)?;
        if let Err(e) = held.try_lock() {
            let _ = std::fs::remove_file(&path);
            return Err(cannot(e.into()));
        }
        drop(guard);
        Ok(ServiceFile {
            path,
            label: label(base_dir),
            _held: held,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// ircu3's error, naming `[member]` instead of the temporary file.
    fn error(&self, e: ConfigError) -> Ircu3Error {
        Ircu3Error::Config(e.to_string().replace(
            &self.path.display().to_string(),
            &self.label.display().to_string(),
        ))
    }
}

impl Drop for ServiceFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Creates `path` (it must not exist) readable and writable by its owner only, holding `bytes`; returns it open. A
/// file left half written is removed.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })?;
    Ok(file)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::config::{Backend, PeerConfig, SeedConfig};

    use super::*;

    const NETWORK: &str = r#"
[network]
name = "testnet"

[[member]]
name = "hub1"
id = 1
role = "hub"
cert_sha256 = "1111111111111111111111111111111111111111111111111111111111111111"

[[member]]
name = "x.example.net"
id = 900
role = "service"
cert_sha256 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"

[[link]]
a = "x.example.net"
b = "hub1"
"#;

    fn member() -> MemberConfig {
        MemberConfig {
            name: "x.example.net".into(),
            id: 900,
            cert: "certs/x.crt".into(),
            key: "/abs/x.key".into(),
            network_config: Some("network.toml".into()),
            network_cache: None,
            seed: Vec::new(),
            allow_unreleased_rules: true,
            backend: Backend::Ircu3,
            network_admin_key: Some("07".repeat(32)),
            max_rules_version: None,
            channel_service: None,
            peer: vec![PeerConfig {
                name: "hub1".into(),
                address: "hub1.example.net:7000".into(),
            }],
        }
    }

    fn dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("rw-mesh-ircu3-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("network.toml"), NETWORK).unwrap();
        d
    }

    #[test]
    fn builds_a_service_config() {
        let d = dir("ok");
        let cfg = service_config(&member(), &d).unwrap();
        assert_eq!(cfg.node.server_name, "x.example.net");
        assert_eq!(cfg.node.server_id.0, 900);
        assert_eq!(cfg.node.admin_key, Some([7u8; 32]));
        assert_eq!(cfg.node.max_rules_version, cfg.node.runnable_max_rules());
        assert!(cfg.node.allow_unreleased_rules);
        assert!(!cfg.node.audit_own_events);
        assert_eq!(cfg.cert, d.join("certs/x.crt"));
        assert_eq!(cfg.key, PathBuf::from("/abs/x.key"));
        assert_eq!(cfg.peers["hub1"], "hub1.example.net:7000");
    }

    #[test]
    fn ircu3_validates() {
        let d = dir("bad");
        // Not 64 hex digits.
        let mut m = member();
        m.network_admin_key = Some("zz".into());
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("network_admin_key"), "{e}");
        // Not a service member with that id.
        let mut m = member();
        m.id = 901;
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("not a service member"), "{e}");
        // A rules bound above what ircu3 runs without the unreleased ones.
        let mut m = member();
        m.allow_unreleased_rules = false;
        m.max_rules_version = Some(u16::MAX);
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("max_rules_version"), "{e}");
        // The network config is missing: the error names its path.
        let mut m = member();
        m.network_config = Some("nope.toml".into());
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(
            e.contains(&d.join("nope.toml").display().to_string()),
            "{e}"
        );
    }

    #[test]
    fn service_files_get_random_names_that_count_as_service_files() {
        let d = dir("names");
        let mut m = member();
        m.network_config = None;
        m.network_cache = Some("network-cache.json".into());
        let a = ServiceFile::write(&m, &d).unwrap();
        let b = ServiceFile::write(&m, &d).unwrap();
        assert_ne!(a.path(), b.path());
        for f in [&a, &b] {
            assert_eq!(f.path().parent(), Some(d.as_path()));
            let name = f.path().file_name().unwrap().to_str().unwrap();
            assert!(is_service_file_name(name), "{name}");
            assert_eq!(name.len(), ".rustworld-service-.toml".len() + 16, "{name}");
        }
        let path = a.path().to_path_buf();
        drop(a);
        assert!(!path.exists());
        for name in [
            ".rustworld-service-1234-0.toml",
            ".rustworld-service-0aF9.toml",
        ] {
            assert!(is_service_file_name(name), "{name}");
        }
        for name in [
            ".rustworld-service-.toml",
            ".rustworld-service-x.toml",
            ".rustworld-service-12.toml.bak",
            "rustworld-service-12.toml",
            ".rustworld-service-1/2.toml",
            ".rustworld-probe-12",
        ] {
            assert!(!is_service_file_name(name), "{name}");
        }
    }

    #[test]
    fn toml_text_round_trips_odd_strings() {
        let mut m = member();
        m.name = "a\"b".into();
        let text = service_toml(&m, Path::new("/etc/rw")).unwrap();
        let back: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(back["server_name"].as_str(), Some("a\"b"));
        assert_eq!(back["peer"][0]["name"].as_str(), Some("hub1"));
    }

    #[test]
    fn the_seed_form_is_written_with_resolved_paths() {
        let mut m = member();
        m.network_config = None;
        m.network_cache = Some("state/network-cache.json".into());
        m.seed = vec![
            SeedConfig {
                address: "hub1.example.net:7000".into(),
                name: Some("hub1".into()),
            },
            SeedConfig {
                address: "192.0.2.2:7000".into(),
                name: None,
            },
        ];
        let text = service_toml(&m, Path::new("/etc/rw")).unwrap();
        let back: toml::Table = toml::from_str(&text).unwrap();
        assert!(!back.contains_key("network_config"));
        assert_eq!(
            back["network_cache"].as_str(),
            Some("/etc/rw/state/network-cache.json")
        );
        assert_eq!(back["cert"].as_str(), Some("/etc/rw/certs/x.crt"));
        assert_eq!(back["key"].as_str(), Some("/abs/x.key"));
        assert_eq!(
            back["network_admin_key"].as_str(),
            Some("07".repeat(32).as_str())
        );
        let seeds = back["seed"].as_array().unwrap();
        assert_eq!(seeds.len(), 2);
        assert_eq!(seeds[0]["address"].as_str(), Some("hub1.example.net:7000"));
        assert_eq!(seeds[0]["name"].as_str(), Some("hub1"));
        assert_eq!(seeds[1]["address"].as_str(), Some("192.0.2.2:7000"));
        assert!(seeds[1].get("name").is_none());
        // With network_config, the copied file is named and no seed key is written.
        let text = service_toml(&member(), Path::new("/etc/rw")).unwrap();
        let back: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(
            back["network_config"].as_str(),
            Some("/etc/rw/network.toml")
        );
        assert!(!back.contains_key("network_cache"));
        assert!(!back.contains_key("seed"));
    }
}
