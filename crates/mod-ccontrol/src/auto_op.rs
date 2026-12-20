//! `auto_op`: GNUWorld's AutoOp, a remote oper on recognition.
//!
//! An oper whose `auto_op` flag is on, who is not suspended, is made an IRC operator when the module recognises one
//! of its clients that is not an operator yet: a user that connects with the oper's services account, a user whose
//! account changes to it, and every such user present at `Ready` and `Resync`. The module sends a server-sourced user
//! `OPMODE +o` ([`UserOpMode::Oper`], scope `user.opmode`) with the class `[oper_classes]` names for the oper's level
//! (see [`crate::config`]), or [`crate::config::FALLBACK_OPER_CLASS`] for a level without an entry, which the grant
//! lists first.
//!
//! # Whose operator status it touches
//!
//! Only the users it opered itself. The network records where an operator grant came from: a grant of this member
//! (`OperGrant::ServiceMember` by this member's server) is this module's, any other (`OPER`, a services login,
//! another service member) is left alone. Until the network shows the grant, the module goes by the sessions it asked
//! to oper; when the network config does not name this member, that record is all it has.
//!
//! For those users it follows the oper table and the user's account:
//!
//! - the level changed (MODUSER `-uf`): the user is re-classed with another `+o` (no message to the user);
//! - the account changed away from the oper's or was logged out, the oper was removed (REMUSER) or suspended, or its
//!   `auto_op` was switched off: the user is deopered (`-o`, [`UserOpMode::Deoper`]).
//!
//! A user who drops the operator status (its own `MODE -o`, or another service's `-o`) is forgotten, and opered again
//! only at the next recognition. Switching `auto_op` on, or lifting a suspension, opers nobody at once either: as in
//! GNUWorld, the flag acts when a client is recognised.
//!
//! # Outcomes and logging
//!
//! A confirmed `+o`, re-class or `-o` is logged to the module's log target (the msgchan) at INFO, as GNUWorld's
//! `REMOTE OPER` line. A refusal (a class the grant does not list: `operator class not granted`) is logged at WARN
//! once per class and reason, not once per user, and that session is not asked again for that class until its level's
//! class changes or it reconnects.
//!
//! One act is in flight per session; a change meanwhile is acted on when its outcome comes (the session is looked at
//! again after every outcome but a refused `-o`). An act that times out is forgotten and the session looked at again,
//! so a `+o` or `-o` still wanted is sent again. A confirmed `-o` is not sent again while the network has yet to show
//! the user without the status (until its `OperChange`, or a `Resync` that still shows the status).
//!
//! # When it is inert
//!
//! The feature needs the `user.opmode` scope (the module declares it; an old `scopes` key of its `[[module]]` entry
//! can leave it out) and, in the signed network config,
//! a grant for this member with `user.opmode` and at least one of `oper_classes`. Without them it sends nothing; the
//! first time this is noticed while some oper has `auto_op` on, it logs one WARN saying what is missing.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::oper::OperGrant;
use ircu3_core::service::{Scope as GrantScope, ServiceGrant};
use rustworld_core::{Ctx, NetEvent, Scope};
use rustworld_mesh::{Action, ActionId, Outcome, ServerId, SessionId, State, User, UserOpMode};

use crate::access::{Level, suspended};
use crate::cmd_changline::{WantedOutcomes, lock_wanted};
use crate::config::Config;
use crate::store::{Identity, Snapshot};

/// What the oper table says about one oper, as far as `auto_op` cares.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OperView {
    level: i16,
    auto_op: bool,
    suspended: bool,
}

/// A session this module opered (or asked to oper).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    /// The class asked for; `None` for the grant's default.
    class: Option<String>,
    /// The account it was opered for.
    account: String,
}

/// An act awaiting its outcome.
#[derive(Debug, Clone)]
struct Sent {
    session: SessionId,
    /// The class of a `+o`; `None` for a `-o`.
    oper: Option<Option<String>>,
    /// What the session was tracked as before a re-class, to go back to if it is refused.
    before: Option<Tracked>,
    /// The log line once it is confirmed.
    line: String,
}

