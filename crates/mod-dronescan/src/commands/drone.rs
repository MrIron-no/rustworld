//! The drone detection commands: CHECK (GNUWorld's `CHECKCommand.cc`) and GNUWorld's hidden SET, INFO, STATS and
//! RESET (`dronescan::OnPrivateMessage`), here documented commands with levels.
//!
//! - `CHECK <#channel|nick>`: a channel's members with their state and score, the channel's score range and each
//!   test's result; or a user's score and state. As in GNUWorld the scores shown are those of the current nicks;
//!   the state is the one stored when the client was scored.
//! - `SET <option> <value>` (750): `CC` (`channel_cutoff`), `CM` (`channel_margin`), `NM` (`nick_margin`) or a test
//!   variable (`REALCUTOFF`, `MAXCHANS`, `CHANNELRANGE`); then GNUWorld's `resetAndCheck` (the console topic, every
//!   client scored again, every channel checked). The change lasts until the instance is reloaded. `SET GL ON|OFF`
//!   turns join-flood G-lines on (only when `jc_gline_enable` is set in the config) or off, in GNUWorld's words,
//!   without the check.
//! - `INFO <nick>`: whether a user is normal.
//! - `STATS`: the scored clients and the margins and counters.
//! - `RESET` (750): `resetAndCheck` alone.
//!
//! Before the first calibration there are no scores: CHECK, INFO and RESET say so (GNUWorld asserted).

use rustworld_core::BoxFuture;
use rustworld_util::irc::{casefold, nick_user_host};

use super::{CommandCtx, Reply};
use crate::console::{self, ConsoleLevel};
use crate::detect;
use crate::drone::channel_tests::score_range;

/// The reply before the first calibration.
const NOT_CALIBRATED: &str = "The network has not been calibrated yet.";

/// CHECK <#channel|nick>.
pub(super) fn check_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = check_lines(cx);
    Box::pin(async move { lines })
}

fn check_lines(cx: &CommandCtx<'_>) -> Reply {
    let Some(target) = cx.args.first() else {
        return cx.usage();
    };
    let Some(calibration) = cx.drone.calibration() else {
        return vec![NOT_CALIBRATED.to_owned()];
    };
    let net = cx.net;
    if !target.starts_with('#') {
        let Some(user) = net
            .nicks
            .get(&casefold(target))
            .and_then(|s| net.users.get(s).map(|u| (*s, u)))
        else {
            return vec![format!("Unable to find user {target}.")];
        };
        let (session, user) = user;
        return vec![
            format!("Checking user {}:", user.nick),
            format!(
                "  User entropy: {:.3} ({})",
                calibration.score(&user.nick),
                if cx.drone.is_normal(session) {
                    "Normal"
                } else {
                    "Abnormal"
                }
            ),
        ];
    }
    let Some(channel) = net.channels.get(&casefold(target)) else {
        return vec![format!("Unable to find channel {target}.")];
    };
    let mut out = vec![format!("Checking channel {}:", channel.name)];
    // The scores of the current nicks, the lowest found as GNUWorld finds it.
    let current: crate::drone::score::Scores = channel
        .members
        .keys()
        .filter_map(|s| net.users.get(s).map(|u| (*s, u)))
        .map(|(s, u)| {
            let score = calibration.score(&u.nick);
            out.push(format!(
                "[{}] ({s}) {score:.3} {} ({})",
                if cx.drone.is_normal(s) { "N" } else { "A" },
                nick_user_host(&u.nick, &u.ident, &u.host),
                u.realname
            ));
            (
                s,
                crate::drone::score::ClientScore {
                    score,
                    normal: true,
                },
            )
        })
        .collect();
    let total: f64 = current.values().map(|c| c.score).sum();
    let average = if current.is_empty() {
        0.0
    } else {
        total / current.len() as f64
    };
    let (min, max) = score_range(&current, channel);
    out.push(format!(
        "min/avg/max channel entropy : {min:.3} / {average:.3} / {max:.3}"
    ));
    out.push(format!(
        "Range above/below/total     : {:.3} / {:.3} / {:.3}",
        max - average,
        average - min,
        max - min
    ));
    for result in cx.drone.verdict(net, channel).results {
        out.push(format!(
            "{:>20}: {}",
            result.name,
            if result.passed { "PASSED" } else { "FAILED" }
        ));
    }
    out
}

/// INFO <nick>.
pub(super) fn info_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = match cx.args.first() {
        None => cx.usage(),
        Some(_) if cx.drone.calibration().is_none() => vec![NOT_CALIBRATED.to_owned()],
        Some(nick) => match cx
            .net
            .nicks
            .get(&casefold(nick))
            .and_then(|s| cx.net.users.get(s).map(|u| (*s, u)))
        {
            None => vec![format!("Unable to find user {nick}.")],
            Some((session, user)) => vec![format!(
                "Status of {}: {}",
                user.nick,
                if cx.drone.is_normal(session) {
                    "Normal"
                } else {
                    "Abnormal"
                }
            )],
        },
    };
    Box::pin(async move { lines })
}

/// `value` as a fraction from 0 to 1.
fn fraction(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|v| (0.0..=1.0).contains(v))
}

