//! The commands of mod.cloner, with GNUWorld's replies.
//!
//! A command is the first word of the message, compared ASCII case-insensitively; an unknown one is ignored, as in
//! GNUWorld. Every reply is a NOTICE from the module's pseudo-user. The commands read the state the message came with
//! and act through a [`Net`]: in the module a [`CtxNet`] over its `Ctx`.
//!
//! LOADCLONES only queues the clones and JOIN `-d` and CYCLE only store their settings: the module's timers introduce,
//! join and cycle the clones from [`Clones`].

mod act;
pub mod clones;
mod help;
mod load;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bulk;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::time::Instant;

use rustworld_core::{Ctx, PacedId, Scope, SubmitError};
use rustworld_mesh::{Action, InboundMessage, SessionId, Source, State};
use rustworld_util::command::Tokens;
use rustworld_util::join::JoinRefusal;

pub use crate::commands::act::{join_clones, join_one};
pub use crate::commands::clones::{
    CloneSettings, Clones, Cycle, DelayedJoin, Followed, MAX_RETRIES, Reconciled,
};
pub use crate::commands::load::{grant_umodes, room};

/// What a command needs of the network: the state, the module's grant, replies to the sender, and acting as its
/// clones.
pub trait Net {
    /// The state the command reads.
    fn state(&self) -> &State;
    /// The scopes granted to the module.
    fn granted(&self) -> &BTreeSet<Scope>;
    /// The name of RustWorld's member in the network config.
    fn member_name(&self) -> &str;
    /// How many more pool users the network grant allows now, counting the users on their way of every module
    /// ([`rustworld_core::Ctx::pool_fit`]); 0 without a grant.
    fn pool_fit(&self) -> usize;
    /// Sends `text` to the sender as a NOTICE.
    fn reply(&mut self, text: &str);
    /// Submits `action` (a clone joining, parting or speaking); false when it was not accepted.
    fn act(&mut self, action: Action) -> bool;
    /// Quits clone `session` with `reason`; false when the core did not take the request.
    fn quit(&mut self, session: SessionId, reason: &str) -> bool;
    /// Submits `actions` (clones joining, parting or speaking, one each) as one batch, paced so that the host's queue
    /// takes them a few at a time; returns how many were taken, or [`Busy`] when the host cannot take a batch now. By
    /// default each goes through [`Net::act`].
    fn act_all(&mut self, actions: Vec<Action>) -> Result<usize, Busy> {
        Ok(actions.into_iter().filter(|a| self.act(a.clone())).count())
    }
    /// Quits the clones `sessions` with `reason` as one request; returns the sessions whose quit the core took. By
    /// default each goes through [`Net::quit`].
    fn quit_all(&mut self, sessions: Vec<SessionId>, reason: &str) -> Vec<SessionId> {
        sessions
            .into_iter()
            .filter(|s| self.quit(*s, reason))
            .collect()
    }
    /// The module's own pseudo-user, if it is on the network.
    fn own_session(&self) -> Option<SessionId> {
        None
    }
    /// A clone's join was skipped because the channel's join rules refuse it; counted in the module's metrics.
    fn join_skipped(&mut self, _refusal: &JoinRefusal) {}
    /// Whether a batch the module submitted ([`Net::act_all`]) is still being sent: a bulk command waits until it has
    /// ended, so that bulk commands in a row do not add up to a faster rate.
    fn bulk_running(&mut self) -> bool {
        false
    }
}

/// A batch the host could not take now ([`Net::act_all`]): its request queue, or the module's room for paced actions,
/// is full. Nothing was queued; the same batch may be tried again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

/// How many actions of a batch ([`Net::act_all`]) the host sends per [`BULK_INTERVAL`].
pub const BULK_BURST: u32 = 256;

/// The pause between two bursts of a batch.
pub const BULK_INTERVAL: Duration = rustworld_core::MIN_PACED_INTERVAL;

/// The reply to a bulk command while a batch is still being sent ([`Net::bulk_running`]).
pub const BULK_BUSY: &str = "A bulk action is still running; try again when it has finished.";

