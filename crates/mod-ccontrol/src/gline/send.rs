//! Sending and removing a G-line, shared by the G-line commands and the HTTP API.

use rustworld_mesh::{Action, Source};
use rustworld_util::time::now_unix_ms;

use super::{MAX_REASON_LEN, PERM_SECS, sent_reason, tracking_id};
use crate::gline_ops::GlineOp;
use crate::store::{GlineRecord, NewGline, StoreError};

/// A G-line that passed its command's checks, about to be sent.
#[derive(Debug, Clone)]
pub(crate) struct GlineOrder {
    /// The mask: `user@host`, `$R<realname>` or `#channel`.
    pub mask: String,
    /// The length, in seconds.
    pub secs: u64,
    /// A permanent channel G-line: sent for [`PERM_SECS`], stored without expiry.
    pub permanent: bool,
    /// The reason, without the user count or the tracking id.
    pub reason: String,
    /// The number of users it hits now, sent at the start of the reason as `[<n>] `; `None` for a channel G-line,
    /// whose reason is sent as given.
    pub user_count: Option<usize>,
    /// Who set it, as stored in the row.
    pub set_by: String,
}

/// What became of a [`GlineOrder`].
#[derive(Debug)]
pub(crate) enum SetOutcome {
    /// Sent and stored; `confirmed` is false when the network did not answer in time (it may well be set).
    Set { confirmed: bool, row: GlineRecord },
    /// The reason with the user count is longer than [`MAX_REASON_LEN`]; nothing was sent.
    ReasonTooLong,
    /// The network refused it, for this reason; nothing was stored.
    Refused(String),
    /// Sent (confirmed or unanswered) but storing it failed.
    StoreFailed { confirmed: bool, error: StoreError },
}

/// The reason with the user count is longer than [`MAX_REASON_LEN`]; nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReasonTooLong;

/// `reason` followed by ` - ID: <id>`, as every G-line the module sets carries its tracking id. When the whole is
/// longer than [`MAX_REASON_LEN`] characters the reason is cut to fit; the id is always kept whole.
pub(crate) fn reason_with_id(reason: &str, id: &str) -> String {
    let suffix = format!(" - ID: {id}");
    let room = MAX_REASON_LEN.saturating_sub(suffix.chars().count());
    let mut out: String = reason.chars().take(room).collect();
    out.push_str(&suffix);
    out
}

/// The action that sets `order` at `now` (unix ms) from the member, and the row to store once the network confirms
/// it, under a new tracking id that ends the reason; [`ReasonTooLong`] when the reason with the user count is longer
/// than [`MAX_REASON_LEN`].
pub(crate) fn build_gline(
    order: GlineOrder,
    now: i64,
) -> Result<(Action, NewGline), ReasonTooLong> {
    let reason = match order.user_count {
        Some(n) => sent_reason(n, &order.reason),
        None => order.reason,
    };
    if reason.chars().count() > MAX_REASON_LEN {
        return Err(ReasonTooLong);
    }
    let now_u = u64::try_from(now).unwrap_or(0);
    let id = tracking_id(now_u / 1000);
    let reason = reason_with_id(&reason, &id);
    let secs = if order.permanent {
        PERM_SECS
    } else {
        order.secs
    };
    let expire_ms = now_u.saturating_add(secs.saturating_mul(1000));
    let action = Action::Gline {
        source: Source::Server,
        mask: order.mask.clone(),
        reason: reason.clone(),
        expire_ms,
        lifetime_ms: None,
        active: Some(true),
    };
    let row = NewGline {
        mask: order.mask,
        reason,
        set_by: order.set_by,
        set_at: now,
        expires_at: (!order.permanent).then(|| i64::try_from(expire_ms).unwrap_or(i64::MAX)),
        tracking_id: id,
        updated_at: now,
    };
    Ok((action, row))
}

/// The action that sets `order` from the member now, with the row to store once the network answers (see
/// [`crate::gline_ops`]); [`ReasonTooLong`] as [`build_gline`]. A G-line the network does not answer about is stored
/// too: it may well be set, and a G-line the network holds without a row would be invisible to SCANGLINE and
/// REMSGLINE `-fr`.
pub(crate) fn prepare_set(order: GlineOrder) -> Result<(Action, GlineOp), ReasonTooLong> {
    let now = i64::try_from(now_unix_ms()).unwrap_or(i64::MAX);
    let (action, row) = build_gline(order, now)?;
    Ok((action, GlineOp::Set(row)))
}

/// What became of a G-line removal.
#[derive(Debug)]
pub(crate) enum RemoveOutcome {
    /// The network confirmed and the stored row, if any, is gone.
    Removed,
    /// The network refused, for this reason; the row is kept.
    Refused(String),
    /// The network did not answer in time; the row is kept.
    TimedOut,
    /// The network confirmed but deleting the stored row failed.
    StoreFailed(StoreError),
}

/// The action that deactivates the G-line on exactly `mask` from the member; its stored row is deleted once the
/// network confirms (see [`crate::gline_ops`]).
///
/// The deactivation is always sent, whether or not the network view or the table shows the G-line: deactivating a
/// G-line the network does not hold changes nothing there, a G-line the view has not caught up with yet is still
/// removed, and a row the network never set (stored while it did not answer) goes once the network confirms.
pub(crate) fn prepare_remove(mask: &str) -> (Action, GlineOp) {
    let action = Action::GlineRemove {
        source: Source::Server,
        mask: mask.to_owned(),
    };
    (action, GlineOp::Remove(mask.to_owned()))
}
