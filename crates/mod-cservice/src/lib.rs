//! mod.cservice: GNUWorld's channel service X (`mod.cservice`) ported to RustWorld.
//!
//! Phase 1 of the port (specs/2026-12-23-mod-cservice-port.md): the crate, its config ([`config`]), the load-time
//! check of GNUWorld's schema and the texts store ([`store`]), command dispatch with GNUWorld's flood points and
//! ignores ([`dispatch`], [`flood`]) and the information commands HELP, SHOWCOMMANDS and SHOWIGNORE ([`commands`]).
//! Phase 2 (specs/2026-12-24-mod-cservice-phase-2.md): the full cache of GNUWorld's tables ([`cache`]), kept current
//! by notify triggers and a reconcile ([`store::notify`], [`sync`]), with the web relay, and network sessions bound to
//! their users with their account flags ([`accounts`]).
//! Phase 3 (specs/2026-12-24-mod-cservice-phase-3.md): GNUWorld's login chain ([`auth`]: passwords, SCRAM records,
//! TOTP, IP restriction, `authenticateUser`, `processAuthentication`, `doCommonAuth`), the admin level ([`access`]) and
//! the commands LOGIN, NEWPASS, SUSPENDME and HELLO ([`commands`]).
//! Phase 4 (specs/2026-12-24-mod-cservice-phase-4.md): GNUWorld's effective access level, the coder level and FORCE
//! ([`access`]), the read commands ACCESS, CHANINFO, INFO, STATUS, ISREG, VERIFY and SHOWCOMMANDS' per-channel view,
//! FORCE and UNFORCE ([`commands`]), GNUWorld's text helpers ([`text`]) and the `adminlog` row of every command of an
//! admin ([`dispatch`]).
//!
//! # Database
//!
//! The database is GNUWorld's own cservice database, through the `[core.database]` pool of the module's file; the
//! module refuses to load without it. GNUWorld's schema is used unchanged: the module never creates or alters its
//! tables, and refuses to load when one it reads, or a column of it, is missing. Times are the database server's, as
//! GNUWorld's `currentTime()`: the local clock plus the offset measured at load.
//!
//! # Timers
//!
//! The expiry timer runs every `expire_interval` (GNUWorld's `scheduleExpireCheck`, cservice.cc 2944-2953); in phase
//! 1 it lifts the ignores that have ended. The cache timer runs every `cache_interval` (2955-2960): the
//! `users_lastseen` refresh of users logged in for over a day, and every channel's FORCE cleared (phase 4). The
//! sync's reconcile runs 5 s after the load and every 10 minutes ([`sync`]). Phase 5 adds the idle part to the cache
//! timer and the reop timer, every `connection_check_frequency` ([`channel::presence`]).
//!
//! # Presence
//!
//! Phase 5 (specs/2026-12-23-mod-cservice-phase-5.md): X joins its AUTOJOIN channels when its pseudo-user appears,
//! keeps itself opped, enforces NOOP, STRICTOP and SUSPEND, sets the auto-topic, ops and voices on join and parts idle
//! channels ([`channel`]).
//!
//! # Config reload
//!
//! No setting is applied live yet: `reload_config` accepts an unchanged file and refuses any change with an error
//! asking for a reload (unload and load) of the instance.

#![warn(missing_docs)]

pub mod access;
pub mod accounts;
pub mod auth;
pub mod cache;
pub mod channel;
pub mod commands;
pub mod config;
pub mod dispatch;
pub mod flood;
pub mod levels;
pub mod metrics;
pub mod notes;
pub mod store;
pub mod sync;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod testkit;
pub mod text;
pub mod writes;

use std::time::Duration;

use rustworld_core::grant::NetworkNeeds;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, Manifest, Module, ModuleError, NetEvent, Scope,
    Subscription,
};
use rustworld_mesh::{InboundTarget, State};

use crate::cache::Cache;
pub use crate::config::Config;
use crate::flood::Flood;
use crate::store::{Store, Texts};

/// Factory kind of this module.
pub const KIND: &str = "cservice";

