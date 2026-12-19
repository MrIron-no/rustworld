//! `LIST <what>` (GNUWorld's `LISTCommand.cc`): ACTIVE, JOINFLOOD, USERS and EXCEPTIONALCHANNELS, one
//! [`ListSubcommand`] each, in [`LIST_SUBCOMMANDS`]. LIST's syntax, its description and HELP LIST are GNUWorld's text
//! word for word, FAKECLIENTS included; FAKECLIENTS itself is gone with the fake clients, so it is silent like any
//! other unknown word (`LISTCommand.cc` 42-44, 127).

use rustworld_core::BoxFuture;

use super::{CommandCtx, Reply};

/// LIST's description in HELP (GNUWorld's `HELPCommand.cc` 46-50).
pub(super) const DESCRIPTION: &str = "List active channels, fake clients, floods, or users";

/// LIST's syntax (`dronescan.cc` 279).
pub(super) const SYNTAX: &str = "(active|fakeclients|joinflood|users)";

/// One thing LIST shows.
pub struct ListSubcommand {
    /// Its name, upper case.
    pub name: &'static str,
    /// The reply.
    pub run: fn(&CommandCtx<'_>) -> Reply,
}

/// Every LIST subcommand.
pub static LIST_SUBCOMMANDS: &[ListSubcommand] = &[
    ListSubcommand {
        name: "ACTIVE",
        run: super::drone::active_lines,
    },
    ListSubcommand {
        name: "JOINFLOOD",
        run: joinflood,
    },
    ListSubcommand {
        name: "USERS",
        run: users,
    },
    ListSubcommand {
        name: "EXCEPTIONALCHANNELS",
        run: exceptional_channels,
    },
];

/// HELP LIST's lines for the subcommands (`HELPCommand.cc` 417-422).
pub(super) fn help_lines() -> Reply {
    [
        " ",
        "Subcommands:",
        "  LIST active      - Show channels currently flagged as active",
        "  LIST fakeclients - Show all registered fake clients",
        "  LIST joinflood   - Show channels with active join flood data",
        "  LIST users       - Show all users in the system",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `LIST <what>`; without one, the syntax; with one the table lacks, nothing.
pub(super) fn list_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = match cx.args.first() {
        None => cx.usage(),
        Some(w) => LIST_SUBCOMMANDS
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(w))
            .map_or_else(Vec::new, |s| (s.run)(cx)),
    };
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
