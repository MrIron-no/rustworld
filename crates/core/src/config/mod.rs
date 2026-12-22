//! Core configuration schema (rustworld.toml) and validation.
//!
//! [`load`] reads the core file, then the config file of every enabled module: its reserved `[core]` table into the
//! entry's [`ModuleSettings`], the rest as a raw [`toml::Table`] (each module parses its own table). It validates the
//! cross-file rules: instance names, unique instances, known databases (of modules and `[audit]`) and unique stealth
//! names. See [`ModuleEntry`] for the `[[module]]` entry and [`ModuleSettings`] for the `[core]` table.

mod member;
mod module;
mod redact;

pub use member::{Backend, MemberConfig, PeerConfig, SeedConfig};
pub use module::{
    ChannelLog, DEFAULT_INBOX, DEFAULT_LOG_CHANNEL_LEVEL, ModuleDatabase, ModuleEntry, ModuleLog,
    ModuleSettings, RESERVED_TABLE, irc_sink_via_warnings, load_module, log_override_warnings,
    log_sink_warnings,
};
pub use redact::toml_error_message;

pub(crate) use module::undeclared_warning;
use module::{INBOX_RANGE, module_path, old_key_warnings};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ircu3_core::rules::casefold_rfc1459;
use serde::Deserialize;

/// A configuration error. Every variant names the file; `Invalid` also names the key path.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The file is not valid TOML or does not match the schema (includes unknown keys; the toml
    /// error text names the offending key).
    #[error("{}: {message}", path.display())]
    Parse {
        /// The file that failed to parse.
        path: PathBuf,
        /// The parser's message, led by the line and column of the problem when known. Never quotes the source line.
        message: String,
    },
    /// The file parsed but violates a validation rule.
    #[error("{}: {key}: {message}", path.display())]
    Invalid {
        /// The file holding the offending value.
        path: PathBuf,
        /// The dotted key path of the offending value, such as `module[2].inbox`.
        key: String,
        /// What is wrong with the value.
        message: String,
    },
}

/// `rustworld.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreConfig {
    /// `[member]`: who RustWorld is on the mesh.
    pub member: MemberConfig,
    /// The raw `[logging]` table. The binary parses it into `rustworld_log::config::LogConfig`;
    /// it is kept raw here so that core does not depend on the logger's schema.
    #[serde(default)]
    pub logging: toml::Table,
    /// `[database.<name>]` pools, by name: shared pools (the audit log's, or one several modules use). A module's
    /// own pool is in its file.
    #[serde(default)]
    pub database: BTreeMap<String, DatabaseConfig>,
    /// `[api]`: the HTTP API listener and its tokens.
    #[serde(default)]
    pub api: ApiConfig,
    /// `[audit]`: where the shared audit log is stored. Without it audit records are only logged.
    #[serde(default)]
    pub audit: Option<AuditConfig>,
    /// `[upgrade]`: the hot-upgrade settings (all optional).
    #[serde(default)]
    pub upgrade: UpgradeConfig,
    /// `[metrics]`: the Prometheus metrics listener. Without it no metrics are served.
    #[serde(default)]
    pub metrics: Option<MetricsConfig>,
    /// `[[module]]` entries, in config order. After [`load`], the entries of enabled modules carry their file's
    /// settings.
    #[serde(default)]
    pub module: Vec<ModuleEntry>,
}

/// `[database.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    /// PostgreSQL connection URL. Never logged or shown: it may carry a password.
    pub url: String,
    /// Upper bound on open connections (default 8).
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// Connections kept open once established (default 1).
    #[serde(default = "default_min_connections")]
    pub min_connections: u32,
    /// Bound on acquiring a connection and on each health check, in seconds (default 5).
    #[serde(default = "default_connect_timeout_secs")]
    pub connect_timeout_secs: u64,
}

fn default_max_connections() -> u32 {
    8
}

fn default_min_connections() -> u32 {
    1
}

fn default_connect_timeout_secs() -> u64 {
    5
}

