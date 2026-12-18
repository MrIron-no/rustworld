//! CONFIG: setting and listing the runtime settings.

use rustworld_core::{BoxFuture, MIN_PACED_INTERVAL};
use rustworld_util::time::{format_duration, parse_duration};

use super::log_failure;
use crate::commands::{CommandCtx, Reply};
use crate::store::Settings;

/// CONFIG [<option> <value> ...]: sets runtime settings, or lists them.
pub(crate) fn config_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(config(cx))
}

/// The bounds of `-GTime`, in seconds. Like `-CClonesGTime` it sets the length of the automatic G-lines for excess
/// connections (GNUWorld's GTime only stands in for CClonesGTime), within its own, wider bounds.
const GTIME: (u64, u64) = (300, 172_800);

/// The bounds of `-CClonesGTime`, in seconds.
const CCLONES_GTIME: (u64, u64) = (1800, 172_800);

/// The longest `-GBInterval`, in seconds.
const MAX_BURST_INTERVAL: u64 = 10;

async fn config(cx: &mut CommandCtx<'_>) -> Reply {
    if cx.args.is_empty() {
        return config_listing(cx.store.settings());
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(option) = cx.args.get(pos) {
        let value = cx.args.get(pos + 1).map(String::as_str);
        let Some(parsed) = config_option(option, value) else {
            out.push(format!("Sorry, i am not familiar with option {option}"));
            pos += 1;
            continue;
        };
        let (key, stored, shown) = match parsed {
            Ok(change) => change,
            Err(refusal) => {
                out.push(refusal);
                return out;
            }
        };
        match cx.store.set_setting(key, &stored).await {
            Ok(()) => out.push(format!("{option} was successfully updated to {shown}")),
            Err(e) => {
                log_failure(cx, key, &e);
                out.push(format!("Error while updating {key} in the db"));
            }
        }
        pos += 2;
    }
    out
}

/// What `option` (any case) with `value` sets: the settings key, the value to store and the value to show; or the
/// refusal. `None` for an unknown option.
fn config_option(
    option: &str,
    value: Option<&str>,
) -> Option<Result<(&'static str, String, String), String>> {
    let secs = |v: Option<&str>| v.and_then(|v| parse_duration(v).ok()).map(|d| d.as_secs());
    let duration = |key, missing: &str, invalid: &str, range: (u64, u64), out_of_range: &str| {
        let Some(v) = value else {
            return Err(missing.to_owned());
        };
        let s = secs(Some(v)).ok_or_else(|| invalid.to_owned())?;
        if !(range.0..=range.1).contains(&s) {
            return Err(out_of_range.to_owned());
        }
        Ok((
            key,
            s.to_string(),
            format_duration(std::time::Duration::from_secs(s)),
        ))
    };
    Some(match option.to_ascii_lowercase().as_str() {
        "-gtime" => duration(
            "cclones_gline_time",
            "-GTime must get the duration for the excessive connections gline - e.g. 900s, 30m, 1h or 1d.",
            "-GTime must get a valid duration - e.g. 900s, 30m, 1h or 1d.",
            GTIME,
            "-GTime must get a duration between 300s and 2d",
        ),
        "-cclonesgtime" => duration(
            "cclones_gline_time",
            "-CClonesGTime must get the duration of the gline in seconds.",
            "Invalid CIDR Clones Gline Time specified.",
            CCLONES_GTIME,
            "-CClonesGTime value must be between 1800 and 172800 seconds (30 mins - 2 days).",
        ),
        "-gbcount" => match value {
            None => Err("-GBCount must get the number glines to burst".to_owned()),
            Some(v) => match v.parse::<u32>().ok().filter(|n| *n >= 1) {
                Some(n) => Ok(("gline_burst_count", n.to_string(), n.to_string())),
                None => Err("-GBCount must be at least 1".to_owned()),
            },
        },
        "-gbinterval" => burst_interval(value),
        "-sgline" => match value.and_then(on_off_yes_no) {
            Some(on) => Ok(("sync_network_glines", on.to_string(), yes_no(on).to_owned())),
            None => Err(
                "-SGline must get a yes/no answer indicating whether or not to save glines"
                    .to_owned(),
            ),
        },
        _ => return None,
    })
}

/// `yes` as true and `no` as false, in any case.
fn on_off_yes_no(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// `-GBInterval <secs>`: GNUWorld allows 0 to 10 seconds, but bursts are paced at least [`MIN_PACED_INTERVAL`]
/// apart, so 0 is refused: the interval is a whole number of seconds from 1 to 10.
fn burst_interval(value: Option<&str>) -> Result<(&'static str, String, String), String> {
    let Some(v) = value else {
        return Err("-GBInterval must get the number of seconds between each burst".to_owned());
    };
    let d = parse_duration(v).map_err(|_| {
        "-GBInterval must get the number of seconds between each burst - e.g. 3 or 3s".to_owned()
    })?;
    if d.as_secs() > MAX_BURST_INTERVAL {
        return Err("-GBInterval must be between 0 and 10 seconds inclusive.".to_owned());
    }
    if d < MIN_PACED_INTERVAL.max(std::time::Duration::from_secs(1)) {
        return Err("-GBInterval must be at least 1 second".to_owned());
    }
    Ok((
        "gline_burst_interval",
        d.as_secs().to_string(),
        format_duration(d),
    ))
}

/// `yes` for true and `no` for false.
fn yes_no(on: bool) -> &'static str {
    if on { "yes" } else { "no" }
}

/// The current settings, as CONFIG lists them.
pub(super) fn config_listing(s: &Settings) -> Reply {
    vec![
        format!("-CClonesGTime: {}", format_duration(s.cclones_gline_time)),
        format!("-GBCount: {}", s.gline_burst_count),
        format!("-GBInterval: {}", format_duration(s.gline_burst_interval)),
        format!("-SGline: {}", yes_no(s.sync_network_glines)),
    ]
}
