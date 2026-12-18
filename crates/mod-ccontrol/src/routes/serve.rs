//! The module side of the API: answering a route's call on the module task, and deferring a write that waits for
//! the network.

use std::sync::Arc;

use axum::http::StatusCode;
use rustworld_api::Access;
use rustworld_core::{CallEnvelope, Ctx};
use rustworld_util::time::{now_unix_ms, parse_duration};
use serde_json::json;

use super::glines::{
    add_gline_result, glines_reply, plan_add_gline, plan_remove_gline, remove_gline_result,
};
use super::limits::{
    add_group_reply, add_netblock_reply, limits_json, remove_group_netblock_reply,
    remove_group_reply, remove_netblock_reply,
};
use super::opers::oper_json;
use super::reply::{ApiReply, clean_args, record_write};
use super::servers::servers_reply;
use super::{ApiOp, ApiRequest, actor};
use crate::CControl;
use crate::gline::default_duration;
use crate::gline_ops::{GlineOp, GlineOps, OpResult};

/// Answers a call from a route: `payload` is the [`CallEnvelope`] of a `Custom` event of topic [`TOPIC`](super::TOPIC)
/// from the module's own instance. Anything else is ignored.
pub(crate) async fn serve(
    module: &mut CControl,
    ctx: &Ctx,
    payload: &rustworld_core::ctx::Payload,
) {
    let Some(envelope) = payload.downcast_ref::<CallEnvelope>() else {
        return;
    };
    let Some(req) = envelope.payload.downcast_ref::<ApiRequest>() else {
        return;
    };
    let reply = answer(module, ctx, req, payload).await;
    // The registration checks see a changed limits table before the caller hears of the change.
    module.publish_tables();
    if let Some(reply) = reply {
        envelope.reply(Arc::new(reply));
    }
}

/// The answer to a request dropped because the module was too far behind (see [`crate::runner`]).
pub(crate) fn busy_reply() -> ApiReply {
    ApiReply::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "the module is busy; nothing was done, try again",
    )
}

/// A write that waits for the network: the request's answer is given once the network answers (see
/// [`crate::gline_ops`]), so the module task never waits for it.
struct Deferred {
    /// The call to answer: the `Custom` event's payload, a [`CallEnvelope`].
    call: rustworld_core::ctx::Payload,
    actor: String,
    command: &'static str,
    args: String,
}

impl Deferred {
    /// Sends `ops` and, once all are answered, records and answers the call with what `reply` makes of the results.
    fn start(
        self,
        ctx: &Ctx,
        gline_ops: &mut GlineOps,
        ops: Vec<(rustworld_mesh::Action, GlineOp)>,
        reply: impl FnOnce(&Ctx, Vec<OpResult>) -> ApiReply + Send + 'static,
    ) {
        let finish = move |ctx: &Ctx, results: Vec<OpResult>| {
            crate::metrics::op_results(ctx, None, &results);
            let answer = reply(ctx, results);
            record_write(ctx, self.actor, self.command, &self.args, &answer);
            if let Some(envelope) = self.call.downcast_ref::<CallEnvelope>() {
                envelope.reply(Arc::new(answer));
            }
        };
        gline_ops.start(ctx, ops, Box::new(finish), None);
    }
}

