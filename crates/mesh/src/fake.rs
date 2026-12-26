//! The in-memory test and development backend (`backend = "fake"`): a [`MeshHandle`] with no network behind it.
//!
//! It implements the same contract as the ircu3 backend (see the crate docs), so the core, modules and tests run
//! against it unchanged. Nothing is replicated: the "network" is whatever [`FakeControl`] scripts, and every
//! submitted action is recorded and answered according to an [`OutcomePolicy`].
//!
//! [`FakeMesh::new`] spawns the backend task and returns the core's [`MeshHandle`] plus a [`FakeControl`] that
//! scripts the network side: link and loss, live states (incremental or rewound), snapshots, inbound messages and
//! queries, and the outcome policy for submitted actions.
//!
//! # Acts applied to the network
//!
//! A confirmed act that changes the network is applied to the live state as ircu3 would apply it, and the result is
//! sent as a `Live` (no hints, not full) right before the `Confirmed` outcome, the order ircu3 reports them in: the act
//! is in the state by the time its outcome arrives. `Introduce` adds the pseudo-user (owned by this member, with the
//! spec's nick, ident, host, real name and user modes, `+o` shown as an operator without an operator grant as ircu3's
//! `pseudo_oper`; a nick held by another user is refused) and `Quit` of a
//! pseudo-user introduced that way removes it. `Kill` removes the user, `Kick` the member, `Topic` sets the topic
//! (server-sourced acts are authored by the member's server name), `Gline` sets or changes a G-line (`active: None`
//! keeps the active state of an existing one), `GlineRemove` deactivates one (removal in IRC terms; the record expires
//! on its own), and `Jupe` sets a jupe while `Unjupe` deactivates one the same way. As in ircu3, killing or kicking a
//! user with user mode `+k` (a network service) is refused, and so is a G-line with an invalid mask. Confirmed
//! `Invite`s are recorded ([`FakeControl::invites`]). `UserOpMode` opers a user who is no operator with the class it
//! names or, naming none, the first class of this member's grant in the state's network config; the class must be
//! one of the grant's `oper_classes` and defined by the config (else `operator class not granted`). As in ircu3 the
//! grant is an `OperGrant::ServiceMember` by this member, which a later `Oper` re-classes, while an operator whose
//! grant came from elsewhere keeps it. It also deopers, or hides the host of a user with an account; it is refused
//! for a pseudo-user introduced here, and confirmed ones are recorded with the class as submitted
//! ([`FakeControl::user_opmodes`]). An act on a user or
//! channel that does not exist, and every other act, leaves the state alone.
//!
//! # Questions
//!
//! A confirmed `AccountLookup` is answered right after its outcome as [`FakeControl::script_account`] says
//! (unscripted: `Unavailable`); an `XQuery` as [`FakeControl::script_xquery`] and [`FakeControl::fail_xqueries`] say,
//! and one to a server with no script is refused. `XQueryDone`s are recorded ([`FakeControl::xqueries_done`]).
//!
//! # Never awaiting the core
//!
//! Every update goes through one outbox. If its pending buffer is empty, the update is `try_send`-ed; if the channel
//! is full, it is buffered. While the buffer is non-empty every new update is buffered too, so nothing overtakes it.
//! The backend task flushes the buffer, in order, whenever `Sender::reserve` gives it capacity. Control methods
//! therefore return at once and never wait for the core.
//!
//! While updates are buffered, live states are coalesced: a `Live` pushed while a buffered `Live` is pending (with no
//! `Linked`, `Lost` or `Snapshot` after it) replaces that one's state in place, appends its hints, ORs its `full` flag
//! into the pending one's and keeps the latest frontier (a `None` frontier keeps the pending one's). `Message`,
//! `Query`, `Outcome` and `Warning` are never dropped. The first coalescing of a congestion episode (until the
//! buffer drains) logs at WARN `rustworld::mesh`.
//!
//! **Ordering guarantee.** Updates other than `Live` are delivered exactly in the order they were emitted. `Live`s
//! are delivered in emission order, the concatenation of their hints is every hint in emission order, and a
//! delivered `Live` is `full` when any `Live` it absorbed was, so a consumer that applies the hints of a non-full
//! update to the previous state still reaches the new one. A coalesced `Live` keeps the queue slot of the earliest
//! `Live` it absorbed: updates emitted before that earliest `Live` are delivered before it; updates emitted between
//! the absorbed ones are delivered after it, i.e. each update is delivered after a state at least as new as
//! (possibly newer than) the one current when it was emitted, never an older one. `Linked`, `Lost` and `Snapshot`
//! are barriers: no `Live` is coalesced across them.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use ircu3_core::ids::{Generation, Incarnation, OriginId};
use tokio::sync::Notify;
use tokio::sync::mpsc::{self, error::TrySendError};

use ircu3_core::oper::OperGrant;
use ircu3_core::rules::{self, casefold_rfc1459};
use ircu3_core::state::{AccountMeta, Jupe, Topic, User, UserModes};

mod answers;

pub use answers::NO_POLICY_BACKEND;

use crate::types::{
    Action, ActionId, Event, InboundMessage, InboundQuery, MESH_CHANNEL_CAPACITY, MeshCommand,
    MeshHandle, MeshUpdate, Outcome, PseudoSpec, SERVER_SILENCE, ServerId, SessionId,
    SilenceChange, Source, Stamp, State, UserOpMode, gline_mask_kind, silence_refusal,
};

/// First pseudo-user session handed out by `MeshCommand::NewSession` (ircu3-service's `SESSION_BASE`).
pub const SESSION_BASE: u128 = 1 << 62;

/// How the fake answers `MeshCommand::Submit`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OutcomePolicy {
    /// Confirm every action (the default).
    #[default]
    ConfirmAll,
    /// Refuse, with `reason`, every action whose `Action::required_scope_name()` is `scope`; confirm the rest.
    RefuseScope {
        /// The scope name refused, e.g. `"gline"`.
        scope: String,
        /// The `Outcome::Refused` reason.
        reason: String,
    },
    /// Send no outcome for this action (the core sees a time-out); confirm the rest.
    TimeOut(ActionId),
}

impl OutcomePolicy {
    /// The outcome for `action`, or `None` to send none.
    fn decide(&self, id: ActionId, action: &Action) -> Option<Outcome> {
        match self {
            OutcomePolicy::ConfirmAll => Some(Outcome::Confirmed),
            OutcomePolicy::RefuseScope { scope, reason } => {
                if action.required_scope_name() == Some(scope.as_str()) {
                    Some(Outcome::Refused(reason.clone()))
                } else {
                    Some(Outcome::Confirmed)
                }
            }
            OutcomePolicy::TimeOut(t) => (*t != id).then_some(Outcome::Confirmed),
        }
    }
}

/// An `Action::Invite` the fake confirmed, as recorded by [`FakeControl::invites`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeInvite {
    /// Author.
    pub source: Source,
    /// Channel name, as submitted.
    pub channel: String,
    /// The user invited.
    pub target: SessionId,
}

/// An `Action::UserOpMode` the fake confirmed, as recorded by [`FakeControl::user_opmodes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeUserOpMode {
    /// The user.
    pub target: SessionId,
    /// The mode, as submitted (an `Oper` keeps the class it named, or `None`).
    pub mode: UserOpMode,
}

/// The fake backend's constructor.
pub struct FakeMesh;

impl FakeMesh {
    /// Starts a fake backend with channels of capacity `MESH_CHANNEL_CAPACITY`. Must be called within a tokio
    /// runtime (it spawns the backend task).
    #[allow(clippy::new_ret_no_self)] // A constructor returning the handle pair, not `Self`.
    pub fn new(member_name: impl Into<String>, member_id: ServerId) -> (MeshHandle, FakeControl) {
        Self::with_capacity(member_name, member_id, MESH_CHANNEL_CAPACITY)
    }

