//! mod.ccontrol: GNUWorld's oper services (`mod.ccontrol`) ported to RustWorld.
//!
//! The module appears as a pseudo-user that sits in the oper channels (`channels`) and logs to `msgchan`. Opers are
//! identified by their services account only; there are no passwords.
//!
//! # What it declares
//!
//! Its manifest declares what it needs from the core: its scopes, core control (for SHUTDOWN, REHASH and STATUS), its
//! `announce_nick` as the nick of its temporary user, and two log channels: `msgchan` for its log records except the
//! connection-limit reports (`module::<instance>::limits`), and `limitschan`, when set, for those reports. The core
//! posts both through the module's pseudo-user, at the level and rate of `[core.log]` in the module's file. What the
//! network's grant must allow it besides (operator classes, the registration check) is in [`grant`].
//!
//! # Database
//!
//! The tables live in the PostgreSQL schema `ccontrol` of the module's database: the `[core.database]` pool of its
//! file (or the shared pool its `[core] database` names; the old top-level `database` key still names a pool from the
//! old `databases` list, with a warning). `init` applies the migrations compiled into the module (`migrations/`) and
//! fails the instance if there is no database or the migration fails. Runtime queries schema-qualify their tables
//! (`ccontrol.opers`).
//!
//! # The first oper
//!
//! Opers are added by opers, so a fresh install needs one to start from: when `bootstrap_coder` names a services
//! account and the oper table is empty, `init` makes that account a CODER and warns that the key should now be
//! removed. Once any oper exists the key does nothing.
//!
//! # Announcements
//!
//! ANNOUNCE sends its global notice from a temporary user named `announce_nick` (with the pseudo-user's ident, host
//! and real name), which the core introduces and quits again. The module declares that nick in its manifest; the
//! network's grant must allow it too. When the core refuses it (the nick is in use, or another announcement is under
//! way), the notice comes from the module's own pseudo-user and the oper is told why.
//!
//! # Maintenance
//!
//! Every `maintenance_interval` the module lifts the oper suspensions that have ended, deletes the rows of expired
//! G-lines, gives up channel G-lines whose answer from the network is overdue, drops expired flood ignores, and logs
//! what it did to `msgchan`.
//!
//! # Registration checks
//!
//! The instance the core runs is a [`runner::Runner`]: it answers the registration checks at once and hands every
//! other event to a task of its own that runs the module, so a command or maintenance pass waiting on the database or
//! the network never holds a check back (the checks fail open). See [`runner`] and [`checks`].
//!
//! `impl CControl` is split: the event handling and the maintenance are here, the G-line helpers (answers of the
//! network, the `Resync` of the G-line table, the masks being set) in `gline_ops.rs`.
//!
//! # Oper channels
//!
//! `channels`, `msgchan` and `limitschan` are for IRC operators only: see [`operchan`].
//!
//! # Remote oper
//!
//! An oper with `auto_op` on is made an IRC operator, of the class `[oper_classes]` names for its level, when one of
//! its clients is recognised, and deopered when it no longer qualifies: see `auto_op`.
//!
//! # Log copies
//!
//! The module subscribes to its own log records: every line it logs to its main target (the msgchan) at INFO or above
//! is also sent to the online opers with `get_logs`, as GNUWorld does (see `commands::copy_log`).
//!
//! # Config reload
//!
//! No setting is applied live: the pseudo-user, its channels and the database are fixed for the life of a load.
//! `reload_config` accepts an unchanged file and refuses any change with an error asking for a reload (unload and
//! load) of the instance, which then applies the whole file.

#![warn(missing_docs)]

pub mod access;
pub(crate) mod auto_op;
pub mod checks;
mod cmd_changline;
mod cmd_channel;
mod cmd_commands;
mod cmd_gline;
mod cmd_info;
mod cmd_jupe;
mod cmd_limits;
mod cmd_misc;
pub(crate) mod cmd_opers;
pub mod commands;
pub mod config;
pub mod flood;
pub mod gline;
mod gline_ops;
pub mod grant;
pub mod help;
pub mod import;
pub mod limits;
mod metrics;
pub mod operchan;
mod own;
pub mod routes;
pub mod runner;
mod servers;
pub mod store;

use std::collections::{BTreeMap, BTreeSet};

use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, LogChannel, Manifest, Module, ModuleError, NetEvent,
    Scope, Subscription,
};
use rustworld_db::migrate;
use rustworld_util::irc::casefold;
use sqlx::migrate::Migrator;

use crate::access::{Gate, Level};
use crate::checks::SharedChecks;
use crate::commands::Handler;
pub use crate::config::Config;
use crate::gline::OperIps;
use crate::store::{NewOper, Store};

/// Factory kind of this module.
pub const KIND: &str = "ccontrol";

/// The PostgreSQL schema the module's tables live in.
pub const SCHEMA: &str = "ccontrol";

/// The longest connection-limit group name, in characters (GNUWorld's limit).
pub const MAX_GROUP_NAME: usize = 32;

