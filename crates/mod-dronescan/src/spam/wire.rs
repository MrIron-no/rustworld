//! The spam engine wired to the network: its inputs, the fires reported and acted on, the timers, and the
//! `joinasservice` channels the pseudo-user sits in.
//!
//! Inputs, only while RUNNING (GNUWorld's `currentState == RUN`), from users the state knows:
//!
//! - a channel PRIVMSG (`CHAN_PRIV`) or NOTICE (`CHAN_NOT`) the pseudo-user or a spy sees; a PRIVMSG starting with
//!   `\1` is a CTCP (`CTCP_CHAN`), checked as its first `\1`-delimited run (GNUWorld's `msg_P.cc` 229-265); a NOTICE
//!   is never a CTCP (`msg_O.cc` has no CTCP case). As GNUWorld's `msg_P.cc` 48-115 calls the bot's handler and each
//!   spy's: it is checked once when the pseudo-user is on the channel (`seen_by`; an empty `seen_by` counts as the
//!   pseudo-user), and once more for each spy on it that is the channel's primary, or every spy on it when the
//!   channel has no primary on the network (`isPrimarySpyClient` fails open, `dronescan.cc` 3536-3546);
//! - a PRIVMSG to the pseudo-user (`PRIVMSG`) from a client that is not an IRC operator (`dronescan.cc` 593), a CTCP
//!   to it (`CTCP_PRIV`, `dronescan.cc` 426) or a NOTICE to it (`NOTICE`, `dronescan.cc` 836), from anyone;
//! - a PRIVMSG, CTCP or NOTICE to a spy, from anyone, operators too (`OnFakePrivateMessage`, `OnFakeCTCP`,
//!   `OnFakePrivateNotice`, `dronescan.cc` 452-458, 773-779, 847-853);
//! - a part reason that is not empty (`PART`, `dronescan.cc` 577-587);
//! - the reason of a real quit (`QUIT`; a netsplit, merge or refused kill is no quit, `UserQuit::hinted` false, as
//!   GNUWorld posts no `EVT_QUIT` for them, msg_S.cc 95), not empty, once for each monitored channel the user was in
//!   (`dronescan.cc` 521-531), unless the user is or was one of the module's spies (GNUWorld's departing spy has no
//!   channels left to check, see [`Dronescan::spam_quit`]). The delivery of a quit carries
//!   the state after it, so the user, its channels and its operator status are read in the state of the module's
//!   previous network delivery ([`History`]). The module subscribes to every event that changes those (joins, parts,
//!   kicks, operator changes), so that state is the one just before the quit's update; only a part or kick in the
//!   same update as the quit is not seen (the core reports no part for a user who quits). A kill is not checked
//!   (GNUWorld's `OnKill` passes no reason).
//!
//! The detector the `[S]` line names (`dronescan.cc` 3365-3375) is the spy that saw the text, else the primary spy of
//! the text's channel, else the pseudo-user. A rule whose `report_source` is `SPYCLIENT` has that spy send the line
//! when it is in the console channel (`dronescan.cc` 3403-3409): the spy's message, split at 400 bytes, logged under
//! the console's excluded `log` sub-target so the core does not post it again.
//!
//! A fire ([`Dronescan::spam_fire`]) is reported, unless the rule is silent and has no enabled action: the `[S]` line
//! is a WARN record under the module's target, which the core posts to the console channel ([`crate::console`];
//! GNUWorld's `Message` to the console, `dronescan.cc` 3376-3412, whatever `consoleLevel` says); with the whole text it
//! goes to the module's log under `event` (GNUWorld's `dronescan-event.log`), kept out of the console channel. A line
//! too long for one post is several records (S55, [`crate::console::log`]). Its actions then run, at once for no
//! delay, else on a timer:
//!
//! - GLINE: queued on the phase 3 G-line queue on `*@<ip>`, or `<ident>@<ip>` when a GATEWAYIP exclusion names the
//!   address, with the action's length, reason and `prefix_auto` (`dronescan.cc` 3466-3472). The queue's timer sends
//!   it as a server-sourced G-line;
//! - KILL: a server-sourced kill of the actor's session, skipped when it has gone or is a channel service (`+k`,
//!   GNUWorld's `xClient::Kill`) (`dronescan.cc` 3483-3505).
//!
//! Delays run on timers (see `spam::timers`). Each action is logged under `action` (GNUWorld's `spam-action.log`). A
//! fire in a monitored channel records the rule and the time in the database (`last_triggered_*`), apart from the
//! module's task.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rustworld_core::{Ctx, StateSeq};
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MsgKind, MsgTarget, SessionId, Source, State,
};
use rustworld_util::irc::casefold;
use rustworld_util::text::split_lines;
use rustworld_util::time::now_unix_ms;
use tokio::time::Instant;

