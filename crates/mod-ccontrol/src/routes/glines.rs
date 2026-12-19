//! `GET /glines`, `POST /glines` and `DELETE /glines/{mask}`: the merged G-line list, and setting and removing a
//! G-line through GLINE's and REMGLINE's checks.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use rustworld_core::{Ctx, GlineInfo};
use serde::Deserialize;
use serde_json::{Value, json};

use super::reply::{ApiReply, store_failure};
use crate::gline::{
    FIX_ALL, GlineOrder, MAX_REASON_LEN, OPER_IP, OperIpStep, RemoveOutcome, SERVICE, SetOutcome,
    canonical_block, check_gline, gline_refusal, mask_hits, plan_mask, prepare_remove, prepare_set,
    reason_text, removal_refusal,
};
use crate::gline_ops::GlineOp;
use crate::store::{GlineRecord, Store};

/// Body of `POST /glines`. `duration` is a length such as `90m` or `1h30m` (the default G-line length when absent).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlineBody {
    /// The mask, as GLINE takes it.
    pub mask: String,
    /// The length; see the type documentation.
    #[serde(default)]
    pub duration: Option<String>,
    /// The reason, without the user count (added when the G-line is sent).
    pub reason: String,
}

/// The stored and the network G-lines, merged by mask.
pub(super) async fn glines_reply(ctx: &Ctx, store: &Store) -> ApiReply {
    let stored = match store.glines().await {
        Ok(rows) => rows,
        Err(e) => return store_failure(ctx, "reading the G-lines", &e),
    };
    let mut merged: BTreeMap<String, (Option<GlineRecord>, Option<GlineInfo>)> = BTreeMap::new();
    for row in stored {
        let mask = row.mask.clone();
        merged.entry(mask).or_default().0 = Some(row);
    }
    for info in ctx.net().glines() {
        let mask = info.mask.clone();
        merged.entry(mask).or_default().1 = Some(info);
    }
    let glines: Vec<Value> = merged
        .into_iter()
        .map(|(mask, (row, info))| {
            let network = info.as_ref().map(|i| {
                json!({
                    "active": i.active,
                    "reason": i.reason,
                    "set_by": i.set_by,
                    "expire_ms": i.expire_ms,
                    "lifetime_ms": i.lifetime_ms,
                })
            });
            // The stored row knows the reason and setter this module sent; the network's record is the fallback.
            let reason = row
                .as_ref()
                .map(|r| r.reason.clone())
                .or_else(|| info.as_ref().map(|i| i.reason.clone()));
            let set_by = row
                .as_ref()
                .map(|r| r.set_by.clone())
                .or_else(|| info.as_ref().map(|i| i.set_by.clone()));
            json!({
                "mask": mask,
                "stored": row.is_some(),
                "reason": reason,
                "set_by": set_by,
                "set_at": row.as_ref().map(|r| r.set_at),
                "expires_at": row.as_ref().and_then(|r| r.expires_at),
                "tracking_id": row.as_ref().map(|r| r.tracking_id.clone()),
                "network": network,
            })
        })
        .collect();
    ApiReply::ok(json!({ "glines": glines }))
}

/// The G-line of `b` for `secs` seconds after GLINE's checks (`covers` says whether a host covers an address an IRC
/// operator opered from; a mask on a network service is refused, one on a current IRC operator needs FORCEGLINE,
/// which the API does not set), set by `actor`: the action to send with its mask and the users it hits, or the
/// refusal.
pub(super) fn plan_add_gline(
    ctx: &Ctx,
    b: &GlineBody,
    secs: u64,
    actor: &str,
    covers: impl Fn(&str) -> bool,
) -> Result<((rustworld_mesh::Action, GlineOp), String, usize), ApiReply> {
    let (mask, parsed) = match plan_mask(b.mask.trim()) {
        Ok(planned) => planned,
        Err(refusal) => return Err(ApiReply::bad_request(refusal.reason())),
    };
    if b.reason.chars().any(char::is_control) {
        return Err(ApiReply::bad_request(
            "the reason must not contain control characters",
        ));
    }
    let reason = reason_text(&b.reason).to_owned();
    if reason.is_empty() {
        return Err(ApiReply::bad_request("a reason is required"));
    }
    let hits = mask_hits(&ctx.net(), &parsed);
    if hits.service {
        return Err(ApiReply::bad_request(SERVICE));
    }
    let affected = hits.count;
    let mut check = check_gline(&parsed, secs, affected);
    check.oper_ip = covers(&parsed.host);
    // The API cannot send a G-line twice to force it: an operator's address stays FORCEGLINE's.
    if let Err(refusal) = gline_refusal(&check, || OperIpStep::Stop(OPER_IP.to_owned())) {
        let lines: Vec<String> = refusal.into_iter().filter(|l| l != FIX_ALL).collect();
        return Err(ApiReply::bad_request(lines.join("; ")));
    }
    // Nor a G-line on a current IRC operator.
    if hits.oper {
        return Err(ApiReply::bad_request(OPER_IP));
    }
    let order = GlineOrder {
        mask: mask.clone(),
        secs,
        permanent: false,
        reason,
        user_count: Some(affected),
        set_by: actor.to_owned(),
    };
    match prepare_set(order) {
        Ok(op) => Ok((op, mask, affected)),
        Err(_) => Err(add_gline_result(
            ctx,
            &mask,
            affected,
            SetOutcome::ReasonTooLong,
        )),
    }
}

