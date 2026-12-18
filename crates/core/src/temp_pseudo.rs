//! Temporary pseudo-users: a short-lived user that sends a few lines and quits.
//!
//! Some services speak under a name of their own for one moment only. GNUWorld's ANNOUNCE, for example, introduces a
//! user with a chosen nick, sends a global notice from it and quits it again. [`crate::Ctx::send_as_temp`] does that:
//! the module names the user ([`TempPseudo`]) and gives the lines and the quit reason; the **core** does the rest, like
//! it does for a module's long-lived pseudo-user (see [`crate::presence`]). A module never introduces a user itself.
//!
//! # Checks at the call
//!
//! `send_as_temp` returns an error at once, and nothing is sent, when:
//!
//! - the module's grant lacks `pseudo`, or a scope one of the lines needs as a message from a pseudo-user
//!   (`broadcast` for a broadcast line, see [`rustworld_mesh::Action::required_scope_name`]):
//!   [`TempError::NotAllowed`];
//! - there are no lines or more than [`MAX_TEMP_LINES`], or the nick, ident or host is malformed (an ident or host
//!   may not start with `:`): [`TempError::Invalid`];
//! - the nick matches none of the instance's temporary nick globs (declared by its manifest; ircu-style, RFC 1459
//!   casefolding; none declared means no nick is allowed), or it is the pseudo-user nick or a stealth name of another
//!   loaded module, whatever the state says: [`TempError::NotAllowed`]. The network's grant must allow the nick too;
//! - the nick (casefolded) is in use in the current state: [`TempError::NickInUse`];
//! - another temporary user of this module load is still active: [`TempError::Busy`];
//! - the instance's last accepted start was less than [`TEMP_COOLDOWN`] ago: [`TempError::RateLimited`] (the
//!   cooldown is per instance and outlives a reload).
//!
//! The lines, the real name and the quit reason are sanitised (CR, LF, NUL and the other C0 controls but the IRC
//! formatting codes become spaces, [`rustworld_util::text::sanitize`]).
//!
//! # What the core does
//!
//! 1. gets a fresh session from the mesh and introduces the user with user modes [`TEMP_UMODES`] and no channels;
//! 2. waits until the user is in the **state** (as it does before a pseudo-user joins its channels), at most
//!    [`TEMP_LAND_TIMEOUT`];
//! 3. sends each line as an `Action::Message` from that user, in order, and right behind them its `Quit`. A server
//!    delivers a message whose sender quits in the same batch of events, so the lines arrive also where the quit
//!    comes with them (or with the introduce);
//! 4. reports [`crate::NetEvent::TempDone`] to the module load that asked: `ok: true` once every line and the quit
//!    were submitted, otherwise `ok: false` with a reason (a line that could not be submitted does not stop the quit).
//!    A refused introduce (ircu3 checks the nick against the grant's `nicks` and the count against
//!    `max_pseudo_users`) gives the refusal reason, so the module can fall back to its own pseudo-user. The time-out
//!    (the user is quit anyway), link loss and a hot upgrade give `ok: false` too. The introduce's outcome, when it
//!    comes after the user is in the state, is swallowed like the lines' and the quit's.
//!
//! The temporary user is **not** the module's own pseudo-user: `my_pseudo()` never returns it, so the module cannot
//! act as it (a kick or message with it as `Source::Pseudo` is refused as not owned). The core's own messages from it
//! still pass the scope check, with the module's grant and the temporary session as the only owned one.
//!
//! `TempDone` is not delivered when the module load is gone (unloaded, reloaded or shut down while the user is active:
//! the user is quit and the report dropped), when the module's inbox is full (counted in `dropped`), or when the module
//! is paused for a hot upgrade (the freeze quits the user after pausing the modules, so it is never carried over,
//! and the report is lost with the paused load). The outcomes of the core's own actions for the user are never delivered to a
//! module.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};
use std::time::Duration;

use ircu3_core::rules::casefold_rfc1459;
use rustworld_mesh::{Action, ActionId, MsgKind, MsgTarget, PseudoSpec, SessionId, Source, State};
use rustworld_util::irc;
use rustworld_util::mask::glob_match;
use rustworld_util::text::sanitize;
use tokio::time::Instant;

use crate::ctx::SubmitError;
use crate::module::Presence;
use crate::scope::{self, Scope, ScopeError};

