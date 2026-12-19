//! LIMITS and CONFIG: the connection-limit tables and the runtime settings.
//!
//! LIMITS manages the limit groups (GNUWorld's "ISPs") and their netblocks, which the connection-limit engine
//! ([`crate::limits`]) holds clients to. Its subcommands and replies are GNUWorld's, with these differences:
//!
//! - a group holds netblocks of both families, so it has a counting prefix for each (default /32 and /64), where
//!   GNUWorld keeps one in the native bits of the family it counts. `addisp <name> <max connections> <clones cidr>
//!   [email]` takes GNUWorld's arguments: a `<clones cidr>` up to 32 sets the IPv4 prefix and one above 32 (up to 128)
//!   the IPv6 prefix, the other keeping its default, each held to the bounds `chccidr` holds it to; so
//!   `addisp isp 10 64` adds an IPv6 group. `chccidr <group> <cidr>` reads its cidr the same way, and
//!   `chccidr <group> <v4 bits> <v6 bits>` sets both prefixes. `list-old` and `info` show the prefix of the family a
//!   group has netblocks of, and both when it has netblocks of both families or none;
//! - the flag subcommands take GNUWorld's `yes`/`no`, and `on`/`off` too;
//! - `glunidented` only makes the engine report unidented clients: they are never refused or G-lined;
//! - `nogline` stops the automatic G-lines of the group's excess connections, which are reported instead; clients over
//!   its connection limit are still refused when they register, as in GNUWorld;
//! - a netblock may belong to several groups, as in GNUWorld (whose stock `default32` and `default24` share
//!   `0.0.0.0/0`); a group holds a block once, and `delnetblock <group> <cidr>` takes it from that group only.
//!
//! Counts come from the network state and the engine's pending checks, with the engine's own matching: `list`,
//! `info` and the netblock replies count the users each netblock holds (the users the engine holds to that block),
//! and `userinfo` / `ipinfo` show, for every group the engine holds an address to, the connections and the
//! connections with one ident in the block it counts. So `list` and `info` count users on the network only (a
//! pending registration check is not a user yet), while `userinfo` and `ipinfo` count connections, pending checks
//! included.
//!
//! CONFIG sets the runtime settings within GNUWorld's ranges; without arguments it lists them. GNUWorld's
//! `-CClonesTime` (the pause between clone announcements) and `-IClones` (a network-wide ident limit) are not offered:
//! each group carries its own ident limit (`LIMITS chilimit`), and unidented and per-ident excesses are only reported
//! when a client registers, never refused there.

mod change;
mod config;
mod groups;
mod show;

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use rustworld_core::BoxFuture;
use rustworld_mesh::{SessionId, State};
use rustworld_util::ip::Cidr;
use rustworld_util::irc::nick_user_host;
use rustworld_util::time::now_unix_ms;
use tracing::Level;

use crate::commands::{CommandCtx, Reply};
use crate::limits::matching;
use crate::store::{LimitGroup, Netblock, Snapshot};
use crate::{MAX_GROUP_NAME, valid_group_name};

use change::{Flag, chccidr, chemail, chlimit, chname, toggle};
pub(crate) use config::config_command;
use groups::{addisp, addnetblock, clearall, delisp, delnetblock};
use show::{info, ipinfo, list, list_old, userinfo};

/// The refusal of a group name that breaks [`valid_group_name`]: `too_long` when it is over [`MAX_GROUP_NAME`]
/// characters, otherwise one for the spaces or control characters in it.
pub(super) fn name_refusal(name: &str, too_long: &str) -> Option<String> {
    if valid_group_name(name) {
        None
    } else if name.chars().count() > MAX_GROUP_NAME {
        Some(too_long.to_owned())
    } else {
        Some("Isp name can't contain spaces or control characters".to_owned())
    }
}

/// The reply to a failed write.
pub(super) const WRITE_FAILED: &str = "SQL insertion failed.";

/// ADDISP's refusal of a failed insert (insertIpLisp, ccontrol.cc:5236-5240), with GNUWorld's capital I.
pub(super) const INSERT_FAILED: &str = "SQL Insertion failed.";

/// The current time in unix ms.
pub(super) fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// `nick!ident@host` of the client running the command.
pub(super) fn actor(cx: &CommandCtx<'_>) -> String {
    cx.net.users.get(&cx.msg.from).map_or_else(
        || cx.msg.from_nick.clone(),
        |u| nick_user_host(&u.nick, &u.ident, &u.host),
    )
}

