//! The drone detection commands: CHECK (GNUWorld's `CHECKCommand.cc`) and GNUWorld's hidden SET, INFO, STATS and
//! RESET (`dronescan::OnPrivateMessage`, `dronescan.cc` 658-763), here documented commands any user may run.
//!
//! - `CHECK <#channel|nick>`: a channel's members with their state, server, score, mask and real name, the channel's
//!   score range and each test's result; or a user's score and state. As in GNUWorld the scores shown are those of
//!   the current nicks; the state is the one stored when the client was scored.
//! - `SET <option> <value>`: `CC` (`channel_cutoff`, `atoi`), `CM` (`channel_margin`) or `NM` (`nick_margin`), both
//!   `atof` and ignored outside 0 to 1, or a test variable (`REALCUTOFF`, `MAXCHANS`, `CHANNELRANGE`, logged at INFO);
//!   then GNUWorld's `resetAndCheck` (the console topic, every client scored again, every channel checked). Nothing is
//!   answered but `No test accepted the variable <OPTION>`. The change lasts until the instance is reloaded.
//!   `SET GL ON|OFF` turns join-flood G-lines on (only when `jc_gline_enable` is set in the config) or off, in
//!   GNUWorld's words, without the check.
//! - `INFO <nick>`: whether a user is normal; silent without a nick or for an unknown one.
//! - `STATS`: the scored clients (GNUWorld's `Allocated custom data`) and the margins and counters.
//! - `RESET`: `resetAndCheck` alone, silent.
//!
//! Before the first calibration there are no scores: CHECK, INFO (for a known nick) and RESET say so (GNUWorld
//! asserted).

use rustworld_core::BoxFuture;
use rustworld_mesh::{State, User};
use rustworld_util::irc::{casefold, nick_user_host};

use super::{CommandCtx, Reply};
use crate::cnum::{atof, atoi_u32};
use crate::console::{self, ConsoleLevel};
use crate::detect;
use crate::drone::channel_tests::score_range;

/// The reply before the first calibration.
const NOT_CALIBRATED: &str = "The network has not been calibrated yet.";

/// The name of `user`'s server: the network member's, else its ID.
fn server_name(net: &State, user: &User) -> String {
    let id = user.owner.server;
    net.network
        .as_ref()
        .and_then(|n| n.members.iter().find(|m| m.id == id))
        .map_or_else(|| id.0.to_string(), |m| m.name.clone())
}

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
            // CHECKCommand.cc 72-76 shows the server's numeric (`getCharYY`); here its name (user decision).
            out.push(format!(
                "[{}] ({}) {score:.3} {} ({})",
                if cx.drone.is_normal(s) { "N" } else { "A" },
                server_name(net, u),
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

/// INFO <nick> (`dronescan.cc` 676-685): silent without a nick or for an unknown one, as GNUWorld.
pub(super) fn info_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let found = cx.args.first().and_then(|nick| {
        cx.net
            .nicks
            .get(&casefold(nick))
            .and_then(|s| cx.net.users.get(s).map(|u| (*s, u)))
    });
    let lines = match found {
        None => Vec::new(),
        // GNUWorld asserted here before its first calibration.
        Some(_) if cx.drone.calibration().is_none() => vec![NOT_CALIBRATED.to_owned()],
        Some((session, user)) => vec![format!(
            "Status of {}: {}",
            user.nick,
            if cx.drone.is_normal(session) {
                "Normal"
            } else {
                "Abnormal"
            }
        )],
    };
    Box::pin(async move { lines })
}

/// What `SET <option> <value>` did to the settings.
enum SetOutcome {
    /// A margin or the cutoff was set: no line, then `resetAndCheck`.
    Silent,
    /// A test variable was set: the console line, then `resetAndCheck`.
    Logged(String),
    /// Nothing was set and nothing is said (CM or NM out of range).
    Ignored,
    /// No test took the variable: the reply.
    Refused(String),
}

/// Applies `SET <option> <value>` as GNUWorld does (`dronescan.cc` 729-763): `CC` with `atoi`, `CM` and `NM` with
/// `atof` (silently ignored outside 0 to 1), any other option offered to the tests.
#[allow(clippy::manual_range_contains)]
fn apply_set(cx: &mut CommandCtx<'_>, option: &str, value: &str) -> SetOutcome {
    let settings = &mut cx.drone.settings;
    match option {
        "CC" => {
            settings.channel_cutoff = atoi_u32(value);
            SetOutcome::Silent
        }
        "CM" | "NM" => {
            let v = atof(value);
            // Not `contains`: GNUWorld's comparisons let a NaN through.
            if v < 0.0 || v > 1.0 {
                return SetOutcome::Ignored;
            }
            if option == "CM" {
                settings.channel_margin = v;
            } else {
                settings.nick_margin = v;
            }
            SetOutcome::Silent
        }
        _ => match settings.set_test_variable(option, value) {
            Some(test) => {
                let nick = cx
                    .net
                    .users
                    .get(&cx.msg.from)
                    .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
                SetOutcome::Logged(format!("{nick} set {option} to {value} in {test}"))
            }
            None => SetOutcome::Refused(format!("No test accepted the variable {option}")),
        },
    }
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

/// SET <option> <value>, then GNUWorld's `resetAndCheck`; SET GL alone. Silent with fewer than two words, as
/// GNUWorld (`dronescan.cc` 691-692).
pub(super) fn set_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = match cx.args {
        [option, value, ..] if option.eq_ignore_ascii_case("GL") => vec![set_gl(cx, value)],
        [option, value, ..] => {
            let option = option.to_ascii_uppercase();
            match apply_set(cx, &option, value) {
                SetOutcome::Ignored => Vec::new(),
                SetOutcome::Refused(reply) => vec![reply],
                SetOutcome::Silent => {
                    detect::reset_and_check(cx.ctx, cx.config, cx.drone, cx.net);
                    Vec::new()
                }
                SetOutcome::Logged(line) => {
                    console::log(cx.ctx, cx.config, ConsoleLevel::Info, &line);
                    detect::reset_and_check(cx.ctx, cx.config, cx.drone, cx.net);
                    Vec::new()
                }
            }
        }
        _ => Vec::new(),
    };
    Box::pin(async move { lines })
}

/// RESET: GNUWorld's `resetAndCheck`, silent (`dronescan.cc` 673-676). Before the first calibration it says so, where
/// GNUWorld asserted.
pub(super) fn reset_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let calibrated = cx.drone.calibration().is_some();
    detect::reset_and_check(cx.ctx, cx.config, cx.drone, cx.net);
    let lines = if calibrated {
        Vec::new()
    } else {
        vec![NOT_CALIBRATED.to_owned()]
    };
    Box::pin(async move { lines })
}

/// STATS (`dronescan.cc` 663-670): GNUWorld's first line counted its allocated client data, one per client; here the
/// scored clients.
pub(super) fn stats_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let s = &cx.drone.settings;
    let lines = vec![
        format!("Allocated custom data: {}", cx.drone.scores().len()),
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
        out.push(match cx.net.channels.get(&casefold(key)) {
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
