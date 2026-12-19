//! CONFIG: setting and listing the runtime settings.

use rustworld_core::{BoxFuture, MIN_PACED_INTERVAL};
use rustworld_util::time::{format_duration, parse_duration};

use super::log_failure;
use crate::commands::{CommandCtx, Reply};

/// CONFIG <option> <value> [<option> <value> ...]: sets runtime settings.
pub(crate) fn config_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(config(cx))
}

/// The bounds of `-GTime`, in seconds.
const GTIME: (u64, u64) = (300, 172_800);

/// The bounds of `-CClonesGTime`, in seconds.
const CCLONES_GTIME: (u64, u64) = (1800, 172_800);

/// The bounds of `-CClonesTime`, in seconds.
const CCLONES_TIME: (u64, u64) = (0, 300);

/// The longest `-GBInterval`, in seconds.
const MAX_BURST_INTERVAL: u64 = 10;

/// What one CONFIG option changes: the settings key, the value to store, the value to show, and GNUWorld's msgchan
/// line when the write fails.
struct Change {
    key: &'static str,
    stored: String,
    shown: String,
    failed: &'static str,
}

/// CONFIG as CONFIGCommand.cc:38-190: every option in turn; a missing or bad value ends the command with its notice;
/// a failed write is logged to the msgchan only; an unknown option is answered and skipped.
async fn config(cx: &mut CommandCtx<'_>) -> Reply {
    // CONFIGCommand.cc:41-46.
    if cx.args.len() < 2 {
        return vec![cx.usage()];
    }
    cx.chan_log_command();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(option) = cx.args.get(pos) {
        let value = cx.args.get(pos + 1).map(String::as_str);
        let Some(parsed) = config_option(option, value) else {
            out.push(format!("Sorry, i am not familiar with option {option}"));
            pos += 1;
            continue;
        };
        let change = match parsed {
            Ok(change) => change,
            Err(refusal) => {
                out.push(refusal);
                return out;
            }
        };
        match cx.store.set_setting(change.key, &change.stored).await {
            Ok(()) => out.push(format!(
                "{option} was successfully updated to {}",
                change.shown
            )),
            Err(e) => {
                log_failure(cx, change.key, &e);
                cx.chan_log(change.failed);
            }
        }
        pos += 2;
    }
    out
}

/// GNUWorld's `atoi`: the leading digits of `s` (after an optional sign), 0 when there are none; negative values are
/// read as 0 here, the settings being unsigned.
fn atoi(s: &str) -> u32 {
    let digits: String = s
        .trim_start()
        .trim_start_matches('+')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse()
        .unwrap_or(if digits.is_empty() { 0 } else { u32::MAX })
}

/// What `option` (any case) with `value` sets, or the refusal. `None` for an unknown option.
fn config_option(option: &str, value: Option<&str>) -> Option<Result<Change, String>> {
    let duration =
        |key, failed, missing: &str, invalid: &str, range: (u64, u64), out_of_range: &str| {
            let Some(v) = value else {
                return Err(missing.to_owned());
            };
            let s = parse_duration(v)
                .map(|d| d.as_secs())
                .map_err(|_| invalid.to_owned())?;
            if !(range.0..=range.1).contains(&s) {
                return Err(out_of_range.to_owned());
            }
            Ok(Change {
                key,
                stored: format!("{s}s"),
                shown: format_duration(std::time::Duration::from_secs(s)),
                failed,
            })
        };
    let typed = |key, failed, v: &str, stored: String| Change {
        key,
        stored,
        shown: v.to_owned(),
        failed,
    };
    Some(match option.to_ascii_lowercase().as_str() {
        "-cclonestime" => duration(
            "cclones_time",
            "Error while updating the Duration time.",
            "-CClonesTime must get the duration between announcements per netblock.",
            "-CClonesTime must have a valid time specified, e.g. 60s or 1m",
            CCLONES_TIME,
            "-CClonesTime value must be between 0s and 5m.",
        ),
        "-cclonesgtime" => duration(
            "cclones_gline_time",
            "Error while updating the CIDR Clones Gline Time.",
            "-CClonesGTime must get the duration of the gline in seconds.",
            "Invalid CIDR Clones Gline Time specified.",
            CCLONES_GTIME,
            "-CClonesGTime value must be between 1800 and 172800 seconds (30 mins - 2 days).",
        ),
        "-iclones" => match value {
            None => Err("-IClones must get the number of ident clones".to_owned()),
            Some(v) => Ok(typed(
                "max_ident_clones",
                "Error while updating the max ident clones in the db!",
                v,
                atoi(v).to_string(),
            )),
        },
        "-gbcount" => match value {
            None => Err("-GBCount must get the number glines to burst".to_owned()),
            // The network's pacing sends at least one per interval, so 0 is refused (GNUWorld takes it).
            Some(v) => match atoi(v) {
                0 => Err("-GBCount must be at least 1".to_owned()),
                n => Ok(typed(
                    "gline_burst_count",
                    "Error while updating the gline burst count in the db!",
                    v,
                    n.to_string(),
                )),
            },
        },
        "-gbinterval" => burst_interval(value),
        "-gtime" => duration(
            "gline_time",
            "Error while updating the gline duration in the db!",
            "-GTime must get the duration for the excessive connections gline - e.g. 900s, 30m, 1h or 1d.",
            "-GTime must get a valid duration - e.g. 900s, 30m, 1h or 1d.",
            GTIME,
            "-GTime must get a duration between 300s and 2d",
        ),
        // CONFIGCommand.cc:165-178: `YES` (any case) saves, any other word does not.
        "-sgline" => match value {
            None => Err(
                "-SGline must get a yes/no answer indicating whether or not to save glines"
                    .to_owned(),
            ),
            Some(v) => Ok(typed(
                "sync_network_glines",
                "Error while updating the save gline flag in the db",
                v,
                v.eq_ignore_ascii_case("YES").to_string(),
            )),
        },
        _ => return None,
    })
}

/// `-GBInterval <secs>`: GNUWorld allows 0 to 10 seconds, but bursts are paced at least [`MIN_PACED_INTERVAL`]
/// apart, so 0 is refused: the interval is a whole number of seconds from 1 to 10.
fn burst_interval(value: Option<&str>) -> Result<Change, String> {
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
    Ok(Change {
        key: "gline_burst_interval",
        stored: d.as_secs().to_string(),
        shown: format_duration(d),
        failed: "Error while updating the gline burst interval in the db!",
    })
}
