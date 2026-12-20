//! Handle on the core actor, and the services and errors around it.
//!
//! A [`CoreHandle`] is how the binary, the API and `rustworld ctl` talk to the core actor (see [`crate::actor`]).
//! Everything that may wait (reading config files, awaiting a module's `reload_config` result) runs on the caller's
//! task, never on the actor's: the handle reads the files and passes the parsed tables to the actor.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rustworld_db::{DbRegistry, NotifyHub};
use rustworld_log::LogHandle;
use rustworld_log::config::LogConfig;
use rustworld_mesh::Stamp;
use rustworld_metrics::Metrics;
use tokio::sync::{mpsc, oneshot, watch};

use crate::audit::AuditLog;
use crate::config::{self, DatabaseConfig, LoadedConfig, ModuleEntry};
use crate::event::StateSeq;
use crate::handover::{CoreHandoverBlob, SystemWallClock, WallClock};
use crate::module::ModuleStatus;

/// How long a [`CoreHandle`] caller waits for a module's `reload_config` result.
pub const RELOAD_CONFIG_TIMEOUT: Duration = Duration::from_secs(10);

/// Mounts and unmounts module HTTP routes under `/api/<instance>/`. The binary implements it with the API server; the
/// core does not depend on the API crate.
pub trait RouteRegistrar: Send + Sync {
    /// Mounts `router` for `instance`, replacing any routes it had.
    fn mount(&self, instance: &str, router: axum::Router);
    /// Unmounts `instance`'s routes.
    fn unmount(&self, instance: &str);
}

/// Called by [`CoreHandle::rehash`] with the re-read config once the core has applied it, whoever asked for the
/// rehash (`SIGHUP`, the API, a module). The binary uses it to reload what the core does not own, such as the API
/// tokens. Runs on the rehash caller's task and must not block.
pub type RehashHook = Arc<dyn Fn(&LoadedConfig) + Send + Sync>;

/// Process services the core hands to modules and uses itself.
#[derive(Clone)]
pub struct Services {
    /// The logger, if installed; [`CoreHandle::rehash`] reloads it.
    pub log: Option<LogHandle>,
    /// The database registry, if any database is configured.
    pub db: Option<DbRegistry>,
    /// The LISTEN/NOTIFY hub, if any database is configured.
    pub notify: Option<NotifyHub>,
    /// The shared audit log's database side, if `[audit]` is configured.
    pub audit: Option<AuditLog>,
    /// The API route registrar, if the API server runs.
    pub routes: Option<Arc<dyn RouteRegistrar>>,
    /// Path of `rustworld.toml`, re-read by [`CoreHandle::rehash`]; `None` disables rehash.
    pub config_path: Option<PathBuf>,
    /// The wall clock for timer deadlines that survive a hot upgrade; [`SystemWallClock`] by default.
    pub clock: Arc<dyn WallClock>,
    /// Called after every rehash the core applied (see [`RehashHook`]).
    pub on_rehash: Option<RehashHook>,
    /// The process's metrics: the core records into them and gives each module load its own families.
    pub metrics: Metrics,
}

impl Default for Services {
    fn default() -> Services {
        Services {
            log: None,
            db: None,
            notify: None,
            audit: None,
            routes: None,
            config_path: None,
            clock: Arc::new(SystemWallClock),
            on_rehash: None,
            metrics: Metrics::default(),
        }
    }
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("log", &self.log.is_some())
            .field("db", &self.db.is_some())
            .field("notify", &self.notify.is_some())
            .field("audit", &self.audit.is_some())
            .field("routes", &self.routes.is_some())
            .field("config_path", &self.config_path)
            .field("on_rehash", &self.on_rehash.is_some())
            .finish_non_exhaustive()
    }
}

/// Errors of [`CoreHandle`] requests.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    /// The core task has ended.
    #[error("core: stopped")]
    Stopped,
    /// The core is shutting down.
    #[error("core: shutting down")]
    ShuttingDown,
    /// The instance is not in the core config.
    #[error("module `{0}` is not in the config")]
    NotConfigured(String),
    /// A config file could not be read or is invalid.
    #[error("config: {0}")]
    Config(String),
    /// The core config path is unknown, so it cannot be re-read.
    #[error("config: no core config path")]
    NoConfigPath,
    /// The `[logging]` config is invalid or could not be applied.
    #[error("logging: {0}")]
    Log(String),
    /// A module host operation failed.
    #[error("{0}")]
    Host(String),
    /// The module's presence could not be registered (the module was unloaded again).
    #[error("presence: {0}")]
    Presence(String),
    /// A module's `reload_config` failed or did not answer.
    #[error("{0}")]
    Module(String),
    /// The core is frozen for a hot upgrade (see [`CoreHandle::freeze`]).
    #[error("core: frozen for upgrade")]
    Frozen,
    /// [`CoreHandle::thaw`] or [`CoreHandle::shutdown_frozen`] on a core that is not frozen.
    #[error("core: not frozen")]
    NotFrozen,
}