/// Why the module needs each scope it asks for (shown by `rustworld grant`).
pub const SCOPE_NOTES: [(Scope, &str); 12] = [
    (
        Scope::Pseudo,
        "its pseudo-user X: the command replies and CTCP answers, its parts, and the OPLOG notices to channel \
         operators (WALLCHOPS)",
    ),
    (
        Scope::ServerNotice,
        "flood warnings and web notices to relay_channel as server notices (GNUWorld's logAdminMessage)",
    ),
    (
        Scope::AccountSet,
        "the account of a client at LOGIN and the account flags of logged-in clients (GNUWorld's UserLogin and \
         sendAccountFlags)",
    ),
    (
        Scope::ChannelMode,
        "X's op, deop, voice and devoice in registered channels and the modes it sets there; the server's +R and \
         its op of X (GNUWorld's doTheRightThing and mode enforcement)",
    ),
    (Scope::ChannelKick, "KICK in registered channels"),
    (
        Scope::ChannelTopic,
        "the auto-topic and TOPIC in registered channels",
    ),
    (Scope::ChannelInvite, "INVITE and the auto-invite at login"),
    (Scope::ChannelClearmode, "CLEARMODE in registered channels"),
    (
        Scope::ChannelRegister,
        "+R on registered channels (at the burst, on a join and when X reops itself)",
    ),
    (
        Scope::ChannelBurst,
        "X's joins of its registered channels, opped, with their modes (GNUWorld's BurstChannels and JOIN)",
    ),
    (
        Scope::ChannelBurstTs,
        "those joins with the channel's registration TS, which an older TS takes over",
    ),
    (
        Scope::UserOpmode,
        "+x at login for a user with AUTOHIDE (GNUWorld's OpMode +x; a user OPMODE from the server)",
    ),
];

/// The manifest of an instance with `config`: the pseudo-user (no channels yet), the events dispatch and the flood
/// control read, and the scopes of [`SCOPE_NOTES`]. It answers no registration check.
pub fn manifest(config: &Config) -> Manifest {
    Manifest {
        presence: config.presence(),
        subscription: Subscription::kinds([
            EventKind::Message,
            EventKind::UserConnected,
            EventKind::AccountChange,
            EventKind::UserQuit,
            EventKind::UserKilled,
            EventKind::Timer,
            EventKind::DbNotify,
            EventKind::Join,
            EventKind::Part,
            EventKind::MemberStatus,
        ]),
        scopes: SCOPE_NOTES.iter().map(|(s, _)| *s).collect(),
        network: NetworkNeeds {
            scope_notes: SCOPE_NOTES
                .iter()
                .map(|(scope, note)| (*scope, (*note).to_owned()))
                .collect(),
            ..NetworkNeeds::default()
        },
        ..Manifest::default()
    }
}

/// The texts of a module without a database (never used once `init` has run).
static NO_TEXTS: Texts = Texts::empty();

/// The cservice module.
pub struct Cservice {
    config: Config,
    /// GNUWorld's database and what is held of it; set by `init`.
    store: Option<Store>,
    /// The flood state and the ignores.
    flood: Flood,
    /// GNUWorld's cached tables and the account bindings.
    cache: Cache,
    /// The expiry timer, once armed.
    expire_timer: Option<u64>,
    /// The sync's timers and pending notifications.
    sync: crate::sync::SyncState,
    /// The `users_lastseen` refresh timer (`cache_interval`), once armed.
    cache_timer: Option<u64>,
    /// Whether the notify triggers are in place.
    triggers: bool,
    /// Whether the cache was loaded with the channel `*`, so that losing it stops the module (R10).
    star_required: bool,
    /// Whether a missing coder channel has been logged (S5).
    coder_warning: crate::access::StarWarning,
    /// The database time the login delay counts from (R2): the load and every `Ready`.
    login_anchor: i64,
    /// The commands run that succeeded since the load (GNUWorld's `totalCommands`, for `STATUS *`).
    total_commands: u64,
    /// The database errors told since the load (GNUWorld's `dbErrors`, `dbErrorMessage`).
    db_errors: u64,
    /// The local time of the load (for `STATUS *`'s uptime and rate, GNUWorld's uplink start time).
    loaded_at: i64,
    /// HELLO's blocked addresses (an IPv6 one by its /64) and until when, database time (`helloIPList`).
    hello_blocks: std::collections::BTreeMap<String, i64>,
    /// The channels X joined (GNUWorld's `joinCount`).
    join_count: i64,
    /// Whether this load has burst its channels (T8).
    bursted: bool,
    /// X's last join seen: the channel (casefolded) and its update ([`channel::presence`]).
    own_join: Option<(String, Option<rustworld_core::StateSeq>)>,
    /// The reop timer (`connection_check_frequency`), once armed.
    reop_timer: Option<u64>,
    /// When the last sweep ran, local milliseconds ([`channel::sweep`]).
    last_sweep_ms: Option<u64>,
    /// Whether a sweep asked for inside the rate limit's window waits for the reop timer.
    sweep_due: bool,
    /// The channel acts refused while the current event is handled (logged once at its end).
    refusals: crate::channel::Refusals,
    /// Set by a command that wants its adminlog row although the sender's admin level is 0 after it (SET DISABLEAUTH
    /// ON, V13g); cleared before each command ([`dispatch`]).
    admin_log_anyway: bool,
}