/// The network as `auto_op` reads it.
struct View<'a> {
    state: &'a State,
    /// This member's server id, when the network config names it.
    own: Option<ServerId>,
    /// This member's grant, when the network config has one.
    grant: Option<&'a ServiceGrant>,
}

impl<'a> View<'a> {
    fn new(ctx: &Ctx, state: &'a State) -> View<'a> {
        let me = ctx.member_name();
        let net = state.network.as_ref();
        View {
            state,
            own: net
                .and_then(|n| n.members.iter().find(|m| m.name.eq_ignore_ascii_case(me)))
                .map(|m| m.id),
            grant: net.and_then(|n| {
                n.services
                    .iter()
                    .find(|g| g.member.eq_ignore_ascii_case(me))
            }),
        }
    }

    /// The class an act naming `class` gives: `class` itself, or the grant's default for `None` (unknown without a
    /// grant).
    fn resolve(&self, class: Option<&str>) -> Option<String> {
        match class {
            Some(c) => Some(c.to_owned()),
            None => self.grant.and_then(|g| g.oper_classes.first().cloned()),
        }
    }
}

/// Why the feature cannot work, if it cannot.
fn inert_reason(ctx: &Ctx, view: &View<'_>) -> Option<String> {
    if !ctx.granted().contains(&Scope::UserOpmode) {
        return Some(
            "the instance is not granted the user.opmode scope (its [[module]] entry's old `scopes` key leaves it out)".to_owned(),
        );
    }
    // Without a network config the network decides.
    view.state.network.as_ref()?;
    let Some(grant) = view.grant else {
        return Some(format!(
            "the network config has no service grant for {}",
            ctx.member_name()
        ));
    };
    if !grant.has(GrantScope::UserOpmode) {
        return Some("the member's grant lacks the user.opmode scope".to_owned());
    }
    if grant.oper_classes.is_empty() {
        return Some("the member's grant lists no oper_classes".to_owned());
    }
    None
}

/// The class `user` should be an IRC operator of (`Some(None)`: the grant's default), or `None` when it should not be
/// one by this module.
fn wanted(config: &Config, tables: &Snapshot, user: &User, now: i64) -> Option<Option<String>> {
    let oper = tables.oper_of(user)?;
    if !oper.auto_op || suspended(oper, now) {
        return None;
    }
    let level = Level::from_i16(oper.level)?;
    Some(Some(config.oper_class(level).to_owned()))
}

/// Why a user of this module's no longer qualifies (for the log line).
fn why_not(tables: &Snapshot, user: &User, tracked: Option<&Tracked>, now: i64) -> &'static str {
    let Some(account) = user.account.as_deref() else {
        return "logged out";
    };
    if tracked.is_some_and(|t| !t.account.eq_ignore_ascii_case(account)) {
        return "account changed";
    }
    match tables.identify(user) {
        Identity::NoAccountId(_) => "account without an ID",
        Identity::OtherAccountId(_) => "another account ID",
        Identity::NotBound(_) => "no account ID stored",
        Identity::Oper(o) if suspended(o, now) => "suspended",
        Identity::Oper(_) => "auto_op off",
        Identity::NoOper => "no longer an oper",
    }
}

/// `nick!user@host` of `user`.
fn mask(user: &User) -> String {
    format!("{}!{}@{}", user.nick, user.ident, user.host)
}

/// The `auto_op` state of one module load.
#[derive(Debug, Default)]
pub(crate) struct AutoOp {
    /// The sessions this module opered or asked to oper.
    opered: BTreeMap<SessionId, Tracked>,
    /// Acts awaiting their outcome.
    sent: BTreeMap<ActionId, Sent>,
    /// Sessions whose `-o` was confirmed before the network showed the change (its `OperChange`): not deopered again
    /// meanwhile, as the state still shows this member's grant.
    deopered: BTreeSet<SessionId>,
    /// Sessions whose `+o` was refused, with the class asked for: not asked again for it.
    refused: BTreeMap<SessionId, Option<String>>,
    /// The refusals already logged.
    logged: BTreeSet<String>,
    /// The oper table at the last look.
    seen: Option<BTreeMap<String, OperView>>,
    /// Whether the inert warning was logged.
    warned: bool,
    /// The ids of [`Self::sent`], shared with the runner, which passes on only the outcomes waited for.
    wanted: WantedOutcomes,
}

