//! The console channel (`console_channel`): the pseudo-user sits in it, sets its topic and ops the IRC operators who
//! join it, as GNUWorld's dronescan does; the module's log lines reach it through the core.
//!
//! - The channel is the instance's log channel ([`log_channel`], in the manifest): the core's irc sink posts the
//!   instance's records there, as `[LEVEL] module::<instance>: <text>`, through the pseudo-user (server notices while
//!   it is off the network), with the sink's queue, sanitising, rate limit and drop reports. What it posts is capped by
//!   `level` of the file's `[core.log]` table (GNUWorld's `consoleLevel`). Every record of the instance goes there
//!   except the sub-targets GNUWorld keeps out of its console ([`EXCLUDED`]).
//! - The rule: the console gets what GNUWorld posted there and nothing else. [`log`] is the one way to it: GNUWorld's
//!   `log()` lines at their level, and its `Message()` lines to the console (the spam reports `[S] ...`, the spy client
//!   lines `[SpyClient] ...`, which GNUWorld sends whatever `consoleLevel` says) at WARN; also the `[Import]` outcomes,
//!   by the user's decision (ledger I9). Everything else the module logs (GNUWorld's `elog`, or lines GNUWorld has no
//!   counterpart for: refused acts, failed writes, timers) goes through [`log_only`] under [`LOG_ONLY`], or under
//!   another excluded sub-target; a test keeps every other `log_event` of the crate on a sub-target.
//! - A line is split as every console line is (S55: at the last space that fits, continuations led by two spaces), so
//!   that each record, with the sink's `[LEVEL] module::<instance>: ` prefix, fits the sink's 400 bytes whole.
//! - A spam report of a rule whose `report_source` is `SPYCLIENT` is sent by the spy that saw the text when that spy
//!   is in the console channel, as GNUWorld's `FakeMessage`, and logged under [`LOG_ONLY`] (see `spam::wire`).
//! - When the pseudo-user lands in the console channel the topic is set to GNUWorld's summary of the settings
//!   ([`topic_text`]), on the grant's authority (`channel.topic`); SET and RESET set it again ([`set_topic`]), as
//!   GNUWorld's `resetAndCheck` does.
//! - An IRC operator who joins the console channel without ops is opped by the pseudo-user on the grant's authority
//!   (`channel.mode`; from the member while the pseudo-user is away), GNUWorld's `opInConsole`.

use rustworld_core::{Ctx, JoinKind, LogChannel};
use rustworld_mesh::{Action, SessionId, Source, State};
use rustworld_util::irc::{casefold, casefold_eq};

use crate::config::Config;
use crate::drone::Settings;

/// The sub-targets kept out of the console channel, as GNUWorld keeps them out of its console: `event`, the whole
/// spam report (`dronescan-event.log`; the console gets the short `[S]` line); `action`, the spam actions
/// (`spam-action.log`); `command`, the commands given and the operators refused for want of a user (GNUWorld's
/// `lastcom` table and its error log); `log`, what the module logs that GNUWorld did not post to its console
/// ([`log_only`]).
pub const EXCLUDED: [&str; 4] = ["event", "action", crate::commands::COMMAND_TARGET, LOG_ONLY];

/// The sub-target of the lines that stay out of the console channel ([`log_only`]).
pub const LOG_ONLY: &str = "log";

/// The log channel of an instance with `config`: its console channel, every record but [`EXCLUDED`].
pub fn log_channel(config: &Config) -> LogChannel {
    LogChannel {
        channel: config.console_channel.clone(),
        targets: Vec::new(),
        exclude: EXCLUDED.iter().map(|&s| s.to_owned()).collect(),
    }
}

/// The level of a console line (GNUWorld's `LOG_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConsoleLevel {
    /// `DBG`.
    Debug = 0,
    /// `INFO`.
    Info = 1,
    /// `WARN`.
    Warn = 2,
    /// `ERR`.
    Error = 3,
}

impl ConsoleLevel {
    /// The level of the record.
    fn tracing(self) -> tracing::Level {
        match self {
            ConsoleLevel::Debug => tracing::Level::DEBUG,
            ConsoleLevel::Info => tracing::Level::INFO,
            ConsoleLevel::Warn => tracing::Level::WARN,
            ConsoleLevel::Error => tracing::Level::ERROR,
        }
    }
}

/// Logs `text` at `level` under the module's target, split to fit, for the core to post to the console channel (see
/// the module docs).
pub fn log(ctx: &Ctx, level: ConsoleLevel, text: &str) {
    // The sink's prefix counts in its 400 bytes (rustworld_log's MAX_LINE_BYTES, LINE_MAX here).
    let prefix = format!("[{}] module::{}: ", level.tracing(), ctx.instance()).len();
    let room = rustworld_util::text::LINE_MAX.saturating_sub(prefix);
    for line in rustworld_util::text::split_line(text, room) {
        ctx.log_event(level.tracing(), None, &line);
    }
}