impl Cservice {
    /// The module from its parsed config.
    pub fn new(config: Config) -> Cservice {
        Cservice {
            config,
            store: None,
            flood: Flood::default(),
            cache: Cache::new(),
            expire_timer: None,
            sync: crate::sync::SyncState::default(),
            cache_timer: None,
            triggers: true,
            star_required: false,
            coder_warning: crate::access::StarWarning::default(),
            login_anchor: 0,
            hello_blocks: std::collections::BTreeMap::new(),
            total_commands: 0,
            db_errors: 0,
            loaded_at: 0,
            join_count: 0,
            bursted: false,
            own_join: None,
            reop_timer: None,
            last_sweep_ms: None,
            sweep_due: false,
            refusals: crate::channel::Refusals::default(),
            admin_log_anyway: false,
        }
    }

    /// The texts from the database.
    pub fn texts(&self) -> &Texts {
        self.store.as_ref().map_or(&NO_TEXTS, Store::texts)
    }

    /// The flood state and the ignores.
    pub fn flood(&self) -> &Flood {
        &self.flood
    }

    /// The cache of GNUWorld's tables and the account bindings.
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// The local time, unix seconds.
    fn now() -> i64 {
        i64::try_from(rustworld_util::time::now_unix_ms() / 1000).unwrap_or(i64::MAX)
    }

    /// GNUWorld's `currentTime()` (cservice.cc 5937-5940) at local time `now`: the database server's time.
    pub fn current_time(&self, now: i64) -> i64 {
        now.saturating_add(self.store.as_ref().map_or(0, Store::db_offset))
    }

    /// Arms the expiry timer; the error when the host refuses it.
    fn arm_expire(&mut self, ctx: &Ctx) -> Result<(), ModuleError> {
        let every = self.config.expire_interval.max(Duration::from_secs(1));
        let id = ctx
            .set_timer(every)
            .map_err(|e| ModuleError::Other(format!("arming the expiry timer: {e}")))?;
        self.expire_timer = Some(id);
        Ok(())
    }

    /// Arms the `users_lastseen` refresh timer (GNUWorld's cache timer, cservice.cc 2955-2960).
    fn arm_cache(&mut self, ctx: &Ctx) -> Result<(), ModuleError> {
        let every = self.config.cache_interval.max(Duration::from_secs(1));
        let id = ctx
            .set_timer(every)
            .map_err(|e| ModuleError::Other(format!("arming the cache timer: {e}")))?;
        self.cache_timer = Some(id);
        Ok(())
    }

    /// Arms the reop timer (GNUWorld's `scheduleDbConnectionCheck`, cservice.cc 2928-2935, T10).
    fn arm_reop(&mut self, ctx: &Ctx) -> Result<(), ModuleError> {
        let every = self
            .config
            .connection_check_frequency
            .max(Duration::from_secs(1));
        let id = ctx
            .set_timer(every)
            .map_err(|e| ModuleError::Other(format!("arming the reop timer: {e}")))?;
        self.reop_timer = Some(id);
        Ok(())
    }