    /// As [`FakeMesh::new`], with both channels of capacity `capacity` (small values test congestion).
    ///
    /// # Panics
    /// If `capacity` is 0 (as `tokio::sync::mpsc::channel`).
    pub fn with_capacity(
        member_name: impl Into<String>,
        member_id: ServerId,
        capacity: usize,
    ) -> (MeshHandle, FakeControl) {
        let member_name = member_name.into();
        let (update_tx, update_rx) = mpsc::channel(capacity);
        let (command_tx, command_rx) = mpsc::channel(capacity);
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                outbox: Outbox {
                    tx: Some(update_tx.clone()),
                    pending: VecDeque::new(),
                    coalesce_at: None,
                    warned: false,
                },
                submitted: Vec::new(),
                pseudo: Vec::new(),
                land_pseudo: true,
                invites: Vec::new(),
                user_opmodes: Vec::new(),
                state: Arc::new(State::new()),
                stamp_n: 0,
                policy: OutcomePolicy::default(),
                scripts: answers::Scripts::default(),
            }),
            wake: Notify::new(),
            member_id,
            member_name: member_name.clone(),
        });
        tokio::spawn(run(shared.clone(), update_tx, command_rx));
        let handle = MeshHandle {
            updates: update_rx,
            commands: command_tx,
            member_name,
            member_id,
        };
        (handle, FakeControl { shared })
    }
}

/// Scripts the fake network. Cheap to clone; every method returns at once.
#[derive(Clone)]
pub struct FakeControl {
    shared: Arc<Shared>,
}

impl FakeControl {
    /// Sends `Linked`, then a `Snapshot` of the current state.
    pub fn link(&self) {
        let mut inner = self.shared.lock();
        let state = inner.state.clone();
        inner.emit(&self.shared, MeshUpdate::Linked);
        inner.emit(&self.shared, MeshUpdate::Snapshot { state });
    }

    /// Sends `Lost` and clears the pseudo-users: they leave the state too (without a `Live`), as the network drops a
    /// member's users when its link goes, so a later relink can introduce them again.
    pub fn lose(&self, reason: impl Into<String>) {
        let mut inner = self.shared.lock();
        let gone = std::mem::take(&mut inner.pseudo);
        if gone.iter().any(|s| inner.state.users.contains_key(s)) {
            let mut state = (*inner.state).clone();
            for session in gone {
                remove_user(&mut state, session);
            }
            inner.state = Arc::new(state);
        }
        inner.emit(
            &self.shared,
            MeshUpdate::Lost {
                reason: reason.into(),
            },
        );
    }

    /// An incremental change: makes `state` the current state and sends `Live` with `hints`, not full. The caller
    /// promises that `state` is the previous one with `hints` applied at the end.
    pub fn push_live(&self, state: State, hints: Vec<Event>) {
        self.shared
            .lock()
            .live(&self.shared, Arc::new(state), hints, false);
    }

    /// A rewind (or any change not described by `hints` alone): makes `state` the current state and sends `Live` with
    /// `hints` and `full` set.
    pub fn push_rewind(&self, state: State, hints: Vec<Event>) {
        self.shared
            .lock()
            .live(&self.shared, Arc::new(state), hints, true);
    }

    /// Makes `state` the current state and sends it as a `Snapshot`.
    pub fn snapshot(&self, state: State) {
        let mut inner = self.shared.lock();
        let state = Arc::new(state);
        inner.state = state.clone();
        inner.emit(&self.shared, MeshUpdate::Snapshot { state });
    }

    /// Sends an inbound message.
    pub fn deliver(&self, message: InboundMessage) {
        self.shared
            .lock()
            .emit(&self.shared, MeshUpdate::Message(message));
    }

    /// Sends an inbound query.
    pub fn query(&self, query: InboundQuery) {
        self.shared
            .lock()
            .emit(&self.shared, MeshUpdate::Query(query));
    }

    /// Whether a confirmed `Introduce` adds the pseudo-user to the state (the default). Off, introductions only
    /// track the session ([`FakeControl::pseudo_users`]) and the test scripts the user's arrival itself, e.g. to see
    /// what happens before it lands or when it never does.
    pub fn set_land_pseudo_users(&self, on: bool) {
        self.shared.lock().land_pseudo = on;
    }

    /// Sets how later submissions are answered.
    pub fn set_policy(&self, policy: OutcomePolicy) {
        self.shared.lock().policy = policy;
    }

    /// Every `Submit` received, in order.
    pub fn submitted(&self) -> Vec<(ActionId, Action)> {
        self.shared.lock().submitted.clone()
    }

    /// The pseudo-users introduced (confirmed `Introduce`) and not yet quit (confirmed `Quit`), killed
    /// (confirmed `Kill`) or lost, in introduction order.
    pub fn pseudo_users(&self) -> Vec<SessionId> {
        self.shared.lock().pseudo.clone()
    }

    /// Every confirmed `Action::Invite`, in order.
    pub fn invites(&self) -> Vec<FakeInvite> {
        self.shared.lock().invites.clone()
    }

    /// Every confirmed `Action::UserOpMode`, in order.
    pub fn user_opmodes(&self) -> Vec<FakeUserOpMode> {
        self.shared.lock().user_opmodes.clone()
    }

    /// `state` with this member's pseudo-users ([`Self::pseudo_users`]) as they are in the current state, without
    /// their channels: for a test that pushes a whole new state standing for changes elsewhere on the network. The
    /// core takes a pseudo-user missing from a pushed state for a killed one and introduces it again.
    pub fn with_own_users(&self, mut state: State) -> State {
        let inner = self.shared.lock();
        for session in &inner.pseudo {
            if state.users.contains_key(session) {
                continue;
            }
            if let Some(user) = inner.state.users.get(session) {
                let mut user = user.clone();
                user.channels.clear();
                state.nicks.insert(casefold_rfc1459(&user.nick), *session);
                state.users.insert(*session, user);
            }
        }
        state
    }

    /// The current state: the last one sent (`State::new()` until the first `push_live`, `push_rewind`, `snapshot`
    /// or applied act).
    pub fn state(&self) -> Arc<State> {
        self.shared.lock().state.clone()
    }
}

struct Shared {
    inner: Mutex<Inner>,
    /// Wakes the backend task when the outbox buffers an update.
    wake: Notify,
    member_id: ServerId,
    /// This member's server name: the author of server-sourced acts.
    member_name: String,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock cannot leave `Inner` half-updated in a way that matters to a test double.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stamp with sequence number `n` (the `lastmod` of acts the fake applies): `wall_ms = n` on this member's
    /// server, so stamps order by `n`.
    fn stamp(&self, n: u64) -> Stamp {
        Stamp {
            wall_ms: n,
            counter: 0,
            server: self.member_id,
            incarnation: Incarnation(1),
        }
    }
}

struct Inner {
    outbox: Outbox,
    submitted: Vec<(ActionId, Action)>,
    pseudo: Vec<SessionId>,
    /// Whether confirmed introductions add the pseudo-user to the state.
    land_pseudo: bool,
    invites: Vec<FakeInvite>,
    user_opmodes: Vec<FakeUserOpMode>,
    /// The current state: the last one sent.
    state: Arc<State>,
    /// Sequence number of the last stamp given to an applied act.
    stamp_n: u64,
    policy: OutcomePolicy,
    /// Scripted answers to account lookups and `XQUERY`s.
    scripts: answers::Scripts,
}

