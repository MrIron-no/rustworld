//! Keeping the cache current (spec decision 3): the notify triggers ([`crate::store::notify`]), LISTEN, a batched
//! reload of the notified rows, and a full reconcile; and the web relay of `webnotices` (`sync/relay.rs`).
//!
//! # Start
//!
//! At load: the triggers installed (without the privilege, or when a lock is not had within 5 s, one error and the
//! module syncs by the reconcile alone); `LISTEN rustworld_cservice` on the module's pool; the `webnotices` older
//! than 10 minutes deleted, as GNUWorld does at attach (cservice.cc 137-148); the full load (a reconcile of the empty
//! cache). The core's LISTEN has no acknowledgement, so a change made between the load and the moment the listener
//! really listens has no notification: two more reconciles, 5 s and 35 s after the load, cover that window. Then a
//! reconcile every 10 minutes. No web notice is relayed at the start: the first relay is the 5 s reconcile's, as
//! GNUWorld's first comes one `webrelay_interval` after it attaches.
//!
//! # Notifications
//!
//! A notification's key goes into a set of dirty keys, and the first arms a 200 ms timer. When it fires, the dirty
//! keys are reloaded with one SELECT of GNUWorld's columns per table (`= ANY`) and applied to the cache; a channel
//! newly registered gets its levels and bans loaded, as GNUWorld's `updateLevels(channelId)` (cservice.cc 2724-2731).
//! More than [`BATCH_MAX`] dirty keys run the reconcile instead. A malformed payload is logged and ignored. The
//! core's `__reconnected__` (sent once per channel after the listener reconnects) schedules one reconcile within a
//! second. `pending` and `supporters` notifications are read from phase 12 (the judge).
//!
//! # Reconcile
//!
//! Every cached table reloaded in full and diffed against the cache, so deletions and missed notifications (a full
//! inbox drops them) are found; also after a `Resync`. It re-measures the database's time offset, as GNUWorld does
//! at every poll (cservice.cc 2665, 2796, 2877), and runs the web relay.

mod relay;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rustworld_core::{Ctx, ModuleError};
use rustworld_db::notify::RECONNECTED_PAYLOAD;
use rustworld_mesh::State;
use serde_json::Value;
use sqlx::PgPool;
use tracing::Level;

use crate::Cservice;
use crate::cache::load::{self, Key, Row, Table};
use crate::cache::{CacheChange, Origin};
use crate::store::Store;
use crate::store::notify::{self, CHANNEL, Install, Widen};

/// The log sub-target of the sync.
pub const LOG_TARGET: &str = "sync";

/// The reconcile's period.
pub const RECONCILE_EVERY: Duration = Duration::from_secs(600);

/// The first reconcile after the start.
pub const FIRST_RECONCILE: Duration = Duration::from_secs(5);

/// The second, after the first.
pub const SECOND_RECONCILE: Duration = Duration::from_secs(30);

/// The delay of the reconcile a reconnect asks for.
pub const RECONNECT_RECONCILE: Duration = Duration::from_secs(1);

/// How long notifications are gathered before their rows are reloaded.
pub const COALESCE: Duration = Duration::from_millis(200);

/// The most dirty keys reloaded by key; more run the reconcile.
pub const BATCH_MAX: usize = 200;

/// The sync's state: its timers and the notifications not yet acted on.
#[derive(Debug, Clone, Default)]
pub struct SyncState {
    /// The reconcile 5 s after the start, then the one 30 s after that.
    pub first: Option<u64>,
    /// Whether [`Self::first`] is the second of the two.
    pub first_is_second: bool,
    /// The periodic reconcile.
    pub periodic: Option<u64>,
    /// The reconcile a reconnect asked for, while it is pending.
    pub soon: Option<u64>,
    /// The reload of the dirty keys, while it is pending.
    pub flush: Option<u64>,
    /// The keys notified since the last reload.
    pub dirty: BTreeSet<Key>,
    /// Whether a `webnotices` insert was notified since the last reload.
    pub relay_pending: bool,
    /// The relay of the earliest web notice not yet due, when there is one.
    pub next_notice: Option<u64>,
    /// SELECTs run by the batched reloads (for tests and the log).
    pub reload_queries: u64,
}

/// What a notification asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The listener reconnected: notifications may have been lost.
    Reconnected,
    /// A cached row changed.
    Row(Key),
    /// A `webnotices` row was inserted.
    Webnotice,
    /// A table read by a later phase (`pending`, `supporters`).
    Later(String),
}