/// `[api]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiConfig {
    /// Listen address, `host:port` (default `127.0.0.1:8095`).
    #[serde(default = "default_api_bind")]
    pub bind: String,
    /// PEM certificate chain. Empty (together with `tls_key`) means plain HTTP.
    #[serde(default)]
    pub tls_cert: String,
    /// PEM private key of `tls_cert`; set exactly when `tls_cert` is.
    #[serde(default)]
    pub tls_key: String,
    /// `[[api.token]]` entries.
    #[serde(default)]
    pub token: Vec<ApiToken>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: default_api_bind(),
            tls_cert: String::new(),
            tls_key: String::new(),
            token: Vec::new(),
        }
    }
}

fn default_api_bind() -> String {
    "127.0.0.1:8095".to_string()
}

/// `[[api.token]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiToken {
    /// Label for logs and for the caller a module router sees; not secret.
    pub name: String,
    /// argon2 PHC string of the bearer token.
    pub hash: String,
    /// Instance names or `"*"`; `"core"` for `/api/core`.
    pub modules: Vec<String>,
    /// What the token may do on the paths it reaches.
    pub access: Access,
}

/// API token access level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// `GET` and `HEAD` only.
    Read,
    /// Every method.
    Write,
}

/// `[metrics]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsConfig {
    /// Listen address of the metrics listener, `host:port` (e.g. `127.0.0.1:9095`); plain HTTP, `GET /metrics` only.
    pub bind: String,
    /// argon2 PHC string of the bearer token a scrape must present; unset: no token needed.
    #[serde(default)]
    pub token_hash: Option<String>,
}

/// `[audit]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditConfig {
    /// The `[database.<name>]` pool that holds the audit table.
    pub database: String,
}

/// `[upgrade]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpgradeConfig {
    /// The binary a hot upgrade starts, as an absolute path. Unset: the running binary (its `argv[0]`, made absolute
    /// at start).
    #[serde(default)]
    pub binary: Option<PathBuf>,
    /// Longest the old process may wait, from freezing the core until the new process is ready, in milliseconds
    /// (default 500). An upgrade that takes longer is rolled back.
    #[serde(default = "default_max_freeze_ms")]
    pub max_freeze_ms: u64,
    /// No longer used (the handover runs over a socket pair the old process creates). Accepted so that older
    /// configs still load; [`warnings`] reports it.
    #[serde(default)]
    pub socket: Option<PathBuf>,
}

impl Default for UpgradeConfig {
    fn default() -> UpgradeConfig {
        UpgradeConfig {
            binary: None,
            max_freeze_ms: default_max_freeze_ms(),
            socket: None,
        }
    }
}

/// The largest `[upgrade] max_freeze_ms` accepted.
pub const MAX_FREEZE_MS: u64 = 10_000;

/// Above this `[upgrade] max_freeze_ms` is warned about: the peers split off a member they have not heard from for
/// 2 s (ircu3's reachability timeout), and the member's links are down for the whole freeze.
pub const WARN_FREEZE_MS: u64 = 2_000;

fn default_max_freeze_ms() -> u64 {
    500
}

/// A validated core config plus the raw tables of the enabled modules.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// The parsed and validated `rustworld.toml`.
    pub core: CoreConfig,
    /// Enabled modules only, in config order, each with its file's settings and the rest of its file.
    pub modules: Vec<(ModuleEntry, toml::Table)>,
    /// The core file's directory; module config paths resolve against it.
    pub base_dir: PathBuf,
}

/// Read and validate `rustworld.toml` and the config file of every enabled module.
pub fn load(path: &Path) -> Result<LoadedConfig, ConfigError> {
    let text = read(path)?;
    let core: CoreConfig = toml::from_str(&text).map_err(|e| parse_error(path, &text, &e))?;
    let base_dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };

    let mut core = core;
    validate_core(path, &core)?;
    member::validate(path, &base_dir, &core.member)?;

    let mut modules = Vec::new();
    for entry in core.module.iter_mut().filter(|m| m.enabled) {
        let (read, table) = load_module(&base_dir, entry, &core.database)?;
        *entry = read.clone();
        modules.push((read, table));
    }

    validate_stealth_names(&base_dir, &modules)?;

    Ok(LoadedConfig {
        core,
        modules,
        base_dir,
    })
}