/// The most lines one temporary user may send.
pub const MAX_TEMP_LINES: usize = 20;
/// How long the core waits for the temporary user to be in the state.
pub const TEMP_LAND_TIMEOUT: Duration = Duration::from_secs(10);
/// User modes of a temporary user: invisible, and a network service (it cannot be kicked or killed).
pub const TEMP_UMODES: &str = "+ik";
/// At most one temporary user per instance starts within this time of the last accepted start.
pub const TEMP_COOLDOWN: Duration = Duration::from_secs(5);
/// At most this many core actions of temporary users await their (swallowed) outcome.
const MAX_CORE_PENDING: usize = 1024;

/// Identifies a [`crate::Ctx::send_as_temp`] call; unique across the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TempId(pub u64);

/// How a temporary user looks on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempPseudo {
    /// Nickname.
    pub nick: String,
    /// Ident (username).
    pub ident: String,
    /// Hostname.
    pub host: String,
    /// Real name (gecos).
    pub realname: String,
}

/// Why [`crate::Ctx::send_as_temp`] did not start a temporary user. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TempError {
    /// The module's grant does not allow it (missing `pseudo`, or a scope a line needs).
    #[error("temporary pseudo-user not allowed: {0}")]
    NotAllowed(String),
    /// The nick is in use in the current state (the latest live state, which a later correction may still change).
    #[error("temporary pseudo-user: nick in use")]
    NickInUse,
    /// Another temporary user of this module is still active.
    #[error("temporary pseudo-user: another one is still active")]
    Busy,
    /// The last accepted start of this instance was less than [`TEMP_COOLDOWN`] ago.
    #[error("temporary pseudo-user: rate-limited, retry after {retry_after:?}")]
    RateLimited {
        /// How long until the next start is allowed.
        retry_after: Duration,
    },
    /// A malformed nick, ident or host, or no lines or too many.
    #[error("temporary pseudo-user: {0}")]
    Invalid(String),
    /// The host's request queue is full, or the host is gone.
    #[error(transparent)]
    Host(SubmitError),
}

/// Clears a module load's "temporary user active" flag when dropped, so the flag follows the request's life: it is
/// cleared when the core is done with the user, and also when the request is dropped on the way (a stale load).
pub(crate) struct TempGuard(Arc<AtomicBool>);

impl TempGuard {
    /// Raises `flag`; `None` if it is up already.
    pub(crate) fn acquire(flag: &Arc<AtomicBool>) -> Option<TempGuard> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| TempGuard(Arc::clone(flag)))
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// A checked and sanitised temporary user on its way from a `Ctx` to the core actor.
pub struct TempRequest {
    pub(crate) id: TempId,
    pub(crate) spec: TempPseudo,
    pub(crate) lines: Vec<(MsgTarget, MsgKind, String)>,
    pub(crate) quit: String,
    /// Held for its `Drop`: clears the module load's busy flag.
    pub(crate) _guard: TempGuard,
}

impl fmt::Debug for TempRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TempRequest")
            .field("id", &self.id)
            .field("nick", &self.spec.nick)
            .field("lines", &self.lines.len())
            .finish_non_exhaustive()
    }
}

/// The scopes a line needs as a message from a pseudo-user.
fn line_scopes(target: &MsgTarget, kind: MsgKind) -> Result<Vec<Scope>, ScopeError> {
    scope::required(&message(SessionId(0), target.clone(), kind, String::new()))
}

fn message(session: SessionId, target: MsgTarget, kind: MsgKind, text: String) -> Action {
    Action::Message {
        source: Source::Pseudo(session),
        target,
        kind,
        text,
    }
}

/// State shared by every `Ctx` of the host: the names other modules' presences use, and each instance's last
/// accepted start. The core keeps the names up to date as presences are registered and dropped.
#[derive(Debug, Default)]
pub struct TempShared {
    /// Casefolded pseudo-user nick and stealth names, by instance.
    names: RwLock<BTreeMap<String, Vec<String>>>,
    /// The last accepted start, by instance.
    last_start: Mutex<BTreeMap<String, Instant>>,
}

