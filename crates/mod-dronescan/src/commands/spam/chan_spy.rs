//! SPAM CHAN ENABLE/E, DISABLE, ADDSPY/AS and REMSPY/RS (`SPAMCommand.cc` 2111-2158, 2237-2340), at level 750
//! (checked by `chan::handle`).
//!
//! ENABLE and DISABLE act at once, as SET enabled does: a channel enabled is watched (the pseudo-user joins a
//! `joinasservice` one, any other gets a spy within five minutes or GNUWorld's warning), even when it already was; one
//! disabled is parted by its primary spy and its pending spy joins are cancelled. ADDSPY and REMSPY change the
//! channel's dedicated list only: as in GNUWorld, the spy in the channel stays until it next leaves.

use super::chan::{find, start_watching, stop_watching};
use super::{log_failure, lower, upper};
use crate::commands::{CommandCtx, Reply};
use crate::store::spies::SpyClient;

/// GNUWorld's `findSpyClientByNick` (`SPAMCommand.cc` 172-181): the first spy client, by id, named `nick` in any
/// ASCII case.
pub(super) fn find_spy_by_nick(cx: &CommandCtx<'_>, nick: &str) -> Option<SpyClient> {
    let nick = lower(nick);
    cx.store
        .spam()
        .spy_clients
        .iter()
        .find(|s| lower(&s.nick) == nick)
        .cloned()
}

/// ENABLE (E) or DISABLE `<#channel>` (`SPAMCommand.cc` 2111-2158).
pub(super) async fn enable(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let verb = upper(&st[2]);
    let enabling = verb != "DISABLE";
    let Some(name) = st.get(3) else {
        return vec![format!("Usage: SPAM CHAN {verb} <#channel>")];
    };
    let Some(mut c) = find(cx, name) else {
        return vec![format!("Channel '{name}' is not monitored.")];
    };
    c.enabled = enabling;
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_monitored(&c, &by).await {
        log_failure(cx, &format!("CHAN {verb}"), &e);
        return vec![format!("Failed to update monitored channel '{}'.", c.name)];
    }
    super::relink(cx);
    let mut out = Vec::new();
    if enabling {
        start_watching(cx, &c, &mut out);
    } else {
        stop_watching(cx, &c);
    }
    let done = if enabling { "enabled" } else { "disabled" };
    out.push(format!("Monitored channel '{}' {done}.", c.name));
    out
}

/// ADDSPY (AS) `<#channel> <nick>` (`SPAMCommand.cc` 2237-2284): the channel's name in lower case in the replies.
pub(super) async fn add_spy(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM CHAN ADDSPY <#channel> <nick>".to_owned()];
    }
    let name = lower(&st[3]);
    let Some(c) = find(cx, &name) else {
        return vec![format!("Channel '{name}' is not monitored.")];
    };
    let Some(spy) = find_spy_by_nick(cx, &st[4]) else {
        return vec![format!(
            "Spy client '{}' not found. Use SPAM SPYCLIENT LIST to see valid nicks.",
            st[4]
        )];
    };
    let listed = cx
        .store
        .spam()
        .channel_spies
        .iter()
        .any(|d| d.channel_id == c.id && d.spy_client_id == spy.id);
    if listed {
        return vec![format!(
            "Spy client '{}' is already allowed on '{}'.",
            spy.nick, c.name
        )];
    }
    if let Err(e) = cx.store.add_channel_spy(c.id, spy.id).await {
        log_failure(cx, "CHAN ADDSPY", &e);
        return vec![format!(
            "Failed to add spy client '{}' to '{}' (duplicate?).",
            spy.nick, c.name
        )];
    }
    vec![format!("Spy client '{}' added to '{}'.", spy.nick, c.name)]
}

/// REMSPY (RS) `<#channel> <nick>` (`SPAMCommand.cc` 2286-2340).
pub(super) async fn rem_spy(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM CHAN REMSPY <#channel> <nick>".to_owned()];
    }
    let name = lower(&st[3]);
    let Some(c) = find(cx, &name) else {
        return vec![format!("Channel '{name}' is not monitored.")];
    };
    let Some(spy) = find_spy_by_nick(cx, &st[4]) else {
        return vec![format!("Spy client '{}' not found.", st[4])];
    };
    match cx.store.remove_channel_spy(c.id, spy.id).await {
        Err(e) => {
            log_failure(cx, "CHAN REMSPY", &e);
            vec![format!(
                "Failed to remove spy client '{}' from '{}'.",
                spy.nick, c.name
            )]
        }
        Ok(false) => vec![format!(
            "Spy client '{}' was not in the allowed list for '{}'.",
            spy.nick, c.name
        )],
        Ok(true) => vec![format!(
            "Spy client '{}' removed from '{}'.",
            spy.nick, c.name
        )],
    }
}