/// Whether `name` may name a connection-limit group: 1 to [`MAX_GROUP_NAME`] characters, none of them a control
/// character or whitespace (a group is named as one word on the command line and shown in replies and logs). The
/// LIMITS commands and the HTTP API both hold names to this rule.
pub(crate) fn valid_group_name(name: &str) -> bool {
    let len = name.chars().count();
    (1..=MAX_GROUP_NAME).contains(&len)
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The module's migrations, compiled into the binary. (`sqlx::migrate!` rejects a bare `"migrations"`.)
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// The ccontrol module.
pub struct CControl {
    config: Config,
    /// The tables and their cache; set by `init`.
    store: Option<Store>,
    /// The checks every message to the pseudo-user passes.
    gate: Gate,
    /// The handler of each command, by canonical name.
    handlers: BTreeMap<&'static str, Handler>,
    /// What the information commands keep between messages.
    info: cmd_info::InfoState,
    /// The addresses IRC operators opered from, which GLINE leaves to FORCEGLINE.
    oper_ips: OperIps,
    /// Flood points of senders that are no known oper, and the masks ignored for flooding.
    flood: flood::Flood,
    /// The id of the pending maintenance timer, once armed.
    maintenance_timer: Option<u64>,
    /// The registration-check path's state (the connection-limit engine), shared with the runner.
    checks: SharedChecks,
    /// Whether the runner answers the registration checks (see [`runner`]); without it `handle` does. Fixed at
    /// construction ([`CControl::new`] or [`CControl::behind_runner`]).
    checks_elsewhere: bool,
    /// The channel G-lines stopped by an operator's address, which a second try may force.
    changline_exceptions: cmd_changline::ChannelGlineExceptions,
    /// G-lines sent and waiting for the network's answer before they are stored. Its set of wanted outcomes is shared
    /// with `auto_op`.
    pending_glines: cmd_changline::PendingGlines,
    /// G-lines set and removed by commands and the HTTP API, waiting for the network's answer.
    gline_ops: gline_ops::GlineOps,
    /// The automatic clone G-lines stored within the grace period, which the network may not show yet.
    auto_glines: gline_ops::RecentMasks,
    /// The oper-channel guard.
    operchan: operchan::OperChannels,
    /// The remote opers this instance gave.
    auto_op: auto_op::AutoOp,
    /// The bootstrap warning `init` logged, to log once more on the first `Ready` or `Resync`: during `init` the
    /// pseudo-user may not be on the network yet, so the message channel never saw it.
    bootstrap_warning: Option<String>,
}

impl CControl {
    /// The module from its parsed config.
    pub fn new(config: Config) -> CControl {
        let pending_glines = cmd_changline::PendingGlines::default();
        let auto_op = auto_op::AutoOp::sharing(pending_glines.wanted());
        CControl {
            config,
            store: None,
            gate: Gate::default(),
            handlers: commands::registry(),
            info: cmd_info::InfoState::default(),
            oper_ips: OperIps::new(),
            flood: flood::Flood::default(),
            maintenance_timer: None,
            checks: SharedChecks::default(),
            checks_elsewhere: false,
            changline_exceptions: cmd_changline::ChannelGlineExceptions::default(),
            pending_glines,
            gline_ops: gline_ops::GlineOps::default(),
            auto_glines: gline_ops::RecentMasks::default(),
            operchan: operchan::OperChannels::default(),
            auto_op,
            bootstrap_warning: None,
        }
    }

    /// The module run behind a [`runner::Runner`], which answers the registration checks itself.
    pub(crate) fn behind_runner(config: Config) -> CControl {
        CControl {
            checks_elsewhere: true,
            ..CControl::new(config)
        }
    }

    /// Sets the maintenance timer to fire after `maintenance_interval`; a failure is logged and leaves it unset.
    fn arm_maintenance(&mut self, ctx: &Ctx) {
        self.maintenance_timer = match ctx.set_timer(self.config.maintenance_interval) {
            Ok(id) => Some(id),
            Err(e) => {
                let text = format!("could not set the maintenance timer: {e}");
                ctx.log_event(tracing::Level::ERROR, None, &text);
                None
            }
        };
    }

    /// The periodic maintenance at `now` (unix ms): lifts ended suspensions, deletes the rows of expired G-lines, gives
    /// up overdue channel G-lines and drops expired flood ignores, logging how many suspensions and ignores ended to
    /// the module's log target.
    async fn maintenance(&mut self, ctx: &Ctx, now: i64) {
        if let Some(store) = self.store.as_mut() {
            for line in cmd_opers::expire_suspensions(store, now).await {
                ctx.log_event(tracing::Level::INFO, None, &line);
            }
            metrics::opers(ctx, store);
            // The expired rows go quietly, as in GNUWorld; only a failure is logged.
            if let Err(e) = store.expire_glines(now).await {
                ctx.log_event(
                    tracing::Level::WARN,
                    None,
                    &format!("[Refresh Glines] - error deleting expired G-lines: {e}"),
                );
            }
        }
        if let Some(store) = self.store.as_ref() {
            let at = tokio::time::Instant::now();
            self.pending_glines.expire(ctx, store, at).await;
        }
        let ended = self.flood.expire(now);
        if ended > 0 {
            let text = format!("[Refresh Ignores] - {ended} expired");
            ctx.log_event(tracing::Level::INFO, None, &text);
        }
    }

    /// Hands the current tables to the registration-check path.
    fn publish_tables(&self) {
        if let Some(store) = self.store.as_ref() {
            checks::lock(&self.checks).set_tables(store.shared_snapshot());
        }
    }

    /// The data layer, once `init` has loaded it.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }
}

/// Who the oper made from `bootstrap_coder` is recorded as created by.
const BOOTSTRAP: &str = "bootstrap";

/// What `init` did with `bootstrap_coder`.
#[derive(Debug, PartialEq, Eq)]
enum Bootstrap {
    /// The key is not set.
    Unset,
    /// The oper table was empty; this oper (its stored account) was added as a CODER.
    Created(String),
    /// The key is set but opers exist, so it was ignored.
    OpersExist,
}

/// Adds `account` as a CODER if the oper table is empty (see the crate documentation).
async fn bootstrap(store: &mut Store, account: Option<&str>) -> store::Result<Bootstrap> {
    let Some(account) = account else {
        return Ok(Bootstrap::Unset);
    };
    if store.opers().next().is_some() {
        return Ok(Bootstrap::OpersExist);
    }
    // As an oper added with ADDUSER, it starts without copies of the log lines (the column default).
    let oper = store
        .add_oper(&NewOper {
            account: account.to_owned(),
            account_id: None,
            level: Level::Coder.as_i16(),
            server: None,
            email: None,
            created_by: Some(BOOTSTRAP.to_owned()),
            at: now_ms(),
        })
        .await?;
    Ok(Bootstrap::Created(oper.account))
}

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(rustworld_util::time::now_unix_ms()).unwrap_or(i64::MAX)
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(runner::Runner::new(Config::parse(table)?)))
}