impl Inner {
    /// Makes `state` the current state and sends it as a `Live`.
    fn live(&mut self, shared: &Shared, state: Arc<State>, hints: Vec<Event>, full: bool) {
        self.state = state.clone();
        self.emit(
            shared,
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier: None,
            },
        );
    }

    fn emit(&mut self, shared: &Shared, update: MeshUpdate) {
        if self.outbox.push(update) {
            shared.wake.notify_one();
        }
    }
}

struct Outbox {
    /// `None` once the backend shut down or the core dropped its receiver.
    tx: Option<mpsc::Sender<MeshUpdate>>,
    /// Updates waiting for channel capacity, in order.
    pending: VecDeque<MeshUpdate>,
    /// Index in `pending` of the `Live` later ones coalesce into.
    coalesce_at: Option<usize>,
    /// The coalescing WARN was logged in this congestion episode.
    warned: bool,
}

impl Outbox {
    /// Sends or buffers `update`; returns whether it was buffered.
    fn push(&mut self, update: MeshUpdate) -> bool {
        let Some(tx) = &self.tx else { return false };
        let update = if self.pending.is_empty() {
            match tx.try_send(update) {
                Ok(()) => return false,
                Err(TrySendError::Full(u)) => u,
                Err(TrySendError::Closed(_)) => {
                    self.tx = None;
                    return false;
                }
            }
        } else {
            update
        };
        self.buffer(update);
        true
    }

    fn buffer(&mut self, update: MeshUpdate) {
        match update {
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            } => {
                if let Some(MeshUpdate::Live {
                    state: s,
                    hints: h,
                    full: f,
                    frontier: fr,
                }) = self.coalesce_at.and_then(|i| self.pending.get_mut(i))
                {
                    *s = state;
                    h.extend(hints);
                    *f |= full;
                    if frontier.is_some() {
                        *fr = frontier;
                    }
                    if !self.warned {
                        self.warned = true;
                        tracing::warn!(
                            target: "rustworld::mesh",
                            "update queue full, coalescing live states"
                        );
                    }
                    return;
                }
                self.coalesce_at = Some(self.pending.len());
                self.pending.push_back(MeshUpdate::Live {
                    state,
                    hints,
                    full,
                    frontier,
                });
            }
            barrier @ (MeshUpdate::Linked
            | MeshUpdate::Lost { .. }
            | MeshUpdate::Snapshot { .. }) => {
                self.coalesce_at = None;
                self.pending.push_back(barrier);
            }
            other => self.pending.push_back(other),
        }
    }

    /// Removes the front of the buffer.
    fn pop(&mut self) -> Option<MeshUpdate> {
        let u = self.pending.pop_front()?;
        self.coalesce_at = match self.coalesce_at {
            Some(0) | None => None,
            Some(i) => Some(i - 1),
        };
        if self.pending.is_empty() {
            self.warned = false;
        }
        Some(u)
    }

    /// Sends the front of the buffer with `permit`, then as many more as fit. The caller holds the lock, so no
    /// direct `try_send` can overtake a buffered update.
    fn flush(&mut self, permit: mpsc::Permit<'_, MeshUpdate>) {
        let Some(u) = self.pop() else { return };
        permit.send(u);
        let Some(tx) = self.tx.clone() else { return };
        while !self.pending.is_empty() {
            let Ok(p) = tx.try_reserve() else { break };
            if let Some(u) = self.pop() {
                p.send(u);
            }
        }
    }
}

/// The backend task: answers commands and flushes the outbox. Never awaits the core except through
/// `Sender::reserve` for buffered updates, which runs alongside command handling.
async fn run(
    shared: Arc<Shared>,
    tx: mpsc::Sender<MeshUpdate>,
    mut commands: mpsc::Receiver<MeshCommand>,
) {
    let mut next_session = SESSION_BASE;
    let mut shutting_down = false;
    loop {
        let has_pending = !shared.lock().outbox.pending.is_empty();
        if shutting_down && !has_pending {
            break;
        }
        tokio::select! {
            permit = tx.reserve(), if has_pending => match permit {
                Ok(permit) => shared.lock().outbox.flush(permit),
                Err(_) => break,
            },
            command = commands.recv(), if !shutting_down => match command {
                Some(MeshCommand::Submit { id, action }) => submit(&shared, id, action),
                Some(MeshCommand::XQueryDone { id }) => shared.lock().scripts.xquery_done(id),
                Some(MeshCommand::NewSession { reply }) => {
                    let _ = reply.send(SessionId(next_session));
                    next_session += 1;
                }
                Some(MeshCommand::Shutdown { reason }) => {
                    tracing::info!(target: "rustworld::mesh", %reason, "fake mesh shutting down");
                    shutting_down = true;
                }
                None => shutting_down = true,
            },
            () = shared.wake.notified() => {}
        }
    }
    // Close the update channel: drop the outbox's sender (later control calls are ignored) and ours.
    let mut inner = shared.lock();
    inner.outbox.tx = None;
    inner.outbox.pending.clear();
}

fn submit(shared: &Shared, id: ActionId, action: Action) {
    let mut inner = shared.lock();
    let mut outcome = inner.policy.decide(id, &action);
    let mut changed = None;
    if outcome == Some(Outcome::Confirmed) {
        // The stamp this act is recorded under, should it change the state.
        let stamp = shared.stamp(inner.stamp_n + 1);
        match apply(&inner, &action, shared, stamp) {
            Ok(state) => changed = state,
            Err(reason) => outcome = Some(Outcome::Refused(reason)),
        }
    }
    if outcome == Some(Outcome::Confirmed) {
        match &action {
            Action::Introduce(spec) => {
                if !inner.pseudo.contains(&spec.session) {
                    inner.pseudo.push(spec.session);
                }
            }
            // A pseudo-user is gone once it quits or is killed.
            Action::Quit { session: gone, .. } | Action::Kill { target: gone, .. } => {
                inner.pseudo.retain(|s| s != gone)
            }
            Action::Invite {
                source,
                channel,
                target,
            } => inner.invites.push(FakeInvite {
                source: source.clone(),
                channel: channel.clone(),
                target: *target,
            }),
            Action::UserOpMode { target, mode } => inner.user_opmodes.push(FakeUserOpMode {
                target: *target,
                mode: mode.clone(),
            }),
            _ => {}
        }
    }
    // As in ircu3, the act's state comes before its outcome, and a question's answers after it.
    if let Some(state) = changed {
        inner.stamp_n += 1;
        inner.live(shared, Arc::new(state), Vec::new(), false);
    }
    let confirmed = outcome == Some(Outcome::Confirmed);
    if let Some(outcome) = outcome {
        inner.emit(shared, MeshUpdate::Outcome { id, outcome });
    }
    if confirmed {
        inner.answer(shared, id, &action);
    }
    inner.submitted.push((id, action));
}

