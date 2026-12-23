//! Keeping the cache current (spec decision 3): the notify triggers ([`crate::store::notify`]), LISTEN, a reload of
//! each notified row, and a full reconcile; and the web relay of `webnotices`.
//!
//! # Start
//!
//! At load: the triggers installed (without the privilege, one error naming it and the module syncs by the reconcile
//! alone); `LISTEN rustworld_cservice` on the module's pool; the `webnotices` older than 10 minutes deleted, as
//! GNUWorld does at attach (cservice.cc 137-148); the full load (a reconcile of the empty cache); a second reconcile
//! 5 s later, since the core's first LISTEN has no acknowledgement; then a reconcile every 10 minutes.
//!
//! # Notifications
//!
//! A notification's key is reloaded with one SELECT of GNUWorld's columns ([`crate::cache::load::load_row`]) and
//! applied to the cache; a channel newly registered gets its levels and bans loaded, as GNUWorld's
//! `updateLevels(channelId)` (cservice.cc 2724-2731). A malformed payload is logged and ignored. The core's
//! `__reconnected__` (sent once per channel after the listener reconnects) schedules one reconcile within a second.
//! `pending` and `supporters` notifications are read from phase 12 (the judge).
//!
//! # Reconcile
//!
//! Every cached table reloaded in full and diffed against the cache, so deletions and missed notifications (a full
//! inbox drops them) are found; also after a `Resync`. It re-measures the database's time offset, as GNUWorld does
//! at every poll (cservice.cc 2665, 2796, 2877), and runs the web relay.
//!
//! # The web relay
//!
//! GNUWorld's `scheduleWebrelayCheck` (cservice.cc 3039-3074), on a `webnotices` insert and at each reconcile: every
//! notice due by the database's clock, oldest first, to the relay channel as `logAdminMessage` sends it, then
//! `DELETE FROM webnotices WHERE created_ts <= <the last one's>`. A notice with a later `created_ts` is relayed by
//! the reconcile after it falls due.

use std::time::Duration;

use rustworld_core::{Ctx, ModuleError};
use rustworld_db::notify::RECONNECTED_PAYLOAD;
use rustworld_mesh::State;
use serde_json::Value;
use sqlx::PgPool;
use tracing::Level;

use crate::Cservice;
use crate::cache::CacheChange;
use crate::cache::load::{self, Key};
use crate::store::notify::{self, CHANNEL, Install};
use crate::store::{Store, texts};

/// The log sub-target of the sync.
pub const LOG_TARGET: &str = "sync";

/// The reconcile's period.
pub const RECONCILE_EVERY: Duration = Duration::from_secs(600);

/// The second reconcile after the start.
pub const FIRST_RECONCILE: Duration = Duration::from_secs(5);

/// The delay of the reconcile a reconnect asks for.
pub const RECONNECT_RECONCILE: Duration = Duration::from_secs(1);

