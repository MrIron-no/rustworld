//! The commands that act as the clones: JOIN, PART, QUIT, KILLALL and the SAYALL family.

use rustworld_mesh::{Action, Channel, MsgKind, MsgTarget, SessionId, Source, State};
use rustworld_util::command::Tokens;
use rustworld_util::irc::casefold;
use rustworld_util::join::join_allowed;

use super::clones::{Clones, DelayedJoin};
use rustworld_util::command::is_numeric;

use super::{BULK_BUSY, Busy, Net, action_text, digits, with_channel_prefix};

/// Whether a bulk command must wait for the batch still being sent ([`Net::bulk_running`]); if so, says so.
fn bulk_refused(net: &mut dyn Net) -> bool {
    let running = net.bulk_running();
    if running {
        net.reply(BULK_BUSY);
    }
    running
}

/// The channel named `name` in `state`.
fn find_channel<'a>(state: &'a State, name: &str) -> Option<&'a Channel> {
    state.channels.get(&casefold(name))
}

/// Makes up to `n` of the clones join `channel`, in order, skipping each one already on it or that the channel's
/// join rules refuse (`rustworld_util::join::join_allowed`, each refusal reported to [`Net::join_skipped`]); stops
/// looking once `n` are found. The joins go as one batch ([`Net::act_all`]); returns how many were submitted, or
/// [`Busy`] when the host could not take the batch now.
pub fn join_clones(
    clones: &Clones,
    net: &mut dyn Net,
    n: usize,
    channel: &str,
) -> Result<usize, Busy> {
    let state = net.state();
    let Some(chan) = find_channel(state, channel) else {
        return Ok(0);
    };
    let hidden_host = ircu3_core::rules::settings(state).hidden_host.clone();
    let mut allowed = Vec::new();
    let mut refused = Vec::new();
    for session in clones.clones.iter().copied() {
        if allowed.len() == n {
            break;
        }
        let Some(user) = state.users.get(&session) else {
            continue;
        };
        match join_allowed(chan, user, Some(&hidden_host)) {
            Ok(()) => allowed.push(session),
            Err(refusal) => refused.push(refusal),
        }
    }
    let name = chan.name.clone();
    for refusal in &refused {
        net.join_skipped(refusal);
    }
    let joins = allowed
        .into_iter()
        .map(|session| Action::Join {
            session,
            channel: name.clone(),
        })
        .collect();
    net.act_all(joins)
}

/// Makes clone `session` join `channel` when it exists and its join rules allow the clone (a refusal is reported to
/// [`Net::join_skipped`]); true when the join was submitted.
pub fn join_one(net: &mut dyn Net, session: SessionId, channel: &str) -> bool {
    let state = net.state();
    let (Some(chan), Some(user)) = (find_channel(state, channel), state.users.get(&session)) else {
        return false;
    };
    let hidden_host = ircu3_core::rules::settings(state).hidden_host.clone();
    if let Err(refusal) = join_allowed(chan, user, Some(&hidden_host)) {
        net.join_skipped(&refusal);
        return false;
    }
    let name = chan.name.clone();
    net.act(Action::Join {
        session,
        channel: name,
    })
}

/// JOIN `<#channel> [n] [-d per-second]`.
pub(super) fn join(clones: &mut Clones, net: &mut dyn Net, command: &str, st: &Tokens<'_>) {
    let Some(name) = st.get(1) else {
        net.reply(&format!(
            "Usage: {command} <#channel> [# of clones] [-d # of clones per second]"
        ));
        return;
    };
    let Some(chan) = find_channel(net.state(), &with_channel_prefix(name)) else {
        net.reply("Unable to locate that channel.");
        return;
    };
    let channel = chan.name.clone();

    let mut total = 0;
    let mut per_second = 0;
    let mut pos = 2;
    if let Some(n) = st.get(pos).filter(|n| is_numeric(n)) {
        total = digits(n);
        pos += 1;
    }
    if st.get(pos).is_some_and(|d| d.eq_ignore_ascii_case("-d")) {
        per_second = st.get(pos + 1).and_then(|d| d.parse().ok()).unwrap_or(0);
    }
    if total == 0 || total > clones.clones.len() {
        total = clones.clones.len();
    }

    if per_second > 0 {
        if clones
            .delayed_join
            .as_ref()
            .is_some_and(|d| d.remaining > 0)
        {
            net.reply("Joining of clones ongoing. Please wait.");
            return;
        }
        clones.delayed_join = Some(DelayedJoin {
            channel,
            per_second,
            remaining: total,
            busy_rounds: 0,
        });
        net.reply(&format!(
            "Queuing {per_second} clones per second ({total} in total)."
        ));
        return;
    }

    if bulk_refused(net) {
        return;
    }
    match join_clones(clones, net, total, &channel) {
        Ok(joined) => net.reply(&format!("Done. {joined} clones joined.")),
        Err(Busy) => net.reply(BULK_BUSY),
    }
}

