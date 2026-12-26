//! Module trait, manifest, presence and factory registry.
//!
//! A module is a type implementing [`Module`], compiled into the binary and registered in a [`Registry`] under a kind
//! name. Its [`Manifest`] declares how it appears on the network ([`Presence`]), which events it wants
//! ([`Subscription`]) and what it needs from the core: [`Scope`]s, core control, nicks for a temporary pseudo-user and
//! log channels ([`LogChannel`]); [`NetworkNeeds`] adds what the network's grant must allow it besides (see
//! [`crate::grant`]). A module someone runs is trusted with what it declares; the network's grant, which every ircu3
//! server enforces, still decides what its actions may do. The host ([`crate::host`]) runs each configured instance on
//! its own task.

use std::collections::{BTreeMap, BTreeSet};

use rustworld_mesh::SessionId;

use crate::ctx::Ctx;
use crate::ctx::SubmitError;
use crate::event::{Delivery, Subscription};
use crate::grant::NetworkNeeds;
use crate::scope::Scope;

/// A boxed, `Send` future: keeps [`Module`] object-safe with async methods.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A service module. Object-safe: the host holds instances as `Box<dyn Module>`.
pub trait Module: Send + 'static {
    /// Called once on load, before any event. Declares presence, subscription and the scopes needed.
    fn manifest(&self) -> Manifest;

    /// Called once after `manifest`, before the first event.
    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>>;

    /// Handles one delivery.
    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>>;

    /// Opaque serialized state for hot upgrade: `(format version, bytes)`; `None` = nothing to keep.
    fn save_state(&self) -> Option<(u32, Vec<u8>)> {
        None
    }

    /// Restores state saved by `save_state` (possibly by an older build).
    fn restore_state(&mut self, _version: u32, _bytes: &[u8]) -> Result<(), ModuleError> {
        Ok(())
    }

    /// HTTP routes, mounted under `/api/<instance>/`.
    fn routes(&self, _ctx: Ctx) -> Option<axum::Router> {
        None
    }

    /// Re-reads the module's own config file (REHASH / API reload-config).
    fn reload_config(&mut self, _ctx: &Ctx, _raw: &toml::Table) -> Result<(), ModuleError> {
        Ok(())
    }
}

/// What a module declares on load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// How the module appears on the network.
    pub presence: Presence,
    /// Which events it receives.
    pub subscription: Subscription,
    /// Scopes it needs; it is granted these. The core warns at start about those the network's grant lacks (actions
    /// needing them are refused by the network).
    pub scopes: BTreeSet<Scope>,
    /// Whether it needs core control ([`Ctx::control`](crate::Ctx::control)): the module list, shutdown, rehash, the
    /// logger's levels and every database's status.
    pub control: bool,
    /// Nick globs (ircu-style, RFC 1459 casefolding) its temporary pseudo-user may take
    /// ([`Ctx::send_as_temp`](crate::Ctx::send_as_temp)); empty: it has none. The network's grant must allow them too.
    pub temp_nicks: Vec<String>,
    /// IRC channels its log records are posted to, by its own pseudo-user, while it runs.
    pub log_channels: Vec<LogChannel>,
    /// What the network's grant must allow it beyond the above, and why it needs its scopes (`rustworld grant`).
    pub network: NetworkNeeds,
}

impl Default for Manifest {
    /// No presence, no events, and nothing needed from the core.
    fn default() -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription {
                kinds: BTreeSet::new(),
                channels: None,
            },
            scopes: BTreeSet::new(),
            control: false,
            temp_nicks: Vec::new(),
            log_channels: Vec::new(),
            network: NetworkNeeds::default(),
        }
    }
}

/// A channel a module's log records are posted to, by the module's own pseudo-user (so the module needs `presence =
/// pseudo`, and its pseudo-user should be in the channel). The core adds an IRC log sink for it when the module loads
/// and removes it when the module stops; the level cap and rate come from `[core.log]` of the module's file.
///
/// Targets are given below the instance's own target `module::<instance>`: `"limits"` means
/// `module::<instance>::limits` (and the targets below it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogChannel {
    /// The channel.
    pub channel: String,
    /// Sub-targets forwarded; empty: every record of the instance.
    pub targets: Vec<String>,
    /// Sub-targets not forwarded, even when `targets` matches them.
    pub exclude: Vec<String>,
}

