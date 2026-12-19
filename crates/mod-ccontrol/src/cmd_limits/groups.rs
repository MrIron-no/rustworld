//! LIMITS `addisp`, `delisp`, `clearall`, `addnetblock` and `delnetblock`: creating and removing groups and their
//! netblocks.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rustworld_util::ip::Cidr;

use super::change::{cidr_in_range, clone_prefix};
use super::{
    INSERT_FAILED, WRITE_FAILED, actor, blocks_of, clone_bits, find_group, held, held_by,
    log_failure, name_refusal, now_ms,
};
use crate::commands::{CommandCtx, Reply};
use crate::store::{LimitGroup, Netblock, NewLimitGroup, Snapshot};

/// `addisp <name> <max connections> <clones cidr> [email]`: creates a group with the ident limit of CONFIG `-IClones`
/// (20 unless changed). A `<clones cidr>` up to 32 is the IPv4 counting prefix (IPv6 clients are counted per /64); above
/// 32 it is the IPv6 one (IPv4 clients are counted per /32).
pub(super) async fn addisp(cx: &mut CommandCtx<'_>, args: &[String]) -> Result<String, String> {
    let syntax =
        || "SYNTAX: ADDISP <name> <max connections> <clones cidr> [abuse email]".to_owned();
    let [name, max, cidr, rest @ ..] = args else {
        return Err(syntax());
    };
    // LIMITSCommand.cc:82-90 (GNUWorld's typo kept).
    if let Some(refusal) = name_refusal(name, "Isp name cannot exceeed 32 characters") {
        return Err(refusal);
    }
    let Some(max) = max.parse::<i32>().ok().filter(|n| *n > 0) else {
        return Err(syntax());
    };
    // LIMITSCommand.cc:92-97, before insertIpLisp looks at the cidr.
    if find_group(cx.store.snapshot(), name).is_some() {
        return Err("An isp already exists with that name.".to_owned());
    }
    // insertIpLisp (ccontrol.cc:5213-5216).
    let bits = cidr_in_range(cidr, "Invalid CloneCidr range. Must be 8-128")?;
    // One prefix in the native bits of either family: up to 32 it can only be IPv4's, above it only IPv6's.
    let family = if bits <= 32 {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    };
    let bits = clone_prefix(bits, family)?;
    // insertIpLisp (ccontrol.cc:5234): the ident limit is CONFIG -IClones.
    let iclones = i32::try_from(cx.store.settings().max_ident_clones).unwrap_or(i32::MAX);
    let mut new = NewLimitGroup::new(name, max, iclones);
    if family.is_ipv4() {
        new.clone_cidr_v4 = i16::from(bits);
    } else {
        new.clone_cidr_v6 = i16::from(bits);
    }
    new.email = rest.first().cloned();
    new.added_by = Some(actor(cx));
    new.added_at = Some(now_ms());
    match cx.store.add_limit_group(&new).await {
        // LIMITSCommand.cc:103-104: the name as typed and the prefix as given.
        Ok(_) => Ok(format!(
            "Successfully added isp '{name}' for {max} connections per /{cidr}"
        )),
        Err(e) => {
            log_failure(cx, name, &e);
            Err(INSERT_FAILED.to_owned())
        }
    }
}

/// `addnetblock <group> <cidr>`: gives a group a netblock.
pub(super) async fn addnetblock(cx: &mut CommandCtx<'_>, args: &[String]) -> Reply {
    let [name, text] = args else {
        return vec!["SYNTAX: ADDNETBLOCK <isp> <netblock>".to_owned()];
    };
    match check_netblock(cx.store.snapshot(), name, text) {
        Ok((g, cidr)) => {
            let nb = Netblock {
                cidr,
                group_id: g.id,
                added_by: Some(actor(cx)),
                added_at: Some(now_ms()),
            };
            if let Err(e) = cx.store.add_netblock(&nb).await {
                log_failure(cx, text, &e);
                return vec![WRITE_FAILED.to_owned()];
            }
            let users = held_by(&held(cx.store.snapshot(), cx.net), &nb);
            // insertIpLnb (ccontrol.cc:5838-5851), the netblock as typed. GNUWorld declares `reassignedcount`
            // (ccontrol.cc:5688) and never counts it, so the tail always says 0.
            let how = if g.force_count {
                format!("match {text}")
            } else {
                format!("have {text} as the narrowest match")
            };
            vec![
                format!(
                    "There are currently \u{2}{users} users\u{2} online that {how}. 0 users were reassigned from \
                     other netblocks"
                ),
                format!("Successfully added '{text}' to '{name}'"),
            ]
        }
        Err(refusal) => vec![refusal],
    }
}