/// Logs `text` at `level` under [`LOG_ONLY`]: the module's log, never the console channel.
pub fn log_only(ctx: &Ctx, level: tracing::Level, text: &str) {
    ctx.log_event(level, Some(LOG_ONLY), text);
}

/// The console topic: GNUWorld's summary of the margins and counters, the margins and cutoff as SET left them.
pub fn topic_text(config: &Config, settings: &Settings) -> String {
    format!(
        "  ||  channelMargin: {}  nickMargin: {}  channelCutoff: {}  ||  jcInterval: {}  jcCutoff: {}  \
         ncInterval: {}  ncCutoff: {}",
        settings.channel_margin,
        settings.nick_margin,
        settings.channel_cutoff,
        config.jc_interval.as_secs(),
        config.jc_cutoff,
        config.nc_interval.as_secs(),
        config.nc_cutoff
    )
}

/// The source of an act GNUWorld's dronescan makes as its bot: the pseudo-user on the grant's authority, or the
/// server while the pseudo-user is not on the network.
fn bot_source(ctx: &Ctx) -> Source {
    ctx.my_pseudo().map_or(Source::Server, Source::PseudoAct)
}

/// Sets the console topic ([`topic_text`]) when the console channel exists in `net`.
pub fn set_topic(ctx: &Ctx, net: &State, config: &Config, settings: &Settings) {
    let Some(channel) = net.channels.get(&casefold(&config.console_channel)) else {
        return;
    };
    let action = Action::Topic {
        source: bot_source(ctx),
        channel: channel.name.clone(),
        text: topic_text(config, settings),
    };
    if let Err(e) = ctx.submit(action) {
        let text = format!("console channel {}: {e}", channel.name);
        log_only(ctx, tracing::Level::WARN, &text);
    }
}

/// Handles `session` joining `channel` in `net` with `kind`: the pseudo-user landing in the console channel (its burst
/// join) sets its topic; an IRC operator joining it live without ops is opped. GNUWorld's `opInConsole` runs only for
/// a live join (`dronescan.cc` 555-568: `OnJoin` returns first for a create or a burst join).
pub fn on_join(
    ctx: &Ctx,
    net: &State,
    config: &Config,
    settings: &Settings,
    channel: &str,
    session: SessionId,
    kind: JoinKind,
) {
    if !casefold_eq(channel, &config.console_channel) {
        return;
    }
    let action = if ctx.my_pseudo() == Some(session) {
        Action::Topic {
            source: bot_source(ctx),
            channel: channel.to_owned(),
            text: topic_text(config, settings),
        }
    } else {
        if kind != JoinKind::Live {
            return;
        }
        let Some(nick) = op_on_join(net, channel, session) else {
            return;
        };
        Action::Mode {
            source: bot_source(ctx),
            channel: channel.to_owned(),
            modes: "+o".to_owned(),
            args: vec![nick],
        }
    };
    if let Err(e) = ctx.submit(action) {
        let text = format!("console channel {channel}: {e}");
        log_only(ctx, tracing::Level::WARN, &text);
    }
}