/// A [`ConfigError::Parse`] built from the toml error's message and position only. The toml error's `Display`
/// quotes the offending source line, which may hold a secret (a database URL password, a token hash), so it is
/// never used; nor is a value the message quotes ([`toml_error_message`]).
pub fn parse_error(path: &Path, text: &str, e: &toml::de::Error) -> ConfigError {
    let message = match e.span() {
        Some(span) => {
            let (line, column) = line_column(text, span.start);
            format!("line {line}, column {column}: {}", toml_error_message(e))
        }
        None => toml_error_message(e),
    };
    ConfigError::Parse {
        path: path.to_path_buf(),
        message,
    }
}

/// The 1-based line and column (in characters) of byte `offset` in `text`.
fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].chars().count() + 1;
    (line, column)
}

fn read(path: &Path) -> Result<String, ConfigError> {
    std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn invalid(path: &Path, key: String, message: String) -> ConfigError {
    ConfigError::Invalid {
        path: path.to_path_buf(),
        key,
        message,
    }
}

/// Rules checked on the core file alone: TLS pairing, the audit database, instance names, uniqueness, and the old
/// `[[module]]` keys (inbox bounds, temporary nick patterns, known databases). Allowed but unsafe choices are not errors: see [`warnings`].
fn validate_core(path: &Path, core: &CoreConfig) -> Result<(), ConfigError> {
    if core.api.tls_cert.is_empty() != core.api.tls_key.is_empty() {
        return Err(invalid(
            path,
            "api".to_string(),
            "tls_cert and tls_key must both be set or both be empty".to_string(),
        ));
    }
    if let Some(binary) = &core.upgrade.binary
        && !binary.is_absolute()
    {
        return Err(invalid(
            path,
            "upgrade.binary".to_string(),
            "must be an absolute path".to_string(),
        ));
    }
    if core.upgrade.max_freeze_ms == 0 {
        return Err(invalid(
            path,
            "upgrade.max_freeze_ms".to_string(),
            "must be at least 1".to_string(),
        ));
    }
    if core.upgrade.max_freeze_ms > MAX_FREEZE_MS {
        return Err(invalid(
            path,
            "upgrade.max_freeze_ms".to_string(),
            format!("must be at most {MAX_FREEZE_MS}"),
        ));
    }
    if let Some(metrics) = &core.metrics {
        if metrics.bind.trim().is_empty() {
            return Err(invalid(
                path,
                "metrics.bind".to_string(),
                "must not be empty".to_string(),
            ));
        }
        if metrics.bind == core.api.bind {
            return Err(invalid(
                path,
                "metrics.bind".to_string(),
                "must differ from api.bind (the metrics listener never serves the API)".to_string(),
            ));
        }
        if metrics.token_hash.as_deref().is_some_and(str::is_empty) {
            return Err(invalid(
                path,
                "metrics.token_hash".to_string(),
                "must not be empty (leave it out for no token)".to_string(),
            ));
        }
    }
    if let Some(audit) = &core.audit
        && !core.database.contains_key(&audit.database)
    {
        return Err(invalid(
            path,
            "audit.database".to_string(),
            // The value is not shown: it may be a URL with a password put where a pool name goes.
            UNKNOWN_POOL.to_string(),
        ));
    }
    let mut seen = BTreeSet::new();
    for (i, m) in core.module.iter().enumerate() {
        if !valid_instance_name(&m.instance) {
            return Err(invalid(
                path,
                format!("module[{i}].instance"),
                format!(
                    "invalid instance name \"{}\" (must match ^[a-z][a-z0-9_-]{{0,31}}$)",
                    m.instance
                ),
            ));
        }
        if !seen.insert(m.instance.as_str()) {
            return Err(invalid(
                path,
                format!("module[{i}].instance"),
                format!("duplicate instance name \"{}\"", m.instance),
            ));
        }
        if let Some(inbox) = m.inbox
            && !INBOX_RANGE.contains(&inbox)
        {
            return Err(invalid(
                path,
                format!("module[{i}].inbox"),
                format!(
                    "inbox {inbox} out of range ({}..={})",
                    INBOX_RANGE.start(),
                    INBOX_RANGE.end()
                ),
            ));
        }
        for (j, pattern) in m.temp_nicks.iter().flatten().enumerate() {
            if pattern.is_empty() || pattern.chars().any(char::is_whitespace) {
                return Err(invalid(
                    path,
                    format!("module[{i}].temp_nicks[{j}]"),
                    format!("invalid nick pattern {pattern:?} (must be non-empty, without spaces)"),
                ));
            }
        }
        for (j, db) in m.databases.iter().flatten().enumerate() {
            if !core.database.contains_key(db) {
                return Err(invalid(
                    path,
                    format!("module[{i}].databases[{j}]"),
                    UNKNOWN_POOL.to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// The error of a key that should name a `[database.*]` pool and does not.
const UNKNOWN_POOL: &str = "names no [database.*] pool (the value is not shown)";

/// Config choices that are allowed but unsafe, one message each. [`load`] does not report them (at startup it runs
/// before logging is up); its callers do: the daemon logs them at WARN at start and on rehash, `check-config` prints
/// them.
///
/// - `[audit] database` is also some module's database (its `[core] database`, or in the old `databases` key): that
///   module's role can then write (and so rewrite or delete) the audit log. Give the audit log a pool of its own whose
///   role may only INSERT and SELECT.
/// - A `[[module]]` entry still has an old key (`scopes`, `inbox`, `databases`, `control`, `temp_nicks`): each is
///   named with where the setting lives now.
/// - `[upgrade] socket` is set: it is no longer used and is ignored.
/// - `[upgrade] max_freeze_ms` is over [`WARN_FREEZE_MS`]: a freeze that long splits the member off.
/// - `[metrics] bind` is not a loopback address and no `token_hash` is set: anyone who reaches it can scrape.
/// - `[metrics] bind` is not a loopback address and a `token_hash` is set: the listener has no TLS, so the token
///   travels in clear.
///
/// [`file_warnings`] adds those about the file itself.
pub fn warnings(core: &CoreConfig) -> Vec<String> {
    let mut out = Vec::new();
    if core.upgrade.max_freeze_ms > WARN_FREEZE_MS {
        out.push(format!(
            "upgrade.max_freeze_ms ({} ms) is over 2 s: the member's links are down during the freeze, and its peers \
             split it off (its pseudo-users quit) once they have not heard from it for 2 s",
            core.upgrade.max_freeze_ms
        ));
    }
    if core.upgrade.socket.is_some() {
        out.push(
            "upgrade.socket is no longer used and is ignored (the handover runs over a socket pair); remove it"
                .to_string(),
        );
    }
    out.extend(audit_warning(core));
    for (i, m) in core.module.iter().enumerate() {
        out.extend(old_key_warnings(i, m));
    }
    if let Some(m) = &core.metrics {
        let loopback = m
            .bind
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|a| a.ip().is_loopback());
        if !loopback && m.token_hash.is_none() {
            out.push(format!(
                "metrics.bind {} is not a loopback address and metrics.token_hash is unset: anyone who reaches it \
                 can scrape; firewall it or set a token",
                m.bind
            ));
        } else if !loopback {
            out.push(format!(
                "metrics.bind {} is not a loopback address and the metrics listener has no TLS: the scrape token \
                 travels in clear; keep it on a trusted network or put a TLS proxy in front",
                m.bind
            ));
        }
    }
    out
}

/// Warnings about the config files themselves, shown with [`warnings`]: `rustworld.toml` at `path` (loaded as
/// `loaded`) and the file of every enabled module. Each should be owned by root or the daemon's user (`euid`) and
/// not writable by group or others: `rustworld.toml` names the binary a hot upgrade runs, a module file configures its
/// module. A file that holds a database `url` (`rustworld.toml` with a `[database.*]` pool, a module file with
/// `[core.database]`) should not be readable by others either (group read, as `root:rustworld` mode 0640, is fine). A file that cannot be read gives none
/// (loading it reports that).
pub fn file_warnings(loaded: &LoadedConfig, path: &Path, euid: u32) -> Vec<String> {
    let mut out = one_file_warnings(
        path,
        euid,
        "it names the binary a hot upgrade runs",
        !loaded.core.database.is_empty(),
    );
    for (entry, _) in &loaded.modules {
        out.extend(one_file_warnings(
            &module::module_path(&loaded.base_dir, entry),
            euid,
            &format!("it configures module {}", entry.instance),
            entry.own_database().is_some(),
        ));
    }
    out
}

/// The [`file_warnings`] of one file, `why` saying what others could change through it; `holds_url`: it holds a
/// database URL.
fn one_file_warnings(path: &Path, euid: u32, why: &str, holds_url: bool) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    let mode = meta.mode() & 0o7777;
    let mut out = Vec::new();
    if meta.uid() != 0 && meta.uid() != euid {
        out.push(format!(
            "{} is owned by uid {}, not by root or the daemon's user (uid {euid}); {why}",
            path.display(),
            meta.uid()
        ));
    }
    if mode & 0o022 != 0 {
        out.push(format!(
            "{} is writable by group or others (mode {mode:o}); {why}: chmod go-w it",
            path.display()
        ));
    }
    if holds_url && mode & 0o004 != 0 {
        out.push(format!(
            "{} is readable by others (mode {mode:o}); it holds a database URL, with any password in it: \
             chmod o-r it",
            path.display()
        ));
    }
    out
}

/// The `[audit]` part of [`warnings`].
fn audit_warning(core: &CoreConfig) -> Vec<String> {
    let Some(audit) = &core.audit else {
        return Vec::new();
    };
    let sharing: Vec<&str> = core
        .module
        .iter()
        .filter(|m| m.databases().contains(&audit.database))
        .map(|m| m.instance.as_str())
        .collect();
    if sharing.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "audit.database \"{}\" is also used by module(s) {}: their database role can alter the audit log; \
         use a dedicated pool whose role has only INSERT and SELECT on rustworld_audit.audit",
        audit.database,
        sharing.join(", ")
    )]
}

/// `^[a-z][a-z0-9_-]{0,31}$`.
fn valid_instance_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.split_first() {
        Some((first, rest)) => {
            first.is_ascii_lowercase()
                && rest.len() <= 31
                && rest.iter().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-'
                })
        }
        None => false,
    }
}