use super::graph::BadPattern;
use super::report::{ReportFields, Resolved, report_line, sanitize_for_log, sanitize_for_report};
use super::score::Actor;
use super::{Fire, Input, Outcome, target};
use crate::flood::gline::QueuedGline;
use crate::{Dronescan, RunState};

/// The engine's clock: unix seconds that follow tokio's clock from a wall-clock start, so tests can move it.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    wall_ms: u64,
    start: Instant,
}

impl Clock {
    /// A clock that reads the wall clock now.
    pub fn new() -> Clock {
        Clock {
            wall_ms: now_unix_ms(),
            start: Instant::now(),
        }
    }

    /// Now in unix ms.
    pub fn now_ms(&self) -> u64 {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.wall_ms.saturating_add(elapsed)
    }

    /// Now in unix seconds.
    pub fn now_secs(&self) -> i64 {
        i64::try_from(self.now_ms() / 1000).unwrap_or(i64::MAX)
    }
}

impl Default for Clock {
    fn default() -> Clock {
        Clock::new()
    }
}

/// The states of the last two network deliveries: a quit is read in the one before it.
#[derive(Debug, Default)]
pub struct History {
    current: Option<(StateSeq, Arc<State>)>,
    previous: Option<Arc<State>>,
}

impl History {
    /// Notes the state of a delivery; directed ones (no `seq`) and older ones change nothing.
    pub fn observe(&mut self, seq: Option<StateSeq>, state: &Arc<State>) {
        let Some(seq) = seq else {
            return;
        };
        if self.current.as_ref().is_some_and(|(s, _)| *s >= seq) {
            return;
        }
        if let Some((_, old)) = self.current.replace((seq, Arc::clone(state))) {
            self.previous = Some(old);
        }
    }

    /// The state before the latest one.
    pub fn previous(&self) -> Option<&Arc<State>> {
        self.previous.as_ref()
    }
}

/// An action waiting for its delay (GNUWorld's `PendingSpamAction`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Pending {
    /// The resolved action.
    pub action: Resolved,
    /// Who it is for, as they were.
    pub actor: Actor,
    /// The rule that fired.
    pub rule: String,
    /// The nick of the client that saw the text.
    pub detector: String,
    /// When it is due (unix ms).
    pub due_ms: u64,
}

/// The first `\1`-delimited run that is not empty: the CTCP's text (GNUWorld's `StringTokenizer` on `\1`).
pub fn ctcp_text(text: &str) -> Option<&str> {
    text.split('\u{1}').find(|t| !t.is_empty())
}

/// Logs what a load of the spam graph should tell: the patterns that did not compile (decision 1) and the rules whose
/// threshold is 0 or less (they fire on every text in scope, as in GNUWorld).
pub fn log_load_warnings(ctx: &Ctx, spam: &super::Spam, bad: &[BadPattern]) {
    for b in bad {
        warn_bad_pattern(ctx, b);
    }
    for (name, threshold) in spam.non_positive_thresholds() {
        warn_threshold(ctx, name, threshold);
    }
}

/// Logs that a pattern does not compile (decision 1).
pub fn warn_bad_pattern(ctx: &Ctx, b: &BadPattern) {
    let text = format!(
        "spam event {}: {} does not compile and matches nothing: {}",
        b.event, b.field, b.error
    );
    crate::console::log_only(ctx, tracing::Level::WARN, &text);
}

