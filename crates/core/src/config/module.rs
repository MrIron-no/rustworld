//! `[[module]]` entries of `rustworld.toml` and the reserved `[core]` table of a module's own file.
//!
//! A `[[module]]` entry says which module runs: `instance`, `kind`, `config` (its file) and `enabled`. What the core
//! needs to know about running it lives in the module's own file, in the reserved table [`RESERVED_TABLE`]
//! (`[core]`): its inbox capacity, its database and the level and rate of its log channels. The module itself never
//! sees that table; it gets the rest of the file. What the module needs from the core (scopes, core control, nicks for
//! a temporary pseudo-user, log channels) it declares in its [`Manifest`](crate::module::Manifest).
//!
//! The keys `scopes`, `inbox`, `databases`, `control` and `temp_nicks` of a `[[module]]` entry are from before and
//! still load, each with a warning naming where the setting lives now (see [`super::warnings`]); while present they
//! keep their effect.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rustworld_log::config::RateConfig;
use serde::Deserialize;

use super::{ConfigError, DatabaseConfig, invalid, parse_error, read};

/// The reserved table of a module's file that holds the settings the core handles. It is removed from the table the
/// module gets.
pub const RESERVED_TABLE: &str = "core";

/// The inbox capacity of a module that sets none.
pub const DEFAULT_INBOX: usize = 1024;

/// Allowed inbox capacities.
pub(super) const INBOX_RANGE: std::ops::RangeInclusive<usize> = 1..=1_000_000;

/// The level cap of a module's log channels that sets none.
pub const DEFAULT_LOG_CHANNEL_LEVEL: &str = "info";

/// `[[module]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleEntry {
    /// Unique instance name; API prefix `/api/<instance>`.
    pub instance: String,
    /// Factory name compiled into the binary.
    pub kind: String,
    /// Module config file, relative to the core file's directory unless absolute.
    pub config: PathBuf,
    /// Whether the instance is loaded at start (default true). A disabled entry's config file is not read.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Old key, warned about: the module gets the scopes its manifest declares. While set, it still limits them to
    /// those listed here.
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    /// Old key, warned about: the inbox capacity now goes in the module's file (`[core] inbox`), which wins.
    #[serde(default)]
    pub inbox: Option<usize>,
    /// Old key, warned about: the module's database now goes in its file (`[core.database]`, or `[core] database`
    /// for a shared pool). While set, the module may still use the `[database.*]` pools listed here.
    #[serde(default)]
    pub databases: Option<Vec<String>>,
    /// Old key, warned about: a module that needs core control declares it in its manifest. While `true`, it still
    /// grants it.
    #[serde(default)]
    pub control: Option<bool>,
    /// Old key, warned about: a module declares the nicks of its temporary pseudo-user in its manifest. While set,
    /// these globs are allowed too.
    #[serde(default)]
    pub temp_nicks: Option<Vec<String>>,
    /// The `[core]` table of the module's file, filled in when the file is read ([`super::load`], [`load_module`]).
    /// Default (empty) for an entry whose file was not read.
    #[serde(skip)]
    pub settings: ModuleSettings,
}

fn default_enabled() -> bool {
    true
}

impl ModuleEntry {
    /// An enabled entry without old keys and with default settings.
    pub fn new(instance: &str, kind: &str, config: impl Into<PathBuf>) -> ModuleEntry {
        ModuleEntry {
            instance: instance.to_owned(),
            kind: kind.to_owned(),
            config: config.into(),
            enabled: true,
            scopes: None,
            inbox: None,
            databases: None,
            control: None,
            temp_nicks: None,
            settings: ModuleSettings::default(),
        }
    }

    /// The inbox capacity: `[core] inbox` of the module's file, else the old `inbox` key, else [`DEFAULT_INBOX`].
    pub fn inbox(&self) -> usize {
        self.settings.inbox.or(self.inbox).unwrap_or(DEFAULT_INBOX)
    }

    /// The name of the module's database pool: the instance name for a pool of its own (`[core.database]`), the
    /// shared pool's name for `[core] database = "<name>"`, `None` without either.
    pub fn database(&self) -> Option<&str> {
        match &self.settings.database {
            Some(ModuleDatabase::Own(_)) => Some(&self.instance),
            Some(ModuleDatabase::Shared(name)) => Some(name),
            None => None,
        }
    }

    /// The module's own pool, from `[core.database]` of its file.
    pub fn own_database(&self) -> Option<&DatabaseConfig> {
        match &self.settings.database {
            Some(ModuleDatabase::Own(cfg)) => Some(cfg),
            _ => None,
        }
    }

    /// Every pool the module may use: [`Self::database`] and the old `databases` key's pools.
    pub fn databases(&self) -> BTreeSet<String> {
        self.database()
            .map(str::to_owned)
            .into_iter()
            .chain(self.databases.iter().flatten().cloned())
            .collect()
    }
}

