//! `GET /limits` and the limit group and netblock writes under `/limits`.

use axum::http::StatusCode;
use rustworld_core::Ctx;
use rustworld_util::ip::Cidr;
use serde::Deserialize;
use serde_json::{Value, json};

use super::reply::{ApiReply, store_failure};
use super::serve::now_ms;
use crate::store::{LimitGroup, Netblock, NewLimitGroup, Store, StoreError};
use crate::{MAX_GROUP_NAME, valid_group_name};

/// Body of `POST /limits/groups`; the optional fields take the table defaults.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupBody {
    /// See [`LimitGroup::name`].
    pub name: String,
    /// See [`LimitGroup::max_clones`].
    pub max_clones: i32,
    /// See [`LimitGroup::max_ident`].
    pub max_ident: i32,
    /// See [`LimitGroup::email`].
    #[serde(default)]
    pub email: Option<String>,
    /// See [`LimitGroup::clone_cidr_v4`].
    #[serde(default)]
    pub clone_cidr_v4: Option<i16>,
    /// See [`LimitGroup::clone_cidr_v6`].
    #[serde(default)]
    pub clone_cidr_v6: Option<i16>,
    /// See [`LimitGroup::force_count`].
    #[serde(default)]
    pub force_count: Option<bool>,
    /// See [`LimitGroup::gline_unidented`].
    #[serde(default)]
    pub gline_unidented: Option<bool>,
    /// See [`LimitGroup::active`].
    #[serde(default)]
    pub active: Option<bool>,
    /// See [`LimitGroup::no_gline`].
    #[serde(default)]
    pub no_gline: Option<bool>,
    /// See [`LimitGroup::is_group`].
    #[serde(default)]
    pub is_group: Option<bool>,
}

/// Body of `POST /limits/netblocks`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetblockBody {
    /// The block in CIDR notation.
    pub cidr: String,
    /// The name of the group to add it to.
    pub group: String,
}

/// A limit group, without its contact address.
pub(super) fn group_json(g: &LimitGroup) -> Value {
    json!({
        "id": g.id,
        "name": g.name,
        "clone_cidr_v4": g.clone_cidr_v4,
        "clone_cidr_v6": g.clone_cidr_v6,
        "max_clones": g.max_clones,
        "max_ident": g.max_ident,
        "force_count": g.force_count,
        "gline_unidented": g.gline_unidented,
        "active": g.active,
        "no_gline": g.no_gline,
        "is_group": g.is_group,
        "added_by": g.added_by,
        "added_at": g.added_at,
        "modified_by": g.modified_by,
        "modified_at": g.modified_at,
    })
}

/// A netblock with the name of its group.
pub(super) fn netblock_json(store: &Store, n: &Netblock) -> Value {
    let group = store
        .limit_groups()
        .find(|g| g.id == n.group_id)
        .map(|g| g.name.clone());
    json!({
        "cidr": n.cidr.to_string(),
        "group": group,
        "added_by": n.added_by,
        "added_at": n.added_at,
    })
}

/// The groups (by id) and the netblocks (longest prefix first).
pub(super) fn limits_json(store: &Store) -> Value {
    json!({
        "groups": store.limit_groups().map(group_json).collect::<Vec<_>>(),
        "netblocks": store.netblocks().iter().map(|n| netblock_json(store, n)).collect::<Vec<_>>(),
    })
}

/// A store refusal of a limit change: `400` for a value out of range, `404` for a missing row, `409` for a taken
/// name or block; anything else is a `500`.
pub(super) fn limit_store_error(ctx: &Ctx, what: &str, e: &StoreError) -> ApiReply {
    match e {
        StoreError::Invalid(why) => ApiReply::bad_request(format!("invalid value: {why}")),
        StoreError::NotFound => ApiReply::not_found(format!("no such {what}")),
        StoreError::Exists(_) => {
            ApiReply::error(StatusCode::CONFLICT, format!("{what} exists already"))
        }
        StoreError::Db(_) => store_failure(ctx, &format!("changing a {what}"), e),
    }
}

/// Creates the group of `b`, added by `actor` now.
pub(super) async fn add_group_reply(
    ctx: &Ctx,
    store: &mut Store,
    b: &GroupBody,
    actor: &str,
) -> ApiReply {
    let name = b.name.trim();
    if !valid_group_name(name) {
        return ApiReply::bad_request(format!(
            "invalid group name: 1 to {MAX_GROUP_NAME} characters, no spaces or control characters"
        ));
    }
    let mut g = NewLimitGroup::new(name, b.max_clones, b.max_ident);
    g.email = b.email.clone().filter(|e| !e.trim().is_empty());
    g.clone_cidr_v4 = b.clone_cidr_v4.unwrap_or(g.clone_cidr_v4);
    g.clone_cidr_v6 = b.clone_cidr_v6.unwrap_or(g.clone_cidr_v6);
    g.force_count = b.force_count.unwrap_or(g.force_count);
    g.gline_unidented = b.gline_unidented.unwrap_or(g.gline_unidented);
    g.active = b.active.unwrap_or(g.active);
    g.no_gline = b.no_gline.unwrap_or(g.no_gline);
    g.is_group = b.is_group.unwrap_or(g.is_group);
    g.added_by = Some(actor.to_owned());
    g.added_at = Some(now_ms());
    match store.add_limit_group(&g).await {
        Ok(group) => ApiReply {
            status: StatusCode::CREATED,
            body: group_json(&group),
        },
        Err(e) => limit_store_error(ctx, "group", &e),
    }
}