/// Logs that the rule `name` has a threshold of 0 or less.
pub fn warn_threshold(ctx: &Ctx, name: &str, threshold: i32) {
    let text = format!(
        "spam rule {name} has threshold {threshold}: it fires on every text in its scope, whether anything matched or not"
    );
    crate::console::log_only(ctx, tracing::Level::WARN, &text);
}

impl Dronescan {
    /// The pseudo-user's nick (GNUWorld's `getInstance()->getNickName()`), or the configured one while it is away.
    fn bot_nick(&self, ctx: &Ctx) -> String {
        ctx.my_pseudo()
            .and_then(|me| ctx.snapshot().users.get(&me).map(|u| u.nick.clone()))
            .unwrap_or_else(|| self.config.nick.clone())
    }

    /// The monitored channels `session` is in, by their names in `net`, `, ` separated (GNUWorld's
    /// `monitoredChannelNamesForClient`, `dronescan.cc` 3056-3072), in the order of their casefolded names.
    fn monitored_channels_of(&self, net: &State, session: SessionId) -> Vec<String> {
        let Some(user) = net.users.get(&session) else {
            return Vec::new();
        };
        user.channels
            .iter()
            .filter_map(|key| net.channels.get(key))
            .filter(|c| self.spam.graph.monitored(&c.name).is_some())
            .map(|c| c.name.clone())
            .collect()
    }

    /// Checks `text` from `session` (in `net`) for `channel`'s source `bit`, seen by the spy `spy` (or the
    /// pseudo-user), and acts on what fires.
    #[allow(clippy::too_many_arguments)]
    fn spam_check(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        text: &str,
        bit: i32,
        channel: Option<&str>,
        spy: Option<SessionId>,
    ) {
        if self.state != RunState::Run {
            return;
        }
        let Some(user) = net.users.get(&session) else {
            return;
        };
        let display_channels = match channel {
            Some(c) => c.to_owned(),
            None => self.monitored_channels_of(net, session).join(", "),
        };
        let input = Input {
            actor: Actor::of(session, user),
            oper: user.oper.is_some(),
            text,
            target: bit,
            channel,
            display_channels,
        };
        let outcome = self.spam.process_text(&input, self.spam_clock.now_secs());
        self.spam_outcome(ctx, outcome, spy);
    }

    /// A message the module received: checked as the module documentation says.
    pub(crate) fn spam_message(&mut self, ctx: &Ctx, net: &State, msg: &InboundMessage) {
        let ctcp = msg.kind == MsgKind::Privmsg && msg.text.starts_with('\u{1}');
        match &msg.target {
            InboundTarget::Channel(name) => {
                let name = net
                    .channels
                    .get(&casefold(name))
                    .map_or(name.as_str(), |c| c.name.as_str())
                    .to_owned();
                let (bit, text) = match (&msg.kind, ctcp) {
                    (MsgKind::Privmsg, true) => (target::CTCP_CHAN, ctcp_text(&msg.text)),
                    (MsgKind::Privmsg, false) => (target::CHAN_PRIV, Some(msg.text.as_str())),
                    (MsgKind::Notice | MsgKind::Wallchops, _) => {
                        (target::CHAN_NOT, Some(msg.text.as_str()))
                    }
                };
                let Some(text) = text else {
                    return;
                };
                let bot_sees = msg.seen_by.is_empty()
                    || ctx.my_pseudo().is_some_and(|me| msg.seen_by.contains(&me));
                if bot_sees {
                    self.spam_check(ctx, net, msg.from, text, bit, Some(&name), None);
                }
                for spy in &msg.seen_by {
                    if self.spies.id_of(*spy).is_some() && self.spies.is_primary(*spy, &name) {
                        self.spam_check(ctx, net, msg.from, text, bit, Some(&name), Some(*spy));
                    }
                }
            }
            InboundTarget::Pseudo(spy) if self.spies.owns(*spy) => {
                let (bit, text) = match (&msg.kind, ctcp) {
                    (MsgKind::Privmsg, true) => (target::CTCP_PRIV, ctcp_text(&msg.text)),
                    (MsgKind::Privmsg, false) => (target::PRIVMSG, Some(msg.text.as_str())),
                    (MsgKind::Notice | MsgKind::Wallchops, _) => {
                        (target::NOTICE, Some(msg.text.as_str()))
                    }
                };
                if let Some(text) = text {
                    self.spam_check(ctx, net, msg.from, text, bit, None, Some(*spy));
                }
            }
            InboundTarget::Pseudo(_) => {
                let (bit, text) = match (&msg.kind, ctcp) {
                    (MsgKind::Privmsg, true) => (target::CTCP_PRIV, ctcp_text(&msg.text)),
                    (MsgKind::Privmsg, false) => {
                        let oper = net.users.get(&msg.from).is_some_and(|u| u.oper.is_some());
                        (target::PRIVMSG, (!oper).then_some(msg.text.as_str()))
                    }
                    (MsgKind::Notice | MsgKind::Wallchops, _) => {
                        (target::NOTICE, Some(msg.text.as_str()))
                    }
                };
                if let Some(text) = text {
                    self.spam_check(ctx, net, msg.from, text, bit, None, None);
                }
            }
            InboundTarget::Stealth(_) => {}
        }
    }

