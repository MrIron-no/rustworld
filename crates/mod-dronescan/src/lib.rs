//! mod.dronescan: GNUWorld's drone scanner (`mod.dronescan`) ported to RustWorld.
//!
//! Phases 1 to 6 of the port (specs/2026-12-18-mod-dronescan-plan.md): the pseudo-user and its console channel, the
//! config, the database, the commands that manage users and exceptional channels, drone detection ([`drone`], wired to
//! the network in [`detect`]), join floods, nick floods and the G-line queue ([`flood`]), the spam engine ([`spam`])
//! on what the pseudo-user and the spy clients ([`spy`]) see, and the SPAM commands that manage them
//! ([`commands::spam`]).
//!
//! # Presence
//!
//! The module appears as a pseudo-user (GNUWorld's `E`) that burst-joins `console_channel`, opped, with
//! `console_channel_modes`. It sets the topic and ops IRC operators who join; the console channel is the instance's log
//! channel, where the core posts its log lines (see [`console`]).
//!
//! # Database
//!
//! The tables live in the PostgreSQL schema `dronescan` of the module's database: the `[core.database]` pool of its
//! file (or the shared pool its `[core] database` names). `init` applies the migrations compiled into the module
//! (`migrations/`) and fails the instance if there is no database or the migration fails. The users and exceptional
//! channels are cached in memory ([`store`]), as are the spam tables; REHASH reloads them.
//!
//! # Access
//!
//! Only IRC operators are answered, and only those who are users: their services account names a row of the users
//! table and its account ID is non-zero and the one stored with the row. There is no login, no password and no
//! access without an account (see [`commands`]). The first user comes from `bootstrap_user`, a services account and its
//! account ID: while the users table is empty, `init` adds that account at level 1000 with that ID and warns that the
//! key should now be removed. Once any user exists it does nothing. Otherwise an account ID is stored only by ADDUSER
//! and for the users `dronescan-import` left pending, which the first `Ready` resolves (`pending`).
//!
//! # Config reload
//!
//! No setting is applied live: `reload_config` accepts an unchanged file and refuses any change with an error asking
//! for a reload (unload and load) of the instance.

#![warn(missing_docs)]

mod cnum;
pub mod commands;
pub mod config;
pub mod console;
pub mod detect;
pub mod drone;
pub mod flood;
pub mod grant;
pub mod import;
mod metrics;
mod pending;
pub mod spam;
pub mod spy;
pub mod state;
pub mod store;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod testlog;

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, JoinKind, Manifest, Module, ModuleError, NetEvent,
    Subscription,
};
use rustworld_db::migrate;
use rustworld_mesh::InboundTarget;
use sqlx::migrate::Migrator;

pub use crate::config::Config;
use crate::drone::Detector;
use crate::flood::Floods;
use crate::spam::Spam;
use crate::spam::wire::{Clock, History, Pending};
use crate::spy::Spies;
use crate::store::Store;

/// Factory kind of this module.
pub const KIND: &str = "dronescan";

/// The PostgreSQL schema the module's tables live in.
pub const SCHEMA: &str = "dronescan";

/// The module's migrations, compiled into the binary.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whether the network has been seen whole yet (GNUWorld's `BURST` and `RUN` states): `Run` from the first `Ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// Before the first `Ready`.
    Burst,
    /// After it.
    Run,
}