/// Core status, as reported by [`CoreHandle::status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreStatus {
    /// This member's server name.
    pub member: String,
    /// The mesh link is up.
    pub linked: bool,
    /// `Ready` was delivered since the link came up.
    pub ready: bool,
    /// Sequence number of the current state (`None` before the first one).
    pub seq: Option<StateSeq>,
    /// The latest final frontier the mesh backend reported (every event at or below it is final). Diagnostic only:
    /// the core follows the live state.
    pub final_frontier: Option<Stamp>,
    /// Seconds since the core started.
    pub uptime_secs: u64,
    /// Every module instance ever loaded, in load order.
    pub modules: Vec<ModuleStatus>,
}

/// Module entries of the current core config, shared by the actor (which replaces them on rehash) and the handles.
#[derive(Debug)]
pub(crate) struct SharedConfig {
    pub(crate) path: Option<PathBuf>,
    pub(crate) base_dir: PathBuf,
    pub(crate) entries: Vec<ModuleEntry>,
    /// The `[database.*]` pools, which a module's `[core] database` may name.
    pub(crate) databases: BTreeMap<String, DatabaseConfig>,
}

pub(crate) type Reply<T> = oneshot::Sender<Result<T, CoreError>>;
pub(crate) type ConfigReply = oneshot::Receiver<Result<(), String>>;

/// A request from a [`CoreHandle`] to the actor. Config files are already read.
pub(crate) enum Control {
    Status(oneshot::Sender<CoreStatus>),
    Modules(oneshot::Sender<Vec<ModuleStatus>>),
    Load {
        entry: ModuleEntry,
        table: toml::Table,
        reply: Reply<()>,
    },
    Unload {
        instance: String,
        reply: Reply<()>,
    },
    Reload {
        entry: ModuleEntry,
        table: toml::Table,
        reply: Reply<()>,
    },
    ReloadConfig {
        instance: String,
        table: toml::Table,
        reply: Reply<ConfigReply>,
    },
    Rehash {
        config: Box<LoadedConfig>,
        log: Option<LogConfig>,
        reply: Reply<Vec<(String, ConfigReply)>>,
    },
    Freeze(Reply<CoreHandoverBlob>),
    Thaw(Reply<()>),
    ShutdownFrozen(Reply<()>),
}

/// A shutdown request; `reply` is answered once the core has stopped.
pub(crate) struct ShutdownRequest {
    pub(crate) reason: String,
    pub(crate) reply: Option<oneshot::Sender<()>>,
}

/// An IRC log sink line to post as module instance `via`'s pseudo-user, or the server (see
/// [`CoreHandle::post_log_line`]).
pub(crate) struct LogPost {
    pub(crate) via: String,
    pub(crate) channel: String,
    pub(crate) text: String,
}

/// Handle on the core actor, for the binary, the API and `rustworld ctl`. Cheap to clone.
#[derive(Clone)]
pub struct CoreHandle {
    pub(crate) control: mpsc::Sender<Control>,
    pub(crate) log_posts: mpsc::Sender<LogPost>,
    pub(crate) shutdown: mpsc::Sender<ShutdownRequest>,
    pub(crate) stopped: watch::Receiver<bool>,
    /// Why the core stopped on its own with an error (its last running module failed), set before `stopped`.
    pub(crate) stop_error: Arc<std::sync::Mutex<Option<String>>>,
    pub(crate) log: Option<LogHandle>,
    pub(crate) config: Arc<RwLock<SharedConfig>>,
    pub(crate) on_rehash: Option<RehashHook>,
}

impl std::fmt::Debug for CoreHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreHandle")
            .field("stopped", &*self.stopped.borrow())
            .finish_non_exhaustive()
    }
}