/// An integer field of the key object `k`.
fn int(k: &Value, field: &str) -> Result<i32, String> {
    k.get(field)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("key field {field} missing or not an integer"))
}

/// The notification `payload` read: the core's reconnect, or the trigger's JSON ([`crate::store::notify`]).
pub fn parse(payload: &str) -> Result<Notice, String> {
    if payload == RECONNECTED_PAYLOAD {
        return Ok(Notice::Reconnected);
    }
    let v: Value = serde_json::from_str(payload).map_err(|e| format!("not JSON: {e}"))?;
    let table = v.get("t").and_then(Value::as_str).ok_or("no table (t)")?;
    let op = v
        .get("op")
        .and_then(Value::as_str)
        .ok_or("no operation (op)")?;
    if !matches!(op, "I" | "U" | "D") {
        return Err(format!("unknown operation {op:?}"));
    }
    let k = v.get("k").filter(|k| k.is_object()).ok_or("no key (k)")?;
    let key = match table {
        "users" => Key::User(int(k, "id")?),
        "channels" => Key::Channel(int(k, "id")?),
        "levels" => Key::Level {
            channel_id: int(k, "channel_id")?,
            user_id: int(k, "user_id")?,
        },
        "bans" => Key::Ban {
            id: int(k, "id")?,
            channel_id: int(k, "channel_id")?,
        },
        "users_fingerprints" => Key::Fingerprint {
            fingerprint: k
                .get("fingerprint")
                .and_then(Value::as_str)
                .ok_or("key field fingerprint missing or not a string")?
                .to_owned(),
            user_id: int(k, "user_id")?,
        },
        "ip_restrict" => Key::IpRestrict {
            id: int(k, "id")?,
            user_id: int(k, "user_id")?,
        },
        "noreg" => Key::NoReg(int(k, "id")?),
        "whitelist" => Key::Whitelist(int(k, "id")?),
        "glines" => Key::Gline(int(k, "id")?),
        "webnotices" => return Ok(Notice::Webnotice),
        "pending" | "supporters" => return Ok(Notice::Later(table.to_owned())),
        other => return Err(format!("unknown table {other:?}")),
    };
    Ok(Notice::Row(key))
}

impl Cservice {
    /// Logs `text` under the sync's sub-target.
    fn sync_log(ctx: &Ctx, level: Level, text: &str) {
        ctx.log_event(level, Some(LOG_TARGET), text);
    }

    /// The `channels.channel_mode` widening (V10, [`notify::widen_channel_mode`]), after the trigger install whatever
    /// its outcome: a refusal or a lock not had is a warning (a SET MODE string over 26 characters then fails to be
    /// stored), never a failed load, and leaves the triggers as they are.
    async fn widen_channel_mode(ctx: &Ctx, pool: &PgPool) {
        let width = notify::CHANNEL_MODE_WIDTH;
        let consequence = "SET MODE strings over 26 characters will not be stored";
        match notify::widen_channel_mode(pool).await {
            Ok(Widen::Widened) => Self::sync_log(
                ctx,
                Level::INFO,
                &format!("channels.channel_mode widened to VARCHAR({width})"),
            ),
            Ok(Widen::Current) => {}
            Ok(Widen::NoPrivilege { message }) => Self::sync_log(
                ctx,
                Level::WARN,
                &format!(
                    "cannot widen channels.channel_mode to VARCHAR({width}): the database user lacks the ownership \
                     of table channels ({message}); {consequence}. Run docs/mod/cservice-triggers.sql as the \
                     table's owner"
                ),
            ),
            Ok(Widen::Locked { message }) => Self::sync_log(
                ctx,
                Level::WARN,
                &format!(
                    "cannot widen channels.channel_mode to VARCHAR({width}): a lock was not had within {} ms \
                     ({message}); {consequence} until the next load, or until docs/mod/cservice-triggers.sql is run \
                     by the table's owner",
                    notify::LOCK_TIMEOUT_MS
                ),
            ),
            Err(e) => Self::sync_log(
                ctx,
                Level::WARN,
                &format!(
                    "cannot widen channels.channel_mode to VARCHAR({width}): {e}; {consequence}. Run \
                     docs/mod/cservice-triggers.sql as the table's owner"
                ),
            ),
        }
    }