impl TempShared {
    /// Records the names `presence` of `instance` uses (replacing any it had).
    pub(crate) fn set_presence(&self, instance: &str, presence: &Presence) {
        let names = match presence {
            Presence::Pseudo { nick, .. } => vec![casefold_rfc1459(nick)],
            Presence::Stealth { names } => names.iter().map(|n| casefold_rfc1459(n)).collect(),
            Presence::None => Vec::new(),
        };
        self.names
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(instance.to_owned(), names);
    }

    /// Forgets the names of `instance`'s presence.
    pub(crate) fn remove_presence(&self, instance: &str) {
        self.names
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(instance);
    }

    /// The instance other than `instance` whose presence uses `nick` (casefolded), if any.
    fn owner_of(&self, instance: &str, nick: &str) -> Option<String> {
        let folded = casefold_rfc1459(nick);
        self.names
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(owner, names)| owner.as_str() != instance && names.contains(&folded))
            .map(|(owner, _)| owner.clone())
    }

    /// How long until `instance` may start again; `None` if it may now.
    pub(crate) fn cooldown(&self, instance: &str) -> Option<Duration> {
        let last = *self
            .last_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(instance)?;
        let wait = (last + TEMP_COOLDOWN).saturating_duration_since(Instant::now());
        (!wait.is_zero()).then_some(wait)
    }

    /// Records an accepted start of `instance` now.
    pub(crate) fn started(&self, instance: &str) {
        self.last_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(instance.to_owned(), Instant::now());
    }
}

/// Checks the nick, ident and host of a user the core introduces for a module (an ident or host may not start with
/// `:`); the error names the first malformed one.
pub(crate) fn check_identity(nick: &str, ident: &str, host: &str) -> Result<(), String> {
    if !irc::valid_nick(nick) {
        return Err(format!("invalid nick {nick:?}"));
    }
    if !irc::valid_ident(ident) {
        return Err(format!("invalid ident {ident:?}"));
    }
    if !irc::valid_host(host) {
        return Err(format!("invalid host {host:?}"));
    }
    Ok(())
}

/// A checked request: the sanitised spec, lines and quit reason.
pub(crate) type Prepared = (TempPseudo, Vec<(MsgTarget, MsgKind, String)>, String);

/// The synchronous checks of `send_as_temp` (see the module docs) except `Busy` and `RateLimited`; returns the
/// sanitised spec, lines and quit reason. `temp_nicks` are the instance's allowed nick globs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    instance: &str,
    granted: &BTreeSet<Scope>,
    temp_nicks: &[String],
    shared: &TempShared,
    state: &State,
    spec: TempPseudo,
    lines: Vec<(MsgTarget, MsgKind, String)>,
    quit: String,
) -> Result<Prepared, TempError> {
    let not_granted = |scope: Scope| {
        TempError::NotAllowed(
            ScopeError::NotGranted {
                scope,
                instance: instance.to_owned(),
            }
            .to_string(),
        )
    };
    if !granted.contains(&Scope::Pseudo) {
        return Err(not_granted(Scope::Pseudo));
    }
    for (target, kind, _) in &lines {
        let scopes =
            line_scopes(target, kind.clone()).map_err(|e| TempError::NotAllowed(e.to_string()))?;
        if let Some(missing) = scopes.into_iter().find(|s| !granted.contains(s)) {
            return Err(not_granted(missing));
        }
    }
    if lines.is_empty() || lines.len() > MAX_TEMP_LINES {
        return Err(TempError::Invalid(format!(
            "{} lines (1 to {MAX_TEMP_LINES})",
            lines.len()
        )));
    }
    check_identity(&spec.nick, &spec.ident, &spec.host).map_err(TempError::Invalid)?;
    if !temp_nicks.iter().any(|p| glob_match(p, &spec.nick)) {
        return Err(TempError::NotAllowed("nick not in temp_nicks".to_owned()));
    }
    if let Some(owner) = shared.owner_of(instance, &spec.nick) {
        return Err(TempError::NotAllowed(format!(
            "nick is a pseudo-user nick or stealth name of module {owner}"
        )));
    }
    if state.nicks.contains_key(&casefold_rfc1459(&spec.nick)) {
        return Err(TempError::NickInUse);
    }
    let spec = TempPseudo {
        realname: sanitize(&spec.realname),
        ..spec
    };
    let lines = lines
        .into_iter()
        .map(|(target, kind, text)| (target, kind, sanitize(&text)))
        .collect();
    Ok((spec, lines, sanitize(&quit)))
}