/// Logs a failed write of the running command to the module's log target.
pub(super) fn log_failure(cx: &CommandCtx<'_>, what: &str, e: &impl std::fmt::Display) {
    let text = format!("{} {what}: {e}", cx.command.name);
    cx.ctx.log_event(Level::WARN, None, &text);
}

/// The group named `name`, ignoring ASCII case as GNUWorld does.
pub(super) fn find_group<'s>(tables: &'s Snapshot, name: &str) -> Option<&'s LimitGroup> {
    tables
        .limit_groups
        .values()
        .find(|g| g.name.eq_ignore_ascii_case(name))
}

/// The group named `name` to change, or the refusal: a name too long, or no such group.
pub(super) fn group_to_change(cx: &CommandCtx<'_>, name: &str) -> Result<LimitGroup, String> {
    if let Some(refusal) = name_refusal(name, "Isp can't exceed 32 characters") {
        return Err(refusal);
    }
    find_group(cx.store.snapshot(), name)
        .cloned()
        .ok_or_else(|| "Isp not found.".to_owned())
}

/// Writes the changed group `g`, stamped with who changed it and when.
pub(super) async fn save(cx: &mut CommandCtx<'_>, mut g: LimitGroup) -> Result<LimitGroup, String> {
    g.modified_by = Some(actor(cx));
    g.modified_at = Some(now_ms());
    match cx.store.update_limit_group(&g).await {
        Ok(g) => Ok(g),
        Err(e) => {
            log_failure(cx, &g.name, &e);
            Err(WRITE_FAILED.to_owned())
        }
    }
}

/// The prefix `g` counts clients of the family of `ip` by, as stored.
pub(super) fn clone_bits(g: &LimitGroup, ip: IpAddr) -> i16 {
    if ip.to_canonical().is_ipv4() {
        g.clone_cidr_v4
    } else {
        g.clone_cidr_v6
    }
}

/// The users each netblock holds, by block and group (groups may share a block): for every user of `net`, the
/// netblocks the engine holds it to.
pub(super) type Held = BTreeMap<(Cidr, i32), BTreeSet<SessionId>>;

/// The users each netblock holds (see [`Held`]).
pub(super) fn held(tables: &Snapshot, net: &State) -> Held {
    let mut out = Held::new();
    for (session, user) in &net.users {
        let Ok(ip) = user.ip.parse::<IpAddr>() else {
            continue;
        };
        for m in matching(ip, tables) {
            out.entry((m.block.cidr, m.block.group_id))
                .or_default()
                .insert(*session);
        }
    }
    out
}

/// The number of users `held` has for the block `b` of its group.
pub(super) fn held_by(held: &Held, b: &Netblock) -> usize {
    held.get(&(b.cidr, b.group_id)).map_or(0, BTreeSet::len)
}

/// The netblocks of group `id`, longest prefix first.
pub(super) fn blocks_of(tables: &Snapshot, id: i32) -> impl Iterator<Item = &Netblock> {
    tables.netblocks.iter().filter(move |n| n.group_id == id)
}

/// LIMITS <subcommand> [arguments]: the connection-limit tables.
pub(crate) fn limits_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(limits(cx))
}

async fn limits(cx: &mut CommandCtx<'_>) -> Reply {
    let Some(sub) = cx.args.first() else {
        return vec![cx.usage()];
    };
    // LIMITSCommand.cc:52.
    cx.chan_log_command();
    let args: &[String] = cx.args.get(1..).unwrap_or_default();
    let one = |r: Result<String, String>| vec![r.unwrap_or_else(|e| e)];
    match sub.to_ascii_lowercase().as_str() {
        "list" => list(cx),
        "list-old" => list_old(cx, args),
        "info" => info(cx, args),
        "addisp" => one(addisp(cx, args).await),
        "addnetblock" => addnetblock(cx, args).await,
        "delisp" => delisp(cx, args).await,
        "clearall" => clearall(cx, args).await,
        "delnetblock" => delnetblock(cx, args).await,
        "chlimit" => one(chlimit(cx, args, false).await),
        "chilimit" => one(chlimit(cx, args, true).await),
        "chname" => one(chname(cx, args).await),
        "chemail" => one(chemail(cx, args).await),
        "chccidr" => chccidr(cx, args).await,
        "forcecount" => toggle(cx, Flag::ForceCount, args).await,
        "glunidented" => toggle(cx, Flag::Glunidented, args).await,
        "active" => toggle(cx, Flag::Active, args).await,
        "nogline" => toggle(cx, Flag::NoGline, args).await,
        "group" => toggle(cx, Flag::Group, args).await,
        "userinfo" => userinfo(cx, args),
        "ipinfo" => ipinfo(cx, args),
        _ => vec![cx.usage()],
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