impl CoreHandle {
    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Control,
    ) -> Result<T, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(make(tx))
            .await
            .map_err(|_| CoreError::Stopped)?;
        rx.await.map_err(|_| CoreError::Stopped)
    }

    /// Core status: member, link, state sequence number, final frontier, uptime and modules.
    pub async fn status(&self) -> Result<CoreStatus, CoreError> {
        self.request(Control::Status).await
    }

    /// Every module instance ever loaded, in load order.
    pub async fn modules(&self) -> Result<Vec<ModuleStatus>, CoreError> {
        self.request(Control::Modules).await
    }

    /// The config entry of `instance` with the settings of its re-read file, and the rest of that file.
    async fn module_config(&self, instance: &str) -> Result<(ModuleEntry, toml::Table), CoreError> {
        let (base_dir, entry, databases) = {
            let shared = self
                .config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = shared
                .entries
                .iter()
                .find(|e| e.instance == instance)
                .cloned()
                .ok_or_else(|| CoreError::NotConfigured(instance.to_owned()))?;
            (shared.base_dir.clone(), entry, shared.databases.clone())
        };
        tokio::task::spawn_blocking(move || config::load_module(&base_dir, &entry, &databases))
            .await
            .map_err(|e| CoreError::Config(e.to_string()))?
            .map_err(|e| CoreError::Config(e.to_string()))
    }

    /// Loads `instance` from the config, re-reading its file. An instance not in the config is an error.
    pub async fn load(&self, instance: &str) -> Result<(), CoreError> {
        let (entry, table) = self.module_config(instance).await?;
        self.request(|reply| Control::Load {
            entry,
            table,
            reply,
        })
        .await?
    }

    /// Unloads `instance` gracefully (its pseudo-user quits once it has stopped).
    pub async fn unload(&self, instance: &str) -> Result<(), CoreError> {
        self.request(|reply| Control::Unload {
            instance: instance.to_owned(),
            reply,
        })
        .await?
    }

    /// Unloads `instance` (if loaded) and loads it again, re-reading its file. An instance not in the config is an
    /// error.
    pub async fn reload(&self, instance: &str) -> Result<(), CoreError> {
        let (entry, table) = self.module_config(instance).await?;
        self.request(|reply| Control::Reload {
            entry,
            table,
            reply,
        })
        .await?
    }

    /// Re-reads `instance`'s file and applies it with the running module's `reload_config`.
    pub async fn reload_config(&self, instance: &str) -> Result<(), CoreError> {
        let (_, table) = self.module_config(instance).await?;
        let rx = self
            .request(|reply| Control::ReloadConfig {
                instance: instance.to_owned(),
                table,
                reply,
            })
            .await??;
        module_result(instance, rx).await
    }

    /// Re-reads the core config, applies its `[logging]` to the logger and calls `reload_config` on every running
    /// module with its re-read file. A config or logging error changes nothing; module errors are reported after the
    /// core changes are applied. Once the core changes are applied, [`Services::on_rehash`] is called with the
    /// re-read config, even if a module then reports an error.
    pub async fn rehash(&self) -> Result<(), CoreError> {
        let path = self
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .path
            .clone()
            .ok_or(CoreError::NoConfigPath)?;
        let path_display = path.display().to_string();
        let loaded = tokio::task::spawn_blocking(move || config::load(&path))
            .await
            .map_err(|e| CoreError::Config(e.to_string()))?
            .map_err(|e| CoreError::Config(e.to_string()))?;
        for warning in config::warnings(&loaded.core) {
            tracing::warn!(target: "rustworld::core", "{path_display}: {warning}");
        }
        let log = match &self.log {
            Some(_) => Some(parse_log_config(&loaded.core.logging)?),
            None => None,
        };
        let hook_config = self.on_rehash.as_ref().map(|_| loaded.clone());
        let pending = self
            .request(|reply| Control::Rehash {
                config: Box::new(loaded),
                log,
                reply,
            })
            .await??;
        if let (Some(hook), Some(loaded)) = (&self.on_rehash, &hook_config) {
            hook(loaded);
        }
        let mut errors = Vec::new();
        for (instance, rx) in pending {
            if let Err(e) = module_result(&instance, rx).await {
                errors.push(e.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(CoreError::Module(errors.join("; ")))
        }
    }

    /// Shuts the core down with `reason` and returns once it has stopped (see [`crate::actor`], Shutdown).
    pub async fn shutdown(&self, reason: &str) -> Result<(), CoreError> {
        let (tx, rx) = oneshot::channel();
        self.shutdown
            .send(ShutdownRequest {
                reason: reason.to_owned(),
                reply: Some(tx),
            })
            .await
            .map_err(|_| CoreError::Stopped)?;
        // A dropped reply means the task ended anyway.
        let _ = rx.await;
        Ok(())
    }

    /// Freezes the core for a hot upgrade and returns its state (see [`crate::handover`]).
    ///
    /// The actor stops its delivery loop: it no longer reads mesh updates or module requests, and every running
    /// module is paused after its `save_state` (2 s at most in total; a module that does not answer in time is left
    /// out with a WARN and starts fresh in the new process). Requests modules queued before they paused are applied
    /// first. Pending timers are stopped and handed over as wall-clock deadlines.
    ///
    /// The core then stays frozen, serving only `status` and `modules` (anything else is [`CoreError::Frozen`]), until
    /// [`Self::thaw`] or [`Self::shutdown_frozen`]. A [`Self::shutdown`] while frozen thaws first.
    ///
    /// The core stays frozen even if this call's reply is dropped (e.g. the caller's future is cancelled after the
    /// request was sent): the supervisor must then [`Self::thaw`] or [`Self::shutdown_frozen`] it.
    ///
    /// Not part of the blob, and so lost if the upgrade is committed (see [`crate::handover`], What is not handed
    /// over): outcomes of actions in flight at the freeze; deliveries queued in module inboxes (delivered on thaw,
    /// dropped on [`Self::shutdown_frozen`]); timers a module set after its save-state timed out. Modules must
    /// therefore be idempotent across an upgrade and rebuild from the state on `Ready` / `Resync`.
    pub async fn freeze(&self) -> Result<CoreHandoverBlob, CoreError> {
        self.request(Control::Freeze).await?
    }

    /// Resumes a frozen core (after an aborted upgrade): modules continue, timers are re-armed from their deadlines
    /// and the delivery loop reads the mesh again.
    pub async fn thaw(&self) -> Result<(), CoreError> {
        self.request(Control::Thaw).await?
    }

    /// Ends a frozen core after a committed upgrade: module tasks are aborted without `Shutdown`, pseudo-users are
    /// **not** quit and no `MeshCommand::Shutdown` is sent (the new process owns them now).
    /// [`Self::subscribe_shutdown`] then reads `true`.
    pub async fn shutdown_frozen(&self) -> Result<(), CoreError> {
        self.request(Control::ShutdownFrozen).await?
    }

    /// Posts an IRC log sink line: a `PRIVMSG` to `channel` from the pseudo-user of module instance `via`, or, while
    /// that module has no pseudo-user on the network (stealth presence, not introduced, collided, not running), a
    /// `NOTICE` to `channel` from the member's server.
    ///
    /// Deliberately narrow: it can only send those messages to a channel. The line is dropped (logged at DEBUG on
    /// `rustworld::log`, which the IRC sink never forwards) if `via` is not loaded, if the queue to the actor is full,
    /// or if the core is frozen for an upgrade and the queue fills meanwhile. Never waits; the outcome of the message
    /// is swallowed.
    pub fn post_log_line(&self, via: &str, channel: &str, text: &str) -> Result<(), CoreError> {
        let post = LogPost {
            via: via.to_owned(),
            channel: channel.to_owned(),
            text: text.to_owned(),
        };
        match self.log_posts.try_send(post) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(target: "rustworld::log", via, "irc log line dropped: core queue full");
                Ok(())
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(CoreError::Stopped),
        }
    }

    /// Reads `true` once the core has stopped (after `MeshCommand::Shutdown` was sent).
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.stopped.clone()
    }

    /// Why the core stopped on its own with an error, once it has: its last running module failed (decision: a
    /// daemon with no module left running exits, non-zero, so its supervisor restarts it or alerts). `None` for
    /// every other stop.
    pub fn stop_error(&self) -> Option<String> {
        self.stop_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The logger's live control, if installed.
    pub fn log_handle(&self) -> Option<LogHandle> {
        self.log.clone()
    }
}

/// Parses the raw `[logging]` table.
fn parse_log_config(raw: &toml::Table) -> Result<LogConfig, CoreError> {
    toml::Value::Table(raw.clone())
        .try_into()
        .map_err(|e: toml::de::Error| CoreError::Log(crate::config::toml_error_message(&e)))
}

/// Awaits a module's `reload_config` result (on the caller's task, never the actor's).
async fn module_result(instance: &str, rx: ConfigReply) -> Result<(), CoreError> {
    match tokio::time::timeout(RELOAD_CONFIG_TIMEOUT, rx).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(e))) => Err(CoreError::Module(format!("module `{instance}`: {e}"))),
        Ok(Err(_)) => Err(CoreError::Module(format!(
            "module `{instance}`: stopped before applying its config"
        ))),
        Err(_) => Err(CoreError::Module(format!(
            "module `{instance}`: reload_config timed out"
        ))),
    }
}