/// The manifest of an instance with `config`.
fn manifest(config: &Config) -> Manifest {
    Manifest {
        presence: config.presence(),
        subscription: Subscription::kinds([
            EventKind::Message,
            EventKind::RegCheck,
            EventKind::RegCheckDone,
            EventKind::UserConnected,
            EventKind::UserQuit,
            EventKind::UserKilled,
            EventKind::NickChange,
            EventKind::AccountChange,
            EventKind::OperChange,
            EventKind::Join,
            EventKind::GlineAdded,
            EventKind::GlineChanged,
            EventKind::GlineRemoved,
            EventKind::ServerLinked,
            EventKind::ServerSplit,
            EventKind::Timer,
            EventKind::ActionOutcome,
            EventKind::PacedDone,
            EventKind::TempDone,
            EventKind::NetConfigChanged,
        ]),
        scopes: BTreeSet::from([
            Scope::Pseudo,
            Scope::ServerNotice,
            Scope::ChannelMode,
            Scope::ChannelOpmode,
            Scope::ChannelClearmode,
            Scope::ChannelKick,
            Scope::ChannelTopic,
            Scope::ChannelInvite,
            Scope::Gline,
            Scope::Jupe,
            Scope::Broadcast,
            Scope::QueryAnswer,
            Scope::UserOpmode,
        ]),
        // The CODER command SHUTDOWN stops the whole daemon; REHASH, STATUS and the module list need it too.
        control: true,
        temp_nicks: vec![config.announce_nick.clone()],
        log_channels: log_channels(config),
        network: grant::network_needs(config),
    }
}

/// The log channels of an instance with `config`: its records in `msgchan`, except the limits reports, which go to
/// `limitschan` when one is set.
fn log_channels(config: &Config) -> Vec<LogChannel> {
    let mut channels = vec![LogChannel {
        channel: config.msgchan.clone(),
        targets: Vec::new(),
        exclude: vec![limits::LOG_TARGET.to_owned()],
    }];
    if !config.limitschan.is_empty() {
        channels.push(LogChannel {
            channel: config.limitschan.clone(),
            targets: vec![limits::LOG_TARGET.to_owned()],
            exclude: Vec::new(),
        });
    }
    channels
}

/// Accepts `raw` only when it parses to `current` (see the crate documentation).
fn reload_config(current: &Config, raw: &toml::Table) -> Result<(), ModuleError> {
    let config = Config::parse(raw)?;
    if config == *current {
        return Ok(());
    }
    Err(ModuleError::Config(
        "ccontrol applies no setting live; reload the instance to use the changed file".to_owned(),
    ))
}

