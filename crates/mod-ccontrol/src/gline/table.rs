//! The G-line table: copying the network's G-lines into `ccontrol.glines` and reconciling the two.

use std::collections::BTreeMap;

use rustworld_core::{Ctx, GlineInfo};
use rustworld_util::irc::casefold;
use rustworld_util::time::now_unix_ms;
use tracing::Level;

use super::tracking_id;
use crate::store::{self, GlineRecord, NewGline, Settings, Store, StoreError};

/// Copies an active G-line the network reported (added or changed) into the table, when `sync_network_glines` is on
/// and someone other than this member (`member`, the setter G-lines sent by the module carry) set it: it is stored,
/// keeping the tracking id of a row already there. A deactivated one is left to [`on_gline_gone`]. Returns whether
/// the table changed.
///
/// The setter test is by member name, so G-lines other modules on this member set are not copied either.
pub async fn on_gline_event(
    store: &Store,
    info: &GlineInfo,
    settings: &Settings,
    member: &str,
) -> store::Result<bool> {
    if !info.active || !copied(info, settings, member) {
        return Ok(false);
    }
    let expires_at = Some(stored_expiry(info));
    let old = store.gline(&info.mask).await?;
    if old.as_ref().is_some_and(|old| same_record(old, info)) {
        return Ok(false);
    }
    let now = i64::try_from(now_unix_ms()).unwrap_or(i64::MAX);
    store
        .upsert_gline(&NewGline {
            mask: info.mask.clone(),
            reason: info.reason.clone(),
            set_by: info.set_by.clone(),
            set_at: old.as_ref().map_or(now, |o| o.set_at),
            expires_at,
            tracking_id: old.map(|o| o.tracking_id).unwrap_or_default(),
            updated_at: now,
        })
        .await?;
    Ok(true)
}

/// Whether the network G-line `info` is one the table copies: `sync_network_glines` is on and it was not set by this
/// member.
fn copied(info: &GlineInfo, settings: &Settings, member: &str) -> bool {
    settings.sync_network_glines && !info.set_by.eq_ignore_ascii_case(member)
}

/// The latest expiry the table stores (unix ms): the end of year 9999. A network G-line that never expires carries a
/// far larger time, which the database cannot hold.
const MAX_STORED_EXPIRY_MS: i64 = 253_402_300_799_999;

/// The expiry stored for the network G-line `info` (unix ms).
fn stored_expiry(info: &GlineInfo) -> i64 {
    i64::try_from(info.expire_ms)
        .unwrap_or(i64::MAX)
        .min(MAX_STORED_EXPIRY_MS)
}

/// Whether the stored `row` already says what the network G-line `info` says.
fn same_record(row: &GlineRecord, info: &GlineInfo) -> bool {
    row.reason == info.reason
        && row.set_by == info.set_by
        && row.expires_at == Some(stored_expiry(info))
}

/// The network deactivated the G-line on `mask`, or its record left the network (`mask` is then its casefolded key):
/// deletes the rows on that mask in any case, whoever set them and whatever `sync_network_glines` says, except those
/// `setting(mask)` says are still being set by this instance (the removal is older than that G-line). Returns how many
/// rows went.
pub async fn on_gline_gone(
    store: &Store,
    mask: &str,
    setting: impl Fn(&str) -> bool,
) -> store::Result<usize> {
    let key = casefold(mask);
    let mut removed = 0;
    for row in store.glines().await? {
        if casefold(&row.mask) != key || setting(&row.mask) {
            continue;
        }
        match store.remove_gline(&row.mask).await {
            Ok(()) => removed += 1,
            Err(StoreError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

/// What [`reconcile`] changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Reconciled {
    /// Rows deleted: the network no longer holds their G-line active.
    pub removed: usize,
    /// Network G-lines set by others copied in.
    pub copied: usize,
    /// G-lines of this member the network holds active, whose row was lost, stored again from the network record.
    pub restored: usize,
}

/// Brings the table in line with the network's G-lines after a `Resync` (events may have been lost): deletes the rows
/// whose G-line the network no longer holds active, except those `setting(mask)` says are being set or were just
/// answered; copies the active network G-lines the table copies ([`on_gline_event`]) that are missing or differ; and
/// stores again, from the network record, an active G-line of this member that has no row (its row was lost to a
/// removal event older than it, or its answer never came). A G-line that cannot be stored is logged and skipped.
pub async fn reconcile(
    ctx: &Ctx,
    store: &Store,
    setting: impl Fn(&str) -> bool,
) -> store::Result<Reconciled> {
    let net = ctx.net();
    let member = ctx.member_name();
    let mut done = Reconciled::default();
    let mut kept: BTreeMap<String, GlineRecord> = BTreeMap::new();
    for row in store.glines().await? {
        let live = net.gline(&row.mask).is_some_and(|g| g.active);
        if live || setting(&row.mask) {
            kept.insert(casefold(&row.mask), row);
            continue;
        }
        match store.remove_gline(&row.mask).await {
            Ok(()) => done.removed += 1,
            Err(StoreError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    let settings = store.settings();
    for info in net.glines().into_iter().filter(|g| g.active) {
        let row = kept.get(&casefold(&info.mask));
        let result = if info.set_by.eq_ignore_ascii_case(member) {
            if row.is_some() || setting(&info.mask) {
                continue;
            }
            restore(store, &info).await.map(|()| done.restored += 1)
        } else {
            if row.is_some_and(|row| same_record(row, &info)) {
                continue;
            }
            on_gline_event(store, &info, settings, member)
                .await
                .map(|copied| done.copied += usize::from(copied))
        };
        if let Err(e) = result {
            let text = format!("storing the network G-line {} failed: {e}", info.mask);
            ctx.log_event(Level::WARN, None, &text);
        }
    }
    Ok(done)
}

/// Stores the network record `info` of a G-line of this member as its row, with a fresh tracking id.
async fn restore(store: &Store, info: &GlineInfo) -> store::Result<()> {
    let now = i64::try_from(now_unix_ms()).unwrap_or(i64::MAX);
    store
        .upsert_gline(&NewGline {
            mask: info.mask.clone(),
            reason: info.reason.clone(),
            set_by: info.set_by.clone(),
            set_at: now,
            expires_at: Some(stored_expiry(info)),
            tracking_id: tracking_id(u64::try_from(now).unwrap_or(0) / 1000),
            updated_at: now,
        })
        .await
        .map(|_| ())
}

/// Acts on a G-line event for the module's event handler: copies an added or changed active G-line
/// ([`on_gline_event`]), deletes the rows of a deactivated or removed one ([`on_gline_gone`]) unless `setting(mask)`.
/// A failure is logged to the module's log target.
pub async fn sync_event(
    ctx: &Ctx,
    store: &Store,
    event: &rustworld_core::NetEvent,
    setting: impl Fn(&str) -> bool,
) {
    use rustworld_core::NetEvent;
    let result = match event {
        NetEvent::GlineAdded { info, .. } | NetEvent::GlineChanged { info } if info.active => {
            on_gline_event(store, info, store.settings(), ctx.member_name())
                .await
                .map(|_| ())
        }
        NetEvent::GlineAdded { info, .. } | NetEvent::GlineChanged { info } => {
            on_gline_gone(store, &info.mask, setting).await.map(|_| ())
        }
        NetEvent::GlineRemoved { mask } => on_gline_gone(store, mask, setting).await.map(|_| ()),
        _ => Ok(()),
    };
    if let Err(e) = result {
        let text = format!("updating the G-line table from the network failed: {e}");
        ctx.log_event(Level::WARN, None, &text);
    }
}