impl AutoOp {
    /// An empty state whose acts' ids go into `wanted`, the set of outcomes the runner keeps for the module task.
    pub(crate) fn sharing(wanted: WantedOutcomes) -> AutoOp {
        AutoOp {
            wanted,
            ..AutoOp::default()
        }
    }

    /// Waits for the outcome of `id`.
    fn wait_for(&mut self, id: ActionId, sent: Sent) {
        lock_wanted(&self.wanted).insert(id);
        self.sent.insert(id, sent);
    }

    /// Acts on `event` (delivered with the network `state`), then on any change of the oper table `tables` since the
    /// last call. `now` is unix ms.
    pub(crate) fn handle(
        &mut self,
        ctx: &Ctx,
        config: &Config,
        tables: &Snapshot,
        state: &State,
        event: &NetEvent,
        now: i64,
    ) {
        let view = View::new(ctx, state);
        // A session whose act was answered: looked at again, as what it was waiting for may have changed meanwhile.
        let mut answered = None;
        match event {
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                self.forget(*session);
            }
            NetEvent::OperChange { session, oper } => {
                self.deopered.remove(session);
                // Its status is not this module's any more: dropped (`MODE -o`) or another's.
                let ours = state
                    .users
                    .get(session)
                    .is_some_and(|u| self.ours(&view, *session, u).is_some());
                if !*oper || !ours {
                    self.opered.remove(session);
                }
            }
            NetEvent::ActionOutcome { id, outcome } => {
                answered = self.on_outcome(ctx, *id, outcome);
            }
            _ => {}
        }
        let table_changed = self.note_tables(tables, now);
        let check_inert = table_changed
            || matches!(
                event,
                NetEvent::Ready | NetEvent::Resync | NetEvent::NetConfigChanged { .. }
            );
        if let Some(reason) = inert_reason(ctx, &view) {
            if check_inert && !self.warned && tables.opers.values().any(|o| o.auto_op) {
                self.warned = true;
                ctx.log_event(
                    tracing::Level::WARN,
                    None,
                    &format!("auto_op is inert: {reason}"),
                );
            }
            return;
        }
        if let Some(session) = answered {
            self.consider(ctx, config, tables, &view, session, now);
        }
        match event {
            NetEvent::Ready | NetEvent::Resync => {
                self.opered.retain(|s, _| state.users.contains_key(s));
                self.refused.retain(|s, _| state.users.contains_key(s));
                // A fresh state: a grant it still shows was not removed after all.
                self.deopered.clear();
                let mut sessions: BTreeSet<SessionId> = self.ours_all(&view).into_iter().collect();
                sessions.extend(
                    state
                        .users
                        .iter()
                        .filter(|(_, u)| u.account.is_some())
                        .map(|(s, _)| *s),
                );
                for session in sessions {
                    self.consider(ctx, config, tables, &view, session, now);
                }
                return;
            }
            NetEvent::UserConnected { session, .. } | NetEvent::AccountChange { session, .. } => {
                self.consider(ctx, config, tables, &view, *session, now);
            }
            _ => {}
        }
        if table_changed {
            for session in self.ours_all(&view) {
                self.consider(ctx, config, tables, &view, session, now);
            }
        }
    }

    /// Records the oper table; whether it changed since the last look (the first look is no change).
    fn note_tables(&mut self, tables: &Snapshot, now: i64) -> bool {
        let current: BTreeMap<String, OperView> = tables
            .opers
            .iter()
            .map(|(account, o)| {
                let v = OperView {
                    level: o.level,
                    auto_op: o.auto_op,
                    suspended: suspended(o, now),
                };
                (account.clone(), v)
            })
            .collect();
        match &self.seen {
            Some(seen) if *seen == current => false,
            Some(_) => {
                self.seen = Some(current);
                true
            }
            None => {
                self.seen = Some(current);
                false
            }
        }
    }

    /// The class of `user`'s operator grant when it is this module's, `None` when it is not (`Some(None)`: asked
    /// for, class unknown).
    fn ours(&self, view: &View<'_>, session: SessionId, user: &User) -> Option<Option<String>> {
        match &user.oper {
            Some(OperGrant::ServiceMember { class, by }) => {
                let mine = match view.own {
                    Some(own) => *by == own,
                    None => self.opered.contains_key(&session),
                };
                mine.then(|| Some(class.clone()))
            }
            Some(_) => None,
            // Asked for, not applied yet.
            None => self
                .opered
                .get(&session)
                .map(|t| view.resolve(t.class.as_deref())),
        }
    }

    /// Every session whose operator status is this module's.
    fn ours_all(&self, view: &View<'_>) -> Vec<SessionId> {
        let mut sessions: BTreeSet<SessionId> = self.opered.keys().copied().collect();
        sessions.extend(
            view.state
                .users
                .iter()
                .filter(|(s, u)| self.ours(view, **s, u).is_some())
                .map(|(s, _)| *s),
        );
        sessions.into_iter().collect()
    }

    /// Forgets a session that left.
    fn forget(&mut self, session: SessionId) {
        self.opered.remove(&session);
        self.deopered.remove(&session);
        self.refused.remove(&session);
    }

    /// Brings `session` in line: opers, re-classes or deopers it.
    fn consider(
        &mut self,
        ctx: &Ctx,
        config: &Config,
        tables: &Snapshot,
        view: &View<'_>,
        session: SessionId,
        now: i64,
    ) {
        let Some(user) = view.state.users.get(&session) else {
            self.forget(session);
            return;
        };
        // One act at a time per session: the next look follows its outcome.
        if self.sent.values().any(|s| s.session == session) {
            return;
        }
        let deopered = self.deopered.contains(&session);
        let want = wanted(config, tables, user, now);
        let ours = self.ours(view, session, user);
        // A class the network grant does not list would only be refused: say so once and ask nothing, rather than
        // fall back to the grant's default class, which may be a higher one. A user this module opered with another
        // class (a demotion to such a level) is deopered: keeping the old class could keep a higher one.
        if let (Some(Some(class)), Some(grant)) = (&want, view.grant)
            && !grant.oper_classes.iter().any(|c| c == class)
        {
            if ours.is_some() && !deopered {
                self.deoper(ctx, session, user, &format!("class {class} not granted"));
            }
            self.warn_once(
                ctx,
                &format!(
                    "auto_op: the network grant's oper_classes do not list {class}, the class some opers' level asks \
                     for: add it to the grant (`rustworld grant` prints it) or map the level in [oper_classes]"
                ),
            );
            return;
        }
        match (want, ours) {
            (Some(class), Some(current)) => {
                // Without the grant the default class is unknown: compare with the class asked for.
                let differs = match view.grant {
                    Some(_) => view.resolve(class.as_deref()) != current,
                    None => self.opered.get(&session).is_none_or(|t| t.class != class),
                };
                if differs && self.refused.get(&session) != Some(&class) {
                    self.oper(ctx, view, session, user, class, true);
                }
            }
            (Some(class), None) => {
                if user.oper.is_none() && self.refused.get(&session) != Some(&class) {
                    self.oper(ctx, view, session, user, class, false);
                }
            }
            (None, Some(_)) if !deopered => {
                let why = why_not(tables, user, self.opered.get(&session), now);
                self.deoper(ctx, session, user, why);
            }
            (None, Some(_)) | (None, None) => {}
        }
    }

    /// Sends `+o` with `class` for `session` (`reclass`: it is an operator of this module's already).
    fn oper(
        &mut self,
        ctx: &Ctx,
        view: &View<'_>,
        session: SessionId,
        user: &User,
        class: Option<String>,
        reclass: bool,
    ) {
        let account = user.account.clone().unwrap_or_default();
        let shown = view
            .resolve(class.as_deref())
            .unwrap_or_else(|| "the default class".to_owned());
        let line = if reclass {
            format!(
                "({account}) - {} - REMOTE OPER class changed to {shown}",
                mask(user)
            )
        } else {
            format!("({account}) - {} - REMOTE OPER (+o {shown})", mask(user))
        };
        let action = Action::UserOpMode {
            target: session,
            mode: UserOpMode::Oper {
                class: class.clone(),
            },
        };
        let tracked = Tracked {
            class: class.clone(),
            account,
        };
        match ctx.submit(action) {
            Ok(id) => {
                self.deopered.remove(&session);
                let before = self.opered.insert(session, tracked);
                let sent = Sent {
                    session,
                    oper: Some(class),
                    before,
                    line,
                };
                self.wait_for(id, sent);
            }
            Err(e) => self.warn_once(ctx, &format!("auto_op: +o {shown} not sent: {e}")),
        }
    }

    /// Sends `-o` for `session`, logged with `why`.
    fn deoper(&mut self, ctx: &Ctx, session: SessionId, user: &User, why: &str) {
        let account = self
            .opered
            .get(&session)
            .map(|t| t.account.clone())
            .or_else(|| user.account.clone())
            .unwrap_or_default();
        let line = format!("({account}) - {} - REMOTE DEOPER (-o): {why}", mask(user));
        let action = Action::UserOpMode {
            target: session,
            mode: UserOpMode::Deoper,
        };
        match ctx.submit(action) {
            Ok(id) => {
                let sent = Sent {
                    session,
                    oper: None,
                    before: None,
                    line,
                };
                self.wait_for(id, sent);
            }
            Err(e) => self.warn_once(ctx, &format!("auto_op: -o not sent: {e}")),
        }
    }

    /// The outcome of an act of this module's (others are ignored). Returns the session to look at again: every
    /// answered act's but a refused `-o`'s, which would only be refused again.
    fn on_outcome(&mut self, ctx: &Ctx, id: ActionId, outcome: &Outcome) -> Option<SessionId> {
        let sent = self.sent.remove(&id)?;
        lock_wanted(&self.wanted).remove(&id);
        match outcome {
            Outcome::Confirmed => {
                if sent.oper.is_none() {
                    self.opered.remove(&sent.session);
                    self.deopered.insert(sent.session);
                }
                ctx.log_event(tracing::Level::INFO, None, &sent.line);
                Some(sent.session)
            }
            Outcome::Refused(reason) => {
                let Some(class) = &sent.oper else {
                    self.warn_once(ctx, &format!("auto_op: -o refused: {reason}"));
                    return None;
                };
                self.refused.insert(sent.session, class.clone());
                let what = format!(
                    "+o {}",
                    class.as_deref().unwrap_or("with the default class")
                );
                let session = sent.session;
                self.restore(sent);
                self.warn_once(ctx, &format!("auto_op: {what} refused: {reason}"));
                Some(session)
            }
            Outcome::TimedOut => {
                self.warn_once(ctx, "auto_op: an OPMODE got no answer in time");
                let session = sent.session;
                // A `-o` leaves the session tracked, so it is sent again; a `+o` goes back to before it was asked.
                if sent.oper.is_some() {
                    self.restore(sent);
                }
                Some(session)
            }
        }
    }

    /// Undoes the tracking of an unanswered or refused `+o`: a re-class goes back to the grant it had, a first `+o`
    /// leaves no operator.
    fn restore(&mut self, sent: Sent) {
        match sent.before {
            Some(before) => {
                self.opered.insert(sent.session, before);
            }
            None => {
                self.opered.remove(&sent.session);
            }
        }
    }

    /// Logs `text` at WARN, the first time only.
    fn warn_once(&mut self, ctx: &Ctx, text: &str) {
        if self.logged.insert(text.to_owned()) {
            ctx.log_event(tracing::Level::WARN, None, text);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