impl Module for CControl {
    fn manifest(&self) -> Manifest {
        manifest(&self.config)
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let pool = match &self.config.database {
                Some(database) => {
                    ctx.log_event(
                        tracing::Level::WARN,
                        None,
                        &format!(
                            "`database = \"{database}\"` in the module's file is an old key: put the database in its \
                             [core] table instead ([core.database] with `url`, or `database = \"{database}\"` there for a \
                             shared pool)"
                        ),
                    );
                    ctx.db(database).ok_or_else(|| {
                        ModuleError::Other(format!(
                            "database pool `{database}` is not configured or not in this instance's `databases`"
                        ))
                    })?
                }
                None => ctx.database().ok_or_else(|| {
                    ModuleError::Other(
                        "no database: set [core.database] (with `url`) or `database` in the [core] table of the \
                         module's file"
                            .to_owned(),
                    )
                })?,
            };
            migrate::run_embedded(&pool, &MIGRATOR, SCHEMA)
                .await
                .map_err(|e| ModuleError::Other(format!("migrating schema {SCHEMA}: {e}")))?;
            let mut store = Store::open(pool)
                .await
                .map_err(|e| ModuleError::Other(format!("loading the {SCHEMA} tables: {e}")))?;
            let account = self.config.bootstrap_coder.as_deref();
            match bootstrap(&mut store, account).await {
                Ok(Bootstrap::Unset) => {}
                Ok(Bootstrap::Created(account)) => {
                    let text = format!(
                        "created the first oper {account} from bootstrap_coder; remove the key"
                    );
                    ctx.log_event(tracing::Level::WARN, None, &text);
                    self.bootstrap_warning = Some(text);
                }
                Ok(Bootstrap::OpersExist) => ctx.log_event(
                    tracing::Level::INFO,
                    None,
                    "bootstrap_coder ignored: opers exist",
                ),
                Err(e) => {
                    return Err(ModuleError::Other(format!(
                        "adding the bootstrap_coder oper {}: {e}",
                        account.unwrap_or_default()
                    )));
                }
            }
            tracing::info!(
                instance = %ctx.instance(),
                database = %self.config.database.as_deref().or(ctx.database_name()).unwrap_or_default(),
                schema = SCHEMA,
                opers = store.opers().count(),
                "ccontrol database ready"
            );
            cmd_info::prime_max_users(ctx, &mut self.info, &store).await;
            metrics::register(ctx);
            metrics::opers(ctx, &store);
            metrics::glines_active(ctx);
            self.store = Some(store);
            self.publish_tables();
            self.info.started_ms = rustworld_util::time::now_unix_ms();
            // Users already on the network were connected before this load (see `checks`).
            checks::lock(&self.checks).loaded(self.info.started_ms, &ctx.snapshot());
            self.oper_ips.record_opers(&ctx.snapshot(), now_ms());
            self.arm_maintenance(ctx);
            // Every line logged to the msgchan target comes back as a `LogRecord`, to be copied to the opers with
            // `get_logs`. Without a logger there is nothing to copy.
            ctx.subscribe_log(tracing::Level::INFO);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            self.publish_tables();
            if let Some(store) = self.store.as_ref() {
                self.gline_ops.resolve_ready(ctx, store).await;
            }
            if matches!(
                d.event,
                NetEvent::GlineAdded { .. }
                    | NetEvent::GlineChanged { .. }
                    | NetEvent::GlineRemoved { .. }
                    | NetEvent::Ready
                    | NetEvent::Resync
            ) {
                metrics::glines_active(ctx);
            }
            match &d.event {
                NetEvent::Message(msg) => {
                    commands::dispatch(self, ctx, msg, &d.snapshot).await;
                }
                // Only the timer this instance armed counts. A hot upgrade hands the old process's pending timers over,
                // but this module keeps no state across it and arms a fresh timer in `init`; the imported one (whose
                // id it never stored) is stale and ignored, so maintenance does not run on two schedules.
                NetEvent::Timer { id } if self.maintenance_timer == Some(*id) => {
                    self.maintenance(ctx, now_ms()).await;
                    self.arm_maintenance(ctx);
                }
                NetEvent::TempDone { ok, reason, .. } => cmd_misc::temp_done(ctx, *ok, reason),
                // The module's own msgchan lines (see `init`), copied to the opers with `get_logs`.
                NetEvent::LogRecord {
                    target,
                    level,
                    text,
                } if *level <= tracing::Level::INFO
                    && *target == format!("module::{}", ctx.instance()) =>
                {
                    if let Some(store) = self.store.as_ref() {
                        commands::copy_log(ctx, store, &d.snapshot, text, now_ms());
                    }
                }
                NetEvent::Ready | NetEvent::Resync => {
                    if let Some(text) = self.bootstrap_warning.take() {
                        ctx.log_event(tracing::Level::WARN, None, &text);
                    }
                }
                // A request from this instance's own HTTP routes (see `routes`).
                NetEvent::Custom {
                    from,
                    topic,
                    payload,
                } if topic == routes::TOPIC && from == ctx.instance() => {
                    routes::serve(self, ctx, payload).await
                }
                NetEvent::UserConnected { .. } => cmd_info::user_connected(self, ctx, &d.snapshot),
                NetEvent::ActionOutcome { id, outcome } => {
                    if let Some(store) = self.store.as_ref() {
                        self.pending_glines
                            .on_outcome(ctx, store, *id, outcome)
                            .await;
                    }
                    if let Some(store) = self.store.as_ref() {
                        let now = tokio::time::Instant::now();
                        self.pending_glines.expire(ctx, store, now).await;
                    }
                }
                NetEvent::PacedDone { id, sent, .. } => {
                    self.pending_glines.on_paced_done(*id, *sent)
                }
                NetEvent::Shutdown { .. } => {
                    let dropped = self.pending_glines.clear();
                    if dropped > 0 {
                        let text = format!("{dropped} unconfirmed G-lines not stored at shutdown");
                        ctx.log_event(tracing::Level::WARN, None, &text);
                    }
                }
                _ => {}
            }
            if let NetEvent::GlineAdded { .. }
            | NetEvent::GlineChanged { .. }
            | NetEvent::GlineRemoved { .. } = &d.event
                && let Some(store) = self.store.as_ref()
            {
                let setting = self.glines_being_set();
                let setting = |mask: &str| setting.contains(&casefold(mask));
                gline::sync_event(ctx, store, &d.event, setting).await;
            }
            if matches!(d.event, NetEvent::Resync) {
                self.resync_glines(ctx).await;
            }
            match &d.event {
                NetEvent::OperChange {
                    session,
                    oper: true,
                } => self.oper_ips.record_user(&d.snapshot, *session, now_ms()),
                NetEvent::Resync => self.oper_ips.record_opers(&d.snapshot, now_ms()),
                _ => {}
            }
            if !self.checks_elsewhere {
                checks::lock(&self.checks).handle(ctx, &d.event, &d.snapshot, &self.config);
            }
            match &d.event {
                // A user kicked from an oper channel is not opped there first.
                NetEvent::Join { channel, session } => {
                    let kicked =
                        self.operchan
                            .on_join(ctx, &d.snapshot, &self.config, channel, *session);
                    if !kicked {
                        cmd_channel::on_join(ctx, &d.snapshot, &self.config, channel, *session);
                    }
                }
                NetEvent::Ready | NetEvent::Resync => {
                    self.operchan.secure_all(ctx, &d.snapshot, &self.config);
                }
                _ => {}
            }
            if let Some(store) = self.store.as_ref() {
                match &d.event {
                    NetEvent::ServerLinked { name } => servers::on_linked(ctx, store, name).await,
                    NetEvent::ServerSplit { name, since_ms } => {
                        servers::on_split(ctx, store, name, *since_ms).await;
                    }
                    _ => {}
                }
                // The automatic G-lines the check path sent, stored here so it never waits for the database.
                let now = tokio::time::Instant::now();
                for mask in checks::store_auto_glines(&self.checks, ctx, store).await {
                    self.auto_glines.note(&casefold(&mask), now);
                }
                // Last, so it sees what a command or the maintenance did to the oper table.
                self.auto_op.handle(
                    ctx,
                    &self.config,
                    store.snapshot(),
                    &d.snapshot,
                    &d.event,
                    now_ms(),
                );
            }
            self.publish_tables();
            Ok(())
        })
    }

    /// The HTTP API (see [`routes`]), mounted by the core under `/api/<instance>/`.
    fn routes(&self, ctx: Ctx) -> Option<axum::Router> {
        Some(routes::router(ctx))
    }

    /// Validates the new file; nothing is applied live (see the crate documentation).
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        reload_config(&self.config, raw)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use rustworld_core::{CtxParts, EventKind, NetEvent, Presence, Scope};
    use rustworld_db::{DbConfig, DbRegistry};

    use super::*;

    #[test]
    fn group_names_are_1_to_32_characters_without_control_or_space() {
        assert_eq!(MAX_GROUP_NAME, 32);
        assert!(valid_group_name("isp"));
        assert!(valid_group_name(&"\u{e9}".repeat(MAX_GROUP_NAME)));
        for bad in [
            String::new(),
            "x".repeat(MAX_GROUP_NAME + 1),
            "two words".to_owned(),
            "tab\there".to_owned(),
            "line\nbreak".to_owned(),
            "nul\0".to_owned(),
            "bell\u{7}".to_owned(),
        ] {
            assert!(!valid_group_name(&bad), "{bad:?}");
        }
    }

    const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers", "#log"]
