//! LIMITS `list`, `list-old`, `info`, `userinfo` and `ipinfo`: the read-only views of the limit groups and what they
//! hold.

use std::collections::BTreeSet;
use std::net::IpAddr;

use rustworld_core::NetQuery;
use rustworld_util::irc::{casefold, nick_user_host};

use super::{Held, blocks_of, clone_bits, find_group, held, held_by};
use crate::commands::{CommandCtx, Reply};
use crate::limits::{Counting, Limits, Matched, counting, matching};
use crate::store::{LimitGroup, Netblock, Snapshot};

/// The tags `list` and `info` show for `g`, each led by a space (ccontrol.cc:5111-5121, 5170-5182).
fn tags(g: &LimitGroup) -> String {
    [
        (!g.active, "[INACTIVE]"),
        (g.no_gline, "[NO G]"),
        (g.force_count, "[fcount]"),
        (g.gline_unidented, "[glunidented]"),
        (g.is_group, "[group]"),
    ]
    .into_iter()
    .filter_map(|(on, tag)| on.then_some(tag))
    .map(|tag| format!(" {tag}"))
    .collect()
}

/// The `userinfo` / `ipinfo` line of every group the engine holds `ip` to: the connections in the block it counts
/// and, with `ident`, the connections with that ident there (`(null)` without one). As in ipLuserInfo and ipLipInfo
/// (ccontrol.cc:5291-5301, 5361-5371), the ident limit is shown only when there are such connections: `0/0` otherwise.
fn info_lines(
    ip: IpAddr,
    ident: Option<&str>,
    tables: &Snapshot,
    net: &NetQuery,
    limits: &Limits,
) -> Vec<String> {
    let mut out = Vec::new();
    for m in matching(ip, tables) {
        let Matched { group, block } = m;
        let Some(Counting { area, label, .. }) = counting(&m, ip, tables) else {
            continue;
        };
        let count = limits.count(net, &area, None);
        let ident_count = ident.map_or(0, |i| limits.count(net, &area, Some(i)));
        let ident_limit = if ident_count == 0 { 0 } else { group.max_ident };
        let owner = if group.is_group { &group.name } else { &label };
        out.push(format!(
            "{}: {count}/{} connections for {label} (ref: {}) - {ident_count}/{ident_limit} connections for {}@{owner}",
            group.name,
            group.max_clones,
            block.cidr,
            ident.unwrap_or("(null)"),
        ));
    }
    out
}

/// `list`: one row per netblock of each group, with the users the block holds and those the whole group holds, in
/// listIpLExceptions' columns (ccontrol.cc:5161-5199).
pub(super) fn list(cx: &CommandCtx<'_>) -> Reply {
    let tables = cx.store.snapshot();
    let held = held(tables, cx.net);
    let mut out = vec![format!(
        "{:<31}  {:<5}  {:<13}  {:<9}  {:<20}  {:<10}",
        "IP", "Count", "Limit", "ISP count", "ISP", "Tags"
    )];
    for g in tables.limit_groups.values() {
        let blocks: Vec<&Netblock> = blocks_of(tables, g.id).collect();
        let total = group_total(&held, &blocks);
        let tags = tags(g);
        for b in blocks {
            let limit = if g.is_group {
                "total".to_owned()
            } else {
                format!("per /{}", clone_bits(g, b.cidr.addr()))
            };
            out.push(format!(
                "{:<31}  {:<5}  {:>4} {limit:<8}  {total:<9}  {:<20} {tags}",
                b.cidr.to_string(),
                held_by(&held, b),
                g.max_clones,
                g.name,
            ));
        }
    }
    out
}

/// Netblock text past which `info` starts a new line.
const INFO_LINE: usize = 200;

/// The users the netblocks `blocks` of one group hold together.
fn group_total(held: &Held, blocks: &[&Netblock]) -> usize {
    blocks
        .iter()
        .filter_map(|b| held.get(&(b.cidr, b.group_id)))
        .flatten()
        .collect::<BTreeSet<_>>()
        .len()
}