/// One active temporary user, owned by the core actor.
#[derive(Debug)]
pub(crate) struct Active {
    /// The module instance that asked.
    pub(crate) instance: String,
    /// The module's grant, for the scope check of the core's messages.
    granted: BTreeSet<Scope>,
    pub(crate) request: TempRequest,
    /// Once assigned by the mesh.
    pub(crate) session: Option<SessionId>,
    /// The id of the submitted `Introduce`.
    introduce: Option<ActionId>,
    /// When the wait for the user to be in the state ends.
    deadline: Option<Instant>,
}

impl Active {
    /// The lines as messages from `session`, each scope-checked with the module's grant and `session` as the only
    /// owned pseudo-user.
    pub(crate) fn lines(&self, session: SessionId) -> Result<Vec<Action>, ScopeError> {
        let owns = |s: SessionId| s == session;
        let mut actions = Vec::with_capacity(self.request.lines.len());
        for (target, kind, text) in &self.request.lines {
            let action = message(session, target.clone(), kind.clone(), text.clone());
            scope::check(&self.instance, &self.granted, &owns, &action)?;
            actions.push(action);
        }
        Ok(actions)
    }
}

/// The active temporary users (at most one per module instance) and the core actions sent for them.
#[derive(Debug, Default)]
pub(crate) struct TempUsers {
    active: BTreeMap<String, Active>,
    /// Lines and quits sent for temporary users, whose outcomes are swallowed.
    core_actions: BTreeSet<ActionId>,
}

impl TempUsers {
    /// Starts tracking a request of `instance`; `false` (and the request is dropped) if the instance already has an
    /// active one.
    pub(crate) fn begin(
        &mut self,
        instance: &str,
        granted: BTreeSet<Scope>,
        request: TempRequest,
    ) -> bool {
        if self.active.contains_key(instance) {
            return false;
        }
        self.active.insert(
            instance.to_owned(),
            Active {
                instance: instance.to_owned(),
                granted,
                request,
                session: None,
                introduce: None,
                deadline: None,
            },
        );
        true
    }

    /// The mesh assigned `session`: returns the `Introduce` to submit and starts the [`TEMP_LAND_TIMEOUT`] wait.
    pub(crate) fn assigned(&mut self, instance: &str, session: SessionId) -> Option<Action> {
        let a = self.active.get_mut(instance)?;
        a.session = Some(session);
        a.deadline = Some(Instant::now() + TEMP_LAND_TIMEOUT);
        let spec = &a.request.spec;
        Some(Action::Introduce(PseudoSpec {
            tls: true,
            session,
            nick: spec.nick.clone(),
            ident: spec.ident.clone(),
            host: spec.host.clone(),
            realname: spec.realname.clone(),
            umodes: TEMP_UMODES.to_owned(),
            ip: None,
            account: None,
        }))
    }

    /// The `Introduce` of `instance`'s temporary user was submitted as `id`.
    pub(crate) fn introduce_sent(&mut self, instance: &str, id: ActionId) {
        if let Some(a) = self.active.get_mut(instance) {
            a.introduce = Some(id);
        }
    }

    /// If `id` is the `Introduce` of an active temporary user, its instance (the id is forgotten).
    pub(crate) fn take_introduce(&mut self, id: ActionId) -> Option<String> {
        let a = self.active.values_mut().find(|a| a.introduce == Some(id))?;
        a.introduce = None;
        Some(a.instance.clone())
    }

    /// Remembers a line or quit sent for a temporary user, so its outcome is swallowed.
    pub(crate) fn core_action(&mut self, id: ActionId) {
        self.core_actions.insert(id);
        while self.core_actions.len() > MAX_CORE_PENDING {
            self.core_actions.pop_first();
        }
    }

    /// Whether `id` is a line or quit of a temporary user (it is forgotten).
    pub(crate) fn take_core_action(&mut self, id: ActionId) -> bool {
        self.core_actions.remove(&id)
    }

    /// Forgets every core action id still awaiting its outcome (on link loss: the outcomes then go nowhere, as for any
    /// unknown id).
    pub(crate) fn clear_core_actions(&mut self) {
        self.core_actions.clear();
    }