/// How long a batch may overrun its pace before it no longer counts as running: its `PacedDone` may have been lost.
pub const BULK_GRACE: Duration = Duration::from_secs(60);

/// The paced batches the module submitted that have not ended yet, each with the monotonic instant at which it is
/// given up on: its rounds at [`BULK_BURST`] per [`BULK_INTERVAL`], and [`BULK_GRACE`]. Only a batch's own
/// `NetEvent::PacedDone` ends it before then: the host delivers that event even across a resync (it is directed, not
/// part of the view).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InFlight {
    batches: BTreeMap<PacedId, Instant>,
}

impl InFlight {
    /// Batch `id` of `actions` actions was submitted at `now`.
    pub fn started(&mut self, id: PacedId, actions: usize, now: Instant) {
        let burst = usize::try_from(BULK_BURST).unwrap_or(usize::MAX);
        let rounds = u32::try_from(actions.div_ceil(burst)).unwrap_or(u32::MAX);
        let pace = BULK_INTERVAL
            .saturating_mul(rounds)
            .saturating_add(BULK_GRACE);
        let until = now.checked_add(pace).unwrap_or(now + BULK_GRACE);
        self.batches.insert(id, until);
    }

    /// Batch `id` ended; an unknown one is ignored.
    pub fn ended(&mut self, id: PacedId) {
        self.batches.remove(&id);
    }

    /// Whether a batch is running at `now`; one past its time is forgotten.
    pub fn running(&mut self, now: Instant) -> bool {
        self.batches.retain(|_, until| now < *until);
        !self.batches.is_empty()
    }
}

/// The clone `action` is taken as: the session joining, parting or speaking.
fn actor(action: &Action) -> Option<SessionId> {
    match action {
        Action::Join { session, .. } | Action::Part { session, .. } => Some(*session),
        Action::Message {
            source: Source::Pseudo(session),
            ..
        } => Some(*session),
        _ => None,
    }
}

/// A [`Net`] over the module's context, answering `msg` and reading `state`.
pub struct CtxNet<'a> {
    /// The module's context.
    pub ctx: &'a Ctx,
    /// The command being answered; `None` for the timer's work, which answers no one (a reply is only logged).
    pub msg: Option<&'a InboundMessage>,
    /// The state the command came with.
    pub state: &'a State,
    /// The batches in flight, which [`Net::act_all`] adds to; `None` where no batch is sent.
    pub in_flight: Option<&'a mut InFlight>,
}