/// The answer to a G-line on `mask` hitting `affected` users, by what became of it: a G-line the network did not
/// answer about is stored too, as GLINE does, and answered `202`.
pub(super) fn add_gline_result(
    ctx: &Ctx,
    mask: &str,
    affected: usize,
    outcome: SetOutcome,
) -> ApiReply {
    match outcome {
        SetOutcome::Set { confirmed, row } => ApiReply {
            status: if confirmed {
                StatusCode::CREATED
            } else {
                StatusCode::ACCEPTED
            },
            body: json!({
                "mask": row.mask,
                "reason": row.reason,
                "set_at": row.set_at,
                "expires_at": row.expires_at,
                "tracking_id": row.tracking_id,
                "affected": affected,
                "confirmed": confirmed,
            }),
        },
        SetOutcome::ReasonTooLong => ApiReply::bad_request(format!(
            "the reason can't be more than {MAX_REASON_LEN} characters"
        )),
        SetOutcome::Refused(why) => ApiReply::error(
            StatusCode::BAD_GATEWAY,
            format!("the network refused the G-line on {mask}: {why}"),
        ),
        SetOutcome::StoreFailed { error, .. } => {
            store_failure(ctx, &format!("storing the G-line on {mask}"), &error)
        }
    }
}

/// The removal of the G-line on exactly `mask` after REMGLINE's checks, as REMGLINE does: the deactivation to send
/// (the stored row is deleted once the network confirms), or the refusal.
pub(super) async fn plan_remove_gline(
    ctx: &Ctx,
    store: &Store,
    mask: &str,
) -> Result<(rustworld_mesh::Action, GlineOp), ApiReply> {
    // As REMGLINE: an address block is looked up as written canonically, the only form a G-line is set with.
    let canonical = canonical_block(mask);
    let mask = canonical.as_str();
    if let Some(refusal) = removal_refusal(mask) {
        return Err(ApiReply::bad_request(refusal.reason()));
    }
    // REMGLINE sends the removal whatever it finds; the API answers a mask nobody holds as unknown instead.
    let live = ctx.net().gline(mask).is_some_and(|g| g.active);
    if !live {
        match store.gline(mask).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(ApiReply::not_found(format!("no G-line on {mask}"))),
            Err(e) => {
                return Err(store_failure(
                    ctx,
                    &format!("reading the G-line on {mask}"),
                    &e,
                ));
            }
        }
    }
    Ok(prepare_remove(mask))
}

/// The answer to the removal of the G-line on `mask`, by what became of it.
pub(super) fn remove_gline_result(ctx: &Ctx, mask: &str, outcome: RemoveOutcome) -> ApiReply {
    match outcome {
        RemoveOutcome::Removed => ApiReply::ok(json!({ "removed": mask })),
        RemoveOutcome::Refused(why) => ApiReply::error(
            StatusCode::BAD_GATEWAY,
            format!("the network refused to remove the G-line on {mask}: {why}"),
        ),
        RemoveOutcome::TimedOut => ApiReply::error(
            StatusCode::GATEWAY_TIMEOUT,
            format!(
                "no answer from the network about removing the G-line on {mask}; it may or may not be removed"
            ),
        ),
        RemoveOutcome::StoreFailed(e) => {
            store_failure(ctx, &format!("deleting the G-line on {mask}"), &e)
        }
    }
}
