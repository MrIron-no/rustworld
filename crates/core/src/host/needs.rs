//! What a module gets on load from its manifest and its file's `[core]` table: scopes, temporary nicks, its own
//! database pool and its log channels.

use std::collections::BTreeSet;

use rustworld_db::DbConfig;
use rustworld_log::LogError;
use rustworld_log::channels::{ChannelSink, ChannelSpec};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::config::{DatabaseConfig, ModuleEntry};
use crate::handle::LogPost;
use crate::module::{Manifest, Presence};
use crate::scope::Scope;

use super::{HostError, ModuleHost, TARGET};

/// The logger's own target, which no irc sink forwards: its drops are logged there.
const LOG_TARGET: &str = "rustworld::log";

/// A live log channel of a module: its sink and the task posting its lines. Dropping it removes the channel.
pub(super) struct LogChannelTask {
    _sink: ChannelSink,
    task: JoinHandle<()>,
}

impl Drop for LogChannelTask {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The scopes `entry` is granted: what its manifest declares, limited by the old `scopes` key of its `[[module]]`
/// entry while that is set.
pub(super) fn granted_scopes(entry: &ModuleEntry, manifest: &Manifest) -> BTreeSet<Scope> {
    let Some(listed) = &entry.scopes else {
        return manifest.scopes.clone();
    };
    let instance = &entry.instance;
    let mut configured = BTreeSet::new();
    for s in listed {
        match s.parse::<Scope>() {
            Ok(scope) => {
                configured.insert(scope);
            }
            Err(e) => {
                tracing::warn!(target: TARGET, instance = %instance, "{e} in config; ignored")
            }
        }
    }
    let granted: BTreeSet<Scope> = configured.intersection(&manifest.scopes).copied().collect();
    for missing in manifest.scopes.difference(&granted) {
        tracing::warn!(
            target: TARGET,
            instance = %instance,
            "module {instance} needs scope {missing}, which the `scopes` of its [[module]] entry leaves out"
        );
    }
    granted
}

/// The nick globs `entry`'s temporary pseudo-user may take: what its manifest declares (an empty glob or one with
/// whitespace is dropped with a WARN) and the old `temp_nicks` key of its `[[module]]` entry.
pub(super) fn temp_nicks(entry: &ModuleEntry, manifest: &Manifest) -> Vec<String> {
    let mut nicks = Vec::new();
    for nick in &manifest.temp_nicks {
        if nick.is_empty() || nick.chars().any(char::is_whitespace) {
            tracing::warn!(target: TARGET, instance = %entry.instance, "invalid temporary nick {nick:?} in the module's manifest; ignored");
        } else if !nicks.contains(nick) {
            nicks.push(nick.clone());
        }
    }
    for nick in entry.temp_nicks.iter().flatten() {
        if !nicks.contains(nick) {
            nicks.push(nick.clone());
        }
    }
    nicks
}

/// The pool settings of a `[database.*]` table or a module's `[core.database]`.
pub(crate) fn db_config(cfg: &DatabaseConfig) -> DbConfig {
    DbConfig {
        url: cfg.url.clone(),
        max_connections: cfg.max_connections,
        min_connections: cfg.min_connections,
        connect_timeout_secs: cfg.connect_timeout_secs,
    }
}

impl ModuleHost {
    /// Sets the pool of `entry`'s own database (`[core.database]` of its file), named after the instance: added on
    /// its first load, replaced when its settings changed since, kept otherwise. A replaced pool's LISTENs move to the
    /// new one.
    pub(super) fn set_own_database(&self, entry: &ModuleEntry) -> Result<(), HostError> {
        let Some(cfg) = entry.own_database() else {
            return Ok(());
        };
        let Some(db) = &self.db else {
            return Err(HostError::Config(format!(
                "module `{}`: has a database of its own, but the core runs without databases",
                entry.instance
            )));
        };
        if db.set(&entry.instance, &db_config(cfg)) {
            if let Some(notify) = &self.notify {
                notify.reset_pool(&entry.instance);
            }
            tracing::info!(target: TARGET, instance = %entry.instance, "module {} database pool set", entry.instance);
        }
        Ok(())
    }

    /// Adds the log channels `manifest` declares, posted via `entry`'s instance at the level and rate of its file's
    /// `[core.log]`. A channel some `[[logging.sink]]` already posts to via this instance is left to that sink.
    /// Without a logger nothing is added.
    pub(super) fn add_log_channels(
        &self,
        entry: &ModuleEntry,
        manifest: &Manifest,
    ) -> Vec<LogChannelTask> {
        let (Some(log), Some(posts)) = (&self.log, &self.log_posts) else {
            return Vec::new();
        };
        let instance = &entry.instance;
        let channels: Vec<_> = manifest
            .log_channels
            .iter()
            .filter(|c| !c.channel.is_empty())
            .collect();
        if !channels.is_empty() && !matches!(manifest.presence, Presence::Pseudo { .. }) {
            tracing::warn!(target: TARGET, instance = %instance, "module {instance} declares log channels but has no pseudo-user to post them");
        }
        let prefix = format!("module::{instance}");
        let below = |sub: &String| {
            if sub.is_empty() {
                prefix.clone()
            } else {
                format!("{prefix}::{sub}")
            }
        };
        let mut out = Vec::new();
        for channel in channels {
            let targets = if channel.targets.is_empty() {
                vec![prefix.clone()]
            } else {
                channel.targets.iter().map(below).collect()
            };
            let spec = ChannelSpec {
                channel: channel.channel.clone(),
                via: instance.clone(),
                targets,
                exclude: channel.exclude.iter().map(below).collect(),
                level: entry.settings.log.level().to_owned(),
                rate: entry.settings.log.rate(),
            };
            match log.add_channel(spec) {
                Ok((sink, mut pump)) => {
                    let posts = posts.clone();
                    let task = tokio::spawn(async move {
                        while let Some(line) = pump.next_line().await {
                            let post = LogPost {
                                via: line.via,
                                channel: line.channel,
                                text: line.text,
                            };
                            match posts.try_send(post) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    tracing::debug!(target: LOG_TARGET, "irc log line dropped: core queue full");
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                            }
                        }
                    });
                    out.push(LogChannelTask { _sink: sink, task });
                }
                Err(LogError::DuplicateIrcSink { channel, .. }) => {
                    tracing::debug!(target: TARGET, instance = %instance, "log channel {channel} is posted by a configured irc sink");
                }
                Err(e) => {
                    tracing::warn!(target: TARGET, instance = %instance, "module {instance}: log channel {} not added: {e}", channel.channel);
                }
            }
        }
        out
    }
}
