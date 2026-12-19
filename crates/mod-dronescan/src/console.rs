//! The console channel (`console_channel`): the pseudo-user sits in it, logs there, sets its topic and ops the IRC
//! operators who join it, as GNUWorld's dronescan does.
//!
//! - [`log`] posts a line as GNUWorld's `log()`: `[D] `, `[I] `, `[W] ` or `[E] ` and the text, a PRIVMSG from the
//!   pseudo-user, when its level is at least `console_level`. Every line also goes to the module's log target.
//! - When the pseudo-user lands in the console channel the topic is set to GNUWorld's summary of the settings
//!   ([`topic_text`]), on the grant's authority (`channel.topic`); SET and RESET set it again ([`set_topic`]), as
//!   GNUWorld's `resetAndCheck` does.
//! - An IRC operator who joins the console channel without ops is opped by the pseudo-user on the grant's authority
//!   (`channel.mode`; from the member while the pseudo-user is away), GNUWorld's `opInConsole`.

use rustworld_core::{Ctx, JoinKind};
use rustworld_mesh::{Action, MsgTarget, SessionId, Source, State};
use rustworld_util::irc::{casefold, casefold_eq};

use crate::config::Config;
use crate::drone::Settings;

/// The level of a console line (GNUWorld's `LOG_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConsoleLevel {
    /// `DBG`, `[D]`.
    Debug = 0,
    /// `INFO`, `[I]`.
    Info = 1,
    /// `WARN`, `[W]`.
    Warn = 2,
    /// `ERR`, `[E]`.
    Error = 3,
}

impl ConsoleLevel {
    /// The prefix of a line at this level.
    fn prefix(self) -> &'static str {
        match self {
            ConsoleLevel::Debug => "[D] ",
            ConsoleLevel::Info => "[I] ",
            ConsoleLevel::Warn => "[W] ",
            ConsoleLevel::Error => "[E] ",
        }
    }

    /// The level of the same line in the module's log.
    fn tracing(self) -> tracing::Level {
        match self {
            ConsoleLevel::Debug => tracing::Level::DEBUG,
            ConsoleLevel::Info => tracing::Level::INFO,
            ConsoleLevel::Warn => tracing::Level::WARN,
            ConsoleLevel::Error => tracing::Level::ERROR,
        }
    }
}

/// The console line for `text` at `level`, or `None` below `console_level`.
pub fn console_line(console_level: u8, level: ConsoleLevel, text: &str) -> Option<String> {
    ((level as u8) >= console_level).then(|| format!("{}{text}", level.prefix()))
}

/// Logs `text` at `level`: to the module's log target, and to the console channel as [`console_line`] says, from the
/// pseudo-user while it is on the network.
pub fn log(ctx: &Ctx, config: &Config, level: ConsoleLevel, text: &str) {
    ctx.log_event(level.tracing(), None, text);
    let (Some(line), Some(me)) = (
        console_line(config.console_level, level, text),
        ctx.my_pseudo(),
    ) else {
        return;
    };
    let target = MsgTarget::Channel(config.console_channel.clone());
    // A line that cannot be sent is not logged again: that line would go to the console too.
    let _ = ctx.privmsg(Source::Pseudo(me), target, &line);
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
        ctx.log_event(tracing::Level::WARN, None, &text);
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
        ctx.log_event(tracing::Level::WARN, None, &text);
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

    #[test]
    fn lines_below_console_level_are_dropped() {
        assert_eq!(console_line(1, ConsoleLevel::Debug, "x"), None);
        assert_eq!(
            console_line(1, ConsoleLevel::Info, "x").as_deref(),
            Some("[I] x")
        );
        assert_eq!(
            console_line(0, ConsoleLevel::Debug, "x").as_deref(),
            Some("[D] x")
        );
        assert_eq!(
            console_line(2, ConsoleLevel::Warn, "x").as_deref(),
            Some("[W] x")
        );
        assert_eq!(console_line(3, ConsoleLevel::Warn, "x"), None);
        assert_eq!(
            console_line(3, ConsoleLevel::Error, "x").as_deref(),
            Some("[E] x")
        );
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

    #[tokio::test]
    async fn log_posts_to_the_console_from_the_pseudo_user() {
        let cfg = config("console_level = 2");
        let actions = sent(Some(ME), |ctx, _| {
            log(ctx, &cfg, ConsoleLevel::Info, "quiet");
            log(ctx, &cfg, ConsoleLevel::Warn, "loud");
        })
        .await;
        assert_eq!(
            actions,
            [Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::Channel("#ds.console".to_owned()),
                kind: rustworld_mesh::MsgKind::Privmsg,
                text: "[W] loud".to_owned(),
            }]
        );
        // Nothing while the pseudo-user is away.
        let actions = sent(None, |ctx, _| log(ctx, &cfg, ConsoleLevel::Error, "x")).await;
        assert!(actions.is_empty());
    }
}
