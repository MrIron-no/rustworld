//! LIMITS `chlimit`, `chilimit`, `chname`, `chemail`, `chccidr` and the `on|off` flag subcommands: changing a group.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rustworld_util::ip::min_bits;

use super::{blocks_of, find_group, group_to_change, name_refusal, save};
use crate::commands::CommandCtx;
use crate::store::LimitGroup;

/// `on`/`yes` as true and `off`/`no` as false, in any case.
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

/// The counting prefix `text` for addresses of `family`'s family, or the refusal: out of the family's bounds, or wider
/// than an automatic G-line may be (it covers the counted block, so such clones could never be G-lined).
pub(super) fn clone_prefix(text: &str, family: IpAddr) -> Result<u8, String> {
    let (label, max) = if family.is_ipv4() {
        ("IPv4", 32)
    } else {
        ("IPv6", 128)
    };
    let bits = text
        .parse::<u8>()
        .ok()
        .filter(|b| *b <= max)
        .ok_or_else(|| format!("Invalid {label} clone cidr: must be between 0 and {max}"))?;
    let min = min_bits(&family);
    if bits < min {
        return Err(format!(
            "Refusing /{bits} for {label}: automatic G-lines wider than /{min} are refused, so clones counted per \
             /{bits} could never be G-lined"
        ));
    }
    Ok(bits)
}

/// `chccidr <group> <v4 bits> [v6 bits]`: changes the prefixes a group counts clients by.
pub(super) async fn chccidr(cx: &mut CommandCtx<'_>, args: &[String]) -> Result<String, String> {
    let [name, v4, rest @ ..] = args else {
        return Err("SYNTAX: CHCCIDR <isp> <v4 bits> [v6 bits]".to_owned());
    };
    let mut g = group_to_change(cx, name)?;
    let v4 = clone_prefix(v4, IpAddr::V4(Ipv4Addr::UNSPECIFIED))?;
    let v6 = match rest.first() {
        Some(v6) => Some(clone_prefix(v6, IpAddr::V6(Ipv6Addr::UNSPECIFIED))?),
        None => None,
    };
    let families = [
        (Some(v4), IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        (v6, IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
    ];
    for (bits, family) in families {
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
    g.clone_cidr_v4 = i16::from(v4);
    if let Some(v6) = v6 {
        g.clone_cidr_v6 = i16::from(v6);
    }
    let g = save(cx, g).await?;
    Ok(format!(
        "{} is now checking clones on /{} (IPv4) and /{} (IPv6). Limit: {}",
        g.name, g.clone_cidr_v4, g.clone_cidr_v6, g.max_clones
    ))
}

/// A group flag the `on|off` subcommands set.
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
            Flag::Glunidented if on => format!(
                "glunidented for {name} is now enabled (unidented clients are only reported, never refused or \
                 G-lined)"
            ),
            Flag::Glunidented => format!("glunidented for {name} is now disabled"),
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

/// `forcecount|glunidented|active|nogline|group <group> on|off`: sets a group flag.
pub(super) async fn toggle(
    cx: &mut CommandCtx<'_>,
    flag: Flag,
    args: &[String],
) -> Result<String, String> {
    let [name, value, ..] = args else {
        return Err(format!("SYNTAX: {} <isp> <on|off>", flag.name()));
    };
    let mut g = group_to_change(cx, name)?;
    let on = on_off(value).ok_or("must be on or off")?;
    flag.set(&mut g, on);
    let g = save(cx, g).await?;
    Ok(flag.reply(&g.name, on))
}