    /// `session` parted `channel` with `reason`.
    pub(crate) fn spam_part(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        session: SessionId,
        reason: &str,
    ) {
        if reason.is_empty() {
            return;
        }
        let name = net
            .channels
            .get(&casefold(channel))
            .map_or(channel, |c| c.name.as_str())
            .to_owned();
        self.spam_check(ctx, net, session, reason, target::PART, Some(&name), None);
    }

    /// `session` quit with `reason`: a real quit (`hinted`; a netsplit or a refused kill is none, and GNUWorld posts
    /// no `EVT_QUIT` for them, msg_S.cc 95) is checked for each monitored channel the user was in just before it,
    /// unless the user is or was a spy. GNUWorld scores nothing for a spy either way: `xServer::DetachClient`
    /// (`server.cc` 2763) calls `Network->removeClient`, which clears the client's channels (`Network.cc` 333-362),
    /// before `postQuit` (`server.cc` 2777), so `dronescan.cc` 521-531 sees no channel; the `isSpyClient` test at 524
    /// is moot.
    pub(crate) fn spam_quit(&mut self, ctx: &Ctx, session: SessionId, reason: &str, hinted: bool) {
        if !hinted
            || reason.is_empty()
            || self.state != RunState::Run
            || self.spies.was_spy(session)
        {
            return;
        }
        let Some(before) = self.history.previous().cloned() else {
            return;
        };
        for name in self.monitored_channels_of(&before, session) {
            self.spam_check(
                ctx,
                &before,
                session,
                reason,
                target::QUIT,
                Some(&name),
                None,
            );
        }
    }

    /// Counts what `outcome` matched and acts on its fires, seen by the spy `spy` (or the pseudo-user).
    fn spam_outcome(&mut self, ctx: &Ctx, outcome: Outcome, spy: Option<SessionId>) {
        if outcome.capped {
            self.spam_cap_bit(ctx);
        }
        for kind in outcome.matches {
            crate::metrics::spam_match(ctx, kind);
        }
        for fire in outcome.fires {
            self.spam_fire(ctx, fire, spy);
        }
    }