/// The reserved `[core]` table of a module's file. Every key is optional.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModuleSettings {
    /// `inbox`: the bounded inbox capacity, in messages (default [`DEFAULT_INBOX`], at most 1 000 000).
    pub inbox: Option<usize>,
    /// `database`: the module's database.
    pub database: Option<ModuleDatabase>,
    /// `[core.log]`: the level and rate of the module's log channels.
    pub log: ModuleLog,
}

/// Where a module's database is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleDatabase {
    /// `database = "<name>"`: a shared `[database.<name>]` pool of `rustworld.toml`.
    Shared(String),
    /// `[core.database]` with `url` and the pool settings: a pool of the module's own, named after the instance.
    Own(DatabaseConfig),
}

/// `[core.log]` of a module's file: applies to every log channel the module declares.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleLog {
    /// Cap: no record more verbose than this level is posted (default [`DEFAULT_LOG_CHANNEL_LEVEL`]).
    #[serde(default)]
    pub level: Option<String>,
    /// Rate limit of each channel (default 5 lines per 2 seconds, burst 10).
    #[serde(default)]
    pub rate: Option<RateConfig>,
}

impl ModuleLog {
    /// The level cap of the module's log channels.
    pub fn level(&self) -> &str {
        self.level.as_deref().unwrap_or(DEFAULT_LOG_CHANNEL_LEVEL)
    }

    /// The rate limit of each of the module's log channels.
    pub fn rate(&self) -> RateConfig {
        self.rate.unwrap_or_default()
    }
}

/// `[core]` as written; `database` is either a string or a table.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    #[serde(default)]
    inbox: Option<usize>,
    #[serde(default)]
    database: Option<toml::Value>,
    #[serde(default)]
    log: ModuleLog,
}

/// Reads `entry`'s file: returns the entry with its [`ModuleEntry::settings`] filled in from the file's `[core]`
/// table, and the rest of the file for the module. `shared` are the `[database.*]` pools of `rustworld.toml`: a
/// `[core] database` must name one of them, and a module with a pool of its own must not share its instance name with
/// one.
pub fn load_module(
    base_dir: &Path,
    entry: &ModuleEntry,
    shared: &BTreeMap<String, DatabaseConfig>,
) -> Result<(ModuleEntry, toml::Table), ConfigError> {
    let path = module_path(base_dir, entry);
    let text = read(&path)?;
    let mut table: toml::Table =
        toml::from_str(&text).map_err(|e| parse_error(&path, &text, &e))?;
    let settings = match table.remove(RESERVED_TABLE) {
        None => ModuleSettings::default(),
        Some(toml::Value::Table(raw)) => parse_settings(&path, entry, raw, shared)?,
        Some(_) => {
            return Err(invalid(
                &path,
                RESERVED_TABLE.to_owned(),
                "must be a table".to_owned(),
            ));
        }
    };
    let mut entry = entry.clone();
    entry.settings = settings;
    Ok((entry, table))
}

fn parse_settings(
    path: &Path,
    entry: &ModuleEntry,
    raw: toml::Table,
    shared: &BTreeMap<String, DatabaseConfig>,
) -> Result<ModuleSettings, ConfigError> {
    // The toml error's message only: never its `Display`, which may quote config text.
    let raw: RawSettings = toml::Value::Table(raw)
        .try_into()
        .map_err(|e: toml::de::Error| {
            invalid(path, RESERVED_TABLE.to_owned(), e.message().to_owned())
        })?;
    if let Some(inbox) = raw.inbox
        && !INBOX_RANGE.contains(&inbox)
    {
        return Err(invalid(
            path,
            "core.inbox".to_owned(),
            format!(
                "inbox {inbox} out of range ({}..={})",
                INBOX_RANGE.start(),
                INBOX_RANGE.end()
            ),
        ));
    }
    let database = match raw.database {
        None => None,
        Some(toml::Value::String(name)) => {
            if !shared.contains_key(&name) {
                return Err(invalid(
                    path,
                    "core.database".to_owned(),
                    // The value is not shown: it may be a URL with a password put where a pool name goes.
                    "names no [database.*] pool of rustworld.toml (the value is not shown; for a pool of the \
                     module's own, make [core.database] a table with `url`)"
                        .to_owned(),
                ));
            }
            Some(ModuleDatabase::Shared(name))
        }
        Some(value @ toml::Value::Table(_)) => {
            let cfg: DatabaseConfig = value.try_into().map_err(|e: toml::de::Error| {
                invalid(path, "core.database".to_owned(), e.message().to_owned())
            })?;
            if shared.contains_key(&entry.instance) {
                return Err(invalid(
                    path,
                    "core.database".to_owned(),
                    format!(
                        "rustworld.toml also defines [database.{}]; a module's own pool is named after its instance: \
                         remove one of them (or use [core] database = \"{}\" for the shared pool)",
                        entry.instance, entry.instance
                    ),
                ));
            }
            Some(ModuleDatabase::Own(cfg))
        }
        Some(_) => {
            return Err(invalid(
                path,
                "core.database".to_owned(),
                "must be the name of a [database.*] pool or a table with `url`".to_owned(),
            ));
        }
    };
    if let Some(level) = &raw.log.level {
        rustworld_log::parse_level(level)
            .map_err(|e| invalid(path, "core.log.level".to_owned(), e.to_string()))?;
    }
    if let Some(rate) = &raw.log.rate {
        rate.validate()
            .map_err(|e| invalid(path, "core.log.rate".to_owned(), e.to_string()))?;
    }
    Ok(ModuleSettings {
        inbox: raw.inbox,
        database,
        log: raw.log,
    })
}