/// The current time in unix ms.
pub(super) fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// The reply to `req`; a write is audited and logged to the module's log target with actor `api:<token name>`.
/// `None` when the answer waits for the network: it is given to the call `call` (the request's envelope) later.
async fn answer(
    module: &mut CControl,
    ctx: &Ctx,
    req: &ApiRequest,
    call: &rustworld_core::ctx::Payload,
) -> Option<ApiReply> {
    let CControl {
        config,
        store,
        oper_ips,
        gline_ops,
        ..
    } = module;
    let Some(store) = store.as_mut() else {
        return Some(ApiReply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "module not ready",
        ));
    };
    let actor = actor(&req.caller);
    let (command, args, reply) = match &req.op {
        ApiOp::Opers => {
            let emails = req.caller.access == Access::Write;
            return Some(ApiReply::ok(
                json!({ "opers": store.opers().map(|o| oper_json(o, emails)).collect::<Vec<_>>() }),
            ));
        }
        ApiOp::Glines => return Some(glines_reply(ctx, store).await),
        ApiOp::Limits => return Some(ApiReply::ok(limits_json(store))),
        ApiOp::Servers => return Some(servers_reply(ctx, store).await),
        ApiOp::AddGline(b) => {
            let secs = match b.duration.as_deref().map(str::trim) {
                None | Some("") => Ok(default_duration(config).as_secs()),
                Some(d) => parse_duration(d)
                    .ok()
                    .map(|d| d.as_secs())
                    .filter(|s| *s > 0)
                    .ok_or_else(|| ApiReply::bad_request(format!("invalid duration: {d}"))),
            };
            let duration = b.duration.as_deref().unwrap_or("");
            let args = clean_args(&format!("{} {duration} {}", b.mask, b.reason));
            let planned = secs.and_then(|secs| {
                let now = now_ms();
                let covers = |host: &str| oper_ips.matches_host(host, now);
                plan_add_gline(ctx, b, secs, &actor, covers)
            });
            let reply = match planned {
                Ok((op, mask, affected)) => {
                    let deferred = Deferred {
                        call: Arc::clone(call),
                        actor,
                        command: "GLINE",
                        args,
                    };
                    deferred.start(ctx, gline_ops, vec![op], move |ctx, results| match results
                        .into_iter()
                        .next()
                    {
                        Some(OpResult::Set(outcome)) => {
                            add_gline_result(ctx, &mask, affected, outcome)
                        }
                        _ => ApiReply::error(StatusCode::INTERNAL_SERVER_ERROR, "no result"),
                    });
                    return None;
                }
                Err(reply) => reply,
            };
            ("GLINE", args, reply)
        }
        ApiOp::RemoveGline(mask) => {
            let args = clean_args(mask);
            match plan_remove_gline(ctx, store, mask).await {
                Ok(op) => {
                    let deferred = Deferred {
                        call: Arc::clone(call),
                        actor,
                        command: "REMGLINE",
                        args,
                    };
                    let mask = mask.clone();
                    deferred.start(ctx, gline_ops, vec![op], move |ctx, results| match results
                        .into_iter()
                        .next()
                    {
                        Some(OpResult::Remove(outcome)) => remove_gline_result(ctx, &mask, outcome),
                        _ => ApiReply::error(StatusCode::INTERNAL_SERVER_ERROR, "no result"),
                    });
                    return None;
                }
                Err(reply) => ("REMGLINE", args, reply),
            }
        }
        ApiOp::AddGroup(b) => (
            "LIMITS",
            format!("addgroup {} {} {}", b.name, b.max_clones, b.max_ident),
            add_group_reply(ctx, store, b, &actor).await,
        ),
        ApiOp::RemoveGroup(name) => (
            "LIMITS",
            format!("delgroup {name}"),
            remove_group_reply(ctx, store, name).await,
        ),
        ApiOp::AddNetblock(b) => (
            "LIMITS",
            format!("addnetblock {} {}", b.group, b.cidr),
            add_netblock_reply(ctx, store, b, &actor).await,
        ),
        ApiOp::RemoveNetblock(cidr) => (
            "LIMITS",
            format!("delnetblock {cidr}"),
            remove_netblock_reply(ctx, store, cidr).await,
        ),
        ApiOp::RemoveGroupNetblock(group, cidr) => (
            "LIMITS",
            format!("delnetblock {group} {cidr}"),
            remove_group_netblock_reply(ctx, store, group, cidr).await,
        ),
    };
    record_write(ctx, actor, command, &clean_args(&args), &reply);
    Some(reply)
}