impl LogChannel {
    /// A channel for every record of the instance.
    pub fn all(channel: &str) -> LogChannel {
        LogChannel {
            channel: channel.to_owned(),
            targets: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

/// How a pseudo-user enters its configured channels: a burst join (`Action::BurstJoin`), as GNUWorld's
/// `xServer::JoinChannel` puts its bots in, with the channel's own TS, op as asked and `modes` added. Without the
/// `channel.burst` scope in the network grant the burst join is refused and the core joins the channel plainly.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChannelJoin {
    /// Whether the pseudo-user gets op (GNUWorld's `getOps`, on by default).
    pub op: bool,
    /// Channel modes to add, `+` and letters (`"+isn"`); arguments are not supported here. Empty: none.
    pub modes: String,
}

impl Default for ChannelJoin {
    /// Opped, no modes added: GNUWorld's default for a bot's channels, without its `+tn`.
    fn default() -> Self {
        ChannelJoin {
            op: true,
            modes: String::new(),
        }
    }
}

/// How a module appears on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// A pseudo-user, introduced by the core and joined to `channels`.
    Pseudo {
        /// Nickname.
        nick: String,
        /// Ident (username).
        ident: String,
        /// Hostname.
        host: String,
        /// Real name (gecos).
        realname: String,
        /// User modes, e.g. `"+ik"`.
        umodes: String,
        /// Channels to join.
        channels: Vec<String>,
        /// How the pseudo-user enters `channels`.
        join: ChannelJoin,
    },
    /// Stealth `name@member` names only.
    Stealth {
        /// The names.
        names: Vec<String>,
    },
    /// No network presence.
    None,
}

/// Factory: constructs a module from its parsed config table.
pub type Factory = fn(&toml::Table) -> Result<Box<dyn Module>, ModuleError>;

/// Errors from module code.
#[derive(Debug, thiserror::Error)]
pub enum ModuleError {
    /// The module's config is invalid.
    #[error("config: {0}")]
    Config(String),
    /// Saved state could not be restored.
    #[error("state: {0}")]
    State(String),
    /// An action (or timer) was not submitted: refused locally, or the host was busy or gone.
    #[error(transparent)]
    Submit(#[from] SubmitError),
    /// A database error.
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    /// Any other failure.
    #[error("{0}")]
    Other(String),
    /// The module cannot go on. Returned by [`Module::handle`], it stops the module: the host logs it at ERROR, marks
    /// the instance `Failed` (not restarted; the other modules keep running) and quits its pseudo-user with the text as
    /// the reason. Returned by [`Module::init`] it is a failed load, as any other error.
    #[error("{0}")]
    Fatal(String),
}

/// Run state of a module instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModuleState {
    /// Running.
    Running,
    /// Explicitly unloaded (unload, reload or core shutdown) and handling its graceful `Shutdown`. Receives no more
    /// deliveries; may only submit goodbye `Message`s from the server or its own pseudo-user. Becomes `Unloaded` when
    /// its task exits or is aborted after the shutdown grace. A forced teardown (panic, inbox overflow) never passes
    /// through this state.
    Stopping,
    /// Panicked or failed; not restarted automatically.
    Failed,
    /// Unloaded.
    Unloaded,
}

/// Status of one module instance, as reported by the host (`CoreControl::modules`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleStatus {
    /// Instance name.
    pub instance: String,
    /// Factory kind.
    pub kind: String,
    /// Run state.
    pub state: ModuleState,
    /// Deliveries queued in the inbox.
    pub inbox_len: usize,
    /// Inbox capacity.
    pub inbox_cap: usize,
    /// Deliveries lost because the inbox was full. A lost delta, signal (`Ready`, `LinkLost`) or `Resync` makes the
    /// module stale until it is resynced (see [`crate::host`]); the events skipped meanwhile are counted in
    /// [`Self::skipped`], not here.
    pub dropped: u64,
    /// Recoveries: `Resync`s with the current snapshot sent because the module had fallen behind.
    pub resyncs: u64,
    /// Deliveries skipped (not offered): while the module was stale, or after a recovery because they were already
    /// part of its `Resync` snapshot.
    pub skipped: u64,
    /// The module's pseudo-user, if introduced.
    pub pseudo: Option<SessionId>,
    /// Own log records dropped because the module's log subscription queue was full (see
    /// [`crate::Ctx::subscribe_log`]).
    pub log_dropped: u64,
    /// Registration checks meant for this module (it is the one granted `query.answer`) that the core answered `OK`
    /// itself because the module could not take them (inbox full, or not running): fail-open.
    pub checks_failed_open: u64,
}

/// Factory registry: kind name → constructor.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    factories: BTreeMap<&'static str, Factory>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Registers `factory` under `kind`, returning the factory it replaced, if any.
    pub fn register(&mut self, kind: &'static str, factory: Factory) -> Option<Factory> {
        self.factories.insert(kind, factory)
    }

    /// The factory for `kind`.
    pub fn get(&self, kind: &str) -> Option<Factory> {
        self.factories.get(kind).copied()
    }

    /// Registered kinds, sorted.
    pub fn kinds(&self) -> Vec<&'static str> {
        self.factories.keys().copied().collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    struct Nop;

    impl Module for Nop {
        fn manifest(&self) -> Manifest {
            Manifest {
                presence: Presence::None,
                subscription: Subscription {
                    kinds: BTreeSet::new(),
                    channels: None,
                },
                scopes: BTreeSet::new(),
                ..Manifest::default()
            }
        }

        fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
            Box::pin(async move {
                let _ = ctx.instance();
                Ok(())
            })
        }

        fn handle<'a>(
            &'a mut self,
            _ctx: &'a Ctx,
            _d: Delivery,
        ) -> BoxFuture<'a, Result<(), ModuleError>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn nop(_raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
        Ok(Box::new(Nop))
    }

    fn failing(_raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
        Err(ModuleError::Config("bad".into()))
    }

    #[test]
    fn registry_registers_and_lists_kinds() {
        let mut reg = Registry::new();
        assert!(reg.register("nop", nop).is_none());
        assert!(reg.register("fail", failing).is_none());
        assert!(reg.register("nop", nop).is_some());
        assert_eq!(reg.kinds(), vec!["fail", "nop"]);
        let m = reg.get("nop").unwrap()(&toml::Table::new()).unwrap();
        assert_eq!(m.manifest().presence, Presence::None);
        assert!(m.save_state().is_none());
        let err = reg.get("fail").unwrap()(&toml::Table::new()).err().unwrap();
        assert_eq!(err.to_string(), "config: bad");
        assert!(reg.get("missing").is_none());
    }

    #[tokio::test]
    async fn module_is_object_safe_and_runs_init() {
        let (ctx, _rx) = Ctx::new_for_test("m", BTreeSet::new(), None);
        let mut m: Box<dyn Module> = Box::new(Nop);
        m.init(&ctx).await.unwrap();
        m.restore_state(1, b"x").unwrap();
        m.reload_config(&ctx, &toml::Table::new()).unwrap();
        assert!(m.routes(ctx.clone()).is_none());
    }
}