/// Applies `SET <option> <value>`: the reply, or the error, and the line for the console.
fn apply_set(cx: &mut CommandCtx<'_>, option: &str, value: &str) -> Result<String, String> {
    let settings = &mut cx.drone.settings;
    let invalid = |what: &str| format!("Invalid value {value} for {option}: {what}");
    let test = match option {
        "CC" => {
            settings.channel_cutoff = value
                .parse()
                .map_err(|_| invalid("a whole number from 0"))?;
            None
        }
        "CM" => {
            settings.channel_margin =
                fraction(value).ok_or_else(|| invalid("a number from 0 to 1"))?;
            None
        }
        "NM" => {
            settings.nick_margin =
                fraction(value).ok_or_else(|| invalid("a number from 0 to 1"))?;
            None
        }
        _ => Some(settings.set_test_variable(option, value)?),
    };
    let nick = cx
        .net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
    Ok(match test {
        Some(test) => format!("{nick} set {option} to {value} in {test}"),
        None => format!("{nick} set {option} to {value}"),
    })
}

/// SET GL <ON|OFF> (GNUWorld's words): join-flood G-lines on (only when `jc_gline_enable` is set) or off.
fn set_gl(cx: &mut CommandCtx<'_>, value: &str) -> String {
    let nick = cx
        .net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str())
        .to_owned();
    let floods = &mut *cx.floods;
    let (reply, log) = match value.to_ascii_uppercase().as_str() {
        "ON" if floods.gline_enable => ("I am already setting glines - no change", None),
        "ON" if cx.config.jc_gline_enable => {
            floods.gline_enable = true;
            (
                "Glines activated",
                Some(format!("{nick} is activating auto-glines")),
            )
        }
        "ON" => ("You have to enable auto-glines in the conf first", None),
        "OFF" if !floods.gline_enable => ("I'm not setting glines - no change", None),
        "OFF" => {
            floods.gline_enable = false;
            (
                "Glines deactivated",
                Some(format!("{nick} is deactivating auto-glines")),
            )
        }
        _ => ("Syntax: set GL <ON|OFF>", None),
    };
    if let Some(line) = log {
        console::log(cx.ctx, cx.config, ConsoleLevel::Info, &line);
    }
    reply.to_owned()
}

/// SET <option> <value>, then GNUWorld's `resetAndCheck`; SET GL alone.
pub(super) fn set_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = match cx.args {
        [option, value, ..] if option.eq_ignore_ascii_case("GL") => vec![set_gl(cx, value)],
        [option, value, ..] => {
            let option = option.to_ascii_uppercase();
            match apply_set(cx, &option, value) {
                Err(e) => vec![e],
                Ok(line) => {
                    console::log(cx.ctx, cx.config, ConsoleLevel::Info, &line);
                    detect::reset_and_check(cx.ctx, cx.config, cx.drone, Some(&*cx.store), cx.net);
                    vec![format!("{option} set to {value}.")]
                }
            }
        }
        _ => cx.usage(),
    };
    Box::pin(async move { lines })
}

/// RESET: GNUWorld's `resetAndCheck`.
pub(super) fn reset_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let calibrated = cx.drone.calibration().is_some();
    detect::reset_and_check(cx.ctx, cx.config, cx.drone, Some(&*cx.store), cx.net);
    let line = if calibrated {
        "Scored every user again and checked every channel."
    } else {
        NOT_CALIBRATED
    };
    Box::pin(async move { vec![line.to_owned()] })
}

/// STATS: the scored clients and the margins and counters (GNUWorld's lines; its first counted allocations).
pub(super) fn stats_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let s = &cx.drone.settings;
    let lines = vec![
        format!("Scored clients: {}", cx.drone.scores().len()),
        format!(
            "CM/NM/CC: {:.2}/{:.2}/{}",
            s.channel_margin, s.nick_margin, s.channel_cutoff
        ),
        format!(
            "jcI/jcC : {}/{}",
            cx.config.jc_interval.as_secs(),
            cx.config.jc_cutoff
        ),
        format!(
            "ncI/ncC : {}/{}",
            cx.config.nc_interval.as_secs(),
            cx.config.nc_cutoff
        ),
    ];
    Box::pin(async move { lines })
}

/// LIST ACTIVE's lines: each active channel with its size and last join (unix seconds), as GNUWorld lists them.
pub(super) fn active_lines(cx: &CommandCtx<'_>) -> Reply {
    let mut active = cx.drone.active().peekable();
    if active.peek().is_none() {
        return vec!["There are currently no active drone channels.".to_owned()];
    }
    let mut out = vec!["Active drone channels:".to_owned()];
    for (key, a) in active {
        let last_join = a.last_join_ms / 1000;
        out.push(match cx.net.channels.get(key) {
            Some(channel) => format!(
                "  [{:4}] ({last_join}) {}",
                channel.members.len(),
                channel.name
            ),
            None => format!("  [   0] ({last_join}) {}", a.name),
        });
    }
    out
}

/// STATUS's test lines: ` <name, width 10>: <variable>`.
pub(super) fn status_test_lines(cx: &CommandCtx<'_>) -> Reply {
    cx.drone
        .settings
        .tests
        .iter()
        .map(|t| format!(" {:<10}: {}", t.name(), t.status()))
        .collect()
}