/// Removes the group named exactly `name` and its netblocks.
pub(super) async fn remove_group_reply(ctx: &Ctx, store: &mut Store, name: &str) -> ApiReply {
    match store.remove_limit_group(name).await {
        Ok(()) => ApiReply::ok(json!({ "removed": name })),
        Err(e) => limit_store_error(ctx, "group", &e),
    }
}

/// Assigns the block of `b` to its group, added by `actor`.
pub(super) async fn add_netblock_reply(
    ctx: &Ctx,
    store: &mut Store,
    b: &NetblockBody,
    actor: &str,
) -> ApiReply {
    let cidr = match Cidr::parse(b.cidr.trim()) {
        Ok(cidr) => cidr,
        Err(e) => return ApiReply::bad_request(format!("invalid netblock: {e}")),
    };
    let Some(group_id) = store.limit_group_by_name(&b.group).map(|g| g.id) else {
        return ApiReply::not_found("no such group");
    };
    let nb = Netblock {
        cidr,
        group_id,
        added_by: Some(actor.to_owned()),
        added_at: Some(now_ms()),
    };
    match store.add_netblock(&nb).await {
        Ok(()) => ApiReply {
            status: StatusCode::CREATED,
            body: netblock_json(store, &nb),
        },
        Err(e) => limit_store_error(ctx, "netblock", &e),
    }
}

/// The group and block a netblock removal names: `<group>/<cidr>` (as LIMITS `delnetblock <group> <cidr>`), or a
/// bare `<cidr>`, which names the one group holding it. A bare block several groups share is ambiguous: `409`.
fn netblock_to_remove(store: &Store, path: &str) -> Result<(Cidr, i32), ApiReply> {
    let path = path.trim();
    match Cidr::parse(path) {
        Ok(block) => held_by(store, block, None),
        Err(e) => {
            // The block ends the path (`<address>/<bits>`); what comes before its address is the group's name.
            let split = path
                .rsplit_once('/')
                .and_then(|(rest, _)| rest.rsplit_once('/'))
                .and_then(|(group, _)| Some((group, Cidr::parse(&path[group.len() + 1..]).ok()?)));
            match split {
                Some((group, block)) => held_by(store, block, Some(group)),
                None => Err(ApiReply::bad_request(format!("invalid netblock: {e}"))),
            }
        }
    }
}

/// The block `block` and the id of the group holding it: the group named `group`, or without a name the one group
/// that holds it (`409` when several do). `404` when no such group holds it.
fn held_by(store: &Store, block: Cidr, group: Option<&str>) -> Result<(Cidr, i32), ApiReply> {
    let holders: Vec<&LimitGroup> = store
        .netblocks()
        .iter()
        .filter(|n| n.cidr == block)
        .filter_map(|n| store.limit_groups().find(|g| g.id == n.group_id))
        .collect();
    match group {
        Some(name) => holders
            .iter()
            .find(|g| g.name == name)
            .map(|g| (block, g.id))
            .ok_or_else(|| ApiReply::not_found("no such netblock")),
        None => match holders.as_slice() {
            [] => Err(ApiReply::not_found("no such netblock")),
            [g] => Ok((block, g.id)),
            many => {
                let names: Vec<&str> = many.iter().map(|g| g.name.as_str()).collect();
                Err(ApiReply::error(
                    StatusCode::CONFLICT,
                    format!(
                        "netblock {block} is shared by the groups {}: name one as <group>/{block}",
                        names.join(", ")
                    ),
                ))
            }
        },
    }
}

/// Removes a netblock from a group: `path` is `<group>/<cidr>`, or a bare `<cidr>` held by one group only.
pub(super) async fn remove_netblock_reply(ctx: &Ctx, store: &mut Store, path: &str) -> ApiReply {
    match netblock_to_remove(store, path) {
        Ok((block, group_id)) => remove_held(ctx, store, block, group_id).await,
        Err(reply) => reply,
    }
}

/// Removes the netblock `cidr` from the group named `group`.
pub(super) async fn remove_group_netblock_reply(
    ctx: &Ctx,
    store: &mut Store,
    group: &str,
    cidr: &str,
) -> ApiReply {
    let block = match Cidr::parse(cidr.trim()) {
        Ok(block) => block,
        Err(e) => return ApiReply::bad_request(format!("invalid netblock: {e}")),
    };
    match held_by(store, block, Some(group)) {
        Ok((block, group_id)) => remove_held(ctx, store, block, group_id).await,
        Err(reply) => reply,
    }
}

/// Removes `block` from the group with id `group_id`, which holds it.
async fn remove_held(ctx: &Ctx, store: &mut Store, block: Cidr, group_id: i32) -> ApiReply {
    let group = store
        .limit_groups()
        .find(|g| g.id == group_id)
        .map(|g| g.name.clone());
    match store.remove_netblock(&block, group_id).await {
        Ok(()) => ApiReply::ok(json!({ "removed": block.to_string(), "group": group })),
        Err(e) => limit_store_error(ctx, "netblock", &e),
    }
}