/// The nick to op when `session` joins the console channel `channel`: an IRC operator without ops there.
fn op_on_join(net: &State, channel: &str, session: SessionId) -> Option<String> {
    let user = net.users.get(&session)?;
    let member = net
        .channels
        .get(&casefold(channel))?
        .members
        .get(&session)?;
    (user.oper.is_some() && !member.op).then(|| user.nick.clone())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use rustworld_core::Scope;
    use rustworld_mesh::Outcome;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    const ME: SessionId = SessionId(99);

    fn config(extra: &str) -> Config {
        Config::parse(&toml::from_str(extra).unwrap()).unwrap()
    }

    /// The console channel takes every record of the instance but the excluded sub-targets.
    #[test]
    fn the_log_channel_is_the_console_without_the_excluded_sub_targets() {
        let channel = log_channel(&config("console_channel = \"#console\""));
        assert_eq!(
            channel,
            LogChannel {
                channel: "#console".to_owned(),
                targets: vec![],
                exclude: vec![
                    "event".into(),
                    "action".into(),
                    "command".into(),
                    "log".into()
                ],
            }
        );
        let forwards = |t: &str| crate::testlog::forwards(&channel, t);
        assert!(forwards("module::dronescan"));
        assert!(!forwards("module::dronescan::event"));
        assert!(!forwards("module::dronescan::action"));
        assert!(!forwards("module::dronescan::command"));
        assert!(!forwards("module::dronescan::log"));
    }

    #[test]
    fn the_topic_is_gnuworlds() {
        assert_eq!(
            topic_text(&config(""), &Settings::from_config(&config(""))),
            "  ||  channelMargin: 0.8  nickMargin: 0.1  channelCutoff: 10  ||  jcInterval: 10  jcCutoff: 10  \
             ncInterval: 10  ncCutoff: 10"
        );
    }

    /// 1 `oper` an IRC operator, 2 `user` not one, 3 `opped` an IRC operator already opped; all in the console.
    fn net() -> Arc<State> {
        Arc::new(
            StateBuilder::new()
                .user(1, "oper", "o", "o.example", "10.0.0.1")
                .oper(1, "opers")
                .user(2, "user", "u", "u.example", "10.0.0.2")
                .user(3, "opped", "p", "p.example", "10.0.0.3")
                .oper(3, "opers")
                .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
                .channel("#ds.console")
                .member("#ds.console", 1, false, false)
                .member("#ds.console", 2, false, false)
                .member("#ds.console", 3, true, false)
                .member("#ds.console", 99, true, false)
                .channel("#other")
                .member("#other", 1, false, false)
                .build(),
        )
    }

    async fn sent(pseudo: Option<SessionId>, f: impl FnOnce(&Ctx, &State)) -> Vec<Action> {
        crate::testlog::install();
        let scopes = BTreeSet::from([Scope::Pseudo, Scope::ChannelMode, Scope::ChannelTopic]);
        let net = net();
        let (ctx, log) =
            Ctx::new_for_test_answering("dronescan", scopes, pseudo, Arc::clone(&net), |_| {
                Outcome::Confirmed
            });
        f(&ctx, &net);
        log.take().await.0
    }

    /// The margins and cutoff come from the settings SET changes.
    #[test]
    fn the_topic_shows_the_live_settings() {
        let cfg = config("");
        let mut settings = Settings::from_config(&cfg);
        settings.channel_margin = 0.5;
        settings.nick_margin = 0.25;
        settings.channel_cutoff = 4;
        assert!(
            topic_text(&cfg, &settings)
                .starts_with("  ||  channelMargin: 0.5  nickMargin: 0.25  channelCutoff: 4  ||")
        );
    }

    #[tokio::test]
    async fn set_topic_needs_the_console_channel() {
        let cfg = config("");
        let settings = Settings::from_config(&cfg);
        let actions = sent(Some(ME), |ctx, net| set_topic(ctx, net, &cfg, &settings)).await;
        assert_eq!(
            actions,
            [Action::Topic {
                source: Source::PseudoAct(ME),
                channel: "#ds.console".to_owned(),
                text: topic_text(&cfg, &settings),
            }]
        );
        let other = config("console_channel = \"#gone\"");
        let actions = sent(Some(ME), |ctx, net| set_topic(ctx, net, &other, &settings)).await;
        assert!(actions.is_empty());
    }

    #[tokio::test]
    async fn an_irc_operator_joining_the_console_is_opped() {
        let cfg = config("");
        let st = Settings::from_config(&cfg);
        let actions = sent(Some(ME), |ctx, net| {
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#DS.Console",
                SessionId(1),
                JoinKind::Live,
            );
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#ds.console",
                SessionId(2),
                JoinKind::Live,
            );
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#ds.console",
                SessionId(3),
                JoinKind::Live,
            );
            on_join(ctx, net, &cfg, &st, "#other", SessionId(1), JoinKind::Live);
        })
        .await;
        assert_eq!(
            actions,
            [Action::Mode {
                source: Source::PseudoAct(ME),
                channel: "#DS.Console".to_owned(),
                modes: "+o".to_owned(),
                args: vec!["oper".to_owned()],
            }]
        );
        // From the member while the pseudo-user is away.
        let actions = sent(None, |ctx, net| {
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#ds.console",
                SessionId(1),
                JoinKind::Live,
            );
        })
        .await;
        assert!(matches!(
            &actions[..],
            [Action::Mode {
                source: Source::Server,
                ..
            }]
        ));
    }

    /// GNUWorld's `OnJoin` returns for a create or a burst join before `opInConsole` (`dronescan.cc` 555-568).
    #[tokio::test]
    async fn only_a_live_join_is_opped() {
        let cfg = config("");
        let st = Settings::from_config(&cfg);
        let actions = sent(Some(ME), |ctx, net| {
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#ds.console",
                SessionId(1),
                JoinKind::Burst,
            );
            on_join(
                ctx,
                net,
                &cfg,
                &st,
                "#ds.console",
                SessionId(1),
                JoinKind::Create,
            );
        })
        .await;
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[tokio::test]
    async fn the_pseudo_user_landing_sets_the_topic() {
        let cfg = config("");
        let st = Settings::from_config(&cfg);
        let actions = sent(Some(ME), |ctx, net| {
            on_join(ctx, net, &cfg, &st, "#ds.console", ME, JoinKind::Burst);
            on_join(ctx, net, &cfg, &st, "#other", ME, JoinKind::Burst);
        })
        .await;
        assert_eq!(
            actions,
            [Action::Topic {
                source: Source::PseudoAct(ME),
                channel: "#ds.console".to_owned(),
                text: topic_text(&cfg, &st),
            }]
        );
    }

    /// A line longer than a posted line allows is split (S55: at 400 bytes, as GNUWorld's lines cut at the line limit)
    /// into records the sink posts whole: each with the sink's prefix fits in 400 bytes.
    #[tokio::test]
    async fn a_long_line_is_split_into_records_the_sink_posts_whole() {
        crate::testlog::take();
        let text = format!("start {}", "word ".repeat(200));
        sent(Some(ME), |ctx, _| log(ctx, ConsoleLevel::Warn, &text)).await;
        let records = crate::testlog::take();
        assert!(records.len() > 2, "{records:?}");
        for r in &records {
            assert_eq!(
                (r.target.as_str(), r.level),
                ("module::dronescan", tracing::Level::WARN)
            );
            let posted = format!("[WARN] module::dronescan: {}", r.text);
            assert!(
                posted.len() <= rustworld_util::text::LINE_MAX,
                "{}",
                posted.len()
            );
        }
        assert!(records[0].text.starts_with("start ") && records[1].text.starts_with("  word"));
        let joined: String = records
            .iter()
            .map(|r| r.text.trim_start())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(joined.trim_end(), text.trim_end());
    }

    /// A log-only line is a record under `log`, which the console channel does not get.
    #[tokio::test]
    async fn log_only_lines_stay_out_of_the_console() {
        crate::testlog::take();
        sent(Some(ME), |ctx, _| {
            log_only(ctx, tracing::Level::WARN, "refused")
        })
        .await;
        let records = crate::testlog::take();
        assert_eq!(records.len(), 1);
        assert_eq!(
            (
                records[0].target.as_str(),
                records[0].level,
                records[0].text.as_str()
            ),
            ("module::dronescan::log", tracing::Level::WARN, "refused")
        );
        sent(Some(ME), |ctx, _| log_only(ctx, tracing::Level::ERROR, "x")).await;
        assert!(crate::testlog::console().is_empty());
    }

    /// The rule: only [`log`] logs under the instance's own target, which the console channel gets; every other
    /// `log_event` in the crate names a sub-target, so a new line stays off the channel unless it is chosen.
    #[test]
    fn only_console_log_reaches_the_console() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offending = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = path.to_string_lossy().into_owned();
                if !name.ends_with(".rs") || name.contains("/tests") || name.ends_with("testlog.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (at, _) in text.match_indices("log_event(") {
                    let call: String = text[at..].chars().take(160).collect();
                    let args = call.split(';').next().unwrap_or_default();
                    let in_log = name.ends_with("console.rs")
                        && args.contains("level.tracing(), None, &line");
                    let quoted = text[..at].ends_with('"');
                    if !args.contains("Some(") && !in_log && !quoted {
                        offending.push(format!(
                            "{name}: {}",
                            args.lines().next().unwrap_or_default()
                        ));
                    }
                }
            }
        }
        assert!(offending.is_empty(), "{offending:#?}");
    }

    /// A line is a record at its level under the instance's target, whether the pseudo-user is on the network or
    /// not; nothing is sent to the channel by the module.
    #[tokio::test]
    async fn log_records_the_line_at_its_level() {
        for pseudo in [Some(ME), None] {
            crate::testlog::take();
            let actions = sent(pseudo, |ctx, _| {
                log(ctx, ConsoleLevel::Debug, "d");
                log(ctx, ConsoleLevel::Info, "i");
                log(ctx, ConsoleLevel::Warn, "w");
                log(ctx, ConsoleLevel::Error, "e");
            })
            .await;
            assert!(actions.is_empty(), "{actions:?}");
            let records: Vec<_> = crate::testlog::take()
                .into_iter()
                .map(|r| (r.target, r.level, r.text))
                .collect();
            let at = |level, text: &str| ("module::dronescan".to_owned(), level, text.to_owned());
            assert_eq!(
                records,
                [
                    at(tracing::Level::DEBUG, "d"),
                    at(tracing::Level::INFO, "i"),
                    at(tracing::Level::WARN, "w"),
                    at(tracing::Level::ERROR, "e"),
                ]
            );
        }
    }
}
