//! `GET /servers`: the tracked servers with their live link state.

use rustworld_core::{Ctx, ServerInfo};
use serde_json::{Value, json};

use super::reply::{ApiReply, store_failure};
use crate::store::{Store, TrackedServer};

/// The tracked servers with their state in the network config and the live state.
pub(super) async fn servers_reply(ctx: &Ctx, store: &Store) -> ApiReply {
    let tracked = match store.servers().await {
        Ok(rows) => rows,
        Err(e) => return store_failure(ctx, "reading the servers", &e),
    };
    let members = ctx.net().servers();
    let servers: Vec<Value> = tracked
        .iter()
        .map(|s| {
            server_json(
                s,
                members
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(&s.name)),
            )
        })
        .collect();
    ApiReply::ok(json!({ "servers": servers }))
}

/// A tracked server; `member` is its entry in the network config, if it is there.
pub(super) fn server_json(s: &TrackedServer, member: Option<&ServerInfo>) -> Value {
    json!({
        "name": s.name,
        "report_missing": s.report_missing,
        "last_linked": s.last_linked,
        "last_split": s.last_split,
        "added_at": s.added_at,
        "member": member.is_some(),
        "role": member.map(|m| m.role.clone()),
        "linked": member.is_some_and(|m| m.linked),
        "absent_since": member.and_then(|m| m.absent_since_ms),
        "users": member.map(|m| m.users),
    })
}