    /// The start of the sync (see the module documentation): `pool_name` is the pool to LISTEN on (`None`: none,
    /// in tests). The store is opened first; a failure to open it or to load the cache fails the load.
    pub(crate) async fn start(
        &mut self,
        ctx: &Ctx,
        pool: PgPool,
        pool_name: Option<&str>,
    ) -> Result<(), ModuleError> {
        let store = Store::open(pool.clone()).await.map_err(|e| {
            ModuleError::Other(format!("opening GNUWorld's cservice database: {e}"))
        })?;
        self.store = Some(store);
        match notify::install(&pool).await {
            Ok(Install::Installed) => {
                Self::sync_log(ctx, Level::INFO, "notify triggers installed");
            }
            Ok(Install::Current) => {}
            Ok(Install::Locked { message }) => {
                self.triggers = false;
                Self::sync_log(
                    ctx,
                    Level::ERROR,
                    &format!(
                        "cannot install the notify triggers: a lock was not had within {} ms ({message}); \
                         changes by others are seen at the reconcile every {} s only, until the next load",
                        notify::LOCK_TIMEOUT_MS,
                        RECONCILE_EVERY.as_secs()
                    ),
                );
            }
            Ok(Install::NoPrivilege { privilege, message }) => {
                self.triggers = false;
                Self::sync_log(
                    ctx,
                    Level::ERROR,
                    &format!(
                        "cannot install the notify triggers: the database user lacks {privilege} ({message}); \
                         changes by others are seen at the reconcile every {} s only. Run \
                         docs/mod/cservice-triggers.sql as the tables' owner",
                        RECONCILE_EVERY.as_secs()
                    ),
                );
            }
            Err(e) => {
                return Err(ModuleError::Other(format!(
                    "installing the notify triggers: {e}"
                )));
            }
        }
        Self::widen_channel_mode(ctx, &pool).await;
        if let Some(name) = pool_name
            && !ctx.listen(name, CHANNEL)
        {
            Self::sync_log(
                ctx,
                Level::WARN,
                &format!("LISTEN {CHANNEL} on pool {name} refused; syncing by the reconcile alone"),
            );
        }
        if let Err(e) = relay::clear_old_webnotices(&pool).await {
            // GNUWorld logs it and stops relaying (cservice.cc 147); the port keeps trying at each reconcile.
            Self::sync_log(
                ctx,
                Level::ERROR,
                &format!("Unable to empty webnotices table: {e}"),
            );
        }
        match crate::store::logs::has_linked_users(&pool).await {
            Ok(true) => {}
            Ok(false) => Self::sync_log(
                ctx,
                Level::WARN,
                "the function get_linked_users is missing: INFO shows no suspected other usernames \
                 (doc/cservice.sql 342)",
            ),
            Err(e) => Self::sync_log(
                ctx,
                Level::WARN,
                &format!("cannot look for the function get_linked_users: {e}"),
            ),
        }
        let all = load::load_all(&pool)
            .await
            .map_err(|e| ModuleError::Other(format!("loading the cache: {e}")))?;
        let changes = self.cache.reconcile(all);
        self.on_changes(ctx, &ctx.snapshot(), Origin::InitialLoad, &changes);
        self.require_admin_channel()?;
        let [users, channels, levels, bans, fingerprints, ..] = self.cache.counts();
        Self::sync_log(
            ctx,
            Level::INFO,
            &format!(
                "cache loaded: {users} users, {channels} channels, {levels} levels, {bans} bans, \
                 {fingerprints} fingerprints"
            ),
        );
        self.sync.first = self.arm(ctx, FIRST_RECONCILE);
        self.sync.periodic = self.arm(ctx, RECONCILE_EVERY);
        Ok(())
    }

    /// A one-shot timer after `after`, or `None` (logged) when the host refuses it.
    fn arm(&self, ctx: &Ctx, after: Duration) -> Option<u64> {
        match ctx.set_timer(after) {
            Ok(id) => Some(id),
            Err(e) => {
                Self::sync_log(ctx, Level::ERROR, &format!("arming a sync timer: {e}"));
                None
            }
        }
    }

    /// Logs each name clash of `changes`.
    fn log_clashes(&self, ctx: &Ctx, changes: &[CacheChange]) {
        for c in changes {
            if let CacheChange::NameClash {
                table,
                name,
                kept,
                other,
            } = c
            {
                Self::sync_log(
                    ctx,
                    Level::WARN,
                    &format!(
                        "{} ids {kept} and {other} have the same name {name:?}; id {kept} is used by name",
                        table.name()
                    ),
                );
            }
        }
    }