/// The dronescan module.
pub struct Dronescan {
    config: Config,
    /// The tables and their cache; set by `init`.
    store: Option<Store>,
    /// When the process started, as far as the module knows (unix ms; [`process_started_ms`]): STATUS's uptime.
    started_ms: u64,
    /// The network state the module is in.
    state: RunState,
    /// Drone detection: settings, scores and the active list.
    drone: Detector,
    /// The active list's expiry timer, once armed.
    expiry_timer: Option<u64>,
    /// The periodic calibration timer, once armed.
    recalibration_timer: Option<u64>,
    /// Join floods, nick floods and the G-line queue.
    floods: Floods,
    /// The join counter's timer, once armed.
    join_timer: Option<u64>,
    /// The nick counter's timer, once armed.
    nick_timer: Option<u64>,
    /// The G-line queue's timer, once armed (it runs from `init`).
    gline_timer: Option<u64>,
    /// The spam engine.
    spam: Spam,
    /// The spam engine's clock.
    spam_clock: Clock,
    /// Spam actions waiting for their delay, by timer id.
    spam_pending: BTreeMap<u64, Pending>,
    /// Spam actions whose timer the host refused, armed again at the next event.
    spam_unarmed: Vec<Pending>,
    /// The spam sweep's timer, once armed (it runs from `init`).
    spam_sweep_timer: Option<u64>,
    /// Whether the sweep should run (set when it is first armed): without a timer it is armed at the next event.
    spam_sweep_wanted: bool,
    /// When a repeat cap was last warned of (unix seconds).
    spam_cap_warned: Option<i64>,
    /// The states of the last two network deliveries (for quits).
    history: History,
    /// The spy clients.
    spies: Spies,
    /// The spy clients' minute sweep timer, once armed (it runs from `init`).
    spy_sweep_timer: Option<u64>,
    /// The state a hot upgrade handed over, decoded by `restore_state` and applied by `init` ([`state`]).
    restored: Option<state::SavedState>,
    /// Whether the next calibration's check leaves out the channels on the active list (the first after a hot
    /// upgrade, whose active list was handed over).
    skip_active_once: bool,
    /// Whether the next `Ready` resolves the users `dronescan-import` left pending ([`pending`]): set at load, and by
    /// a REHASH while the network is not up.
    pending_users_due: bool,
    /// The resolution of the pending users: its lookups in flight ([`pending`]).
    pending: pending::Resolver,
}

impl Dronescan {
    /// The module from its parsed config.
    pub fn new(config: Config) -> Dronescan {
        Dronescan {
            drone: Detector::new(&config),
            floods: Floods::new(&config),
            config,
            store: None,
            started_ms: process_started_ms(),
            state: RunState::Burst,
            expiry_timer: None,
            recalibration_timer: None,
            join_timer: None,
            nick_timer: None,
            gline_timer: None,
            spam: Spam::new(rustworld_util::time::now_unix_ms()),
            spam_clock: Clock::new(),
            spam_pending: BTreeMap::new(),
            spam_unarmed: Vec::new(),
            spam_sweep_timer: None,
            spam_sweep_wanted: false,
            spam_cap_warned: None,
            history: History::default(),
            spies: Spies::new(rustworld_util::time::now_unix_ms()),
            spy_sweep_timer: None,
            restored: None,
            skip_active_once: false,
            pending_users_due: true,
            pending: pending::Resolver::default(),
        }
    }
}

/// When the process started (unix ms), for STATUS's uptime (GNUWorld's server start, `STATUSCommand.cc` 50): the
/// core does not expose it, so it is the time this module's code first ran in the process, the first instance made.
/// Reloads and further instances keep it.
pub fn process_started_ms() -> u64 {
    static STARTED: OnceLock<u64> = OnceLock::new();
    *STARTED.get_or_init(rustworld_util::time::now_unix_ms)
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Dronescan::new(Config::parse(table)?)))
}

/// The manifest of an instance with `config`.
fn manifest(config: &Config) -> Manifest {
    Manifest {
        presence: config.presence(),
        subscription: Subscription::kinds([
            EventKind::Message,
            EventKind::Join,
            EventKind::Part,
            // Kick and OperChange keep the state of the previous delivery current for a quit (spam::wire).
            EventKind::Kick,
            EventKind::OperChange,
            EventKind::UserConnected,
            EventKind::UserQuit,
            EventKind::UserKilled,
            EventKind::NickChange,
            EventKind::ServerLinked,
            EventKind::ServerSplit,
            EventKind::Timer,
            EventKind::PoolLanded,
            EventKind::PoolRefused,
            EventKind::PoolGone,
        ]),
        scopes: grant::SCOPE_NOTES.iter().map(|(s, _)| *s).collect(),
        network: grant::network_needs(config),
        log_channels: vec![console::log_channel(config)],
        ..Manifest::default()
    }
}

/// Accepts `raw` only when it parses to `current` (see the crate documentation).
fn reload_config(current: &Config, raw: &toml::Table) -> Result<(), ModuleError> {
    if Config::parse(raw)? == *current {
        return Ok(());
    }
    Err(ModuleError::Config(
        "dronescan applies no setting live; reload the instance to use the changed file".to_owned(),
    ))
}