    /// The reop timer: `performReops` (T10) and a sweep due ([`Cservice::reop_tick`]), the timer armed again.
    pub(crate) fn on_reop_timer(&mut self, ctx: &Ctx, net: &State) {
        let now_ms = rustworld_util::time::now_unix_ms();
        let now_db = self.current_time(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX));
        self.reop_tick(ctx, net, now_ms, now_db);
        if let Err(e) = self.arm_reop(ctx) {
            ctx.log_event(tracing::Level::ERROR, None, &e.to_string());
        }
    }

    /// What the load does once the cache is up, at local time `now_ms`: the login delay (R2), the TOTP switch warnings
    /// (R11, V3) and the bindings of the snapshot.
    pub(crate) fn loaded(&mut self, ctx: &Ctx, now_ms: u64) {
        let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
        self.loaded_at = now;
        self.start_login_delay(self.current_time(now));
        self.warn_totp_switch(ctx);
        if let Some(warning) = self.config.irc_totp_warning() {
            ctx.log_event(tracing::Level::WARN, None, warning);
        }
        self.bind_all(ctx, &ctx.snapshot(), now);
    }

    /// The cache timer (cservice.cc 2955-2960): the `users_lastseen` refresh (`cacheExpireUsers`), every channel's
    /// forced levels cleared (`cacheExpireLevels`), the timer armed again.
    pub(crate) async fn on_cache_timer(&mut self, ctx: &Ctx) {
        let refreshed = self.refresh_lastseen(ctx, Cservice::now()).await;
        ctx.log_event(
            tracing::Level::DEBUG,
            Some(crate::accounts::LOG_TARGET),
            &format!("updated {refreshed} last_seen records for people logged in for >24 hours"),
        );
        self.clear_forces(ctx);
        let now_db = self.current_time(Cservice::now());
        self.part_idle_channels(ctx, &ctx.snapshot(), now_db).await;
        if let Err(e) = self.arm_cache(ctx) {
            ctx.log_event(tracing::Level::ERROR, None, &e.to_string());
        }
    }

    /// The expiry timer (`scheduleExpireCheck`, cservice.cc 2944-2953): the ended ignores lifted, the stale IP points
    /// dropped, the timer armed again.
    fn on_expire(&mut self, ctx: &Ctx, now: i64) {
        for mask in self.flood.expire(self.current_time(now)) {
            self.silence(ctx, vec![rustworld_mesh::SilenceChange::remove(&mask)]);
        }
        let flood_duration =
            i64::try_from(self.config.flood_duration.as_secs()).unwrap_or(i64::MAX);
        self.flood.prune_ip_points(now, flood_duration);
        if let Err(e) = self.arm_expire(ctx) {
            ctx.log_event(tracing::Level::ERROR, None, &e.to_string());
        }
    }
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Cservice::new(Config::parse(table)?)))
}

/// The error of a load without the `[core.database]` pool.
fn no_database() -> ModuleError {
    ModuleError::Other(
        "no database: set core.database (a [core.database] table with `url`, or `database` in the [core] table) \
         in the module's file, the pool to GNUWorld's cservice database"
            .to_owned(),
    )
}

/// Accepts `raw` only when it parses to `current` (see the crate documentation).
fn reload_config(current: &Config, raw: &toml::Table) -> Result<(), ModuleError> {
    if Config::parse(raw)? == *current {
        return Ok(());
    }
    Err(ModuleError::Config(
        "cservice applies no setting live; reload the instance to use the changed file".to_owned(),
    ))
}