/// Each stealth name (casefolded) must be claimed by exactly one instance. Only modules with
/// `presence = "stealth"` claim their `stealth_names`.
fn validate_stealth_names(
    base_dir: &Path,
    modules: &[(ModuleEntry, toml::Table)],
) -> Result<(), ConfigError> {
    let mut owners: BTreeMap<String, &str> = BTreeMap::new();
    for (entry, table) in modules {
        if table.get("presence").and_then(|v| v.as_str()) != Some("stealth") {
            continue;
        }
        let Some(value) = table.get("stealth_names") else {
            continue;
        };
        let path = module_path(base_dir, entry);
        let Some(names) = value.as_array() else {
            return Err(invalid(
                &path,
                "stealth_names".to_string(),
                "must be an array of strings".to_string(),
            ));
        };
        for (i, name) in names.iter().enumerate() {
            let Some(name) = name.as_str() else {
                return Err(invalid(
                    &path,
                    format!("stealth_names[{i}]"),
                    "must be a string".to_string(),
                ));
            };
            let folded = casefold_rfc1459(name);
            match owners.get(&folded) {
                Some(owner) if *owner != entry.instance => {
                    return Err(invalid(
                        &path,
                        "stealth_names".to_string(),
                        format!(
                            "stealth name \"{name}\" claimed by both \"{owner}\" and \"{}\"",
                            entry.instance
                        ),
                    ));
                }
                Some(_) => {}
                None => {
                    owners.insert(folded, &entry.instance);
                }
            }
        }
    }
    Ok(())
}