/// The lines `info` and `list-old` show for the group `g` (listIpLExceptionsOld, ccontrol.cc:5089-5159): its settings
/// and its netblocks with the users each holds, wrapped past [`INFO_LINE`]; with its contact address when `email`.
/// GNUWorld's ISP is of one family; a group of the port holds both (agreed deviation), so its prefix is shown for the
/// family it has netblocks of, and both prefixes when it has netblocks of both families or none.
fn group_lines(tables: &Snapshot, held: &Held, g: &LimitGroup, email: bool) -> Reply {
    let blocks: Vec<&Netblock> = blocks_of(tables, g.id).collect();
    let total = group_total(held, &blocks);
    let tags = tags(g);
    let v4 = blocks.iter().any(|b| b.cidr.addr().is_ipv4());
    let v6 = blocks.iter().any(|b| !b.cidr.addr().is_ipv4());
    let limit = if g.is_group {
        format!("{} total", g.max_clones)
    } else if v4 && !v6 {
        format!("{} per /{}", g.max_clones, g.clone_cidr_v4)
    } else if v6 && !v4 {
        format!("{} per /{}", g.max_clones, g.clone_cidr_v6)
    } else {
        format!(
            "{} per /{} (IPv4), /{} (IPv6)",
            g.max_clones, g.clone_cidr_v4, g.clone_cidr_v6
        )
    };
    let email = if email {
        g.email.as_deref().unwrap_or_default()
    } else {
        ""
    };
    let mut out = Vec::new();
    let mut line = format!(
        "{} ({total}) {tags}  {email}    Limit: {limit}    Netblocks: ",
        g.name
    );
    let mut on_line = 0usize;
    let mut wrapped = false;
    for b in blocks {
        if on_line > 0 {
            line.push_str(",  ");
        }
        line.push_str(&format!("{} ({})", b.cidr, held_by(held, b)));
        on_line += 1;
        if line.len() > INFO_LINE {
            out.push(std::mem::replace(&mut line, " ".repeat(8)));
            on_line = 0;
            wrapped = true;
        }
    }
    if on_line > 0 || !wrapped {
        out.push(line);
    }
    out
}

/// `info <group>`: the group's settings and its netblocks with the users each holds.
pub(super) fn info(cx: &CommandCtx<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return vec!["SYNTAX: info <isp>".to_owned()];
    };
    let tables = cx.store.snapshot();
    let Some(g) = find_group(tables, name) else {
        return vec![format!("No ISP found with name: {name}")];
    };
    let held = held(tables, cx.net);
    let mut out = vec![format!("-= ISP info for: {} =-", g.name)];
    out.extend(group_lines(tables, &held, g, true));
    out.push("-= End of isp info =-".to_owned());
    out
}

/// `list-old [-e]`: every group as `info` shows it, without contact addresses unless `-e`.
pub(super) fn list_old(cx: &CommandCtx<'_>, args: &[String]) -> Reply {
    let email = args.first().is_some_and(|a| a.eq_ignore_ascii_case("-e"));
    let tables = cx.store.snapshot();
    let held = held(tables, cx.net);
    let mut out = vec![format!(
        "-= ISP list - listing a total of {} ISPs =-",
        tables.limit_groups.len()
    )];
    for g in tables.limit_groups.values() {
        out.extend(group_lines(tables, &held, g, email));
    }
    out.push("-= End of isp list =-".to_owned());
    out
}

/// `userinfo <nick>`: the groups the engine holds a user to, with the counts.
pub(super) fn userinfo(cx: &CommandCtx<'_>, args: &[String]) -> Reply {
    let Some(nick) = args.first() else {
        return vec!["Syntax: USERINFO <nick>".to_owned()];
    };
    let Some(user) = cx
        .net
        .nicks
        .get(&casefold(nick))
        .and_then(|s| cx.net.users.get(s))
    else {
        return vec![format!("Unable to find nick: {nick}")];
    };
    let Some(ip) = user
        .ip
        .parse::<IpAddr>()
        .ok()
        .filter(|ip| !ip.to_canonical().is_unspecified())
    else {
        return vec![format!(
            "Come on. Are you really worried about {}'s clone count?",
            user.nick
        )];
    };
    let mut out = vec![format!(
        "--- Listing limits infos for {} [{ip}] ---",
        nick_user_host(&user.nick, &user.ident, &user.host)
    )];
    let net = cx.ctx.net();
    out.extend(info_lines(
        ip,
        Some(&user.ident),
        cx.store.snapshot(),
        &net,
        &crate::checks::lock(cx.limits).limits,
    ));
    out.push("--- End of limits infos ---".to_owned());
    out
}

/// `ipinfo <[user@]ip>`: the groups the engine holds an address to, with the counts.
pub(super) fn ipinfo(cx: &CommandCtx<'_>, args: &[String]) -> Reply {
    let Some(arg) = args.first() else {
        return vec!["Syntax: IPINFO <[user@]ip>".to_owned()];
    };
    let (ident, text) = match arg.split_once('@') {
        Some((ident, text)) => (Some(ident), text),
        None => (None, arg.as_str()),
    };
    let Ok(ip) = text.parse::<IpAddr>() else {
        return vec![format!("Invalid IP address: {text}")];
    };
    let mut out = vec![format!("--- Listing limits infos for {text} ---")];
    let net = cx.ctx.net();
    out.extend(info_lines(
        ip,
        ident,
        cx.store.snapshot(),
        &net,
        &crate::checks::lock(cx.limits).limits,
    ));
    out.push("--- End of limits infos ---".to_owned());
    out
}