    /// Whether timer `id` is one of the sync's; if so it is handled.
    pub(crate) async fn on_sync_timer(&mut self, ctx: &Ctx, net: &State, id: u64) -> bool {
        if self.sync.flush == Some(id) {
            self.sync.flush = None;
            self.flush(ctx, net).await;
            return true;
        }
        if self.sync.next_notice == Some(id) {
            self.sync.next_notice = None;
            self.relay_webnotices(ctx, net).await;
            return true;
        }
        if self.sync.first == Some(id) {
            self.sync.first = if self.sync.first_is_second {
                None
            } else {
                self.arm(ctx, SECOND_RECONCILE)
            };
            self.sync.first_is_second = true;
        } else if self.sync.soon == Some(id) {
            self.sync.soon = None;
        } else if self.sync.periodic == Some(id) {
            self.sync.periodic = self.arm(ctx, RECONCILE_EVERY);
        } else {
            return false;
        }
        self.reconcile(ctx, net).await;
        true
    }

    /// A notification on `channel` with `payload`: queued for the next reload.
    pub(crate) fn on_notify(&mut self, ctx: &Ctx, channel: &str, payload: &str) {
        if channel != CHANNEL {
            return;
        }
        match parse(payload) {
            Err(why) => Self::sync_log(
                ctx,
                Level::WARN,
                &format!("ignoring a malformed notification ({why}): {payload:?}"),
            ),
            Ok(Notice::Reconnected) => {
                if self.sync.soon.is_none() {
                    self.sync.soon = self.arm(ctx, RECONNECT_RECONCILE);
                }
            }
            Ok(Notice::Later(_)) => {}
            Ok(Notice::Webnotice) => {
                self.sync.relay_pending = true;
                self.arm_flush(ctx);
            }
            Ok(Notice::Row(key)) => {
                self.sync.dirty.insert(key);
                self.arm_flush(ctx);
            }
        }
    }

    /// Arms the reload of the dirty keys, unless it is pending.
    fn arm_flush(&mut self, ctx: &Ctx) {
        if self.sync.flush.is_none() {
            self.sync.flush = self.arm(ctx, COALESCE);
        }
    }

    /// The reload of the dirty keys: by key, one SELECT per table, or the reconcile when there are more than
    /// [`BATCH_MAX`]; then the web relay if an insert asked for it.
    pub(crate) async fn flush(&mut self, ctx: &Ctx, net: &State) {
        let dirty = std::mem::take(&mut self.sync.dirty);
        let relay = std::mem::take(&mut self.sync.relay_pending);
        if dirty.len() > BATCH_MAX {
            // The reconcile runs the relay too.
            self.reconcile(ctx, net).await;
            return;
        }
        if !dirty.is_empty() {
            self.reload(ctx, net, dirty).await;
        }
        if relay {
            self.relay_webnotices(ctx, net).await;
        }
    }

    /// Reloads the rows of `keys` and applies them, as notified rows ([`Cservice::reload_with`] from
    /// [`Origin::Notify`]).
    pub(crate) async fn reload(&mut self, ctx: &Ctx, net: &State, keys: BTreeSet<Key>) {
        self.reload_with(ctx, net, keys, Origin::Notify).await;
    }