/// The group `name` and the block `text` to give it, or the refusal, in insertIpLnb's order (ccontrol.cc:5687-5778).
/// A block other groups hold may be given (the groups then share it, as GNUWorld's stock groups do); one the group
/// holds already, or that overlaps one of its blocks, is refused.
fn check_netblock(tables: &Snapshot, name: &str, text: &str) -> Result<(LimitGroup, Cidr), String> {
    let g = find_group(tables, name).ok_or("Isp not found. Use ADDISP first")?;
    let invalid = || "Invalid cidr netblock provided".to_owned();
    let (addr, _) = text.split_once('/').ok_or_else(invalid)?;
    let cidr = Cidr::parse(text).map_err(|_| invalid())?;
    let given = addr.parse::<IpAddr>().map_err(|_| invalid())?;
    let bits = clone_bits(g, cidr.addr());
    if !g.is_group && i16::from(cidr.bits()) > bits {
        return Err(format!(
            "{}'s clone limit is per /{bits}. You can't add a netblock smaller than that",
            g.name
        ));
    }
    if given.to_canonical() != cidr.addr() {
        return Err(format!(
            "Unwanted cidr format: {text}  -  Suggestion: {cidr}"
        ));
    }
    // ccontrol.cc:5739-5742. GNUWorld's canonical-form check refuses such an address first; the port's lets an
    // IPv4-mapped one through, so this refuses it.
    if addr.contains('.') && addr.contains(':') {
        return Err("LIMITS command only accepts ':' *or* '.' chars, not both".to_owned());
    }
    if blocks_of(tables, g.id).any(|n| n.cidr == cidr) {
        return Err(format!(
            "Netblock {cidr} is already added for ISP {}",
            g.name
        ));
    }
    if let Some(other) = blocks_of(tables, g.id)
        .find(|n| n.cidr.contains(cidr.addr()) || cidr.contains(n.cidr.addr()))
    {
        return Err(format!(
            "Can't add netblock {cidr}: it's overlapping with {} for the same ISP",
            other.cidr
        ));
    }
    Ok((g.clone(), cidr))
}

/// `delnetblock <group> <cidr>`: takes a netblock from a group.
pub(super) async fn delnetblock(cx: &mut CommandCtx<'_>, args: &[String]) -> Reply {
    let [name, text, ..] = args else {
        return vec!["Syntax: DELNETBLOCK <isp> <netblock>".to_owned()];
    };
    let tables = cx.store.snapshot();
    let Some(g) = find_group(tables, name) else {
        return vec![format!("Can't find isp {name}")];
    };
    let Some(block) = Cidr::parse(text)
        .ok()
        .and_then(|c| blocks_of(tables, g.id).find(|n| n.cidr == c))
    else {
        return vec![format!(
            "Can't find ipL netblock for host {text} associated to isp {name}"
        )];
    };
    let (cidr, group_id) = (block.cidr, block.group_id);
    let users = held_by(&held(tables, cx.net), block);
    let line = format!(
        "There were \u{2}{users} users\u{2} online associated with {}'s {cidr}",
        g.name
    );
    if let Err(e) = cx.store.remove_netblock(&cidr, group_id).await {
        log_failure(cx, text, &e);
        return vec![WRITE_FAILED.to_owned()];
    }
    vec![line, format!("Successfully deleted netblock '{text}'")]
}

/// `delisp <group>`: removes a group and its netblocks.
pub(super) async fn delisp(cx: &mut CommandCtx<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return vec!["You must specify the isp you want to delete".to_owned()];
    };
    if let Some(refusal) = name_refusal(name, "Isp can't exceed 32 characters") {
        return vec![refusal];
    }
    let Some(g) = find_group(cx.store.snapshot(), name).cloned() else {
        return vec![format!("Can't find isp: {name}")];
    };
    let mut out = match remove_group(cx, &g).await {
        Ok(lines) => lines,
        Err(failed) => return failed,
    };
    out.push(format!("Successfully deleted isp '{name}'"));
    out
}

/// Removes the group `g` and its netblocks: the line for each netblock with the users it held, or the refusal.
async fn remove_group(cx: &mut CommandCtx<'_>, g: &LimitGroup) -> Result<Reply, Reply> {
    let tables = cx.store.snapshot();
    let held = held(tables, cx.net);
    let out: Reply = blocks_of(tables, g.id)
        .map(|b| {
            format!(
                "There were \u{2}{} users\u{2} online associated with {}'s {}",
                held_by(&held, b),
                g.name,
                b.cidr
            )
        })
        .collect();
    if let Err(e) = cx.store.remove_limit_group(&g.name).await {
        log_failure(cx, &g.name, &e);
        return Err(vec![WRITE_FAILED.to_owned()]);
    }
    Ok(out)
}

/// `clearall -f`: removes every group and its netblocks.
pub(super) async fn clearall(cx: &mut CommandCtx<'_>, args: &[String]) -> Reply {
    if !args.first().is_some_and(|a| a.eq_ignore_ascii_case("-f")) {
        return vec!["Are you sure? Use CLEARALL -f".to_owned()];
    }
    let groups: Vec<LimitGroup> = cx.store.limit_groups().cloned().collect();
    let mut out = Vec::new();
    let mut all = true;
    for g in groups {
        out.push(format!("Deleting isp '{}'", g.name));
        match remove_group(cx, &g).await {
            Ok(lines) => out.extend(lines),
            Err(failed) => {
                out.extend(failed);
                all = false;
            }
        }
    }
    if all {
        out.push("Successfully deleted all isps".to_owned());
    }
    out
}