/// The sync's timers.
#[derive(Debug, Clone, Default)]
pub struct SyncTimers {
    /// The second reconcile, 5 s after the start.
    pub first: Option<u64>,
    /// The periodic reconcile.
    pub periodic: Option<u64>,
    /// The reconcile a reconnect asked for, while it is pending.
    pub soon: Option<u64>,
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

/// GNUWorld's attach-time clean-up of `webnotices` (cservice.cc 137-148): the notices older than 10 minutes.
async fn clear_old_webnotices(pool: &PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "DELETE FROM webnotices WHERE created_ts < (date_part('epoch', CURRENT_TIMESTAMP)::int - 600)",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// The notices due (cservice.cc 3044-3046), oldest first: their `created_ts` and contents.
async fn due_webnotices(pool: &PgPool) -> Result<Vec<(i64, String)>, sqlx::Error> {
    let rows: Vec<(i32, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT created_ts, convert_to(contents, current_setting('server_encoding')) FROM webnotices \
         WHERE created_ts <= date_part('epoch', CURRENT_TIMESTAMP)::int ORDER BY created_ts",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, c)| (i64::from(ts), texts::decode(&c.unwrap_or_default())))
        .collect())
}

impl Cservice {
    /// Logs `text` under the sync's sub-target.
    fn sync_log(ctx: &Ctx, level: Level, text: &str) {
        ctx.log_event(level, Some(LOG_TARGET), text);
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
        if let Some(name) = pool_name
            && !ctx.listen(name, CHANNEL)
        {
            Self::sync_log(
                ctx,
                Level::WARN,
                &format!("LISTEN {CHANNEL} on pool {name} refused; syncing by the reconcile alone"),
            );
        }
        if let Err(e) = clear_old_webnotices(&pool).await {
            // GNUWorld logs it and stops relaying (cservice.cc 147); the port keeps trying at each reconcile.
            Self::sync_log(
                ctx,
                Level::ERROR,
                &format!("Unable to empty webnotices table: {e}"),
            );
        }
        let all = load::load_all(&pool)
            .await
            .map_err(|e| ModuleError::Other(format!("loading the cache: {e}")))?;
        let changes = self.cache.reconcile(all);
        self.log_clashes(ctx, &changes);
        let [users, channels, levels, bans, fingerprints, ..] = self.cache.counts();
        Self::sync_log(
            ctx,
            Level::INFO,
            &format!(
                "cache loaded: {users} users, {channels} channels, {levels} levels, {bans} bans, \
                 {fingerprints} fingerprints"
            ),
        );
        self.relay_webnotices(ctx, &ctx.snapshot()).await;
        self.timers.first = self.arm(ctx, FIRST_RECONCILE);
        self.timers.periodic = self.arm(ctx, RECONCILE_EVERY);
        Ok(())
    }

    /// A one-shot timer after `after`, or `None` (logged) when the host refuses it.
    fn arm(&self, ctx: &Ctx, after: Duration) -> Option<u64> {
        match ctx.set_timer(after) {
            Ok(id) => Some(id),
            Err(e) => {
                Self::sync_log(ctx, Level::ERROR, &format!("arming a reconcile timer: {e}"));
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
        if self.timers.first == Some(id) {
            self.timers.first = None;
        } else if self.timers.soon == Some(id) {
            self.timers.soon = None;
        } else if self.timers.periodic == Some(id) {
            self.timers.periodic = self.arm(ctx, RECONCILE_EVERY);
        } else {
            return false;
        }
        self.reconcile(ctx, net).await;
        true
    }

    /// A notification on `channel` with `payload`.
    pub(crate) async fn on_notify(&mut self, ctx: &Ctx, net: &State, channel: &str, payload: &str) {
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
                if self.timers.soon.is_none() {
                    self.timers.soon = self.arm(ctx, RECONNECT_RECONCILE);
                }
            }
            Ok(Notice::Later(_)) => {}
            Ok(Notice::Webnotice) => self.relay_webnotices(ctx, net).await,
            Ok(Notice::Row(key)) => self.reload(ctx, net, &key).await,
        }
    }

    /// Reloads the row of `key` and applies it.
    async fn reload(&mut self, ctx: &Ctx, net: &State, key: &Key) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        let row = match load::load_row(&pool, key).await {
            Ok(row) => row,
            Err(e) => {
                Self::sync_log(
                    ctx,
                    Level::WARN,
                    &format!("reloading {key:?}: {e}; the reconcile will catch up"),
                );
                return;
            }
        };
        let mut changes = self.cache.apply(key, row);
        let registered: Vec<i32> = changes
            .iter()
            .filter_map(|c| match c {
                CacheChange::ChannelRegistered { id } => Some(*id),
                _ => None,
            })
            .collect();
        for id in registered {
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
        self.on_changes(ctx, net, &changes);
    }

    /// Acts on what the cache reports.
    fn on_changes(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange]) {
        self.log_clashes(ctx, changes);
        self.account_changes(ctx, net, changes);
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
                self.on_changes(ctx, net, &changes);
            }
            Err(e) => {
                Self::sync_log(ctx, Level::ERROR, &format!("reconciling the cache: {e}"));
            }
        }
        self.relay_webnotices(ctx, net).await;
    }

    /// The web relay (see the module documentation).
    async fn relay_webnotices(&mut self, ctx: &Ctx, net: &State) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        let due = match due_webnotices(&pool).await {
            Ok(due) => due,
            Err(e) => {
                Self::sync_log(ctx, Level::WARN, &format!("reading webnotices: {e}"));
                return;
            }
        };
        let Some(last) = due.last().map(|(ts, _)| *ts) else {
            return;
        };
        for (_, text) in &due {
            // logAdminMessage("%s", contents) (cservice.cc 3062).
            self.log_admin_message(ctx, net, text);
        }
        if let Err(e) = sqlx::query("DELETE FROM webnotices WHERE created_ts <= $1")
            .bind(i32::try_from(last).unwrap_or(i32::MAX))
            .execute(&pool)
            .await
        {
            Self::sync_log(
                ctx,
                Level::WARN,
                &format!("deleting relayed webnotices: {e}"),
            );
        }
    }

    /// Whether the notify triggers are in place (false: syncing by the reconcile alone).
    pub fn triggers_installed(&self) -> bool {
        self.triggers
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