msgchan = "#log"
"##;

    fn table(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    fn module() -> Box<dyn Module> {
        factory(&table(CONFIG)).unwrap()
    }

    #[test]
    fn kind_is_ccontrol() {
        assert_eq!(KIND, "ccontrol");
    }

    #[test]
    fn factory_rejects_bad_config() {
        assert!(matches!(
            factory(&table("nick = \"x\"")),
            Err(ModuleError::Config(_))
        ));
    }

    #[test]
    fn manifest_presence_is_the_pseudo_user() {
        assert_eq!(
            module().manifest().presence,
            Presence::Pseudo {
                nick: "uworld".to_owned(),
                ident: "uworld".to_owned(),
                host: "uworld.example.net".to_owned(),
                realname: "Oper services".to_owned(),
                umodes: "+iodkw".to_owned(),
                channels: vec!["#opers".to_owned(), "#log".to_owned()],
                join: rustworld_core::ChannelJoin {
                    op: true,
                    modes: "+isn".to_owned(),
                },
            }
        );
    }

    #[test]
    fn manifest_scopes_are_exact() {
        assert_eq!(
            module().manifest().scopes,
            BTreeSet::from([
                Scope::Pseudo,
                Scope::ServerNotice,
                Scope::ChannelMode,
                Scope::ChannelOpmode,
                Scope::ChannelClearmode,
                Scope::ChannelKick,
                Scope::ChannelTopic,
                Scope::ChannelInvite,
                Scope::Gline,
                Scope::Jupe,
                Scope::Broadcast,
                Scope::QueryAnswer,
                Scope::UserOpmode,
            ])
        );
    }

    #[test]
    fn manifest_subscription_kinds() {
        let sub = module().manifest().subscription;
        assert_eq!(sub.channels, None);
        assert_eq!(
            sub.kinds,
            BTreeSet::from([
                EventKind::Message,
                EventKind::RegCheck,
                EventKind::RegCheckDone,
                EventKind::UserConnected,
                EventKind::UserQuit,
                EventKind::UserKilled,
                EventKind::NickChange,
                EventKind::AccountChange,
                EventKind::OperChange,
                EventKind::Join,
                EventKind::GlineAdded,
                EventKind::GlineChanged,
                EventKind::GlineRemoved,
                EventKind::ServerLinked,
                EventKind::ServerSplit,
                EventKind::Timer,
                EventKind::ActionOutcome,
                EventKind::PacedDone,
                EventKind::TempDone,
                EventKind::NetConfigChanged,
            ])
        );
    }

    #[test]
    fn reload_config_needs_an_instance_reload() {
        let mut m = module();
        let (parts, _rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        // Re-reading an unchanged file is fine.
        m.reload_config(&ctx, &table(CONFIG)).unwrap();
        // Any change is refused, and an invalid file too.
        let changed = CONFIG.replace("#log\"\n", "#opers\"\n");
        let err = m.reload_config(&ctx, &table(&changed)).err().unwrap();
        assert!(err.to_string().contains("reload"), "{err}");
        assert!(matches!(
            m.reload_config(&ctx, &table("bogus = 1")),
            Err(ModuleError::Config(_))
        ));
    }

    /// An IRC operator's address is recorded when the user opers and at a resync, by the instance that saw it only.
    #[tokio::test]
    async fn oper_ips_are_per_instance_and_follow_oper_changes() {
        let state = std::sync::Arc::new(
            rustworld_mesh::testkit::StateBuilder::new()
                .user(1, "alice", "a", "a.example", "10.0.0.1")
                .oper(1, "opers")
                .user(2, "bob", "b", "b.example", "10.0.0.2")
                .oper(2, "opers")
                .build(),
        );
        let config = || Config::parse(&table(CONFIG)).unwrap();
        let (mut one, mut two) = (CControl::new(config()), CControl::new(config()));
        let (parts, _rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        let deliver = |event| Delivery {
            event,
            snapshot: std::sync::Arc::clone(&state),
            seq: None,
        };
        let ip = |s: &str| s.parse().unwrap();
        let session = rustworld_mesh::SessionId(1);
        one.handle(
            &ctx,
            deliver(NetEvent::OperChange {
                session,
                oper: false,
            }),
        )
        .await
        .unwrap();
        assert!(!one.oper_ips.contains(ip("10.0.0.1"), now_ms()));
        one.handle(
            &ctx,
            deliver(NetEvent::OperChange {
                session,
                oper: true,
            }),
        )
        .await
        .unwrap();
        assert!(one.oper_ips.contains(ip("10.0.0.1"), now_ms()));
        assert!(!one.oper_ips.contains(ip("10.0.0.2"), now_ms()));
        assert!(!two.oper_ips.contains(ip("10.0.0.1"), now_ms()));
        two.handle(&ctx, deliver(NetEvent::Resync)).await.unwrap();
        assert!(two.oper_ips.contains(ip("10.0.0.1"), now_ms()));
        assert!(two.oper_ips.contains(ip("10.0.0.2"), now_ms()));
    }

    #[tokio::test]
    async fn init_without_the_database_fails() {
        let mut m = module();
        let (parts, _rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        let err = m.init(&ctx).await.err().unwrap();
        assert!(err.to_string().contains("[core.database]"), "{err}");
    }

    /// The old `database` key still names the pool, and is warned about.
    #[tokio::test]
    async fn the_old_database_key_still_names_the_pool() {
        let raw: toml::Table = toml::from_str(&format!("{CONFIG}database = \"old\"\n")).unwrap();
        let mut m = CControl::new(Config::parse(&raw).unwrap());
        let (parts, _rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        let err = m.init(&ctx).await.err().unwrap();
        assert!(err.to_string().contains("`old`"), "{err}");
    }

    #[test]
    fn the_manifest_declares_control_the_announce_nick_and_the_log_channels() {
        let raw: toml::Table = toml::from_str(&format!(
            "{}announce_nick = \"Ann\"\n",
            CONFIG.replace(
                "channels = [\"#opers\", \"#log\"]",
                "channels = [\"#opers\", \"#log\", \"#limits\"]\nlimitschan = \"#limits\""
            )
        ))
        .unwrap();
        let m = manifest(&Config::parse(&raw).unwrap());
        assert!(m.control);
        assert_eq!(m.temp_nicks, ["Ann"]);
        assert_eq!(
            m.log_channels,
            [
                LogChannel {
                    channel: "#log".into(),
                    targets: vec![],
                    exclude: vec!["limits".into()],
                },
                LogChannel {
                    channel: "#limits".into(),
                    targets: vec!["limits".into()],
                    exclude: vec![],
                },
            ]
        );
        // Without a limitschan the limits reports stay out of the log channel.
        let m = manifest(&Config::parse(&table(CONFIG)).unwrap());
        assert_eq!(m.log_channels.len(), 1);
        assert_eq!(m.log_channels[0].exclude, ["limits"]);
    }

    #[tokio::test]
    async fn handle_ignores_events() {
        let mut m = module();
        let (parts, mut rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        let d = Delivery {
            event: NetEvent::NetConfigChanged { version: 2 },
            snapshot: std::sync::Arc::new(rustworld_mesh::State::new()),
            seq: None,
        };
        m.handle(&ctx, d).await.unwrap();
        assert!(rx.try_recv().is_err());
    }

    /// How old a test database may get before a later test run drops it as left behind, in seconds.
    const STALE_DB_SECS: u64 = 3600;

    /// A database on the test server made for one test, dropped (with `WITH (FORCE)`, which ends any connection
    /// still open to it) when the guard goes. Keep the guard alive for as long as the test uses the database.
    ///
    /// Its name is `rw_ccontrol_<unix seconds>_<pid>_<n>`, so a database left behind by a process that never got to
    /// drop it (killed, aborted) can be told apart by age: the first test database a process makes drops every one
    /// older than [`STALE_DB_SECS`].
    pub(crate) struct TestDb {
        /// The database's URL.
        pub(crate) url: String,
        /// The database's name.
        pub(crate) name: String,
        /// The URL of the database the test server was given by, used to create and drop this one.
        pub(crate) admin_url: String,
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            // A test's runtime may be single-threaded and is still running here, so the drop runs on a thread of its
            // own with a small runtime of its own, and the test waits for it.
            let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
            let done = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(drop_database(&admin_url, &name));
            })
            .join();
            if done.is_err() {
                eprintln!("dropping the test database {} failed", self.name);
            }
        }
    }

    /// Drops the database `name` (a name [`test_db_created_secs`] accepts) on the server at `admin_url`, ending the
    /// connections still open to it. A failure is reported and otherwise ignored.
    async fn drop_database(admin_url: &str, name: &str) {
        use sqlx::Connection;
        if test_db_created_secs(name).is_none() {
            return;
        }
        let result = async {
            let mut conn = sqlx::PgConnection::connect(admin_url).await?;
            // An identifier cannot be bound; the name was checked to be `rw_ccontrol_` and digits.
            sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                .execute(&mut conn)
                .await?;
            conn.close().await
        }
        .await;
        if let Err(e) = result {
            eprintln!("dropping the test database {name} failed: {e}");
        }
    }

    /// When the test database `name` was made (unix seconds), if `name` is one: `rw_ccontrol_<secs>_<pid>_<n>`.
    fn test_db_created_secs(name: &str) -> Option<u64> {
        let rest = name.strip_prefix("rw_ccontrol_")?;
        let parts: Vec<&str> = rest.split('_').collect();
        let [secs, pid, n] = parts.as_slice() else {
            return None;
        };
        let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        if !(digits(secs) && digits(pid) && digits(n)) {
            return None;
        }
        secs.parse().ok()
    }

    /// Drops the test databases on the server at `admin_url` made more than [`STALE_DB_SECS`] before `now_secs`.
    /// Returns their names.
    async fn drop_stale_databases(admin_url: &str, now_secs: u64) -> Vec<String> {
        let admin = sqlx::PgPool::connect(admin_url).await.unwrap();
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT datname FROM pg_database WHERE datname LIKE 'rw\\_ccontrol\\_%'",
        )
        .fetch_all(&admin)
        .await
        .unwrap();
        admin.close().await;
        let stale: Vec<String> = names
            .into_iter()
            .filter(|n| {
                test_db_created_secs(n)
                    .is_some_and(|at| at.saturating_add(STALE_DB_SECS) < now_secs)
            })
            .collect();
        for name in &stale {
            drop_database(admin_url, name).await;
        }
        stale
    }

    /// Creates an empty database on the test server at `url`; it is dropped when the returned guard goes. The first
    /// call in a process also drops the test databases left behind by earlier runs.
    pub(crate) async fn create_test_database(url: &str) -> TestDb {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        static SWEPT: AtomicBool = AtomicBool::new(false);
        let now_secs = rustworld_util::time::now_unix_ms() / 1000;
        if !SWEPT.swap(true, Ordering::Relaxed) {
            drop_stale_databases(url, now_secs).await;
        }
        let name = format!(
            "rw_ccontrol_{now_secs}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let admin = sqlx::PgPool::connect(url).await.unwrap();
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
        let base = url.rsplit_once('/').unwrap().0;
        TestDb {
            url: format!("{base}/{name}"),
            name,
            admin_url: url.to_owned(),
        }
    }

    #[test]
    fn test_database_names_carry_their_creation_time() {
        assert_eq!(
            test_db_created_secs("rw_ccontrol_1700000000_123_4"),
            Some(1_700_000_000)
        );
        for other in [
            "rw_ccontrol_123_4",
            "rw_ccontrol_1700000000_123_4_5",
            "rw_ccontrol_17x_1_2",
            "rw_ccontrol__1_2",
            "rw_audit_1700000000_1_2",
            "rw",
        ] {
            assert_eq!(test_db_created_secs(other), None, "{other}");
        }
    }

    /// The guard drops its database, and old test databases are swept (needs `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn test_databases_are_dropped() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping test_databases_are_dropped: RUSTWORLD_TEST_PG is not set");
            return;
        };
        async fn exists(url: &str, name: &str) -> bool {
            let admin = sqlx::PgPool::connect(url).await.unwrap();
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_database WHERE datname = $1")
                .bind(name)
                .fetch_one(&admin)
                .await
                .unwrap();
            admin.close().await;
            n == 1
        }
        let db = create_test_database(&url).await;
        // An open connection does not keep it alive.
        let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
        sqlx::query("SELECT 1").execute(&pool).await.unwrap();
        let name = db.name.clone();
        assert!(exists(&url, &name).await);
        drop(db);
        assert!(!exists(&url, &name).await);
        drop(pool);

        // A database made two hours ago is swept; one made now is kept.
        let now = rustworld_util::time::now_unix_ms() / 1000;
        let old = format!("rw_ccontrol_{}_{}_0", now - 7200, std::process::id());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(&format!("CREATE DATABASE {old}"))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
        let fresh = create_test_database(&url).await;
        let swept = drop_stale_databases(&url, now).await;
        assert!(swept.contains(&old), "{swept:?}");
        assert!(!swept.contains(&fresh.name), "{swept:?}");
        assert!(!exists(&url, &old).await);
        assert!(exists(&url, &fresh.name).await);
    }

    /// A fresh database on the test server, and a context granted it as `ccdb` whose network has one IRC operator,
    /// `alice` at 10.0.0.1.
    async fn fresh_db(url: &str) -> (Ctx, sqlx::PgPool, TestDb) {
        let db = create_test_database(url).await;
        let db_url = db.url.clone();
        let registry = DbRegistry::connect(&BTreeMap::from([(
            "ccdb".to_owned(),
            DbConfig {
                url: db_url.clone(),
                max_connections: 2,
                min_connections: 0,
                connect_timeout_secs: 5,
            },
        )]));
        let (mut parts, _rx) = CtxParts::for_test("ccontrol");
        parts.db = Some(registry);
        parts.databases = BTreeSet::from(["ccdb".to_owned()]);
        parts.database = Some("ccdb".to_owned());
        let state = rustworld_mesh::testkit::StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .oper(1, "opers")
            .build();
        parts.snapshot = std::sync::Arc::new(std::sync::RwLock::new(std::sync::Arc::new(state)));
        let pool = sqlx::PgPool::connect(&db_url).await.unwrap();
        (Ctx::new(parts), pool, db)
    }

    async fn count(pool: &sqlx::PgPool, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Asserts that `sql` fails on a CHECK constraint (SQLSTATE 23514).
    async fn check_violation(pool: &sqlx::PgPool, sql: &str) {
        let err = sqlx::query(sql).execute(pool).await.unwrap_err();
        let code = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned());
        assert_eq!(code.as_deref(), Some("23514"), "{sql}: {err}");
    }

    /// `init` loads the store's cache once the schema is migrated (needs `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn init_loads_the_store() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping init_loads_the_store: RUSTWORLD_TEST_PG is not set");
            return;
        };
        let (ctx, pool, _db) = fresh_db(&url).await;
        let mut m = CControl::new(Config::parse(&table(CONFIG)).unwrap());
        assert!(m.store().is_none());
        m.init(&ctx).await.unwrap();
        let store = m.store().unwrap();
        assert_eq!(store.limit_groups().count(), 4);
        assert_eq!(store.settings(), &store::Settings::default());
        // The IRC operators already on the network are recorded.
        assert!(m.oper_ips.contains("10.0.0.1".parse().unwrap(), now_ms()));
        pool.close().await;
    }

    /// The config with `bootstrap_coder` set to `account`.
    fn bootstrap_config(account: &str) -> Config {
        Config::parse(&table(&format!(
            "{CONFIG}bootstrap_coder = \"{account}\"\n"
        )))
        .unwrap()
    }

    /// With `bootstrap_coder` set, `init` on an empty oper table makes that account a CODER (needs
    /// `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn init_bootstraps_the_first_coder() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping init_bootstraps_the_first_coder: RUSTWORLD_TEST_PG is not set");
            return;
        };
        let (ctx, pool, _db) = fresh_db(&url).await;
        let mut m = CControl::new(bootstrap_config("Root"));
        m.init(&ctx).await.unwrap();
        let store = m.store().unwrap();
        assert_eq!(store.opers().count(), 1);
        let root = store.oper_by_account("root").unwrap();
        assert_eq!(root.level, access::Level::Coder.as_i16());
        assert_eq!(root.updated_by.as_deref(), Some("bootstrap"));
        // Like an oper added with ADDUSER, it starts without copies of the log lines.
        assert!(!root.get_logs);
        // The database has the row too, not just the cache.
        assert_eq!(
            count(
                &pool,
                "SELECT count(*) FROM ccontrol.opers WHERE account = 'root' AND level = 5 AND NOT get_logs"
            )
            .await,
            1
        );
        // A later init finds an oper and adds nobody, even under another name.
        let mut again = CControl::new(bootstrap_config("other"));
        again.init(&ctx).await.unwrap();
        assert_eq!(count(&pool, "SELECT count(*) FROM ccontrol.opers").await, 1);
        pool.close().await;
    }

    /// The WARN lines (`message` field) logged under the module's target while `f` runs.
    async fn warnings<F: std::future::Future<Output = ()>>(f: F) -> Vec<String> {
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, SubscriberExt};
        use tracing_subscriber::{Layer, Registry};

        struct Message(Option<String>);
        impl Visit for Message {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = Some(format!("{value:?}"));
                }
            }
        }
        struct Capture(Arc<Mutex<Vec<String>>>);
        impl<S: tracing::Subscriber> Layer<S> for Capture {
            fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                let meta = event.metadata();
                if *meta.level() != tracing::Level::WARN || meta.target() != "module::ccontrol" {
                    return;
                }
                let mut message = Message(None);
                event.record(&mut message);
                self.0.lock().unwrap().extend(message.0);
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let subscriber = Registry::default().with(Capture(Arc::clone(&seen)));
        let _guard = tracing::subscriber::set_default(subscriber);
        f.await;
        seen.lock().unwrap().clone()
    }

    /// The bootstrap WARN is logged during `init`, before the pseudo-user is on the network to carry it to the
    /// message channel, so it is logged once more on the first `Ready` or `Resync` after `init`, and only then (needs
    /// `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn the_bootstrap_warning_is_repeated_once_the_module_is_ready() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!(
                "skipping the_bootstrap_warning_is_repeated_once_the_module_is_ready: RUSTWORLD_TEST_PG is not set"
            );
            return;
        };
        let (ctx, pool, _db) = fresh_db(&url).await;
        let line = "created the first oper root from bootstrap_coder; remove the key";
        let deliver = |event| Delivery {
            event,
            snapshot: std::sync::Arc::new(rustworld_mesh::State::new()),
            seq: None,
        };
        for first in [NetEvent::Ready, NetEvent::Resync] {
            let mut m = CControl::new(bootstrap_config("Root"));
            assert_eq!(
                warnings(async { m.init(&ctx).await.unwrap() }).await,
                [line]
            );
            let again = warnings(async {
                m.handle(&ctx, deliver(first.clone())).await.unwrap();
            })
            .await;
            assert_eq!(again, [line], "{first:?}");
            let later = warnings(async {
                m.handle(&ctx, deliver(NetEvent::Ready)).await.unwrap();
                m.handle(&ctx, deliver(NetEvent::Resync)).await.unwrap();
            })
            .await;
            assert!(later.is_empty(), "{later:?}");
            // An empty oper table again, for the next bootstrap.
            sqlx::query("DELETE FROM ccontrol.opers")
                .execute(&pool)
                .await
                .unwrap();
        }

        // Without a bootstrap there is nothing to repeat.
        let mut m = module();
        assert!(
            warnings(async { m.init(&ctx).await.unwrap() })
                .await
                .is_empty()
        );
        let none = warnings(async {
            m.handle(&ctx, deliver(NetEvent::Ready)).await.unwrap();
        })
        .await;
        assert!(none.is_empty(), "{none:?}");
        pool.close().await;
    }

    /// `bootstrap_coder` does nothing once any oper exists, and nothing happens without it (needs
    /// `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn init_ignores_bootstrap_coder_when_opers_exist() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!(
                "skipping init_ignores_bootstrap_coder_when_opers_exist: RUSTWORLD_TEST_PG is not set"
            );
            return;
        };
        let (ctx, pool, _db) = fresh_db(&url).await;
        // Without the key an empty table stays empty.
        let mut m = module();
        m.init(&ctx).await.unwrap();
        assert_eq!(count(&pool, "SELECT count(*) FROM ccontrol.opers").await, 0);
        sqlx::query("INSERT INTO ccontrol.opers (account, level) VALUES ('uhs', 1)")
            .execute(&pool)
            .await
            .unwrap();
        let mut m = CControl::new(bootstrap_config("root"));
        m.init(&ctx).await.unwrap();
        let store = m.store().unwrap();
        assert!(store.oper_by_account("root").is_none());
        assert_eq!(store.opers().count(), 1);
        assert_eq!(count(&pool, "SELECT count(*) FROM ccontrol.opers").await, 1);
        pool.close().await;
    }

    #[test]
    fn factory_rejects_a_bad_bootstrap_coder() {
        let err = factory(&table(&format!("{CONFIG}bootstrap_coder = \"a b\"\n")))
            .err()
            .unwrap();
        assert!(err.to_string().contains("bootstrap_coder"), "{err}");
    }

    /// `init` migrates a fresh database into schema `ccontrol` with the seed rows; a rerun changes nothing (needs
    /// `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn init_migrates_into_schema_ccontrol() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping init_migrates_into_schema_ccontrol: RUSTWORLD_TEST_PG is not set");
            return;
        };
        let (ctx, pool, _db) = fresh_db(&url).await;
        let mut m = module();
        m.init(&ctx).await.unwrap();

        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = 'ccontrol' AND table_name <> '_sqlx_migrations' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            tables,
            [
                "commands",
                "glines",
                "limit_groups",
                "limit_netblocks",
                "max_users",
                "nomode_channels",
                "oper_rights",
                "opers",
                "servers",
                "settings",
            ]
        );
        assert_eq!(
            count(
                &pool,
                "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public'"
            )
            .await,
            0
        );

        // GNUWorld's stock groups: (name, IPv4 and IPv6 counting prefixes, connection and ident limits, force_count).
        let groups: Vec<(String, i16, i16, i32, i32, bool)> = sqlx::query_as(
            "SELECT name, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, force_count \
             FROM ccontrol.limit_groups ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            groups,
            [
                ("default24".to_owned(), 24, 64, 50, 5, false),
                ("default32".to_owned(), 32, 64, 5, 5, true),
                ("default48".to_owned(), 32, 48, 25, 5, false),
                ("default64".to_owned(), 32, 64, 4, 5, false),
            ]
        );
        let netblocks: Vec<(String, String)> = sqlx::query_as(
            "SELECT n.cidr::text, g.name FROM ccontrol.limit_netblocks n \
             JOIN ccontrol.limit_groups g ON g.id = n.group_id ORDER BY g.name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            netblocks,
            [
                ("0.0.0.0/0".to_owned(), "default24".to_owned()),
                ("0.0.0.0/0".to_owned(), "default32".to_owned()),
                ("::/0".to_owned(), "default48".to_owned()),
                ("::/0".to_owned(), "default64".to_owned()),
            ]
        );
        let settings: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM ccontrol.settings ORDER BY key")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            settings,
            [
                ("cclones_gline_time", "1h"),
                ("gline_burst_count", "5"),
                ("gline_burst_interval", "5s"),
                ("sync_network_glines", "true"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
        );

        // A second init is a no-op: no new migration, no duplicated seed rows.
        let mut again = module();
        again.init(&ctx).await.unwrap();
        assert_eq!(
            count(&pool, "SELECT count(*) FROM ccontrol._sqlx_migrations").await,
            5
        );
        assert_eq!(
            count(&pool, "SELECT count(*) FROM ccontrol.limit_groups").await,
            4
        );
        assert_eq!(
            count(&pool, "SELECT count(*) FROM ccontrol.limit_netblocks").await,
            4
        );
        assert_eq!(
            count(&pool, "SELECT count(*) FROM ccontrol.settings").await,
            4
        );

        // The CHECK constraints refuse out-of-range values; the valid row beside each bad one goes in.
        sqlx::query("INSERT INTO ccontrol.opers (account, level) VALUES ('oper', 1)")
            .execute(&pool)
            .await
            .unwrap();
        check_violation(
            &pool,
            "INSERT INTO ccontrol.opers (account, level) VALUES ('Oper2', 1)",
        )
        .await;
        check_violation(
            &pool,
            "INSERT INTO ccontrol.opers (account, level, suspend_level) VALUES ('oper3', 1, 6)",
        )
        .await;
        check_violation(
            &pool,
            "INSERT INTO ccontrol.commands (name, min_level) VALUES ('GLINE', 0)",
        )
        .await;
        for bad in [
            "clone_cidr_v4 = 33",
            "clone_cidr_v4 = -1",
            "clone_cidr_v6 = 129",
            "max_clones = 0",
            "max_ident = 0",
        ] {
            let sql = format!("UPDATE ccontrol.limit_groups SET {bad} WHERE name = 'default32'");
            check_violation(&pool, &sql).await;
        }
        pool.close().await;
    }
}