    /// Stops tracking `instance`'s temporary user because its module load is gone; an `Introduce` still awaiting its
    /// outcome is swallowed like a line or quit.
    pub(crate) fn forget(&mut self, instance: &str) -> Option<Active> {
        let a = self.active.remove(instance)?;
        if let Some(id) = a.introduce {
            self.core_action(id);
        }
        Some(a)
    }

    /// Stops tracking `instance`'s temporary user.
    pub(crate) fn remove(&mut self, instance: &str) -> Option<Active> {
        self.active.remove(instance)
    }

    /// Stops tracking, and returns, every temporary user whose session is a user in `state`. The introduce's outcome,
    /// if it is still to come, is swallowed like a line's.
    pub(crate) fn landed(&mut self, state: &State) -> Vec<Active> {
        let mut landed =
            self.take_where(|a| a.session.is_some_and(|s| state.users.contains_key(&s)));
        for a in &mut landed {
            if let Some(id) = a.introduce.take() {
                self.core_action(id);
            }
        }
        landed
    }

    /// Stops tracking, and returns, every temporary user whose wait ended by `now`.
    pub(crate) fn expired(&mut self, now: Instant) -> Vec<Active> {
        self.take_where(|a| a.deadline.is_some_and(|d| d <= now))
    }

    /// Stops tracking, and returns, every temporary user.
    pub(crate) fn drain(&mut self) -> Vec<Active> {
        self.take_where(|_| true)
    }

    /// How many temporary users are active (none of them is in the state yet: a landed one is no longer tracked).
    pub(crate) fn active_count(&self) -> usize {
        self.active.len()
    }