/// PART `<#channel> [n] [reason]`.
pub(super) fn part(clones: &mut Clones, net: &mut dyn Net, command: &str, st: &Tokens<'_>) {
    let Some(name) = st.get(1) else {
        net.reply(&format!(
            "Usage: {command} <#channel> [# of clones] [reason]"
        ));
        return;
    };
    let Some(chan) = find_channel(net.state(), &with_channel_prefix(name)) else {
        net.reply("Unable to locate that channel.");
        return;
    };
    let channel = chan.name.clone();
    let on: Vec<SessionId> = clones
        .clones
        .iter()
        .copied()
        .filter(|s| chan.members.contains_key(s))
        .collect();
    if bulk_refused(net) {
        return;
    }

    let mut n = 0;
    let mut pos_reason = 2;
    if let Some(arg) = st.get(2).filter(|a| is_numeric(a)) {
        n = digits(arg);
        pos_reason += 1;
    }
    if n < 1 {
        n = clones.clones.len();
    }
    let reason = st.rest(pos_reason).unwrap_or_default().to_owned();

    let parts = on
        .into_iter()
        .take(n)
        .map(|session| Action::Part {
            session,
            channel: channel.clone(),
            reason: reason.clone(),
        })
        .collect();
    match net.act_all(parts) {
        Ok(parted) => net.reply(&format!("Done. {parted} clones parted.")),
        Err(Busy) => net.reply(BULK_BUSY),
    }
}

/// Quits up to `n` clones, in order, with `reason`, as one request ([`Net::quit_all`]); returns how many the core
/// took.
fn quit_clones(clones: &mut Clones, net: &mut dyn Net, n: usize, reason: &str) -> usize {
    let picked: Vec<SessionId> = clones.clones.iter().copied().take(n).collect();
    let taken = net.quit_all(picked, reason);
    for session in &taken {
        clones.quitting(*session);
    }
    taken.len()
}

/// KILLALL or QUITALL `[reason]`.
pub(super) fn killall(clones: &mut Clones, net: &mut dyn Net, st: &Tokens<'_>) {
    let reason = st.rest(1).unwrap_or_default();
    let n = clones.clones.len();
    let quit = quit_clones(clones, net, n, reason);
    net.reply(&format!("Done. {quit} clones have been killed."));
}

/// QUIT `<n> [reason]`.
pub(super) fn quit(clones: &mut Clones, net: &mut dyn Net, command: &str, st: &Tokens<'_>) {
    let Some(n) = st.get(1).filter(|n| is_numeric(n)) else {
        net.reply(&format!("Usage: {command} <#> [reason]"));
        return;
    };
    let n = digits(n);
    if n < 1 || n > clones.clones.len() {
        net.reply("Invalid number of clones.");
        return;
    }
    let reason = st.rest(2).unwrap_or_default();
    let quit = quit_clones(clones, net, n, reason);
    net.reply(&format!("Done. {quit} clones have been killed."));
}

/// How the SAYALL family speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Say {
    /// SAYALL, MSGALL: a PRIVMSG.
    Message,
    /// ACTALL, DOALL, DESCRIBEALL: a CTCP ACTION.
    Action,
    /// NOTICEALL: a NOTICE.
    Notice,
}

/// SAYALL, MSGALL, ACTALL, DOALL, DESCRIBEALL or NOTICEALL `<#channel/nickname> <text>`: every clone sends the text
/// to the channel (a target starting with `#`) or the nick, as one batch ([`Net::act_all`]). A nick that is a service
/// ([`is_service`]) is refused.
pub(super) fn say(clones: &Clones, net: &mut dyn Net, command: &str, st: &Tokens<'_>, how: Say) {
    let (Some(target), Some(text)) = (st.get(1), st.rest(2)) else {
        let what = match how {
            Say::Message => "message",
            Say::Action => "action",
            Say::Notice => "notice",
        };
        net.reply(&format!("Usage: {command} <#channel/nickname> <{what}>"));
        return;
    };
    let state = net.state();
    let target = if target.starts_with('#') {
        match find_channel(state, target) {
            Some(chan) => MsgTarget::Channel(chan.name.clone()),
            None => {
                net.reply(&format!("Unable to find channel: {target}"));
                return;
            }
        }
    } else {
        match state.nicks.get(&casefold(target)) {
            Some(session) if is_service(clones, &*net, *session) => {
                net.reply(&format!(
                    "{target} is a service; clones do not message services."
                ));
                return;
            }
            Some(session) => MsgTarget::User(*session),
            None => {
                net.reply(&format!("Unable to find nick: {target}"));
                return;
            }
        }
    };
    if bulk_refused(net) {
        return;
    }
    let (kind, text) = match how {
        Say::Message => (MsgKind::Privmsg, text.to_owned()),
        Say::Action => (MsgKind::Privmsg, action_text(text)),
        Say::Notice => (MsgKind::Notice, text.to_owned()),
    };
    let messages = clones
        .clones
        .iter()
        .map(|session| Action::Message {
            source: Source::Pseudo(*session),
            target: target.clone(),
            kind: kind.clone(),
            text: text.clone(),
        })
        .collect();
    if net.act_all(messages) == Err(Busy) {
        net.reply(BULK_BUSY);
    }
}

/// Whether user `session` is one the clones must not message: the module's own pseudo-user, one of its clones, a
/// network service (`+k`) or any user of a service member. Clones are logged in to real-looking accounts, and a
/// service that trusts accounts would take their messages for those accounts' owners'.
fn is_service(clones: &Clones, net: &dyn Net, session: SessionId) -> bool {
    if net.own_session() == Some(session) || clones.clones.contains(&session) {
        return true;
    }
    let state = net.state();
    state.users.get(&session).is_some_and(|u| {
        u.umodes.chserv
            || state
                .network
                .as_ref()
                .is_some_and(|config| ircu3_core::service::is_service(config, u.owner.server))
    })
}