impl Module for Cservice {
    fn manifest(&self) -> Manifest {
        manifest(&self.config)
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let pool = ctx.database().ok_or_else(no_database)?;
            self.start(ctx, pool, ctx.database_name()).await?;
            if let Some(store) = &self.store {
                let (variables, languages, translations, help) = store.texts().counts();
                tracing::info!(
                    instance = %ctx.instance(),
                    database = %ctx.database_name().unwrap_or_default(),
                    variables,
                    languages,
                    translations,
                    help,
                    db_offset = store.db_offset(),
                    "cservice database ready"
                );
            }
            self.loaded(ctx, rustworld_util::time::now_unix_ms());
            self.arm_cache(ctx)?;
            self.arm_reop(ctx)?;
            self.arm_expire(ctx)
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            match &d.event {
                NetEvent::Message(msg) => {
                    let now = Cservice::now();
                    let now_db = self.current_time(now);
                    if let InboundTarget::Channel(channel) = &msg.target {
                        // `OnChannelMessage`, `OnChannelNotice` and `OnChannelCTCP` look the channel up first
                        // (cservice.cc 914, 1069, 1159): a message in it marks it used (T5). A deaf (`+d`) X never
                        // receives one from its server, so for it a message marks nothing; the core delivers them.
                        if !self.config.umodes.contains('d') {
                            self.touch_channel(channel, now_db);
                        }
                    }
                    self.on_message(ctx, &d.snapshot, msg, now, now_db).await;
                }
                NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                    self.flood.forget(*session);
                    self.on_session_gone(*session);
                }
                NetEvent::UserConnected { session, kind, .. } => {
                    let now_ms = rustworld_util::time::now_unix_ms();
                    let now_db =
                        self.current_time(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX));
                    self.on_user_connected(ctx, &d.snapshot, *session, *kind, now_ms, now_db)
                        .await;
                    self.burst_on_connect(ctx, &d.snapshot, *session, now_db);
                    if ctx.my_pseudo() == Some(*session) {
                        // X (introduced again) has an empty SILENCE list.
                        self.reconcile_silences(ctx, &d.snapshot);
                    }
                }
                NetEvent::AccountChange { session, account } => {
                    let account = account.as_deref();
                    self.on_account_change(ctx, &d.snapshot, *session, account, Cservice::now());
                }
                NetEvent::Timer { id } if self.expire_timer == Some(*id) => {
                    self.on_expire(ctx, Cservice::now());
                }
                NetEvent::Timer { id } if self.reop_timer == Some(*id) => {
                    self.on_reop_timer(ctx, &d.snapshot);
                }
                NetEvent::Part { channel, .. } => {
                    // `OnPart`'s `handleChannelPart` (cservice.cc 5008-5014, 1304-1306) looks the channel up first: a
                    // part marks it used (T5). The rest of `handleChannelPart` is phase 9's.
                    self.touch_channel(channel, self.current_time(Cservice::now()));
                }
                NetEvent::Join {
                    channel, session, ..
                } => {
                    let now_db = self.current_time(Cservice::now());
                    self.on_channel_join(ctx, &d.snapshot, channel, *session, d.seq, now_db);
                }
                NetEvent::MemberStatus {
                    channel,
                    session,
                    op,
                    was_op,
                    by,
                    ..
                } => {
                    let now_db = self.current_time(Cservice::now());
                    self.on_member_status(
                        ctx,
                        &d.snapshot,
                        channel,
                        *session,
                        *op,
                        *was_op,
                        *by,
                        d.seq,
                        now_db,
                    );
                }
                NetEvent::Timer { id } if self.cache_timer == Some(*id) => {
                    self.on_cache_timer(ctx).await;
                }
                NetEvent::Timer { id } => {
                    self.on_sync_timer(ctx, &d.snapshot, *id).await;
                }
                NetEvent::DbNotify {
                    channel, payload, ..
                } => {
                    self.on_notify(ctx, channel, payload);
                }
                NetEvent::Ready => {
                    // R2: a (re)established link starts the login delay; a `Resync` alone (a module that fell
                    // behind) does not, so an overflowed inbox cannot hold logins back.
                    self.start_login_delay(self.current_time(Cservice::now()));
                    let now_ms = rustworld_util::time::now_unix_ms();
                    let now_db =
                        self.current_time(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX));
                    self.burst_on_ready(ctx, &d.snapshot, now_ms, now_db);
                    self.reconcile_silences(ctx, &d.snapshot);
                }
                NetEvent::Resync => {
                    self.reconcile(ctx, &d.snapshot).await;
                    self.bind_all(ctx, &d.snapshot, Cservice::now());
                    self.flood
                        .retain_sessions(|s| d.snapshot.users.contains_key(s));
                    self.reconcile_silences(ctx, &d.snapshot);
                    // Member status events may have been dropped with the inbox: enforce again.
                    let now_ms = rustworld_util::time::now_unix_ms();
                    let now_db =
                        self.current_time(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX));
                    self.request_sweep(ctx, &d.snapshot, now_ms, now_db);
                }
                _ => {}
            }
            self.log_refusals(ctx);
            self.check_admin_channel(ctx)
        })
    }

    /// Validates the new file; nothing is applied live (see the crate documentation).
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        reload_config(&self.config, raw)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