    /// The earliest deadline of a wait.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.active.values().filter_map(|a| a.deadline).min()
    }

    fn take_where(&mut self, f: impl Fn(&Active) -> bool) -> Vec<Active> {
        let keys: Vec<String> = self
            .active
            .iter()
            .filter(|(_, a)| f(a))
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| self.active.remove(&k))
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    fn spec(nick: &str) -> TempPseudo {
        TempPseudo {
            nick: nick.into(),
            ident: "announce".into(),
            host: "services.test".into(),
            realname: "Real\r\nname".into(),
        }
    }

    fn line(text: &str) -> (MsgTarget, MsgKind, String) {
        (MsgTarget::User(SessionId(1)), MsgKind::Notice, text.into())
    }

    fn grant() -> BTreeSet<Scope> {
        BTreeSet::from([Scope::Pseudo])
    }

    /// `super::prepare` with every nick allowed and nothing reserved.
    fn prepare(
        instance: &str,
        granted: &BTreeSet<Scope>,
        state: &State,
        spec: TempPseudo,
        lines: Vec<(MsgTarget, MsgKind, String)>,
        quit: String,
    ) -> Result<Prepared, TempError> {
        super::prepare(
            instance,
            granted,
            &["*".to_owned()],
            &TempShared::default(),
            state,
            spec,
            lines,
            quit,
        )
    }

    #[test]
    fn prepare_allows_only_temp_nicks_globs_casefolded() {
        let p = |patterns: &[&str], nick: &str| {
            let patterns: Vec<String> = patterns.iter().map(|s| (*s).to_owned()).collect();
            super::prepare(
                "m",
                &grant(),
                &patterns,
                &TempShared::default(),
                &State::new(),
                spec(nick),
                vec![line("x")],
                "q".into(),
            )
        };
        let refused = Err(TempError::NotAllowed("nick not in temp_nicks".into()));
        assert_eq!(p(&[], "A"), refused);
        assert_eq!(p(&["B", "Ann*"], "A"), refused);
        assert!(p(&["B", "Ann*"], "aNNOUNCE").is_ok());
        assert!(p(&["x[1]"], "X{1}").is_ok());
    }

    #[test]
    fn prepare_refuses_other_modules_names() {
        let shared = TempShared::default();
        shared.set_presence(
            "other",
            &Presence::Pseudo {
                nick: "Other".into(),
                ident: "i".into(),
                host: "h".into(),
                realname: "r".into(),
                umodes: "+ik".into(),
                channels: vec![],
                join: Default::default(),
            },
        );
        shared.set_presence(
            "hidden",
            &Presence::Stealth {
                names: vec!["Hid[den".into()],
            },
        );
        shared.set_presence(
            "m",
            &Presence::Stealth {
                names: vec!["Mine".into()],
            },
        );
        let p = |nick: &str| {
            super::prepare(
                "m",
                &grant(),
                &["*".to_owned()],
                &shared,
                &State::new(),
                spec(nick),
                vec![line("x")],
                "q".into(),
            )
        };
        assert!(matches!(p("oTHER"), Err(TempError::NotAllowed(r)) if r.contains("other")));
        assert!(matches!(p("hid{DEN"), Err(TempError::NotAllowed(r)) if r.contains("hidden")));
        assert!(p("Mine").is_ok(), "its own names are not another module's");
        shared.remove_presence("other");
        assert!(p("Other").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn cooldown_counts_from_the_last_accepted_start_per_instance() {
        let shared = TempShared::default();
        assert_eq!(shared.cooldown("m"), None);
        shared.started("m");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(
            shared.cooldown("m"),
            Some(TEMP_COOLDOWN - Duration::from_secs(2))
        );
        assert_eq!(shared.cooldown("n"), None);
        tokio::time::advance(TEMP_COOLDOWN - Duration::from_secs(2)).await;
        assert_eq!(shared.cooldown("m"), None);
    }

    #[test]
    fn prepare_sanitises_lines_realname_and_quit() {
        let (spec, lines, quit) = prepare(
            "m",
            &grant(),
            &State::new(),
            spec("A"),
            vec![line("a\r\nb\0")],
            "bye\n".into(),
        )
        .unwrap();
        assert_eq!(spec.realname, "Real  name");
        assert_eq!(lines, vec![line("a  b ")]);
        assert_eq!(quit, "bye ");
    }

    #[test]
    fn prepare_checks_the_number_of_lines() {
        let p = |n: usize| {
            prepare(
                "m",
                &grant(),
                &State::new(),
                spec("A"),
                vec![line("x"); n],
                "q".into(),
            )
        };
        assert!(matches!(p(0), Err(TempError::Invalid(_))));
        assert!(p(1).is_ok());
        assert!(p(MAX_TEMP_LINES).is_ok());
        assert!(matches!(p(MAX_TEMP_LINES + 1), Err(TempError::Invalid(_))));
    }

    #[test]
    fn prepare_checks_nick_ident_and_host() {
        let p = |spec: TempPseudo| {
            prepare(
                "m",
                &grant(),
                &State::new(),
                spec,
                vec![line("x")],
                "q".into(),
            )
        };
        // The name rules themselves are tested in `rustworld_util::irc`; here, that each part is checked.
        assert!(matches!(p(spec("1abc")), Err(TempError::Invalid(_))));
        assert!(p(spec("[x]")).is_ok());
        let s = TempPseudo {
            ident: ":a".into(),
            ..spec("A")
        };
        assert!(matches!(p(s), Err(TempError::Invalid(_))));
        let s = TempPseudo {
            host: "a!b".into(),
            ..spec("A")
        };
        assert!(matches!(p(s), Err(TempError::Invalid(_))));
    }

    #[test]
    fn prepare_finds_a_nick_in_use_casefolded() {
        let state = StateBuilder::new().user(1, "a{", "u", "h", "0").build();
        let r = prepare(
            "m",
            &grant(),
            &state,
            spec("A["),
            vec![line("x")],
            "q".into(),
        );
        assert_eq!(r.unwrap_err(), TempError::NickInUse);
    }

    #[test]
    fn prepare_needs_pseudo_and_the_line_scopes() {
        let r = prepare(
            "m",
            &BTreeSet::new(),
            &State::new(),
            spec("A"),
            vec![line("x")],
            "q".into(),
        );
        assert_eq!(
            r.unwrap_err(),
            TempError::NotAllowed("scope: pseudo not granted to m".into())
        );
        let bc = (MsgTarget::Broadcast, MsgKind::Notice, "x".to_owned());
        let r = prepare(
            "m",
            &grant(),
            &State::new(),
            spec("A"),
            vec![bc.clone()],
            "q".into(),
        );
        assert_eq!(
            r.unwrap_err(),
            TempError::NotAllowed("scope: broadcast not granted to m".into())
        );
        let both = BTreeSet::from([Scope::Pseudo, Scope::Broadcast]);
        assert!(prepare("m", &both, &State::new(), spec("A"), vec![bc], "q".into()).is_ok());
    }

    #[test]
    fn guard_is_exclusive_and_released_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let g = TempGuard::acquire(&flag).unwrap();
        assert!(TempGuard::acquire(&flag).is_none());
        drop(g);
        assert!(TempGuard::acquire(&flag).is_some());
    }

    fn request(flag: &Arc<AtomicBool>, lines: Vec<(MsgTarget, MsgKind, String)>) -> TempRequest {
        TempRequest {
            id: TempId(1),
            spec: spec("A"),
            lines,
            quit: "q".into(),
            _guard: TempGuard::acquire(flag).unwrap(),
        }
    }

    #[test]
    fn tracker_runs_one_user_per_instance_through_its_life() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = TempUsers::default();
        assert!(t.begin("m", grant(), request(&flag, vec![line("x")])));
        let other = Arc::new(AtomicBool::new(false));
        assert!(!t.begin("m", grant(), request(&other, vec![])));
        assert!(t.next_deadline().is_none());

        let intro = t.assigned("m", SessionId(5)).unwrap();
        assert!(matches!(&intro, Action::Introduce(s) if s.umodes == TEMP_UMODES && s.nick == "A"));
        assert!(t.next_deadline().is_some());
        t.introduce_sent("m", ActionId(9));
        assert_eq!(t.take_introduce(ActionId(9)), Some("m".into()));
        assert_eq!(t.take_introduce(ActionId(9)), None);

        assert!(t.landed(&State::new()).is_empty());
        let state = StateBuilder::new().user(5, "A", "u", "h", "0").build();
        let mut landed = t.landed(&state);
        assert_eq!(landed.len(), 1);
        let a = landed.remove(0);
        assert_eq!(
            a.lines(SessionId(5)).unwrap(),
            vec![message(
                SessionId(5),
                MsgTarget::User(SessionId(1)),
                MsgKind::Notice,
                "x".into()
            )]
        );
        assert!(t.landed(&state).is_empty(), "taken once");
        assert!(flag.load(Ordering::Acquire));
        drop(a);
        assert!(
            !flag.load(Ordering::Acquire),
            "the guard is released with the user"
        );
    }

    /// An introduce outcome that comes after the user landed is swallowed, not taken for a refusal of the user.
    #[test]
    fn landed_swallows_a_late_introduce_outcome() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = TempUsers::default();
        assert!(t.begin("m", grant(), request(&flag, vec![line("x")])));
        t.assigned("m", SessionId(5));
        t.introduce_sent("m", ActionId(9));
        let state = StateBuilder::new().user(5, "A", "u", "h", "0").build();
        let a = t.landed(&state).remove(0);
        assert_eq!(a.session, Some(SessionId(5)));
        assert_eq!(t.take_introduce(ActionId(9)), None);
        assert!(t.take_core_action(ActionId(9)));
        assert!(t.drain().is_empty());
    }

    #[test]
    fn core_messages_are_scope_checked_with_the_grant() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = TempUsers::default();
        let bc = (MsgTarget::Broadcast, MsgKind::Notice, "x".to_owned());
        assert!(t.begin("m", grant(), request(&flag, vec![bc])));
        let a = t.remove("m").unwrap();
        assert!(matches!(
            a.lines(SessionId(5)),
            Err(ScopeError::NotGranted {
                scope: Scope::Broadcast,
                ..
            })
        ));
    }

    #[test]
    fn forget_swallows_the_introduce_outcome_and_clear_drops_pending_ids() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = TempUsers::default();
        assert!(t.begin("m", grant(), request(&flag, vec![line("x")])));
        t.assigned("m", SessionId(5));
        t.introduce_sent("m", ActionId(9));
        t.core_action(ActionId(3));
        assert!(t.forget("m").is_some());
        assert_eq!(t.take_introduce(ActionId(9)), None);
        assert!(
            t.take_core_action(ActionId(9)),
            "the introduce outcome is swallowed"
        );
        t.clear_core_actions();
        assert!(!t.take_core_action(ActionId(3)));
    }

    #[tokio::test(start_paused = true)]
    async fn expired_after_the_timeout() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = TempUsers::default();
        assert!(t.begin("m", grant(), request(&flag, vec![line("x")])));
        t.assigned("m", SessionId(5));
        assert!(t.expired(Instant::now()).is_empty());
        tokio::time::advance(TEMP_LAND_TIMEOUT).await;
        assert_eq!(t.expired(Instant::now()).len(), 1);
        assert!(t.drain().is_empty());
    }
}