/// The effect of a confirmed `action` on the network `state`, as ircu3 would apply it: `Ok(Some(new state))` when it
/// changes the state, `Ok(None)` when it does not (acts the fake does not model, or acts on users and channels that
/// do not exist), and `Err(reason)` when ircu3 would refuse it. Server-sourced acts are authored by the member's
/// server name; `stamp` is the `lastmod` of G-lines and jupes set.
fn apply(
    inner: &Inner,
    action: &Action,
    shared: &Shared,
    stamp: Stamp,
) -> Result<Option<State>, String> {
    let state = &*inner.state;
    let member = shared.member_name.as_str();
    let mut next = state.clone();
    match action {
        // As the ircu3 backend does: an invite comes from a user.
        Action::Invite {
            source: Source::Server,
            ..
        } => return Err("an invite needs a pseudo-user, not the server".to_owned()),
        // As the ircu3 backend does: a server has no SILENCE list.
        Action::Silence {
            source: Source::Server,
            ..
        } => return Err(SERVER_SILENCE.to_owned()),
        Action::Introduce(_) if !inner.land_pseudo => return Ok(None),
        Action::XQuery { .. } => {
            return match inner.scripts.refusal(action) {
                Some(reason) => Err(reason),
                None => Ok(None),
            };
        }
        Action::Introduce(spec) => {
            // As the ircu3 backend does, a nick held by another user is refused.
            let folded = casefold_rfc1459(&spec.nick);
            if next.nicks.get(&folded).is_some_and(|s| *s != spec.session) {
                return Err(format!("nick {} is in use", spec.nick));
            }
            remove_user(&mut next, spec.session);
            next.nicks.insert(folded, spec.session);
            next.users
                .insert(spec.session, pseudo_user(spec, shared.member_id, stamp));
        }
        Action::Quit { session, .. } => {
            if !inner.pseudo.contains(session) || !state.users.contains_key(session) {
                return Ok(None);
            }
            remove_user(&mut next, *session);
        }
        Action::Kill { target, .. } => {
            let Some(user) = state.users.get(target) else {
                return Ok(None);
            };
            refuse_protected("kill", user)?;
            remove_user(&mut next, *target);
        }
        Action::Kick {
            channel, target, ..
        } => {
            let Some(user) = state.users.get(target) else {
                return Ok(None);
            };
            refuse_protected("kick", user)?;
            if !remove_member(&mut next, &casefold_rfc1459(channel), *target) {
                return Ok(None);
            }
        }
        Action::Topic {
            source,
            channel,
            text,
        } => {
            let set_by = match source {
                Source::Pseudo(s) | Source::PseudoAct(s) => match state.users.get(s) {
                    Some(u) => format!("{}!{}@{}", u.nick, u.ident, u.host),
                    None => member.to_owned(),
                },
                Source::Server => member.to_owned(),
            };
            let Some(chan) = next.channels.get_mut(&casefold_rfc1459(channel)) else {
                return Ok(None);
            };
            // An empty topic clears it, as in IRC.
            chan.topic = (!text.is_empty()).then(|| Topic {
                text: text.clone(),
                set_by,
                set_at: stamp,
            });
        }
        Action::Gline {
            source,
            mask,
            reason,
            expire_ms,
            lifetime_ms,
            active,
        } => {
            // Two checks, because they answer different questions. `gline_mask_kind` is the form check the
            // service applies before sending (`foo` is refused there); `make_gline` only parses, and reads a bare
            // `foo` as the host mask `*@foo`, so it alone would accept it. Should `make_gline` decline a mask that
            // passed the form check, the act is refused as well rather than half-applied.
            let invalid = || format!("invalid G-line mask: {mask}");
            if gline_mask_kind(mask).is_none() {
                return Err(invalid());
            }
            let lifetime = lifetime_ms.unwrap_or(*expire_ms);
            let set_by = author(state, source, member);
            let Some(mut gline) =
                rules::make_gline(mask, reason, *expire_ms, lifetime, true, &set_by, stamp)
            else {
                return Err(invalid());
            };
            let key = gline.key();
            // `active: None` changes the G-line without touching its active state; a new G-line is active.
            gline.active = match active {
                Some(a) => *a,
                None => state.glines.get(&key).is_none_or(|old| old.active),
            };
            next.glines.insert(key, gline);
        }
        Action::GlineRemove { source, mask } => {
            // Removal deactivates, as in ircu3: the record stays until it expires. Removing a G-line that does not
            // exist or is already inactive changes nothing.
            let Some(given) = rules::make_gline(mask, "", 0, 0, false, "", stamp) else {
                return Ok(None);
            };
            let set_by = author(state, source, member);
            let Some(mut gline) = next.glines.get_mut(&given.key()).filter(|g| g.active) else {
                return Ok(None);
            };
            gline.active = false;
            gline.lastmod = stamp;
            gline.set_by = set_by;
        }
        Action::Jupe {
            source,
            server,
            reason,
            expire_ms,
        } => {
            let jupe = Jupe {
                server: server.clone(),
                reason: reason.clone(),
                expire_ms: *expire_ms,
                lastmod: stamp,
                active: true,
                set_by: author(state, source, member),
            };
            next.jupes.insert(jupe.key(), jupe);
        }
        Action::Unjupe { source, server } => {
            // Like G-line removal, an unjupe deactivates: the record keeps its reason and expiry until it expires.
            // Unjuping a server with no active jupe changes nothing.
            let set_by = author(state, source, member);
            let Some(jupe) = next
                .jupes
                .get_mut(&server.to_ascii_lowercase())
                .filter(|j| j.active)
            else {
                return Ok(None);
            };
            jupe.active = false;
            jupe.lastmod = stamp;
            jupe.set_by = set_by;
        }
        Action::UserOpMode { target, mode } => {
            if inner.pseudo.contains(target) {
                return Err("own pseudo-user".to_owned());
            }
            let Some(user) = next.users.get_mut(target) else {
                return Ok(None);
            };
            match mode {
                UserOpMode::Oper { class } => {
                    // As ircu3: a class of this member's grant (`None` is its first), defined by the config.
                    let network = state.network.as_ref();
                    let class = network
                        .and_then(|n| n.service_grant(shared.member_id))
                        .and_then(|g| g.oper_class_for(class.as_deref()))
                        .filter(|c| {
                            network.is_some_and(|n| n.oper_classes.iter().any(|d| d.name == *c))
                        })
                        .ok_or_else(|| "operator class not granted".to_owned())?
                        .to_owned();
                    // An operator keeps the grant it has, unless this member gave it: then it is re-classed.
                    let ours = matches!(
                        &user.oper,
                        Some(OperGrant::ServiceMember { by, .. }) if *by == shared.member_id
                    );
                    if user.oper.is_some() && !ours {
                        return Ok(None);
                    }
                    let grant = OperGrant::ServiceMember {
                        class,
                        by: shared.member_id,
                    };
                    if user.oper.as_ref() == Some(&grant) {
                        return Ok(None);
                    }
                    user.oper = Some(grant);
                }
                UserOpMode::Deoper => {
                    if user.oper.take().is_none() {
                        return Ok(None);
                    }
                }
                UserOpMode::HideHost => {
                    if user.account.is_none() || user.umodes.hidden_host {
                        return Ok(None);
                    }
                    user.umodes.hidden_host = true;
                }
            }
        }
        Action::Silence { source, changes } => {
            let Some(user) = source.session().and_then(|s| next.users.get_mut(&s)) else {
                return Ok(None);
            };
            if let Some(why) = silence_refusal(&user.silence, changes) {
                return Err(why);
            }
            let changes: Vec<_> = changes.iter().map(SilenceChange::to_ircu3).collect();
            let list = ircu3_core::silence::update(&user.silence, &changes).list;
            if list == user.silence {
                return Ok(None);
            }
            user.silence = list;
        }
        _ => return Ok(None),
    }
    Ok(Some(next))
}

