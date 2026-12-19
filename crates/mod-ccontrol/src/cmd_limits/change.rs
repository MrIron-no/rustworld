//! LIMITS `chlimit`, `chilimit`, `chname`, `chemail`, `chccidr` and the `yes|no` flag subcommands: changing a group.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rustworld_util::ip::min_bits;

use super::{blocks_of, find_group, group_to_change, name_refusal, save};
use crate::commands::{CommandCtx, Reply};
use crate::store::{LimitGroup, Snapshot};

/// GNUWorld's `yes`/`no` (LIMITSCommand.cc:139-146), and `on`/`off`, in any case.
fn on_off(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "on" | "yes" => Some(true),
        "off" | "no" => Some(false),
        _ => None,
    }
}

/// `chlimit <group> <n>`, or `chilimit <group> <n>` with `ident`: changes the connection or the ident limit.
pub(super) async fn chlimit(
    cx: &mut CommandCtx<'_>,
    args: &[String],
    ident: bool,
) -> Result<String, String> {
    let [name, n, ..] = args else {
        return Err(if ident {
            "SYNTAX: CHILIMIT <isp> <ident limit>"
        } else {
            "SYNTAX: CHLIMIT <isp> <limit>"
        }
        .to_owned());
    };
    let n = n
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("The limit must be > 0")?;
    let mut g = group_to_change(cx, name)?;
    if ident {
        g.max_ident = n;
    } else {
        g.max_clones = n;
    }
    let g = save(cx, g).await?;
    Ok(if ident {
        format!("New Ident limit for {} is now {}", g.name, g.max_ident)
    } else {
        format!("New limit for {} is now {}", g.name, g.max_clones)
    })
}

/// `chname <group> <new name>`: renames a group.
pub(super) async fn chname(cx: &mut CommandCtx<'_>, args: &[String]) -> Result<String, String> {
    let [old, new, ..] = args else {
        return Err("SYNTAX: CHNAME <isp> <new name>".to_owned());
    };
    if let Some(refusal) = name_refusal(new, "Isp can't be more than 32 characters") {
        return Err(refusal);
    }
    if let Some(taken) = find_group(cx.store.snapshot(), new) {
        return Err(format!("Isp {} already exists.", taken.name));
    }
    let mut g = group_to_change(cx, old)?;
    g.name.clone_from(new);
    let g = save(cx, g).await?;
    Ok(format!("Renamed {old} to {}", g.name))
}

/// `chemail <group> <email>`: changes a group's abuse address.
pub(super) async fn chemail(cx: &mut CommandCtx<'_>, args: &[String]) -> Result<String, String> {
    let [name, email, ..] = args else {
        return Err("SYNTAX: CHEMAIL <isp> <new email>".to_owned());
    };
    let mut g = group_to_change(cx, name)?;
    g.email = Some(email.clone());
    let g = save(cx, g).await?;
    Ok(format!("Email for {} set to: {email}", g.name))
}

/// The clone cidr `text` when it is in GNUWorld's range of 8-128 (insertIpLisp, ccontrol.cc:5213; ipLcidrChangeCheck,
/// ccontrol.cc:5950), otherwise `refusal`.
pub(super) fn cidr_in_range(text: &str, refusal: &str) -> Result<u8, String> {
    text.parse::<u8>()
        .ok()
        .filter(|b| (8..=128).contains(b))
        .ok_or_else(|| refusal.to_owned())
}

/// The counting prefix `bits` for addresses of `family`'s family, or the refusal: longer than the family's addresses,
/// or wider than an automatic G-line may be (it covers the counted block, so such clones could never be G-lined).
pub(super) fn clone_prefix(bits: u8, family: IpAddr) -> Result<u8, String> {
    let (label, max) = if family.is_ipv4() {
        ("IPv4", 32)
    } else {
        ("IPv6", 128)
    };
    if bits > max {
        return Err(format!(
            "Invalid {label} clone cidr: must be between 8 and {max}"
        ));
    }
    let min = min_bits(&family);
    if bits < min {
        return Err(format!(
            "Refusing /{bits} for {label}: automatic G-lines wider than /{min} are refused, so clones counted per \
             /{bits} could never be G-lined"
        ));
    }
    Ok(bits)
}

/// reloadIpLisp's line (ccontrol.cc:5061-5062), sent by GNUWorld when a flag or the clone cidr changes, before the
/// write: the netblocks of `g`.
fn reloaded(tables: &Snapshot, g: &LimitGroup) -> String {
    let count = blocks_of(tables, g.id).count();
    let s = if count == 1 { "" } else { "s" };
    format!("Reloaded {count} netblock{s} for {}", g.name)
}

/// `chccidr <group> <cidr> [IPv6 cidr]`: changes the prefixes a group counts clients by (LIMITSCommand.cc:314-340,
/// ipLcidrChangeCheck ccontrol.cc:5948-5974). A group has a prefix per family (agreed deviation): one cidr up to 32 is
/// the IPv4 prefix and one above 32 the IPv6 prefix, as ADDISP reads it; with two, the first is the IPv4 prefix and
/// the second the IPv6 one.
pub(super) async fn chccidr(cx: &mut CommandCtx<'_>, args: &[String]) -> Reply {
    match change_cidr(cx, args).await {
        Ok(lines) => lines,
        Err(refusal) => vec![refusal],
    }
}

