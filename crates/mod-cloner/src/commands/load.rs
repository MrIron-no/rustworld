//! LOADCLONES and CYCLE.

use ircu3_core::service::ServiceGrant;
use rustworld_core::Scope;
use rustworld_mesh::State;
use rustworld_util::command::Tokens;

use rustworld_util::command::is_numeric;

use super::clones::{CloneSettings, Clones, Cycle};
use super::{Net, digits};

/// The network grant of service member `member` in `state`, if the state has a network config granting it.
fn grant<'a>(state: &'a State, member: &str) -> Option<&'a ServiceGrant> {
    state
        .network
        .as_ref()?
        .services
        .iter()
        .find(|g| g.member == member)
}

/// The user mode letters the network grants the pseudo-users of service member `member`; empty without a grant.
pub fn grant_umodes<'a>(state: &'a State, member: &str) -> &'a str {
    grant(state, member).map_or("", |g| g.umodes.as_str())
}

/// How many more clones may be queued: `(fit, room)`, where `fit` is what the network grant's `max_pseudo_users`
/// allows beyond the users the core counts (the member's users in the state and every module's users on their way,
/// the clones pending included: [`Net::pool_fit`]) and the clones queued (0 without a grant), and `room` is what
/// `max_clones` allows beyond the clones landed, pending or queued.
///
/// Right after a QUIT or KILLALL, `fit` is low for a moment: the clones quit are forgotten at once but stay users of
/// the state until the network confirms their quits, so they still count against the grant.
pub fn room(clones: &Clones, max_clones: u16, net: &dyn Net) -> (usize, usize) {
    let fit = net.pool_fit().saturating_sub(clones.queued());
    let room = usize::from(max_clones).saturating_sub(clones.total());
    (fit, room)
}

/// LOADCLONES `<n> [-iorkx]`: queues `n` clones, as many as the network grant and `max_clones` allow.
pub(super) fn loadclones(
    clones: &mut Clones,
    max_clones: u16,
    net: &mut dyn Net,
    command: &str,
    st: &Tokens<'_>,
) {
    let Some(n) = st.get(1) else {
        net.reply(&format!("Usage: {command} <# of clones> [-iorkx]"));
        return;
    };
    let Some(n) = Some(n)
        .filter(|n| !n.is_empty() && is_numeric(n))
        .map(digits)
        .filter(|n| *n >= 1)
    else {
        net.reply("LOADCLONES: Invalid number of clones");
        return;
    };

    let mut settings = CloneSettings::default();
    if st.len() == 3
        && let Some(flags) = st.get(2).filter(|f| f.starts_with('-'))
    {
        for flag in flags.chars() {
            match flag {
                'i' => settings.ident = true,
                'o' => settings.mode_o = true,
                'r' => settings.mode_r = true,
                'k' => settings.mode_k = true,
                'x' => settings.mode_x = true,
                _ => {}
            }
        }
    }
    if settings.mode_o && !grant_umodes(net.state(), net.member_name()).contains('o') {
        net.reply("LOADCLONES: -o needs the user mode o in the network grant");
        return;
    }
    if settings.mode_r && !net.granted().contains(&Scope::AccountSet) {
        net.reply("LOADCLONES: -r needs the account.set scope");
        return;
    }

    let (fit, room) = room(clones, max_clones, &*net);
    let queued = n.min(fit).min(room);
    clones.enqueue(&settings, queued);
    if queued == n {
        net.reply(&format!("Queuing {n} Clones"));
    } else if room <= fit {
        net.reply(&format!(
            "Queuing {queued} Clones ({n} asked; max_clones is {max_clones})"
        ));
    } else {
        net.reply(&format!(
            "Queuing {queued} Clones ({n} asked; the network grant allows {fit} more)"
        ));
    }
}

/// The float at the start of `s` as C++'s `std::stof` reads it: leading whitespace, then the longest prefix that is
/// a number; `None` when there is none. Read as an f64, so that a percentage such as 0.7 keeps its decimal value;
/// a number past f32's range is still refused by the caller, as `std::stof` refuses it.
fn stof(s: &str) -> Option<f64> {
    let s = s.trim_start();
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))
        .unwrap_or(s.len());
    (1..=end).rev().find_map(|i| s[..i].parse::<f64>().ok())
}

/// CYCLE `<OFF | secs:pct>`: stops the cycle, or sets it to cycle `pct` percent of the clones every `secs` seconds.
pub(super) fn cycle(clones: &mut Clones, net: &mut dyn Net, command: &str, st: &Tokens<'_>) {
    let usage = format!("Usage: {command} <OFF | time:pct>");
    let Some(arg) = st.get(1) else {
        net.reply(&usage);
        return;
    };
    if arg.eq_ignore_ascii_case("OFF") {
        if clones.cycle.is_some() {
            clones.set_cycle(None);
            net.reply("Cycle stopped.");
        } else {
            net.reply("Cycle not running.");
        }
        return;
    }
    let parts: Vec<&str> = arg.split(':').filter(|p| !p.is_empty()).collect();
    let [secs, pct] = parts[..] else {
        net.reply(&usage);
        return;
    };
    let Some(secs) = secs.parse::<u64>().ok().filter(|s| *s >= 1) else {
        net.reply("Cycle time must be greater than 0.");
        return;
    };
    // `stof` reads no `nan` or `inf`; a number past f32's range (`1e99`) is refused as GNUWorld's `std::stof` does.
    let Some(percent) = stof(pct).filter(|p| p.abs() <= f64::from(f32::MAX)) else {
        net.reply("Invalid percentage.");
        return;
    };
    if !(0.0..=100.0).contains(&percent) {
        net.reply("Cycle percentage must be between 0 and 100.");
        return;
    }
    let secs = u32::try_from(secs).unwrap_or(u32::MAX);
    clones.set_cycle(Some(Cycle { secs, percent }));
    net.reply(&format!("Cycle set to {secs}:{percent:.6}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stof_reads_the_leading_number() {
        assert_eq!(stof("50"), Some(50.0));
        assert_eq!(stof(" 12.5abc"), Some(12.5));
        assert_eq!(stof("1e1x"), Some(10.0));
        assert_eq!(stof("-3"), Some(-3.0));
        assert_eq!(stof("abc"), None);
        assert_eq!(stof(""), None);
    }
}
