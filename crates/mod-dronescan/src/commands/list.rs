//! `LIST <what>`: the lists GNUWorld's LIST shows, one [`ListSubcommand`] each, in [`LIST_SUBCOMMANDS`]; LIST's
//! syntax and HELP LIST follow the table. GNUWorld's FAKECLIENTS is gone with the fake
//! clients.

use rustworld_core::BoxFuture;

use super::{CommandCtx, Reply};

/// LIST's description in HELP.
pub(super) const DESCRIPTION: &str = "List active channels, users or exceptional channels";

/// One thing LIST shows.
pub struct ListSubcommand {
    /// Its name, upper case.
    pub name: &'static str,
    /// What it shows, for HELP LIST.
    pub help: &'static str,
    /// The reply.
    pub run: fn(&CommandCtx<'_>) -> Reply,
}

/// Every LIST subcommand, in the order HELP shows them.
pub static LIST_SUBCOMMANDS: &[ListSubcommand] = &[
    ListSubcommand {
        name: "ACTIVE",
        help: "Show channels currently flagged as active",
        run: super::drone::active_lines,
    },
    ListSubcommand {
        name: "JOINFLOOD",
        help: "Show channels currently being join flooded",
        run: joinflood,
    },
    ListSubcommand {
        name: "USERS",
        help: "Show all users in the system",
        run: users,
    },
    ListSubcommand {
        name: "EXCEPTIONALCHANNELS",
        help: "Show the channels exempt from join-flood G-lines",
        run: exceptional_channels,
    },
];

/// LIST's syntax: `(users|exceptionalchannels|...)`, from [`LIST_SUBCOMMANDS`].
pub(super) fn syntax() -> String {
    let names: Vec<String> = LIST_SUBCOMMANDS
        .iter()
        .map(|s| s.name.to_ascii_lowercase())
        .collect();
    format!("({})", names.join("|"))
}

/// HELP LIST's lines for the subcommands.
pub(super) fn help_lines() -> Reply {
    LIST_SUBCOMMANDS
        .iter()
        .map(|s| format!("  LIST {:<12} - {}", s.name.to_ascii_lowercase(), s.help))
        .collect()
}

/// `LIST <what>`; without one, or with one the table lacks, the syntax.
pub(super) fn list_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = cx
        .args
        .first()
        .and_then(|w| {
            LIST_SUBCOMMANDS
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(w))
        })
        .map_or_else(|| cx.usage(), |s| (s.run)(cx));
    Box::pin(async move { lines })
}

/// LIST JOINFLOOD: the windows of this `jc_interval` that reached `jc_cutoff` joins, with their joins (GNUWorld
/// printed a pointer there).
fn joinflood(cx: &CommandCtx<'_>) -> Reply {
    let mut windows = cx.floods.windows().peekable();
    if windows.peek().is_none() {
        return vec!["There are currently no channels being join flooded.".to_owned()];
    }
    let mut out = vec!["Currently joinflooded channels:".to_owned()];
    out.extend(
        windows
            .filter(|(_, w)| w.joins >= cx.config.jc_cutoff)
            .map(|(_, w)| format!("  {} ({})", w.name, w.joins)),
    );
    out
}

/// LIST USERS.
fn users(cx: &CommandCtx<'_>) -> Reply {
    let mut out = vec!["Users:".to_owned()];
    out.extend(
        cx.store
            .users()
            .map(|u| format!("Username: {:<10} Access: {:>4}", u.account, u.access)),
    );
    out
}

/// LIST EXCEPTIONALCHANNELS.
fn exceptional_channels(cx: &CommandCtx<'_>) -> Reply {
    let mut channels = cx.store.exceptional_channels().peekable();
    if channels.peek().is_none() {
        return vec!["There are currently no exceptional channels".to_owned()];
    }
    let mut out = vec!["Exceptional channels:".to_owned()];
    out.extend(channels.map(|c| format!("Channel: {}", c.name)));
    out
}
