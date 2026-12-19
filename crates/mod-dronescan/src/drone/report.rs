//! The console line of a drone channel, in GNUWorld's format (`dronescan::checkChannel`).
//!
//! `[<failed weight>] (<members, width 4>) <channel> +<modes> <params>`, padded with spaces to 40 bytes, then two
//! spaces and the channel's age in parentheses: `[30] (  12) #drones +ik key                  (2d3h)`. The modes are
//! only `i`, `r`, `k` and `l` (in that order); the params are the key and the limit, separated by a space when both
//! are set.

use rustworld_mesh::Channel;

/// The width the line is padded to before the age (GNUWorld's 40).
const PAD: usize = 40;

/// GNUWorld's `Duration` (`dronescan.cc` 4464-4500): days, hours and minutes when above zero, then seconds when above
/// zero or when nothing came before (`1d2h`, `5m3s`, `0s`). C's truncating division and remainder are kept, so a
/// negative duration (a channel created in the future) prints its remainder of seconds: `-5s`, `-40s` for -3700, `0s`
/// for -90000.
pub fn duration_string(secs: i64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (hours, rest) = (rest / 3600, rest % 3600);
    let (mins, secs) = (rest / 60, rest % 60);
    let mut out = String::new();
    for (n, unit) in [(days, 'd'), (hours, 'h'), (mins, 'm')] {
        if n > 0 {
            out.push_str(&format!("{n}{unit}"));
        }
    }
    if secs > 0 || out.is_empty() {
        out.push_str(&format!("{secs}s"));
    }
    out
}

/// The report line for `channel`, voted a drone channel with `failed` weight, at `now_ms` (unix ms).
pub fn report_line(failed: u32, channel: &Channel, now_ms: u64) -> String {
    let modes = &channel.modes;
    let mut stat = String::new();
    let mut params = String::new();
    if modes.invite_only {
        stat.push('i');
    }
    if modes.reg_only {
        stat.push('r');
    }
    if let Some(key) = &modes.key {
        stat.push('k');
        params.push_str(key);
    }
    if let Some(limit) = modes.limit {
        stat.push('l');
        if modes.key.is_some() {
            params.push(' ');
        }
        params.push_str(&limit.to_string());
    }
    let mut line = format!(
        "[{failed}] ({:4}) {} +{stat} {params}",
        channel.members.len(),
        channel.name
    );
    while line.len() < PAD {
        line.push(' ');
    }
    // GNUWorld's `Ago`: now less the creation time, in whole seconds, negative for a channel from the future.
    let secs = |ms: u64| i64::try_from(ms / 1000).unwrap_or(i64::MAX);
    let age = secs(now_ms).saturating_sub(secs(channel.created.wall_ms));
    line.push_str(&format!("  ({})", duration_string(age)));
    line
}