    /// A rule fired on a text the spy `spy` (or the pseudo-user) saw: report it, record it in its channel and run its
    /// actions (see the module documentation).
    pub(crate) fn spam_fire(&mut self, ctx: &Ctx, fire: Fire, spy: Option<SessionId>) {
        crate::metrics::spam_rule_fire(ctx);
        let net = ctx.snapshot();
        let witness = spy.or_else(|| fire.channel.as_deref().and_then(|c| self.spies.primary(c)));
        let detector = witness
            .and_then(|s| net.users.get(&s).map(|u| u.nick.clone()))
            .unwrap_or_else(|| self.bot_nick(ctx));
        let in_console = |s: SessionId| {
            net.channels
                .get(&casefold(&self.config.console_channel))
                .is_some_and(|c| c.members.contains_key(&s))
        };
        let spy_source = witness.filter(|&s| fire.report_spy && in_console(s));
        if !fire.silent || !fire.actions.is_empty() {
            let fields = ReportFields {
                rule: &fire.rule,
                nick: &fire.actor.nick,
                user: &fire.actor.user,
                host: &fire.actor.host,
                ip: &fire.actor.ip_text,
                channels: &fire.display_channels,
                detected_by: &detector,
            };
            let console = report_line(
                &fields,
                &sanitize_for_report(&fire.trigger_text),
                &fire.actions,
            );
            let full = report_line(
                &fields,
                &sanitize_for_log(&fire.trigger_text),
                &fire.actions,
            );
            ctx.log_event(tracing::Level::INFO, Some("event"), &full);
            match spy_source {
                // The spy's own message (GNUWorld's FakeMessage), split as every console line is; logged off the
                // console so the core does not post it a second time.
                Some(spy) => {
                    for line in split_lines(vec![console.clone()]) {
                        let to = MsgTarget::Channel(self.config.console_channel.clone());
                        if let Err(e) = ctx.privmsg(Source::Pseudo(spy), to, &line) {
                            let text = format!("spam report not sent by the spy: {e}");
                            crate::console::log_only(ctx, tracing::Level::WARN, &text);
                            break;
                        }
                    }
                    crate::console::log_only(ctx, tracing::Level::WARN, &console);
                }
                // The pseudo-user's line, through the console channel's log sink (crate::console).
                None => crate::console::log(ctx, crate::console::ConsoleLevel::Warn, &console),
            }
        }
        if let (Some(id), Some(store)) = (fire.monitored_id, self.store.as_mut()) {
            let at = i64::try_from(self.spam_clock.now_ms()).unwrap_or(i64::MAX);
            let write = store.last_triggered(id, at, &fire.rule);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                if let Err(e) = write.await {
                    let text = format!("recording the last spam rule fired failed: {e}");
                    crate::console::log_only(&ctx, tracing::Level::WARN, &text);
                }
            });
        }
        let now_ms = self.spam_clock.now_ms();
        for action in fire.actions {
            let delay_ms = u64::try_from(action.delay)
                .unwrap_or(0)
                .saturating_mul(1000);
            let pending = Pending {
                action,
                actor: fire.actor.clone(),
                rule: fire.rule.clone(),
                detector: detector.clone(),
                due_ms: now_ms.saturating_add(delay_ms),
            };
            if pending.action.delay <= 0 {
                self.spam_execute(ctx, &pending);
            } else {
                self.spam_schedule(ctx, pending);
            }
        }
    }

    /// GNUWorld's `executeSpamAction` (`dronescan.cc` 3460-3506): one resolved action.
    pub(crate) fn spam_execute(&mut self, ctx: &Ctx, p: &Pending) {
        let a = &p.actor;
        let who = format!(
            "{}!{}@{} ({}) by {}",
            a.nick, a.user, a.host, a.ip_text, p.detector
        );
        match p.action.action_type.as_str() {
            "GLINE" => {
                let Some(ip) = a.ip else {
                    let text = format!(
                        "SPAM[GLINE] {who} - rule '{}' - no address to G-line, skipped",
                        p.rule
                    );
                    ctx.log_event(tracing::Level::WARN, Some("action"), &text);
                    crate::metrics::spam_action(ctx, "gline", "skipped");
                    return;
                };
                let user = if self.spam.gateway(&a.ip_text) {
                    a.user.clone()
                } else {
                    "*".to_owned()
                };
                let gline = QueuedGline {
                    user,
                    ip,
                    reason: p.action.reason.clone(),
                    length: Duration::from_secs(u64::try_from(p.action.duration).unwrap_or(0)),
                    prefix_auto: p.action.prefix_auto,
                };
                let text = format!(
                    "SPAM[GLINE] Queued GLINE for {who} - mask: {} - duration: {}s - rule '{}' - reason: {}",
                    gline.mask(),
                    p.action.duration,
                    p.rule,
                    sanitize_for_log(&p.action.reason)
                );
                self.floods.queue.push_always(gline);
                ctx.log_event(tracing::Level::INFO, Some("action"), &text);
                crate::metrics::glines_queued(ctx, 1);
                crate::metrics::queue_length(ctx, self.floods.queue.len());
                crate::metrics::spam_action(ctx, "gline", "done");
            }
            "KILL" => self.spam_kill(ctx, p, &who),
            _ => {}
        }
    }

    /// A KILL action: the actor's session killed by the server, unless it has gone or is a channel service.
    fn spam_kill(&mut self, ctx: &Ctx, p: &Pending, who: &str) {
        let net = ctx.snapshot();
        let Some(user) = net.users.get(&p.actor.session) else {
            let text = format!(
                "SPAM[KILL] {who} - rule '{}' - client no longer connected, skipped",
                p.rule
            );
            ctx.log_event(tracing::Level::INFO, Some("action"), &text);
            crate::metrics::spam_action(ctx, "kill", "skipped");
            return;
        };
        if user.umodes.chserv {
            let text = format!(
                "SPAM[KILL] {who} - rule '{}' - client is a channel service (+k), skipped",
                p.rule
            );
            ctx.log_event(tracing::Level::INFO, Some("action"), &text);
            crate::metrics::spam_action(ctx, "kill", "skipped");
            return;
        }
        let action = Action::Kill {
            source: Source::Server,
            target: p.actor.session,
            reason: p.action.reason.clone(),
        };
        match ctx.submit(action) {
            Ok(_) => {
                let text = format!(
                    "SPAM[KILL] Killed {who} - rule '{}' - reason: {}",
                    p.rule,
                    sanitize_for_log(&p.action.reason)
                );
                ctx.log_event(tracing::Level::INFO, Some("action"), &text);
                crate::metrics::spam_action(ctx, "kill", "done");
            }
            Err(e) => {
                let text = format!("SPAM[KILL] {who} - rule '{}' - not sent: {e}", p.rule);
                ctx.log_event(tracing::Level::ERROR, Some("action"), &text);
                crate::metrics::spam_action(ctx, "kill", "failed");
            }
        }
    }

    /// The pseudo-user landed: it joins the enabled `joinasservice` channels it is not in (GNUWorld's
    /// `BurstChannels`, `dronescan.cc` 407-414: a burst join with op and no modes), or plainly when the burst join is
    /// refused.
    pub(crate) fn join_service_channels(&self, ctx: &Ctx, net: &State) {
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        let channels: BTreeMap<String, String> = self
            .spam
            .graph
            .monitored
            .values()
            .filter(|c| c.enabled && c.joinasservice)
            .map(|c| (casefold(&c.name), c.name.clone()))
            .collect();
        for (key, name) in channels {
            if net
                .channels
                .get(&key)
                .is_some_and(|c| c.members.contains_key(&me))
            {
                continue;
            }
            join_service_channel(ctx, &name);
        }
    }
}

/// The pseudo-user joins the monitored channel `name` (GNUWorld's `JoinChannel`: a burst join with op and no modes),
/// or plainly when the burst join is refused. Nothing while it is off the network.
pub(crate) fn join_service_channel(ctx: &Ctx, name: &str) {
    let Some(me) = ctx.my_pseudo() else {
        return;
    };
    let burst = Action::BurstJoin {
        session: me,
        channel: name.to_owned(),
        ts: None,
        modes: String::new(),
        args: Vec::new(),
        op: true,
        voice: false,
    };
    if ctx.submit(burst).is_ok() {
        return;
    }
    if let Err(e) = ctx.submit(Action::Join {
        session: me,
        channel: name.to_owned(),
    }) {
        let text = format!("joining the monitored channel {name} failed: {e}");
        crate::console::log_only(ctx, tracing::Level::WARN, &text);
    }
}