impl Module for Dronescan {
    fn manifest(&self) -> Manifest {
        manifest(&self.config)
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let pool = ctx.database().ok_or_else(|| {
                ModuleError::Other(
                    "no database: set [core.database] (with `url`) or `database` in the [core] table of the \
                     module's file"
                        .to_owned(),
                )
            })?;
            migrate::run_embedded(&pool, &MIGRATOR, SCHEMA)
                .await
                .map_err(|e| ModuleError::Other(format!("migrating schema {SCHEMA}: {e}")))?;
            let mut store = Store::open(pool)
                .await
                .map_err(|e| ModuleError::Other(format!("loading the {SCHEMA} tables: {e}")))?;
            bootstrap(ctx, &self.config, &mut store).await?;
            let bad = self.spam.load(store.spam());
            spam::wire::log_load_warnings(ctx, &self.spam, &bad);
            // After the load, which forgets the repeat tracking a hot upgrade carried.
            self.apply_restored();
            tracing::info!(
                instance = %ctx.instance(),
                database = %ctx.database_name().unwrap_or_default(),
                schema = SCHEMA,
                users = store.users().count(),
                exceptional_channels = store.exceptional_channels().count(),
                spam_events = store.spam().events.len(),
                spam_rules = store.spam().rules.len(),
                monitored_channels = store.spam().monitored.len(),
                "dronescan database ready"
            );
            metrics::register(ctx);
            self.set_gauges(ctx);
            self.store = Some(store);
            self.arm_expiry(ctx);
            self.arm_recalibration(ctx);
            self.arm_flood_timers(ctx);
            self.arm_spam_sweep(ctx);
            self.arm_spy_sweep(ctx);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            self.history.observe(d.seq, &d.snapshot);
            self.spam_tick(ctx);
            if self.pending.wants_timer() {
                self.pending.arm(ctx);
            }
            match &d.event {
                NetEvent::Message(msg) => {
                    // GNUWorld checks a text for spam before it is read as a command (dronescan.cc 593, 426).
                    self.spam_message(ctx, &d.snapshot, msg);
                    // A spy reads no commands and answers no CTCP (dronescan.cc 452-458, 773-779).
                    let to_spy =
                        matches!(msg.target, InboundTarget::Pseudo(s) if self.spies.owns(s));
                    if !to_spy {
                        commands::dispatch(self, ctx, msg, &d.snapshot).await;
                    }
                }
                NetEvent::Join {
                    channel,
                    session,
                    kind,
                } => {
                    let settings = &self.drone.settings;
                    let net = &d.snapshot;
                    console::on_join(ctx, net, &self.config, settings, channel, *session, *kind);
                    if ctx.my_pseudo() == Some(*session)
                        && rustworld_util::irc::casefold_eq(channel, &self.config.console_channel)
                    {
                        self.join_service_channels(ctx, net);
                    }
                    // GNUWorld's OnJoin returns for a create or a burst join (dronescan.cc 555-561).
                    if *kind == JoinKind::Live {
                        self.on_channel_join(ctx, net, channel);
                        self.on_flood_join(ctx, net, channel, *session);
                    }
                }
                NetEvent::Kick {
                    channel,
                    target,
                    by,
                    reason,
                } => self.on_spy_kick(ctx, &d.snapshot, channel, *target, *by, reason),
                NetEvent::PoolUser(event) => self.on_spy_pool(ctx, &d.snapshot, event),
                NetEvent::Shutdown { .. } => {
                    let net = Arc::clone(&d.snapshot);
                    self.spies_run(ctx, &net, |s, _| s.shutdown());
                }
                NetEvent::Part {
                    channel,
                    session,
                    reason,
                } => {
                    self.on_flood_part(&d.snapshot, channel, *session);
                    // GNUWorld's OnPart counts the part, then checks its reason (dronescan.cc 577-587).
                    self.spam_part(ctx, &d.snapshot, channel, *session, reason);
                }
                NetEvent::ServerLinked { .. } => self.on_server_linked(ctx, &d.snapshot),
                NetEvent::ServerSplit { .. } => self.mark_split(),
                NetEvent::Ready => {
                    let linked = self.state == RunState::Run;
                    self.on_ready(ctx, &d.snapshot);
                    // GNUWorld's BurstChannels introduces the spies (dronescan.cc 400-420), once per link.
                    if !linked {
                        self.spies_run(ctx, &d.snapshot, |s, w| s.ready(w));
                    }
                    if std::mem::take(&mut self.pending_users_due)
                        && let Some(store) = self.store.as_mut()
                    {
                        let net = &d.snapshot;
                        self.pending.start(ctx, &self.config, store, net).await;
                    }
                }
                NetEvent::Resync => self.on_resync(ctx, &d.snapshot),
                NetEvent::LinkLost { .. } => self.state = RunState::Burst,
                NetEvent::UserConnected { session, .. } => self.on_connect(&d.snapshot, *session),
                NetEvent::UserQuit {
                    session,
                    reason,
                    hinted,
                    ..
                } => {
                    self.spam_quit(ctx, *session, reason, *hinted);
                    self.drone.forget(*session);
                    self.spies.forget(*session);
                }
                NetEvent::UserKilled { session, .. } => {
                    self.drone.forget(*session);
                    self.spies.forget(*session);
                }
                NetEvent::NickChange { session, .. } => {
                    self.on_nick_change(ctx, &d.snapshot, *session);
                    self.on_flood_nick(ctx, &d.snapshot, *session);
                }
                // Only the timers this instance armed count; one handed over by a hot upgrade is stale.
                NetEvent::Timer { id } if self.expiry_timer == Some(*id) => self.on_expire(ctx),
                NetEvent::Timer { id } if self.recalibration_timer == Some(*id) => {
                    self.on_recalibrate(ctx, &d.snapshot);
                }
                NetEvent::Timer { id } if self.join_timer == Some(*id) => {
                    self.on_join_timer(ctx, &d.snapshot);
                }
                NetEvent::Timer { id } if self.nick_timer == Some(*id) => {
                    self.on_nick_timer(ctx, &d.snapshot);
                }
                NetEvent::Timer { id } if self.gline_timer == Some(*id) => self.on_gline_timer(ctx),
                NetEvent::Timer { id } if self.spam_sweep_timer == Some(*id) => {
                    self.on_spam_sweep(ctx);
                }
                NetEvent::Timer { id } if self.spam_pending.contains_key(id) => {
                    self.on_spam_timer(ctx, *id);
                }
                NetEvent::Timer { id } if self.spies.timer.is_some_and(|(t, _)| t == *id) => {
                    self.on_spy_timer(ctx, &d.snapshot);
                }
                NetEvent::Timer { id } if self.spy_sweep_timer == Some(*id) => {
                    self.on_spy_sweep(ctx, &d.snapshot);
                }
                NetEvent::Timer { id } if self.pending.timer == Some(*id) => {
                    if let Some(store) = self.store.as_mut() {
                        let net = &d.snapshot;
                        self.pending.on_timer(ctx, &self.config, store, net).await;
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// The state a hot upgrade carries ([`state`]).
    fn save_state(&self) -> Option<(u32, Vec<u8>)> {
        match state::encode(&self.save()) {
            Ok(bytes) => Some((state::STATE_VERSION, bytes)),
            Err(e) => {
                tracing::error!(error = %e, "dronescan state not handed over");
                None
            }
        }
    }

    /// Takes the state of an older process ([`state`]); `init` applies it.
    fn restore_state(&mut self, version: u32, bytes: &[u8]) -> Result<(), ModuleError> {
        self.restore(version, bytes)
    }

    /// Validates the new file; nothing is applied live (see the crate documentation).
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        reload_config(&self.config, raw)
    }
}

/// Adds `bootstrap_user` (its account and ID) at level 1000 while the users table is empty (see the crate docs).
pub(crate) async fn bootstrap(
    ctx: &Ctx,
    config: &config::Config,
    store: &mut Store,
) -> Result<(), ModuleError> {
    let Some(boot) = &config.bootstrap_user else {
        return Ok(());
    };
    if store.users().next().is_some() {
        crate::console::log_only(
            ctx,
            tracing::Level::INFO,
            "bootstrap_user ignored: users exist",
        );
        return Ok(());
    }
    let new = store::NewUser {
        account: boot.account.clone(),
        account_id: boot.id,
        access: commands::level::ADMIN,
        by: "bootstrap".to_owned(),
        at: i64::try_from(rustworld_util::time::now_unix_ms()).unwrap_or(i64::MAX),
    };
    let user = store.add_user(&new).await.map_err(|e| {
        ModuleError::Other(format!("adding the bootstrap_user {}: {e}", boot.account))
    })?;
    let text = format!(
        "made {} (account ID {}) the first user (level {}) from bootstrap_user; remove the key",
        user.account,
        boot.id,
        commands::level::ADMIN
    );
    crate::console::log_only(ctx, tracing::Level::WARN, &text);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