/// The user a confirmed introduction of `spec` adds: owned by this member, with the spec's user modes (`+i` and
/// the replicated ones, `+o` as `pseudo_oper`: shown as an operator, no operator grant; unknown letters are ignored),
/// and `+z` when the spec says it is connected over TLS.
fn pseudo_user(spec: &PseudoSpec, member_id: ServerId, stamp: Stamp) -> User {
    let mut umodes = UserModes {
        tls: spec.tls,
        ..UserModes::default()
    };
    let mut invisible = false;
    let mut on = true;
    for c in spec.umodes.chars() {
        match c {
            '+' => on = true,
            '-' => on = false,
            'i' => invisible = on,
            'o' => umodes.pseudo_oper = on,
            'w' => umodes.wallops = on,
            'd' => umodes.deaf = on,
            'k' => umodes.chserv = on,
            'g' => umodes.debug = on,
            'R' => umodes.block_unauth = on,
            'x' => umodes.hidden_host = on,
            'I' => umodes.hide_idle = on,
            'c' => umodes.common_chans = on,
            _ => {}
        }
    }
    User {
        nick: spec.nick.clone(),
        ident: spec.ident.clone(),
        host: spec.host.clone(),
        owner: OriginId {
            server: member_id,
            incarnation: Incarnation(1),
        },
        generation: Generation(0),
        realname: spec.realname.clone(),
        account: spec.account.clone(),
        away: None,
        channels: BTreeSet::new(),
        invisible,
        nick_ts: stamp,
        hydra: None,
        ip: spec.ip_text(),
        umodes,
        oper: None,
        silence: Vec::new(),
        resume: None,
        bot: false,
        account_meta: AccountMeta::default(),
        connected_ms: 0,
    }
}

/// ircu3 refuses to kill or kick a user with user mode `+k` (a network service).
fn refuse_protected(act: &str, user: &ircu3_core::state::User) -> Result<(), String> {
    if user.umodes.chserv {
        return Err(format!("cannot {act} {}: protected user (+k)", user.nick));
    }
    Ok(())
}

/// The name an act is recorded under: the pseudo-user's nick, or the member's server name.
fn author(state: &State, source: &Source, member: &str) -> String {
    match source {
        Source::Pseudo(s) | Source::PseudoAct(s) => state
            .users
            .get(s)
            .map_or_else(|| member.to_owned(), |u| u.nick.clone()),
        Source::Server => member.to_owned(),
    }
}

/// Removes `session` from the channel with folded name `key` (the channel goes when it empties); returns whether it
/// was a member.
fn remove_member(state: &mut State, key: &str, session: SessionId) -> bool {
    let Some(chan) = state.channels.get_mut(key) else {
        return false;
    };
    if chan.members.remove(&session).is_none() {
        return false;
    }
    if chan.members.is_empty() {
        state.channels.remove(key);
    }
    if let Some(user) = state.users.get_mut(&session) {
        user.channels.remove(key);
    }
    true
}

