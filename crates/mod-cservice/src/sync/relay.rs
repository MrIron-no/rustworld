//! The web relay: GNUWorld's `scheduleWebrelayCheck` (cservice.cc 3039-3074), run on a `webnotices` insert (with the
//! batched reload), at each reconcile, and when the earliest notice not yet due falls due.
//!
//! Every notice due by the database's clock, oldest first, goes to the relay channel as `logAdminMessage` sends it
//! (`[X] <contents>`). When the relay channel is not on the network, GNUWorld's `logAdminMessage` only warns, and the
//! notices are deleted all the same, as GNUWorld deletes them. The notices sent are deleted by their ids (GNUWorld
//! deletes `created_ts <= <the last one's>`, cs:3066, which also takes a notice of that second inserted after its
//! SELECT, unsent). After each relay a timer is armed for the earliest notice with a later `created_ts`.
//!
//! While the snapshot shows no network yet (no users, so no servers), the relay neither reads nor deletes: the
//! notices wait for the next relay, so they are not lost to a relay channel that only seems to be missing.

use std::time::Duration;

use rustworld_core::Ctx;
use rustworld_mesh::State;
use sqlx::PgPool;
use tracing::Level;

use crate::Cservice;
use crate::store::texts;

/// GNUWorld's attach-time clean-up of `webnotices` (cservice.cc 137-148): the notices older than 10 minutes.
pub(super) async fn clear_old_webnotices(pool: &PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "DELETE FROM webnotices WHERE created_ts < (date_part('epoch', CURRENT_TIMESTAMP)::int - 600)",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// The notices due (cservice.cc 3044-3046), oldest first: their ids and contents.
async fn due_webnotices(pool: &PgPool) -> Result<Vec<(i32, String)>, sqlx::Error> {
    let rows: Vec<(i32, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT id, convert_to(contents, current_setting('server_encoding')) FROM webnotices \
         WHERE created_ts <= date_part('epoch', CURRENT_TIMESTAMP)::int ORDER BY created_ts, id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, c)| (id, texts::decode(&c.unwrap_or_default())))
        .collect())
}

/// Seconds until the earliest notice not yet due, by the database's clock.
async fn next_due(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    let wait: Option<i32> = sqlx::query_scalar(
        "SELECT min(created_ts) - date_part('epoch', CURRENT_TIMESTAMP)::int FROM webnotices \
         WHERE created_ts > date_part('epoch', CURRENT_TIMESTAMP)::int",
    )
    .fetch_one(pool)
    .await?;
    Ok(wait.map(i64::from))
}

impl Cservice {
    /// The web relay (see the module documentation).
    pub(crate) async fn relay_webnotices(&mut self, ctx: &Ctx, net: &State) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        if net.users.is_empty() {
            // The network is not synced yet (no users, so no servers either: every user is a server's). The notices
            // wait, unread and kept, for the next relay: a reconcile, a notify or the due timer.
            return;
        }
        match due_webnotices(&pool).await {
            Ok(due) if !due.is_empty() => {
                for (_, text) in &due {
                    // logAdminMessage("%s", contents) (cservice.cc 3062).
                    self.log_admin_message(ctx, net, text);
                }
                let ids: Vec<i32> = due.iter().map(|(id, _)| *id).collect();
                if let Err(e) = sqlx::query("DELETE FROM webnotices WHERE id = ANY ($1)")
                    .bind(ids)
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
            Ok(_) => {}
            Err(e) => {
                Self::sync_log(ctx, Level::WARN, &format!("reading webnotices: {e}"));
                return;
            }
        }
        match next_due(&pool).await {
            Ok(Some(wait)) => {
                if let Some(old) = self.sync.next_notice.take() {
                    ctx.cancel_timer(old);
                }
                // A second late, so that the notice is due by the database's clock when the timer fires.
                let after = Duration::from_secs(u64::try_from(wait).unwrap_or(0).saturating_add(1));
                self.sync.next_notice = self.arm(ctx, after);
            }
            Ok(None) => {}
            Err(e) => Self::sync_log(ctx, Level::WARN, &format!("reading webnotices: {e}")),
        }
    }
}