    /// Reloads the rows of `keys` and applies them, the changes acted on as from `origin`.
    pub(crate) async fn reload_with(
        &mut self,
        ctx: &Ctx,
        net: &State,
        keys: BTreeSet<Key>,
        origin: Origin,
    ) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        let mut by_table: BTreeMap<Table, Vec<Key>> = BTreeMap::new();
        for key in keys {
            by_table.entry(key.table()).or_default().push(key);
        }
        let mut changes = Vec::new();
        for (table, keys) in by_table {
            self.sync.reload_queries += 1;
            let rows = match load::load_keys(&pool, table, &keys).await {
                Ok(rows) => rows,
                Err(e) => {
                    Self::sync_log(
                        ctx,
                        Level::WARN,
                        &format!(
                            "reloading {} {} row(s): {e}; the reconcile will catch up",
                            keys.len(),
                            table.name()
                        ),
                    );
                    continue;
                }
            };
            // A fingerprint is found by its text alone; of two rows with one key, the first is kept.
            let lookup = |k: &Key| match k {
                Key::Fingerprint { fingerprint, .. } => Key::Fingerprint {
                    fingerprint: fingerprint.clone(),
                    user_id: 0,
                },
                other => other.clone(),
            };
            let mut found: BTreeMap<Key, Row> = BTreeMap::new();
            for row in rows {
                found.entry(lookup(&row.key())).or_insert(row);
            }
            for key in keys {
                let row = found.get(&lookup(&key)).cloned();
                changes.extend(self.cache.apply(&key, row));
            }
        }
        let registered: Vec<i32> = changes
            .iter()
            .filter_map(|c| match c {
                CacheChange::ChannelRegistered { id } => Some(*id),
                _ => None,
            })
            .collect();
        for id in registered {
            self.sync.reload_queries += 1;
            match load::load_channel_rows(&pool, id).await {
                Ok(rows) => {
                    for row in rows {
                        changes.extend(self.cache.apply(&row.key(), Some(row)));
                    }
                }
                Err(e) => Self::sync_log(
                    ctx,
                    Level::WARN,
                    &format!(
                        "loading the levels and bans of channel {id}: {e}; the reconcile will catch up"
                    ),
                ),
            }
        }
        self.on_changes(ctx, net, origin, &changes);
    }

    /// Acts on what the cache reports, from `origin`: the web's auto-topic only for notified rows (not for X's own
    /// writes, [`Origin::Own`], T4).
    fn on_changes(&mut self, ctx: &Ctx, net: &State, origin: Origin, changes: &[CacheChange]) {
        self.log_clashes(ctx, changes);
        let now_db = self.current_time(Cservice::now());
        self.mark_used(changes, now_db);
        if origin == Origin::Notify {
            self.web_auto_topics(ctx, net, changes, now_db);
        }
        if origin != Origin::InitialLoad {
            // At the load the bindings are made from the snapshot afterwards (`bind_all`).
            self.account_changes(ctx, net, changes);
            self.purged_channels(ctx, net, changes);
        }
    }

    /// A channel purged (on the web, or its row deleted) is left as PURGE leaves it
    /// ([`Cservice::leave_purged_channel`]): GNUWorld never sees such a purge (Q4).
    fn purged_channels(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange]) {
        for c in changes {
            if let CacheChange::ChannelPurged { name, in_chan, .. } = c {
                self.leave_purged_channel(ctx, net, name, *in_chan);
            }
        }
    }

    /// T5: a channel newly held is used at database time `now_db` (GNUWorld's `getChannelRecord` at its load,
    /// cservice.cc 6421, 6463, 3454), and so is the channel of a level loaded or changed (`updateLevels`, 2742, 2803).
    pub(crate) fn mark_used(&mut self, changes: &[CacheChange], now_db: i64) {
        for c in changes {
            let id = match c {
                CacheChange::ChannelRegistered { id } => *id,
                CacheChange::LevelAdded { channel_id, .. }
                | CacheChange::LevelChanged { channel_id, .. } => *channel_id,
                _ => continue,
            };
            if let Some(chan) = self.cache.channel_mut(id) {
                chan.rt.last_used = now_db;
            }
        }
    }

    /// T4: GNUWorld's `doAutoTopic` of every changed channel row (cservice.cc 2678), for a change from the web only (a
    /// notified one): a row whose description or url changed, or whose AUTOTOPIC turned on. X's own writes (the idle
    /// part's AUTOJOIN) set no topic.
    fn web_auto_topics(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange], now_db: i64) {
        for c in changes {
            let CacheChange::ChannelChanged {
                id,
                description_before,
                url_before,
                flags_before,
            } = c
            else {
                continue;
            };
            let Some(chan) = self.cache.channel(*id) else {
                continue;
            };
            let at = crate::cache::records::channel_flags::F_AUTOTOPIC;
            let changed = chan.record.description != *description_before
                || chan.record.url != *url_before
                || (flags_before & at == 0 && chan.record.has(at));
            if changed {
                self.do_auto_topic(ctx, net, *id, now_db);
            }
        }
    }

    /// The reconcile (see the module documentation).
    pub(crate) async fn reconcile(&mut self, ctx: &Ctx, net: &State) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if let Err(e) = store.remeasure_offset().await {
            Self::sync_log(
                ctx,
                Level::WARN,
                &format!("measuring the database's time: {e}"),
            );
        }
        let pool = store.pool().clone();
        match load::load_all(&pool).await {
            Ok(all) => {
                let changes = self.cache.reconcile(all);
                self.on_changes(ctx, net, Origin::Reconcile, &changes);
            }
            Err(e) => {
                Self::sync_log(ctx, Level::ERROR, &format!("reconciling the cache: {e}"));
            }
        }
        self.relay_webnotices(ctx, net).await;
    }

    /// Whether the notify triggers are in place (false: syncing by the reconcile alone).
    pub fn triggers_installed(&self) -> bool {
        self.triggers
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