/// Removes the user, its channel memberships and its nick.
fn remove_user(state: &mut State, session: SessionId) {
    let Some(user) = state.users.remove(&session) else {
        return;
    };
    for key in &user.channels {
        remove_member(state, key, session);
    }
    let nick = casefold_rfc1459(&user.nick);
    if state.nicks.get(&nick) == Some(&session) {
        state.nicks.remove(&nick);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::Duration;

    use ircu3_core::rules::casefold_rfc1459;

    use super::*;
    use crate::testkit::{StateBuilder, sid};
    use crate::types::Source;

    /// A fake with `state` as its state, and the core's handle drained of the seeding snapshot.
    async fn fake_with(state: State) -> (MeshHandle, FakeControl) {
        let (mut handle, ctl) = FakeMesh::new("rw.example", ServerId(1));
        ctl.snapshot(state);
        assert!(matches!(
            recv(&mut handle.updates).await,
            MeshUpdate::Snapshot { .. }
        ));
        (handle, ctl)
    }

    async fn recv(rx: &mut mpsc::Receiver<MeshUpdate>) -> MeshUpdate {
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    /// Submits `action` as `id` and returns its outcome and, when the act changed the network, the new state.
    async fn act(
        handle: &mut MeshHandle,
        id: u64,
        action: Action,
    ) -> (Outcome, Option<Arc<State>>) {
        handle
            .commands
            .send(MeshCommand::Submit {
                id: ActionId(id),
                action,
            })
            .await
            .unwrap();
        // A state-changing act sends its `Live` first, then the outcome.
        let (state, next) = match recv(&mut handle.updates).await {
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            } => {
                assert!(hints.is_empty() && !full && frontier.is_none());
                (Some(state), recv(&mut handle.updates).await)
            }
            other => (None, other),
        };
        let outcome = match next {
            MeshUpdate::Outcome { id: got, outcome } => {
                assert_eq!(got, ActionId(id));
                outcome
            }
            other => panic!("expected Outcome, got {other:?}"),
        };
        (outcome, state)
    }

    fn network() -> State {
        StateBuilder::new()
            .user(1, "Victim", "v", "victim.host", "10.0.0.1")
            .user(2, "Other", "o", "other.host", "10.0.0.2")
            .user(3, "X", "cservice", "undernet.org", "10.0.0.3")
            .umodes(3, "+k")
            .member("#c", 1, false, false)
            .member("#c", 2, true, false)
            .member("#c", 3, true, false)
            .member("#solo", 1, false, false)
            .topic("#c", "old", "Other")
            .build()
    }

    fn kill(source: Source, target: u128) -> Action {
        Action::Kill {
            source,
            target: sid(target),
            reason: "bye".into(),
        }
    }

    fn kick(source: Source, target: u128) -> Action {
        Action::Kick {
            source,
            channel: "#C".into(),
            target: sid(target),
            reason: "out".into(),
        }
    }

    fn gline(lifetime_ms: Option<u64>, active: Option<bool>, reason: &str) -> Action {
        Action::Gline {
            source: Source::Server,
            mask: "*@Bad.Host".into(),
            reason: reason.into(),
            expire_ms: 1_000,
            lifetime_ms,
            active,
        }
    }

    #[tokio::test]
    async fn server_sourced_kill_removes_the_user() {
        let (mut handle, ctl) = fake_with(network()).await;
        let (outcome, state) = act(&mut handle, 1, kill(Source::Server, 1)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let state = state.unwrap();
        assert!(!state.users.contains_key(&sid(1)));
        assert!(!state.nicks.contains_key(&casefold_rfc1459("Victim")));
        let c = &state.channels[&casefold_rfc1459("#c")];
        assert!(!c.members.contains_key(&sid(1)));
        assert!(c.members.contains_key(&sid(2)));
        // The channel it was alone in is gone with it.
        assert!(!state.channels.contains_key(&casefold_rfc1459("#solo")));
        assert_eq!(ctl.state(), state);
    }

    #[tokio::test]
    async fn kill_of_an_own_pseudo_user_drops_it_from_the_pseudo_users() {
        let (mut handle, ctl) = fake_with(network()).await;
        let pseudo = |n: u128, nick: &str| {
            Action::Introduce(crate::types::PseudoSpec {
                tls: true,
                session: sid(n),
                nick: nick.into(),
                ident: "svc".into(),
                host: "rw.example".into(),
                realname: "service".into(),
                umodes: "+i".into(),
                ip: None,
                account: None,
            })
        };
        act(&mut handle, 1, pseudo(SESSION_BASE, "Mine")).await;
        act(&mut handle, 2, pseudo(SESSION_BASE + 1, "Yours")).await;
        assert_eq!(
            ctl.pseudo_users(),
            vec![sid(SESSION_BASE), sid(SESSION_BASE + 1)]
        );
        let (outcome, _) = act(&mut handle, 3, kill(Source::Server, SESSION_BASE)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(ctl.pseudo_users(), vec![sid(SESSION_BASE + 1)]);
        assert!(!ctl.state().users.contains_key(&sid(SESSION_BASE)));
        assert!(ctl.state().users.contains_key(&sid(SESSION_BASE + 1)));

        // A nick another user holds is refused, as the ircu3 backend refuses it.
        let (outcome, state) = act(&mut handle, 4, pseudo(SESSION_BASE + 2, "other")).await;
        assert_eq!(outcome, Outcome::Refused("nick other is in use".into()));
        assert!(state.is_none());
        assert_eq!(ctl.pseudo_users(), vec![sid(SESSION_BASE + 1)]);
    }

    #[tokio::test]
    async fn an_introduce_with_an_ip_and_an_account_shows_both() {
        let (mut handle, ctl) = fake_with(network()).await;
        let spec = |n: u128, nick: &str, ip: Option<std::net::IpAddr>, account: Option<&str>| {
            Action::Introduce(crate::types::PseudoSpec {
                tls: true,
                session: sid(n),
                nick: nick.into(),
                ident: "svc".into(),
                host: "rw.example".into(),
                realname: "service".into(),
                umodes: "+i".into(),
                ip,
                account: account.map(str::to_owned),
            })
        };
        let ip: std::net::IpAddr = "2001:db8::7".parse().unwrap();
        let (outcome, _) = act(
            &mut handle,
            1,
            spec(SESSION_BASE, "Clone1", Some(ip), Some("acct")),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        let (outcome, _) = act(&mut handle, 2, spec(SESSION_BASE + 1, "Plain", None, None)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let state = ctl.state();
        let user = &state.users[&sid(SESSION_BASE)];
        assert_eq!(user.ip, "2001:db8::7");
        assert_eq!(user.account.as_deref(), Some("acct"));
        let plain = &state.users[&sid(SESSION_BASE + 1)];
        assert_eq!(plain.ip, "127.0.0.1");
        assert_eq!(plain.account, None);
    }

    /// An introduced user shows `+z` as its spec's `tls` says.
    #[tokio::test]
    async fn an_introduce_shows_tls_as_its_spec_says() {
        let (mut handle, ctl) = fake_with(network()).await;
        for (n, tls) in [(0, true), (1, false)] {
            let spec = crate::types::PseudoSpec {
                tls,
                session: sid(SESSION_BASE + n),
                nick: format!("Tls{n}"),
                ident: "svc".into(),
                host: "rw.example".into(),
                realname: "service".into(),
                umodes: "+i".into(),
                ip: None,
                account: None,
            };
            let id = u64::try_from(n).unwrap() + 1;
            let (outcome, _) = act(&mut handle, id, Action::Introduce(spec)).await;
            assert_eq!(outcome, Outcome::Confirmed);
        }
        let state = ctl.state();
        assert!(state.users[&sid(SESSION_BASE)].umodes.tls);
        assert!(!state.users[&sid(SESSION_BASE + 1)].umodes.tls);
    }

    #[tokio::test]
    async fn kill_of_a_protected_user_is_refused() {
        let (mut handle, ctl) = fake_with(network()).await;
        for (id, source) in [(1, Source::Server), (2, Source::Pseudo(sid(2)))] {
            let (outcome, state) = act(&mut handle, id, kill(source, 3)).await;
            assert_eq!(
                outcome,
                Outcome::Refused("cannot kill X: protected user (+k)".into())
            );
            assert!(state.is_none());
        }
        assert!(ctl.state().users.contains_key(&sid(3)));
    }

    #[tokio::test]
    async fn kick_of_a_protected_user_is_refused() {
        let (mut handle, ctl) = fake_with(network()).await;
        for (id, source) in [(1, Source::Server), (2, Source::Pseudo(sid(2)))] {
            let (outcome, state) = act(&mut handle, id, kick(source, 3)).await;
            assert_eq!(
                outcome,
                Outcome::Refused("cannot kick X: protected user (+k)".into())
            );
            assert!(state.is_none());
        }
        let c = &ctl.state().channels[&casefold_rfc1459("#c")];
        assert!(c.members.contains_key(&sid(3)));
    }

    #[tokio::test]
    async fn server_sourced_kick_removes_the_member() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let (outcome, state) = act(&mut handle, 1, kick(Source::Server, 1)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let state = state.unwrap();
        assert!(
            !state.channels[&casefold_rfc1459("#c")]
                .members
                .contains_key(&sid(1))
        );
        assert!(
            !state.users[&sid(1)]
                .channels
                .contains(&casefold_rfc1459("#c"))
        );
    }

    #[tokio::test]
    async fn server_sourced_topic_is_set_by_the_member() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let topic = Action::Topic {
            source: Source::Server,
            channel: "#c".into(),
            text: "new".into(),
        };
        let (outcome, state) = act(&mut handle, 1, topic).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let t = state.unwrap().channels[&casefold_rfc1459("#c")]
            .topic
            .clone()
            .unwrap();
        assert_eq!((t.text.as_str(), t.set_by.as_str()), ("new", "rw.example"));
    }

    #[tokio::test]
    async fn gline_set_modify_keeping_active_state_then_deactivate() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let key = casefold_rfc1459("*@Bad.Host");

        // Set, inactive, with its own lifetime.
        let (outcome, state) = act(&mut handle, 1, gline(Some(5_000), Some(false), "r1")).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let g = state.unwrap().glines[&key].clone();
        assert_eq!(
            (g.reason.as_str(), g.expire_ms, g.lifetime_ms, g.active),
            ("r1", 1_000, 5_000, false)
        );
        assert_eq!(g.set_by, "rw.example");

        // Modify with `active: None`: the reason changes, the G-line stays inactive.
        let (_, state) = act(&mut handle, 2, gline(Some(5_000), None, "r2")).await;
        let g = state.unwrap().glines[&key].clone();
        assert_eq!((g.reason.as_str(), g.active), ("r2", false));

        // Activate, then modify with `active: None` again: stays active.
        let (_, state) = act(&mut handle, 3, gline(Some(5_000), Some(true), "r3")).await;
        assert!(state.unwrap().glines[&key].active);
        let (_, state) = act(&mut handle, 4, gline(Some(5_000), None, "r4")).await;
        assert!(state.unwrap().glines[&key].active);

        // Remove: the record stays, inactive, with its reason, expiry and lifetime, until it expires.
        let remove = Action::GlineRemove {
            source: Source::Server,
            mask: "*@bad.host".into(),
        };
        let (outcome, state) = act(&mut handle, 5, remove.clone()).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let g = state.unwrap().glines[&key].clone();
        assert_eq!(
            (g.reason.as_str(), g.expire_ms, g.lifetime_ms, g.active),
            ("r4", 1_000, 5_000, false)
        );
        // Removing it again changes nothing.
        let (outcome, state) = act(&mut handle, 6, remove).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert!(state.is_none());
        // Nor does removing a G-line that was never set.
        let other = Action::GlineRemove {
            source: Source::Server,
            mask: "*@other.host".into(),
        };
        let (outcome, state) = act(&mut handle, 7, other).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert!(state.is_none());
    }

    #[tokio::test]
    async fn new_gline_with_active_none_is_active() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let (_, state) = act(&mut handle, 1, gline(None, None, "r")).await;
        assert!(state.unwrap().glines[&casefold_rfc1459("*@bad.host")].active);
    }

    #[tokio::test]
    async fn gline_lifetime_defaults_to_expire() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let (_, state) = act(&mut handle, 1, gline(None, Some(true), "r")).await;
        let g = state.unwrap().glines[&casefold_rfc1459("*@bad.host")].clone();
        assert_eq!((g.expire_ms, g.lifetime_ms), (1_000, 1_000));
    }

    #[tokio::test]
    async fn gline_of_every_mask_kind_is_set_and_invalid_masks_are_refused() {
        let (mut handle, _ctl) = fake_with(network()).await;
        for (id, mask) in [(1, "*@10.0.0.0/8"), (2, "$Rspam*"), (3, "#warez")] {
            let action = Action::Gline {
                source: Source::Server,
                mask: mask.into(),
                reason: "r".into(),
                expire_ms: 1,
                lifetime_ms: None,
                active: Some(true),
            };
            let (outcome, state) = act(&mut handle, id, action).await;
            assert_eq!(outcome, Outcome::Confirmed, "{mask}");
            assert!(state.unwrap().glines.contains_key(&casefold_rfc1459(mask)));
        }
        let action = Action::Gline {
            source: Source::Server,
            mask: "foo".into(),
            reason: "r".into(),
            expire_ms: 1,
            lifetime_ms: None,
            active: Some(true),
        };
        let (outcome, state) = act(&mut handle, 4, action).await;
        assert_eq!(outcome, Outcome::Refused("invalid G-line mask: foo".into()));
        assert!(state.is_none());
    }

    #[tokio::test]
    async fn jupe_and_unjupe() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let jupe = Action::Jupe {
            source: Source::Server,
            server: "Evil.Example".into(),
            reason: "juped".into(),
            expire_ms: 9_000,
        };
        let (outcome, state) = act(&mut handle, 1, jupe).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let j = state.unwrap().jupes["evil.example"].clone();
        assert_eq!(
            (j.server.as_str(), j.reason.as_str(), j.expire_ms, j.active),
            ("Evil.Example", "juped", 9_000, true)
        );
        assert_eq!(j.set_by, "rw.example");
        let unjupe = Action::Unjupe {
            source: Source::Server,
            server: "evil.EXAMPLE".into(),
        };
        let (outcome, state) = act(&mut handle, 2, unjupe.clone()).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let j = state.unwrap().jupes["evil.example"].clone();
        assert_eq!(
            (j.reason.as_str(), j.expire_ms, j.active),
            ("juped", 9_000, false)
        );
        // Unjuping again, or a server that was never juped, changes nothing.
        let (outcome, state) = act(&mut handle, 3, unjupe).await;
        assert_eq!((outcome, state), (Outcome::Confirmed, None));
        let never = Action::Unjupe {
            source: Source::Server,
            server: "never.example".into(),
        };
        let (outcome, state) = act(&mut handle, 4, never).await;
        assert_eq!((outcome, state), (Outcome::Confirmed, None));
    }

    #[tokio::test]
    async fn invites_are_recorded() {
        let (mut handle, ctl) = fake_with(network()).await;
        let invite = |source| Action::Invite {
            source,
            channel: "#c".into(),
            target: sid(2),
        };
        // An invite comes from a user, as the ircu3 backend has it: never recorded from the server.
        assert!(matches!(
            act(&mut handle, 1, invite(Source::Server)).await.0,
            Outcome::Refused(_)
        ));
        assert_eq!(
            act(&mut handle, 2, invite(Source::PseudoAct(sid(9))))
                .await
                .0,
            Outcome::Confirmed
        );
        let refused = OutcomePolicy::RefuseScope {
            scope: "pseudo".into(),
            reason: "no".into(),
        };
        ctl.set_policy(refused);
        act(&mut handle, 3, invite(Source::Pseudo(sid(9)))).await;
        assert_eq!(
            ctl.invites(),
            vec![FakeInvite {
                source: Source::PseudoAct(sid(9)),
                channel: "#c".into(),
                target: sid(2),
            }]
        );
    }

    /// A pseudo-user's SILENCE changes its list as ircu3 applies it; the server has none, and an addition past the
    /// list's cap is refused, as the ircu3 backend has it.
    #[tokio::test]
    async fn silences_change_the_pseudo_users_list() {
        let (mut handle, _ctl) = fake_with(network()).await;
        let silence = |source, changes| Action::Silence { source, changes };
        assert!(matches!(
            act(&mut handle, 1, silence(Source::Server, vec![SilenceChange::add("*!*@h")])).await.0,
            Outcome::Refused(r) if r.contains("pseudo-user")
        ));
        let (outcome, state) = act(
            &mut handle,
            2,
            silence(
                Source::Pseudo(sid(3)),
                vec![
                    SilenceChange::add("*!~*@victim.host"),
                    SilenceChange::add("*!*@2001:db8::/64"),
                ],
            ),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(
            state.unwrap().users[&sid(3)].silence,
            ["*!~*@victim.host", "*!*@2001:db8::/64"]
        );
        let (outcome, state) = act(
            &mut handle,
            3,
            silence(
                Source::PseudoAct(sid(3)),
                vec![SilenceChange::remove("*!~*@victim.host")],
            ),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(state.unwrap().users[&sid(3)].silence, ["*!*@2001:db8::/64"]);
        // Removing what is not there changes nothing.
        let (outcome, state) = act(
            &mut handle,
            4,
            silence(
                Source::Pseudo(sid(3)),
                vec![SilenceChange::remove("*!*@none")],
            ),
        )
        .await;
        assert_eq!((outcome, state), (Outcome::Confirmed, None));
        let fill: Vec<SilenceChange> = (0..24)
            .map(|i| SilenceChange::add(&format!("*!*@h{i}")))
            .collect();
        let (outcome, _) = act(&mut handle, 5, silence(Source::Pseudo(sid(3)), fill)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        let (outcome, state) = act(
            &mut handle,
            6,
            silence(
                Source::Pseudo(sid(3)),
                vec![SilenceChange::add("*!*@one.more")],
            ),
        )
        .await;
        assert!(matches!(outcome, Outcome::Refused(r) if r.contains("silence list full")));
        assert_eq!(state, None);
    }

    fn user_opmode(target: u128, mode: UserOpMode) -> Action {
        Action::UserOpMode {
            target: sid(target),
            mode,
        }
    }

    /// A network config whose grant for the fake member (id 1) lists the operator classes `classes`, the first the
    /// default.
    fn with_classes(state: State, classes: &[&str]) -> State {
        let config = ircu3_core::netconfig::NetConfig {
            version: 1,
            name: "testnet".into(),
            admin_key: [0; 32],
            members: vec![ircu3_core::netconfig::NetMember {
                id: ServerId(1),
                name: "rw.example".into(),
                role: ircu3_core::netconfig::NetRole::Service,
                votes: 0,
                address: None,
                cert_sha256: vec!["0".repeat(64)],
                key_sha256: Vec::new(),
                client_address: None,
            }],
            links: vec![],
            features: Default::default(),
            limits: Default::default(),
            quorum: Default::default(),
            settings: Default::default(),
            nick_jupes: Vec::new(),
            oper_classes: ircu3_core::oper::default_oper_classes(),
            p10: None,
            registration_checks: Vec::new(),
            sline: None,
            services: vec![ircu3_core::service::ServiceGrant {
                oper_classes: classes.iter().map(|c| (*c).to_owned()).collect(),
                ..ircu3_core::service::ServiceGrant::new("rw.example", &[])
            }],
        };
        State {
            network: Some(config),
            ..state
        }
    }

    fn oper_class(state: &State, n: u128) -> Option<String> {
        match &state.users[&sid(n)].oper {
            Some(OperGrant::ServiceMember { class, by }) if *by == ServerId(1) => {
                Some(class.clone())
            }
            Some(_) => Some("<not this member's grant>".into()),
            None => None,
        }
    }

    #[tokio::test]
    async fn user_opmode_opers_with_the_given_class_re_classes_and_records_it() {
        let (mut handle, ctl) = fake_with(with_classes(network(), &["oper", "admin"])).await;
        let oper = UserOpMode::Oper {
            class: Some("admin".into()),
        };
        let (outcome, state) = act(&mut handle, 1, user_opmode(1, oper.clone())).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(oper_class(&state.unwrap(), 1).as_deref(), Some("admin"));
        assert_eq!(
            ctl.user_opmodes(),
            vec![FakeUserOpMode {
                target: sid(1),
                mode: oper
            }]
        );
        // A grant this member gave is re-classed by its next `Oper`.
        let (outcome, state) = act(
            &mut handle,
            2,
            user_opmode(1, UserOpMode::Oper { class: None }),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(oper_class(&state.unwrap(), 1).as_deref(), Some("oper"));
        // The same class again changes nothing.
        let (outcome, state) = act(
            &mut handle,
            3,
            user_opmode(1, UserOpMode::Oper { class: None }),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert!(state.is_none());
        // Deoper removes it.
        let (outcome, state) = act(&mut handle, 4, user_opmode(1, UserOpMode::Deoper)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(oper_class(&state.unwrap(), 1), None);
        assert_eq!(ctl.user_opmodes().len(), 4);
    }

    #[tokio::test]
    async fn user_opmode_keeps_an_operator_grant_from_elsewhere() {
        let mut state = with_classes(network(), &["oper", "admin"]);
        state.users.get_mut(&sid(1)).expect("user 1").oper = Some(OperGrant::Service {
            class: "oper".into(),
            scope: None,
        });
        state.users.get_mut(&sid(2)).expect("user 2").oper = Some(OperGrant::ServiceMember {
            class: "oper".into(),
            by: ServerId(9),
        });
        let (mut handle, ctl) = fake_with(state).await;
        for (n, target) in [(1, 1), (2, 2)] {
            let (outcome, state) = act(
                &mut handle,
                n,
                user_opmode(
                    target,
                    UserOpMode::Oper {
                        class: Some("admin".into()),
                    },
                ),
            )
            .await;
            assert_eq!(outcome, Outcome::Confirmed);
            assert!(state.is_none(), "user {target} keeps its grant");
        }
        assert_eq!(
            ctl.state().users[&sid(2)].oper,
            Some(OperGrant::ServiceMember {
                class: "oper".into(),
                by: ServerId(9),
            })
        );
        // Deoper removes any grant.
        let (outcome, state) = act(&mut handle, 3, user_opmode(2, UserOpMode::Deoper)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(state.unwrap().users[&sid(2)].oper, None);
    }

    #[tokio::test]
    async fn user_opmode_without_a_class_uses_the_grants_default() {
        let (mut handle, _ctl) = fake_with(with_classes(network(), &["helper", "oper"])).await;
        let (outcome, state) = act(
            &mut handle,
            1,
            user_opmode(2, UserOpMode::Oper { class: None }),
        )
        .await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(oper_class(&state.unwrap(), 2).as_deref(), Some("helper"));
    }

    #[tokio::test]
    async fn user_opmode_with_a_class_not_granted_is_refused() {
        let cases = [
            (network(), None),
            (network(), Some("oper")),
            (with_classes(network(), &[]), None),
            (with_classes(network(), &["oper"]), Some("admin")),
            // Granted but not defined by the config.
            (with_classes(network(), &["oper", "ghost"]), Some("ghost")),
        ];
        for (state, class) in cases {
            let (mut handle, ctl) = fake_with(state).await;
            let (outcome, state) = act(
                &mut handle,
                1,
                user_opmode(
                    2,
                    UserOpMode::Oper {
                        class: class.map(str::to_owned),
                    },
                ),
            )
            .await;
            assert_eq!(
                outcome,
                Outcome::Refused("operator class not granted".into()),
                "{class:?}"
            );
            assert!(state.is_none());
            assert!(ctl.user_opmodes().is_empty());
        }
    }

    #[tokio::test]
    async fn user_opmode_of_an_own_pseudo_user_is_refused() {
        let (mut handle, ctl) = fake_with(network()).await;
        act(
            &mut handle,
            1,
            Action::Introduce(crate::types::PseudoSpec {
                tls: true,
                session: sid(SESSION_BASE),
                nick: "Mine".into(),
                ident: "svc".into(),
                host: "rw.example".into(),
                realname: "service".into(),
                umodes: "+i".into(),
                ip: None,
                account: None,
            }),
        )
        .await;
        let (outcome, _) = act(
            &mut handle,
            2,
            user_opmode(SESSION_BASE, UserOpMode::Deoper),
        )
        .await;
        assert_eq!(outcome, Outcome::Refused("own pseudo-user".into()));
        assert!(ctl.user_opmodes().is_empty());
    }

    #[tokio::test]
    async fn user_opmode_hides_the_host_of_a_user_with_an_account_only() {
        let (mut handle, _ctl) = fake_with(
            StateBuilder::new()
                .user(1, "Anon", "a", "a.host", "10.0.0.1")
                .user(2, "Known", "k", "k.host", "10.0.0.2")
                .account(2, "known", 7, 0)
                .build(),
        )
        .await;
        let (outcome, state) = act(&mut handle, 1, user_opmode(1, UserOpMode::HideHost)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert!(state.is_none());
        let (outcome, state) = act(&mut handle, 2, user_opmode(2, UserOpMode::HideHost)).await;
        assert_eq!(outcome, Outcome::Confirmed);
        assert!(state.unwrap().users[&sid(2)].umodes.hidden_host);
    }

    #[tokio::test]
    async fn refused_or_timed_out_acts_are_not_applied() {
        let (mut handle, ctl) = fake_with(network()).await;
        ctl.set_policy(OutcomePolicy::RefuseScope {
            scope: "user.kill".into(),
            reason: "no".into(),
        });
        let (outcome, state) = act(&mut handle, 1, kill(Source::Server, 1)).await;
        assert_eq!(outcome, Outcome::Refused("no".into()));
        assert!(state.is_none());
        assert!(ctl.state().users.contains_key(&sid(1)));
    }

    fn frontier(n: u64) -> Stamp {
        Stamp {
            wall_ms: n,
            counter: 0,
            server: ServerId(1),
            incarnation: Incarnation(1),
        }
    }

    fn live(nick: &str, full: bool, frontier: Option<Stamp>) -> MeshUpdate {
        MeshUpdate::Live {
            state: Arc::new(
                StateBuilder::new()
                    .user(1, nick, "i", "h", "1.1.1.1")
                    .build(),
            ),
            hints: Vec::new(),
            full,
            frontier,
        }
    }

    #[tokio::test]
    async fn buffered_lives_keep_the_latest_frontier() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut outbox = Outbox {
            tx: Some(tx),
            pending: VecDeque::new(),
            coalesce_at: None,
            warned: false,
        };
        // The first fills the channel; the rest are buffered and coalesce into one.
        assert!(!outbox.push(MeshUpdate::Linked));
        assert!(outbox.push(live("A", false, Some(frontier(1)))));
        assert!(outbox.push(live("B", false, None)));
        let Some(MeshUpdate::Live { frontier: f, .. }) = outbox.pending.back() else {
            panic!("expected a buffered Live");
        };
        assert_eq!(
            *f,
            Some(frontier(1)),
            "a None frontier keeps the pending one"
        );
        assert!(outbox.push(live("C", false, Some(frontier(2)))));
        assert_eq!(outbox.pending.len(), 1);
        let Some(MeshUpdate::Live {
            state,
            frontier: f,
            full,
            ..
        }) = outbox.pending.back()
        else {
            panic!("expected a buffered Live");
        };
        assert_eq!((*f, *full), (Some(frontier(2)), false));
        assert_eq!(state.users[&sid(1)].nick, "C");
        assert!(matches!(rx.recv().await, Some(MeshUpdate::Linked)));
    }
}