async fn change_cidr(cx: &mut CommandCtx<'_>, args: &[String]) -> Result<Reply, String> {
    let [name, first, rest @ ..] = args else {
        return Err("SYNTAX: CHCCIDR <isp> <new CloneCidr> [IPv6 CloneCidr]".to_owned());
    };
    let mut g = group_to_change(cx, name)?;
    let range = "Invalid cidr range. Must be between 8-128";
    let v4_family = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    let v6_family = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    let first_bits = cidr_in_range(first, range)?;
    let second = rest.first().map(|t| cidr_in_range(t, range)).transpose()?;
    let (v4, v6) = match second {
        Some(v6) => (
            Some(clone_prefix(first_bits, v4_family)?),
            Some(clone_prefix(v6, v6_family)?),
        ),
        None if first_bits <= 32 => (Some(clone_prefix(first_bits, v4_family)?), None),
        None => (None, Some(clone_prefix(first_bits, v6_family)?)),
    };
    for (bits, family) in [(v4, v4_family), (v6, v6_family)] {
        let Some(bits) = bits else { continue };
        let narrowest = blocks_of(cx.store.snapshot(), g.id)
            .filter(|b| b.cidr.addr().is_ipv4() == family.is_ipv4())
            .map(|b| b.cidr.bits())
            .max();
        if let Some(high) = narrowest.filter(|high| *high > bits) {
            return Err(format!(
                "You have at least one netblock that matches connections for a /{high}, you cannot set your limit \
                 per /{bits}. new CloneCidr must be >{} if you're not deleting netblocks",
                high - 1
            ));
        }
    }
    if let Some(v4) = v4 {
        g.clone_cidr_v4 = i16::from(v4);
    }
    if let Some(v6) = v6 {
        g.clone_cidr_v6 = i16::from(v6);
    }
    let reload = reloaded(cx.store.snapshot(), &g);
    let g = match save(cx, g).await {
        Ok(g) => g,
        Err(failed) => return Ok(vec![reload, failed]),
    };
    let done = match second {
        Some(v6) => format!(
            "{} is now checking clones on /{first_bits}s (IPv4) and /{v6}s (IPv6). Limit: {}",
            g.name, g.max_clones
        ),
        None => format!(
            "{} is now checking clones on /{first_bits}s. Limit: {}",
            g.name, g.max_clones
        ),
    };
    Ok(vec![reload, done])
}

/// A group flag the `yes|no` subcommands set.
#[derive(Debug, Clone, Copy)]
pub(super) enum Flag {
    ForceCount,
    Glunidented,
    Active,
    NoGline,
    Group,
}

impl Flag {
    /// The subcommand, upper case.
    fn name(self) -> &'static str {
        match self {
            Flag::ForceCount => "FORCECOUNT",
            Flag::Glunidented => "GLUNIDENTED",
            Flag::Active => "ACTIVE",
            Flag::NoGline => "NOGLINE",
            Flag::Group => "GROUP",
        }
    }

    /// Sets the flag of `g`.
    fn set(self, g: &mut LimitGroup, on: bool) {
        match self {
            Flag::ForceCount => g.force_count = on,
            Flag::Glunidented => g.gline_unidented = on,
            Flag::Active => g.active = on,
            Flag::NoGline => g.no_gline = on,
            Flag::Group => g.is_group = on,
        }
    }

    /// The reply once the flag of the group `name` is `on`.
    fn reply(self, name: &str, on: bool) -> String {
        let abled = if on { "en" } else { "dis" };
        match self {
            Flag::ForceCount => format!("forcecount for {name} is now {abled}abled"),
            Flag::Group => format!("group for {name} is now {abled}abled"),
            Flag::Glunidented => format!("glunidented for {name} is now {abled}abled"),
            Flag::Active => format!(
                "Limits are {} enforced on {name}",
                if on { "now" } else { "no longer" }
            ),
            Flag::NoGline if on => {
                format!("G-lines on {name} deactivated. Limits will keep being enforced via iauth.")
            }
            Flag::NoGline => format!("G-lines on {name} activated."),
        }
    }
}

/// `forcecount|glunidented|active|nogline|group <group> yes|no`: sets a group flag (LIMITSCommand.cc:123-313).
pub(super) async fn toggle(cx: &mut CommandCtx<'_>, flag: Flag, args: &[String]) -> Reply {
    let [name, value, ..] = args else {
        return vec![format!("SYNTAX: {} <isp> <yes|no>", flag.name())];
    };
    let mut g = match group_to_change(cx, name) {
        Ok(g) => g,
        Err(refusal) => return vec![refusal],
    };
    let Some(on) = on_off(value) else {
        return vec!["must be yes or no".to_owned()];
    };
    flag.set(&mut g, on);
    let reload = reloaded(cx.store.snapshot(), &g);
    match save(cx, g).await {
        Ok(g) => vec![reload, flag.reply(&g.name, on)],
        Err(failed) => vec![reload, failed],
    }
}