/// The path of `entry`'s file: its `config`, resolved against `base_dir` unless absolute.
pub(super) fn module_path(base_dir: &Path, entry: &ModuleEntry) -> PathBuf {
    if entry.config.is_absolute() {
        entry.config.clone()
    } else {
        base_dir.join(&entry.config)
    }
}

/// The old keys of entry `i` that are set, each with a warning naming where the setting lives now.
pub(super) fn old_key_warnings(i: usize, m: &ModuleEntry) -> Vec<String> {
    let at = format!("module[{i}] ({})", m.instance);
    let mut out = Vec::new();
    if m.scopes.is_some() {
        out.push(format!(
            "{at}: `scopes` is no longer needed: a module gets the scopes its manifest declares (the network's grant \
             still decides what it may do); remove it. Until then it limits the module to the scopes listed"
        ));
    }
    if let Some(inbox) = m.inbox {
        out.push(format!(
            "{at}: `inbox` now belongs in the module's file, as `inbox = {inbox}` in its [core] table; move it there"
        ));
    }
    if m.databases.is_some() {
        out.push(format!(
            "{at}: `databases` is no longer needed: put the module's database in its file, as [core.database] with \
             `url` (a pool of its own) or `database = \"<name>\"` in its [core] table (a shared [database.<name>] \
             pool); remove it. Until then the module may use the pools listed"
        ));
    }
    if m.control.is_some() {
        out.push(format!(
            "{at}: `control` is no longer needed: a module that needs core control declares it itself; remove it. \
             Until then `control = true` grants it"
        ));
    }
    if m.temp_nicks.is_some() {
        out.push(format!(
            "{at}: `temp_nicks` is no longer needed: a module declares the nicks of its temporary pseudo-user itself; \
             remove it. Until then the nicks listed are allowed too"
        ));
    }
    out
}

/// Warnings about `[[logging.sink]]` entries of `kind = "irc"` whose `via` cannot post: no enabled module of that
/// instance name, or one without a pseudo-user (stealth or no presence). Such a sink drops every line. `pseudo` holds
/// each enabled instance and whether it has a pseudo-user (from its manifest).
pub fn irc_sink_via_warnings(
    core: &super::CoreConfig,
    pseudo: &BTreeMap<String, bool>,
) -> Vec<String> {
    let Some(sinks) = core.logging.get("sink").and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, sink) in sinks.iter().enumerate() {
        let field = |key: &str| sink.get(key).and_then(toml::Value::as_str);
        let (Some("irc"), Some(via)) = (field("kind"), field("via")) else {
            continue;
        };
        match pseudo.get(via) {
            None => out.push(format!(
                "logging.sink[{i}]: via = \"{via}\" is not an enabled module; the sink drops every line"
            )),
            Some(false) => out.push(format!(
                "logging.sink[{i}]: module {via} has no pseudo-user (presence is not \"pseudo\"), so nothing can post \
                 for it; the sink drops every line"
            )),
            Some(true) => {}
        }
    }
    out
}

/// Warnings about `[[logging.sink]]` entries of `kind = "irc"` that post to a channel a module declares as its log
/// channel, via that module: the module posts it itself, so the sink is no longer needed. `declared` holds each
/// instance's declared log channels (from its manifest). While such a sink is configured it posts instead of the
/// module's own log channel (never both).
pub fn log_sink_warnings(
    core: &super::CoreConfig,
    declared: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let Some(sinks) = core.logging.get("sink").and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, sink) in sinks.iter().enumerate() {
        let field = |key: &str| sink.get(key).and_then(toml::Value::as_str);
        let (Some("irc"), Some(channel), Some(via)) =
            (field("kind"), field("channel"), field("via"))
        else {
            continue;
        };
        if declared
            .get(via)
            .is_some_and(|channels| channels.iter().any(|c| c == channel))
        {
            out.push(format!(
                "logging.sink[{i}]: module {via} posts its log channel {channel} itself (it names the channel in its \
                 own file); remove this sink (until then it posts {channel} instead of the module's own log channel)"
            ));
        }
    }
    out
}