impl Net for CtxNet<'_> {
    fn state(&self) -> &State {
        self.state
    }

    fn granted(&self) -> &BTreeSet<Scope> {
        self.ctx.granted()
    }

    fn member_name(&self) -> &str {
        self.ctx.member_name()
    }

    fn pool_fit(&self) -> usize {
        self.ctx.pool_fit()
    }

    fn reply(&mut self, text: &str) {
        let Some(msg) = self.msg else {
            tracing::debug!(instance = %self.ctx.instance(), "no one to reply to: {text}");
            return;
        };
        if let Err(e) = self.ctx.reply(msg, text) {
            tracing::warn!(instance = %self.ctx.instance(), "reply to {} failed: {e}", msg.from_nick);
        }
    }

    fn act(&mut self, action: Action) -> bool {
        match self.ctx.submit(action) {
            Ok(_) => true,
            Err(e) => {
                tracing::debug!(instance = %self.ctx.instance(), "clone action refused: {e}");
                false
            }
        }
    }

    fn quit(&mut self, session: SessionId, reason: &str) -> bool {
        match self.ctx.quit_user(session, reason) {
            Ok(()) => true,
            Err(e) => {
                tracing::debug!(instance = %self.ctx.instance(), "quitting clone {session} failed: {e}");
                false
            }
        }
    }

    /// A paced batch ([`Ctx::submit_paced`]): one request to the host, sent [`BULK_BURST`] per [`BULK_INTERVAL`].
    /// An action of a clone the core no longer holds is left out, so it does not refuse the whole batch.
    fn act_all(&mut self, actions: Vec<Action>) -> Result<usize, Busy> {
        let owned: BTreeSet<SessionId> = self.ctx.pool_users().into_iter().collect();
        let actions: Vec<Action> = actions
            .into_iter()
            .filter(|a| actor(a).is_some_and(|s| owned.contains(&s)))
            .collect();
        if actions.is_empty() {
            return Ok(0);
        }
        let n = actions.len();
        match self.ctx.submit_paced(actions, BULK_BURST, BULK_INTERVAL) {
            Ok(batch) => {
                if let Some(in_flight) = self.in_flight.as_deref_mut() {
                    in_flight.started(batch.id, n, Instant::now());
                }
                Ok(n)
            }
            Err(SubmitError::Busy) => {
                tracing::debug!(instance = %self.ctx.instance(), "{n} clone actions not taken: the host is busy");
                Err(Busy)
            }
            Err(e) => {
                tracing::warn!(instance = %self.ctx.instance(), "{n} clone actions refused: {e}");
                Ok(0)
            }
        }
    }

    /// One request for every quit ([`Ctx::quit_users`]); a clone the core no longer holds is left out.
    fn quit_all(&mut self, sessions: Vec<SessionId>, reason: &str) -> Vec<SessionId> {
        let owned: BTreeSet<SessionId> = self.ctx.pool_users().into_iter().collect();
        let sessions: Vec<SessionId> = sessions.into_iter().filter(|s| owned.contains(s)).collect();
        if sessions.is_empty() {
            return sessions;
        }
        match self.ctx.quit_users(sessions.clone(), reason) {
            Ok(()) => sessions,
            Err(e) => {
                tracing::warn!(instance = %self.ctx.instance(), "quitting {} clones failed: {e}", sessions.len());
                Vec::new()
            }
        }
    }

    fn own_session(&self) -> Option<SessionId> {
        self.ctx.my_pseudo()
    }

    fn join_skipped(&mut self, refusal: &JoinRefusal) {
        crate::metrics::join_skipped(self.ctx, refusal);
    }

    fn bulk_running(&mut self) -> bool {
        self.in_flight
            .as_deref_mut()
            .is_some_and(|f| f.running(Instant::now()))
    }
}

/// Runs the command `text` from a permitted sender against `clones`; `max_clones` bounds LOADCLONES.
pub fn run(clones: &mut Clones, max_clones: u16, net: &mut dyn Net, text: &str) {
    let st = Tokens::new(text);
    let Some(command) = st.upper(0) else {
        return;
    };
    match command.as_str() {
        "SHOWCOMMANDS" => help::showcommands(net),
        "HELP" => help::help(net, st.upper(1).as_deref().unwrap_or_default()),
        "LOADCLONES" => load::loadclones(clones, max_clones, net, &command, &st),
        "CYCLE" => load::cycle(clones, net, &command, &st),
        "JOIN" => act::join(clones, net, &command, &st),
        "PART" => act::part(clones, net, &command, &st),
        "KILLALL" | "QUITALL" => act::killall(clones, net, &st),
        "QUIT" => act::quit(clones, net, &command, &st),
        "SAYALL" | "MSGALL" => act::say(clones, net, &command, &st, act::Say::Message),
        "ACTALL" | "DOALL" | "DESCRIBEALL" => {
            act::say(clones, net, &command, &st, act::Say::Action)
        }
        "NOTICEALL" => act::say(clones, net, &command, &st, act::Say::Notice),
        _ => {}
    }
}

/// `name` with a leading `#` added when it has none (GNUWorld's `withChannelPrefix`).
pub fn with_channel_prefix(name: &str) -> String {
    if name.starts_with('#') {
        name.to_owned()
    } else {
        format!("#{name}")
    }
}

/// The count in `s`, which [`is_numeric`](rustworld_util::command::is_numeric) accepted. Only overflow fails to
/// parse; it reads as `usize::MAX`, more than any clone list or grant holds.
fn digits(s: &str) -> usize {
    s.parse().unwrap_or(usize::MAX)
}

/// `action` as a CTCP ACTION (`/me`).
pub fn action_text(action: &str) -> String {
    if action.is_empty() {
        "\u{1}ACTION\u{1}".to_owned()
    } else {
        format!("\u{1}ACTION {action}\u{1}")
    }
}
