//! The runner's host: ircu3's `ServiceCore` plus the adapter's state, so `on_event` and every `RunnerHandle::call`
//! closure get both through one `&mut Member`, with no locks (see "The runner and the adapter task" under "Embedding"
//! in `docs/ircu3-interface-contract.md`).
//!
//! Nothing here awaits: every update goes to the outbox (`try_send` or buffer), every command is one synchronous
//! call on the core.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ircu3_core::netconfig::ChainEntry;
use ircu3_irc::server::ServerTimer;
use ircu3_node::config::Member as NetMember;
use ircu3_node::io::LinkId;
use ircu3_service::types::{
    LogEvent, MsgTarget as IrcTarget, OriginId, Payload, RequestId, Scope, Stamp, Time,
};
use ircu3_service::{Action as IrcAction, Event, Host, RunnerHandle, ServiceCore};
use rustworld_mesh::{
    Action, ActionId, InboundMessage, InboundQuery, InboundTarget, MeshCommand, MeshUpdate,
    MessageId, Outcome, QueryId, QueryKind, ServerId, SessionId, State,
};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::bounded::BoundedMap;
use crate::dispatch::{Dispatched, Undispatched, dispatch};
use crate::mapping::{inbound_kind, stealth_name};
use crate::outbox;
use crate::workarounds::{
    LinkChange, LinkCheck, ReadyCheck, link_check, link_watch, ready_check, sender_identity,
};

mod asked;

const TARGET: &str = "rustworld::mesh";

/// How long a submission may wait for ircu3's `Confirmed`/`Refused` before it is reported `TimedOut`.
pub(crate) const OUTCOME_TIMEOUT_NS: u64 = 10_000_000_000;

/// Most stealth messages remembered for `DirectedReply`, and most open registration checks; the oldest is evicted.
pub(crate) const MAX_OPEN: usize = 4096;

/// The reason the adapter refuses a grant with `sasl.answer`.
pub(crate) const SASL_REFUSAL: &str = "sasl.answer is not supported by RustWorld";

/// The `Lost` reason when no hub link remains (detected by `workarounds::link_watch`).
pub(crate) const NO_HUB_LINK: &str = "no hub link";

/// The least time between two clones of the live state for `Live` updates (the clone-rate floor; see
/// [`Member::flush_live`]).
pub(crate) const LIVE_FLUSH_MIN_INTERVAL: Duration = Duration::from_millis(25);

/// Shared view of the member's grant, readable from other tasks.
pub(crate) type GrantCell = Arc<RwLock<Option<BTreeSet<String>>>>;

/// The runner's host.
pub(crate) struct Member {
    pub(crate) core: ServiceCore,
    st: Adapter,
}

/// The adapter's state next to the core.
pub(crate) struct Adapter {
    pub(crate) outbox: Arc<outbox::Shared>,
    pub(crate) grant: GrantCell,
    pub(crate) module_scopes: BTreeSet<String>,
    /// Asks the driver task to stop the runner (the `sasl.answer` refusal).
    pub(crate) stop: Arc<Notify>,
    /// This runner's own handle, for the deferred live flush (set by the first call).
    me: Option<RunnerHandle<Member>>,
    /// `Linked` was sent and no `Lost` since.
    up: bool,
    /// `Event::Ready` came at least once.
    seen_ready: bool,
    /// The member was restored from a freeze and has not linked since: ircu3's `Ready` may come before a hub link
    /// is up (see `Event::Ready` in [`Member::on_event`]).
    restored: bool,
    /// The grant was refused: the adapter is stopping and ignores everything.
    refused: bool,
    /// The grant as last logged.
    logged_grant: Option<BTreeSet<String>>,
    /// Inserted events not yet sent and whether any of their changes was `full` (one state clone per drain, see
    /// [`Member::flush_live`]).
    live_batch: Option<(Vec<LogEvent>, bool)>,
    /// The `StateChanged` events of the runner's current drain not handed to `on_event` yet, in order (see
    /// [`Member::take_actions`](Host::take_actions)). `None`: already sent with an earlier `Live` or covered by a
    /// `Snapshot`.
    ahead: VecDeque<Option<(Vec<LogEvent>, bool)>>,
    /// The latest final frontier ircu3 reported (`Final`/`FinalReset`); carried by `Live` for diagnostics only.
    frontier: Option<Stamp>,
    /// A call to [`Member::scheduled_flush`] is pending (queued on the runner or sleeping out the floor).
    flush_scheduled: bool,
    /// The runner's monotonic time at the latest event, command or tick (ns).
    now_ns: u64,
    /// When the live state was last cloned for the core (runner monotonic ns).
    last_clone_ns: Option<u64>,
    next_message: u64,
    directed: BoundedMap<MessageId, (OriginId, RequestId)>,
    next_query: u64,
    queries: BoundedMap<QueryId, (OriginId, u64)>,
    /// The reverse of `queries`, kept in step with it.
    query_ids: BTreeMap<(OriginId, u64), QueryId>,
    /// Submissions waiting for their outcome: the action and the deadline (monotonic ns).
    pending: BTreeMap<RequestId, (ActionId, u64)>,
    /// Questions waiting for their answers.
    asked: asked::Asked,
    /// Actions ircu3 could not take yet (`SubmitError::NotReady`), in submission order, tried again on `Ready` and on
    /// every tick until their deadline.
    pub(crate) held: VecDeque<Held>,
    ready_check: ReadyCheck,
    link_check: LinkCheck,
    /// Every directed message the adapter answered `known: false` itself (tests only).
    #[cfg(test)]
    declined: Vec<(OriginId, RequestId)>,
}

/// An action held while ircu3 is not ready.
#[derive(Debug)]
pub(crate) struct Held {
    pub(crate) id: ActionId,
    action: Action,
    /// The submission's outcome deadline (monotonic ns), counted from its first submission.
    deadline: u64,
}

impl Adapter {
    /// Prepares the adapter of a frozen member for its restore in place: what belongs to the old runner and its
    /// links is dropped (the deferred flush, the live batch, the readiness), what belongs to the core's requests is
    /// kept (submissions awaiting their outcome, held actions, open directed messages and checks). The member links
    /// again on its next `Ready`; if it was linked, the core is told `Lost` with `reason` first.
    pub(crate) fn resumed(&mut self, reason: &str) {
        if self.up {
            self.outbox.push(MeshUpdate::Lost {
                reason: reason.to_string(),
            });
        }
        self.me = None;
        self.up = false;
        self.seen_ready = false;
        self.restored = true;
        self.live_batch = None;
        self.ahead.clear();
        self.flush_scheduled = false;
        self.ready_check = ReadyCheck::default();
        self.link_check = LinkCheck::default();
    }

    /// This adapter belongs to a member restored from a freeze in a new backend (see [`Adapter::resumed`] for the
    /// one restored in place).
    pub(crate) fn restored(mut self) -> Adapter {
        self.restored = true;
        self
    }

    pub(crate) fn new(
        outbox: Arc<outbox::Shared>,
        grant: GrantCell,
        module_scopes: BTreeSet<String>,
        stop: Arc<Notify>,
    ) -> Adapter {
        Adapter {
            outbox,
            grant,
            module_scopes,
            stop,
            me: None,
            up: false,
            seen_ready: false,
            restored: false,
            refused: false,
            logged_grant: None,
            live_batch: None,
            ahead: VecDeque::new(),
            frontier: None,
            flush_scheduled: false,
            now_ns: 0,
            last_clone_ns: None,
            next_message: 0,
            directed: BoundedMap::new(MAX_OPEN),
            next_query: 0,
            queries: BoundedMap::new(MAX_OPEN),
            query_ids: BTreeMap::new(),
            pending: BTreeMap::new(),
            asked: asked::Asked::default(),
            held: VecDeque::new(),
            ready_check: ReadyCheck::default(),
            link_check: LinkCheck::default(),
            #[cfg(test)]
            declined: Vec::new(),
        }
    }
}

impl Host for Member {
    fn link_up(&mut self, now: Time, link: LinkId, peer: ServerId) {
        self.core.link_up(now, link, peer);
        self.link_when_ready(now);
    }
    fn link_down(&mut self, now: Time, link: LinkId) {
        self.core.link_down(now, link);
    }
    fn bytes(&mut self, now: Time, link: LinkId, data: Vec<u8>) {
        self.core.bytes(now, link, data);
        self.link_when_ready(now);
    }
    fn timer(&mut self, now: Time, timer: ServerTimer) {
        self.core.timer(now, timer);
    }
    /// The core's actions, after moving the `StateChanged` payloads aside into `ahead`.
    ///
    /// The runner carries out a drain's actions after the core handled the whole input, so when the adapter sees the
    /// first `StateChanged` of a drain, `state()` already includes the changes of the later ones. A flush in the
    /// middle of the drain (forced by a message that must not overtake its state) therefore sends the hints of the
    /// later changes too, so a `Live` with `full == false` is exactly its predecessor plus its hints; their own
    /// `StateChanged` then sends nothing.
    fn take_actions(&mut self) -> Vec<IrcAction> {
        let mut actions = self.core.take_actions();
        for action in &mut actions {
            if let IrcAction::Event(Event::StateChanged { inserted, full }) = action {
                self.st
                    .ahead
                    .push_back(Some((std::mem::take(inserted), *full)));
            }
        }
        actions
    }
    fn dial_targets(&self) -> Vec<(NetMember, String)> {
        self.core.dial_peers().clone()
    }
    fn network_chain(&self) -> &[ChainEntry] {
        &self.core.state().network_chain
    }
    /// The member leaves the network ([`ircu3_service::RunnerHandle::shutdown`]): it says goodbye on its links, so
    /// its neighbours split it off at once.
    fn shutdown(&mut self, now: Time) {
        self.core.shutdown(now);
    }
}

impl Member {
    pub(crate) fn new(core: ServiceCore, st: Adapter) -> Member {
        Member { core, st }
    }

    /// The core and the adapter's state, apart (for a freeze).
    pub(crate) fn into_parts(self) -> (ServiceCore, Adapter) {
        (self.core, self.st)
    }

    /// Gives the member its runner's handle (for the deferred live flush).
    pub(crate) fn set_handle(&mut self, me: RunnerHandle<Member>) {
        self.st.me = Some(me);
    }

    /// Sends `update` after any live changes batched before it, so nothing overtakes the state it follows.
    ///
    /// This flush ignores the clone-rate floor: a message, query or outcome must never reach the core before the
    /// state it was produced in, and holding it back for the floor would delay it instead.
    fn emit(&mut self, update: MeshUpdate) {
        self.flush_live();
        self.st.outbox.push(update);
    }

    /// Whether the member's grant holds `user.tls.fingerprint`, which ircu3's `ServiceCore::tls_fingerprint` needs.
    fn reads_tls_fingerprints(&self) -> bool {
        self.core
            .grant()
            .is_some_and(|g| g.has(Scope::UserTlsFingerprint))
    }

    /// The live state, cloned for the core. Records the time for the clone-rate floor.
    ///
    /// ircu3 exposes the live state only as a `&State`, so handing it to the core is a deep clone, O(network size);
    /// there is no cheap shared snapshot yet. The clone's duration is logged at DEBUG.
    ///
    /// The member's replica holds every user's TLS fingerprint whatever its grant; ircu3 gives one out only with
    /// `user.tls.fingerprint` (`ServiceCore::tls_fingerprint`). Without the scope the clone carries none.
    fn clone_state(&mut self) -> Arc<State> {
        let started = Instant::now();
        let mut state = self.core.state().clone();
        if !self.reads_tls_fingerprints() {
            state.tls_fingerprints.clear();
        }
        let state = Arc::new(state);
        tracing::debug!(
            target: TARGET,
            elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            users = state.users.len(),
            channels = state.channels.len(),
            "live state cloned"
        );
        self.st.last_clone_ns = Some(self.st.now_ns);
        state
    }

    /// Sends the batched live changes as one `Live`.
    ///
    /// Changes of one runner drain (one batch of link bytes, timers or calls) are batched and the state is cloned
    /// once, when the runner gets to the flush call scheduled by the first of them ([`Member::scheduled_flush`], which
    /// also keeps clones at least [`LIVE_FLUSH_MIN_INTERVAL`] apart), or earlier when another update must follow them
    /// ([`Member::emit`]).
    pub(crate) fn flush_live(&mut self) {
        let Some((mut hints, mut full)) = self.st.live_batch.take() else {
            return;
        };
        if !self.st.up || self.st.refused {
            return;
        }
        // The state already includes the changes still queued in this drain: send their hints along.
        for (inserted, f) in self.st.ahead.iter_mut().filter_map(Option::take) {
            hints.extend(inserted);
            full |= f;
        }
        if !self.reads_tls_fingerprints() {
            redact_tls_fingerprints(&mut hints);
        }
        let state = self.clone_state();
        self.st.outbox.push(MeshUpdate::Live {
            state,
            hints,
            full,
            frontier: self.st.frontier,
        });
        // A `NetworkConfig` among the hints may have changed the grant.
        self.check_grant();
    }

    /// The flush call [`Member::schedule_flush`] queued on the runner. Sooner than [`LIVE_FLUSH_MIN_INTERVAL`] after
    /// the previous clone it sleeps out the rest (in a spawned task) and is called again; meanwhile it stays the one
    /// pending flush, and later changes join the batch.
    pub(crate) fn scheduled_flush(&mut self, now: Time) {
        self.st.now_ns = now.mono_ns;
        if self.st.live_batch.is_none() {
            // Flushed by `emit` meanwhile, or dropped by a link change.
            self.st.flush_scheduled = false;
            return;
        }
        let floor = u64::try_from(LIVE_FLUSH_MIN_INTERVAL.as_nanos()).unwrap_or(u64::MAX);
        let due = self
            .st
            .last_clone_ns
            .map_or(0, |last| last.saturating_add(floor));
        if now.mono_ns < due
            && let Some(me) = self.st.me.clone()
        {
            let wait = Duration::from_nanos(due - now.mono_ns);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                me.call(|m: &mut Member, now| m.scheduled_flush(now));
            });
            return;
        }
        self.st.flush_scheduled = false;
        self.flush_live();
    }

    fn snapshot(&mut self) {
        self.st.live_batch = None;
        // The snapshot holds every change still queued in this drain.
        self.st.ahead.iter_mut().for_each(|slot| *slot = None);
        let state = self.clone_state();
        self.emit(MeshUpdate::Snapshot { state });
    }

    fn link(&mut self) {
        self.st.live_batch = None;
        self.st.up = true;
        self.st.restored = false;
        self.emit(MeshUpdate::Linked);
        self.snapshot();
    }

    /// Publishes the grant's scopes, logs them when they change, and refuses a grant with `sasl.answer`. Returns
    /// whether the adapter goes on.
    fn check_grant(&mut self) -> bool {
        let Some(grant) = self.core.grant() else {
            return true;
        };
        if grant.has(Scope::SaslAnswer) {
            self.refuse(SASL_REFUSAL);
            return false;
        }
        let scopes: BTreeSet<String> = grant.scopes.iter().map(|s| s.name().to_string()).collect();
        if self.st.logged_grant.as_ref() != Some(&scopes) {
            tracing::info!(target: TARGET, scopes = ?scopes, "ircu3 grant");
            for missing in self.st.module_scopes.difference(&scopes) {
                tracing::warn!(target: TARGET, scope = %missing, "a module scope is not in the ircu3 grant");
            }
            *self.st.grant.write().unwrap_or_else(|e| e.into_inner()) = Some(scopes.clone());
            self.st.logged_grant = Some(scopes);
        }
        true
    }

    /// Stops the adapter: `Warning` and `Lost` with `reason`, then the driver stops the runner.
    fn refuse(&mut self, reason: &str) {
        tracing::error!(target: TARGET, %reason, "ircu3 mesh refused");
        self.st.live_batch = None;
        self.emit(MeshUpdate::Warning(reason.to_string()));
        self.emit(MeshUpdate::Lost {
            reason: reason.to_string(),
        });
        self.st.up = false;
        self.st.refused = true;
        self.st.stop.notify_one();
    }

    /// Answers directed message `id` of `from` with `known: false` (the sender gets `401`, not the time-out's
    /// `402`): for the messages the adapter drops instead of handing to the core.
    fn decline_directed(&mut self, now: Time, from: OriginId, id: RequestId) {
        #[cfg(test)]
        self.st.declined.push((from, id));
        if let Err(e) = self.core.reply_directed(now, from, id, false) {
            tracing::debug!(target: TARGET, error = %e, "directed reply failed");
        }
    }

    fn message_id(&mut self) -> MessageId {
        self.st.next_message += 1;
        MessageId(self.st.next_message)
    }

    /// Every ircu3 event, inside the runner.
    pub(crate) fn on_event(&mut self, now: Time, event: Event) {
        self.st.now_ns = now.mono_ns;
        let event = match event {
            // The payload was moved aside by `take_actions` (unless the event came some other way).
            Event::StateChanged { inserted, full } => match self.st.ahead.pop_front() {
                Some(Some((inserted, full))) => Event::StateChanged { inserted, full },
                // Already sent with an earlier `Live`, or covered by a `Snapshot`.
                Some(None) => return,
                None => Event::StateChanged { inserted, full },
            },
            other => other,
        };
        if self.st.refused {
            // Stopping: still answer a directed message, so its sender gets `401` rather than `402` 10 s later.
            if let Event::Directed { from, id, .. } = event {
                self.decline_directed(now, from, id);
            }
            return;
        }
        match event {
            Event::Ready => {
                self.st.seen_ready = true;
                // A member restored from a freeze is ready at once, from its node state, before it has redialled a
                // hub: it links once a hub link is up (`link_when_ready`), so the core never sees a `Linked` that the
                // link watch takes back a second later, nor submits into a member with no link.
                if self.st.restored && self.core.linked_peers().is_empty() {
                    tracing::debug!(target: TARGET, "ircu3 ready without a hub link; linking once one is up");
                    return;
                }
                if self.check_grant() {
                    self.link();
                    self.retry_held(now);
                }
            }
            Event::StateChanged { inserted, full } => {
                if !self.st.up {
                    // Covered by the snapshot that follows the next `Linked`.
                    return;
                }
                match &mut self.st.live_batch {
                    Some((hints, f)) => {
                        hints.extend(inserted);
                        *f |= full;
                    }
                    None => self.st.live_batch = Some((inserted, full)),
                }
                self.schedule_flush();
            }
            // The core follows the live state; the final history only gives the frontier, for diagnostics. A loaded
            // snapshot or rebuilt log (behind `FinalReset`) reaches the live state as a `full` `StateChanged`.
            Event::Final { frontier, .. } | Event::FinalReset { frontier } => {
                self.st.frontier = Some(frontier);
            }
            Event::Message {
                message,
                recipients,
            } => self.on_message(message, recipients),
            Event::Directed {
                from,
                id,
                sender,
                nick,
                account,
                name,
                kind,
                text,
                ..
            } => {
                let Some(kind) = inbound_kind(kind) else {
                    tracing::debug!(target: TARGET, ?kind, "stealth message of an unmapped kind dropped");
                    self.decline_directed(now, from, id);
                    return;
                };
                let mid = self.message_id();
                // Keep "exactly one reply per Directed" even when the bounded map is full: the evicted
                // (oldest, never answered) message is declined, so its sender gets 401 rather than 402.
                if let Some((_, (old_from, old_id))) = self.st.directed.insert(mid, (from, id)) {
                    self.decline_directed(now, old_from, old_id);
                }
                self.emit(MeshUpdate::Message(InboundMessage {
                    id: mid,
                    from: sender,
                    from_nick: nick,
                    from_account: account,
                    secure: true,
                    target: InboundTarget::Stealth(stealth_name(&name)),
                    kind,
                    text,
                    seen_by: Vec::new(),
                }));
            }
            Event::Check { from, key, query } => {
                self.st.next_query += 1;
                let qid = QueryId(self.st.next_query);
                if let Some(old) = self.st.query_ids.insert((from, key), qid) {
                    self.st.queries.take(&old);
                }
                if let Some((_, evicted)) = self.st.queries.insert(qid, (from, key)) {
                    self.st.query_ids.remove(&evicted);
                }
                self.emit(MeshUpdate::Query(InboundQuery {
                    id: qid,
                    from,
                    kind: QueryKind::Check { key, query },
                }));
            }
            Event::CheckDone {
                from,
                key,
                disconnect,
            } => {
                let qid = match self.st.query_ids.remove(&(from, key)) {
                    Some(q) => {
                        self.st.queries.take(&q);
                        q
                    }
                    None => {
                        self.st.next_query += 1;
                        QueryId(self.st.next_query)
                    }
                };
                self.emit(MeshUpdate::Query(InboundQuery {
                    id: qid,
                    from,
                    kind: QueryKind::CheckDone { key, disconnect },
                }));
            }
            Event::Sasl { .. } | Event::SaslAbort { .. } => {
                tracing::warn!(target: TARGET, "SASL exchange ignored: {SASL_REFUSAL}");
            }
            // Only the spam filter (the member holding `sline`) gets these, and only it may answer; RustWorld never
            // holds that scope, so the asking server's hold timeout decides the message.
            Event::Spam { from, key, .. } | Event::SpamDone { from, key } => {
                tracing::debug!(target: TARGET, ?from, key, "spam filter event ignored: no sline scope");
            }
            Event::Confirmed { request } => self.outcome(request, Outcome::Confirmed),
            Event::Refused { request, reason } => self.outcome(request, Outcome::Refused(reason)),
            // No other node acknowledged the event within ircu3's ack timeout: no link, or this side of a split has
            // not healed. Informational only: `Confirmed` still follows once the event reaches another node, and the
            // outcome deadline decides otherwise.
            Event::Unconfirmed { request } => match self.st.pending.get(&request) {
                Some((id, _)) => {
                    tracing::info!(target: TARGET, action = id.0, "submission not acknowledged by any peer yet");
                }
                None => {
                    tracing::debug!(target: TARGET, request = request.0, "unconfirmed request no longer pending")
                }
            },
            Event::Warning { text } => self.emit(MeshUpdate::Warning(text)),
            Event::AccountLookup {
                request, result, ..
            } => self.on_account_lookup(request, result),
            Event::XReply {
                request,
                from,
                text,
                ..
            } => self.on_xreply(request, from, text),
            Event::XQueryFailed {
                request, reason, ..
            } => self.on_xquery_failed(request, reason),
            // RustWorld answers no XQUERY: the asker's query expires unanswered.
            Event::XQuery {
                from,
                routing,
                query,
            } => {
                tracing::debug!(target: TARGET, %from, %routing, %query, "XQUERY to RustWorld ignored");
            }
            // `Accepted`: the event exists; the outcome waits for `Confirmed`.
            Event::Accepted { .. } => {}
        }
    }

    /// Links a member that was ready while it had no hub link (see `Event::Ready`) as soon as a hub link is up and
    /// it is ready; cheap otherwise.
    fn link_when_ready(&mut self, now: Time) {
        if !self.st.restored || self.st.up || !self.st.seen_ready || self.st.refused {
            return;
        }
        if matches!(link_watch(&self.core, false, true), LinkChange::Relinked) && self.check_grant()
        {
            self.link();
            self.retry_held(now);
        }
    }

    fn schedule_flush(&mut self) {
        if self.st.flush_scheduled {
            return;
        }
        match &self.st.me {
            Some(me) => {
                self.st.flush_scheduled = true;
                me.call(|m: &mut Member, now| m.scheduled_flush(now));
            }
            None => self.flush_live(),
        }
    }

    fn outcome(&mut self, request: RequestId, outcome: Outcome) {
        if let Some((id, _)) = self.st.pending.remove(&request) {
            self.emit(MeshUpdate::Outcome { id, outcome });
        }
    }

    fn on_message(&mut self, message: ircu3_service::types::Message, recipients: Vec<SessionId>) {
        let Some(kind) = inbound_kind(message.kind) else {
            tracing::debug!(target: TARGET, kind = ?message.kind, "message of an unmapped kind dropped");
            return;
        };
        let targets: Vec<(InboundTarget, bool)> = match &message.target {
            IrcTarget::User(_) => recipients
                .iter()
                .map(|r| (InboundTarget::Pseudo(*r), false))
                .collect(),
            IrcTarget::Directed { .. } => recipients
                .iter()
                .map(|r| (InboundTarget::Pseudo(*r), true))
                .collect(),
            IrcTarget::Channel(c) => vec![(InboundTarget::Channel(c.clone()), false)],
            IrcTarget::Broadcast => {
                tracing::debug!(target: TARGET, "broadcast message dropped");
                return;
            }
        };
        let Some(sender) = sender_identity(&self.core, message.from) else {
            tracing::debug!(target: TARGET, msgid = %message.msgid(), "message from a user that is gone dropped");
            return;
        };
        for (target, secure) in targets {
            let id = self.message_id();
            self.emit(MeshUpdate::Message(InboundMessage {
                id,
                from: message.from,
                from_nick: sender.nick.clone(),
                from_account: sender.account.clone(),
                secure,
                target,
                kind: kind.clone(),
                text: message.text.clone(),
                seen_by: Vec::new(),
            }));
        }
    }

    /// One command from the core, inside the runner. `Shutdown` is the driver's.
    pub(crate) fn command(&mut self, now: Time, command: MeshCommand) {
        self.st.now_ns = now.mono_ns;
        match command {
            MeshCommand::Submit { id, action } => self.submit(now, id, action),
            MeshCommand::NewSession { reply } => {
                let _ = reply.send(self.core.new_session());
            }
            MeshCommand::XQueryDone { id } => self.xquery_done(now, id),
            MeshCommand::Shutdown { .. } => {}
        }
    }

    fn submit(&mut self, now: Time, id: ActionId, action: Action) {
        let deadline = now.mono_ns.saturating_add(OUTCOME_TIMEOUT_NS);
        self.dispatch_held(now, id, action, deadline);
    }

    /// Dispatches `action`; one ircu3 cannot take yet is held for a retry, keeping `deadline`.
    fn dispatch_held(&mut self, now: Time, id: ActionId, action: Action, deadline: u64) {
        if self.st.refused {
            self.emit(MeshUpdate::Outcome {
                id,
                outcome: Outcome::Refused("mesh backend stopped".to_string()),
            });
            return;
        }
        // Kept for a retry should ircu3 not be ready; the dispatch consumes its own copy.
        let retry = action.clone();
        match dispatch(
            &mut self.core,
            &self.st.queries,
            &mut self.st.directed,
            now,
            action,
        ) {
            Ok(Dispatched::Now) => self.emit(MeshUpdate::Outcome {
                id,
                outcome: Outcome::Confirmed,
            }),
            Ok(Dispatched::Pending(request)) => {
                self.st.pending.insert(request, (id, deadline));
            }
            Ok(Dispatched::Asked(request)) => {
                self.st.asked.insert(request, id);
                self.emit(MeshUpdate::Outcome {
                    id,
                    outcome: Outcome::Confirmed,
                });
            }
            Err(Undispatched::NotReady) => {
                tracing::debug!(target: TARGET, action = id.0, "ircu3 not ready; action held for a retry");
                self.st.held.push_back(Held {
                    id,
                    action: retry,
                    deadline,
                });
            }
            Err(Undispatched::Refused(reason)) => self.emit(MeshUpdate::Outcome {
                id,
                outcome: Outcome::Refused(reason),
            }),
        }
    }

    /// Tries the held actions again, in order: one past its deadline times out, one ircu3 still cannot take is held
    /// again.
    fn retry_held(&mut self, now: Time) {
        for held in std::mem::take(&mut self.st.held) {
            if held.deadline <= now.mono_ns {
                self.emit(MeshUpdate::Outcome {
                    id: held.id,
                    outcome: Outcome::TimedOut,
                });
            } else {
                self.dispatch_held(now, held.id, held.action, held.deadline);
            }
        }
    }

    /// Outcome time-outs, the link watch, the retry of held actions and the ready check.
    pub(crate) fn tick(&mut self, now: Time) {
        self.st.now_ns = now.mono_ns;
        if self.st.refused {
            return;
        }
        let expired: Vec<RequestId> = self
            .st
            .pending
            .iter()
            .filter(|(_, (_, deadline))| *deadline <= now.mono_ns)
            .map(|(r, _)| *r)
            .collect();
        for request in expired {
            self.outcome(request, Outcome::TimedOut);
        }
        match link_watch(&self.core, self.st.up, self.st.seen_ready) {
            LinkChange::Lost => {
                self.st.live_batch = None;
                self.st.up = false;
                self.emit(MeshUpdate::Lost {
                    reason: NO_HUB_LINK.into(),
                });
            }
            LinkChange::Relinked => {
                if self.check_grant() {
                    self.link();
                }
            }
            LinkChange::None => {}
        }
        self.retry_held(now);
        if let Some(w) = ready_check(
            &mut self.st.ready_check,
            &self.core,
            now,
            self.st.seen_ready,
        ) {
            self.emit(MeshUpdate::Warning(w.to_string()));
        }
        if let Some(w) = link_check(&mut self.st.link_check, &self.core, now) {
            self.emit(MeshUpdate::Warning(w));
        }
    }
}

/// Clears the fingerprint of every `UserTlsFingerprint` among `hints`, for a member without `user.tls.fingerprint`:
/// applied to a state without fingerprints they then leave it without any, as [`Member::clone_state`] hands it over.
fn redact_tls_fingerprints(hints: &mut [LogEvent]) {
    for hint in hints {
        if let Payload::UserTlsFingerprint { fingerprint, .. } = &mut hint.payload {
            *fingerprint = None;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;

    use ircu3_node::config::{LinkSpec, NetworkConfig, NodeConfig, Role};
    use ircu3_service::types::{Incarnation, Message, MsgKind as IrcKind, ServerId as IrcServerId};
    use rustworld_mesh::{MsgKind, SessionId};
    use tokio::sync::mpsc;

    use super::*;

    fn member() -> (Member, mpsc::Receiver<MeshUpdate>) {
        member_with(true)
    }

    /// The test member, linked to hub `h1` in the network config or (`linked` false) to no hub.
    fn member_with(linked: bool) -> (Member, mpsc::Receiver<MeshUpdate>) {
        let net = NetworkConfig {
            name: "testnet".into(),
            casemapping: "rfc1459".into(),
            members: vec![
                NetMember {
                    name: "h1".into(),
                    id: IrcServerId(1),
                    role: Role::Hub,
                    address: Some("h1:7000".into()),
                    cert_sha256: vec!["1".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
                NetMember {
                    name: "x".into(),
                    id: IrcServerId(9),
                    role: Role::Service,
                    address: None,
                    cert_sha256: vec!["9".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
            ],
            links: if linked {
                vec![LinkSpec {
                    a: "x".into(),
                    b: "h1".into(),
                }]
            } else {
                Vec::new()
            },
        };
        let node = NodeConfig::with_defaults("x", IrcServerId(9), net);
        let now = Time {
            wall_ms: 1_000,
            mono_ns: 0,
        };
        let core = ServiceCore::new(node, Incarnation(1), now);
        let (tx, rx) = mpsc::channel(64);
        let adapter = Adapter::new(
            Arc::new(outbox::Shared::new(tx)),
            Arc::new(RwLock::new(None)),
            BTreeSet::new(),
            Arc::new(Notify::new()),
        );
        (Member::new(core, adapter), rx)
    }

    fn now() -> Time {
        Time {
            wall_ms: 2_000,
            mono_ns: 1,
        }
    }

    fn drain(rx: &mut mpsc::Receiver<MeshUpdate>) -> Vec<MeshUpdate> {
        let mut out = Vec::new();
        while let Ok(u) = rx.try_recv() {
            out.push(u);
        }
        out
    }

    fn origin() -> OriginId {
        OriginId {
            server: IrcServerId(2),
            incarnation: Incarnation(5),
        }
    }

    fn reply(m: &mut Member, rx: &mut mpsc::Receiver<MeshUpdate>, query: QueryId) -> Outcome {
        m.command(
            now(),
            MeshCommand::Submit {
                id: ActionId(1),
                action: Action::CheckReply {
                    query,
                    reply: "OK".into(),
                },
            },
        );
        match drain(rx).pop() {
            Some(MeshUpdate::Outcome { outcome, .. }) => outcome,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn checks_map_to_queries_and_back() {
        let (mut m, mut rx) = member();
        m.on_event(
            now(),
            Event::Check {
                from: origin(),
                key: 7,
                query: "CHECK alice".into(),
            },
        );
        let Some(MeshUpdate::Query(q)) = drain(&mut rx).pop() else {
            panic!()
        };
        assert_eq!(q.from, origin());
        assert_eq!(
            q.kind,
            QueryKind::Check {
                key: 7,
                query: "CHECK alice".into()
            }
        );
        // The query is known: the reply reaches ircu3, which cannot take it yet (the member is not ready), so it is
        // held for a retry rather than refused.
        m.command(
            now(),
            MeshCommand::Submit {
                id: ActionId(1),
                action: Action::CheckReply {
                    query: q.id,
                    reply: "OK".into(),
                },
            },
        );
        assert!(drain(&mut rx).is_empty());
        assert_eq!(m.st.held.len(), 1);
        m.st.held.clear();
        m.on_event(
            now(),
            Event::CheckDone {
                from: origin(),
                key: 7,
                disconnect: true,
            },
        );
        let Some(MeshUpdate::Query(done)) = drain(&mut rx).pop() else {
            panic!()
        };
        assert_eq!(done.id, q.id);
        assert_eq!(
            done.kind,
            QueryKind::CheckDone {
                key: 7,
                disconnect: true
            }
        );
        // Done: forgotten.
        assert_eq!(
            reply(&mut m, &mut rx, q.id),
            Outcome::Refused(format!("unknown query {}", q.id.0))
        );
    }

    #[test]
    fn directed_maps_to_stealth_and_the_map_is_bounded() {
        let (mut m, mut rx) = member();
        let directed = |n: u64| Event::Directed {
            from: origin(),
            id: RequestId(n),
            sender: SessionId(42),
            nick: "alice".into(),
            user: "a".into(),
            host: "h".into(),
            account: Some("acc".into()),
            tls: false,
            name: "Debug%h@x.testnet".into(),
            kind: IrcKind::Notice,
            text: format!("t{n}"),
            tags: BTreeMap::new(),
        };
        m.on_event(now(), directed(1));
        let Some(MeshUpdate::Message(msg)) = drain(&mut rx).pop() else {
            panic!()
        };
        assert_eq!(msg.target, InboundTarget::Stealth("Debug".into()));
        assert_eq!(msg.from, SessionId(42));
        assert_eq!(msg.from_nick, "alice");
        assert_eq!(msg.from_account.as_deref(), Some("acc"));
        assert!(msg.secure);
        assert_eq!(msg.kind, MsgKind::Notice);
        for n in 2..=(MAX_OPEN as u64 + 1) {
            m.on_event(now(), directed(n));
        }
        drain(&mut rx);
        assert_eq!(m.st.directed.len(), MAX_OPEN);
        // The oldest was evicted.
        assert!(!m.st.directed.contains_key(&msg.id));
        assert!(m.st.directed.contains_key(&MessageId(2)));
    }

    fn directed_of(kind: IrcKind, n: u64) -> Event {
        Event::Directed {
            from: origin(),
            id: RequestId(n),
            sender: SessionId(42),
            nick: "alice".into(),
            user: "a".into(),
            host: "h".into(),
            account: None,
            tls: false,
            name: "debug@x.testnet".into(),
            kind,
            text: String::new(),
            tags: BTreeMap::new(),
        }
    }

    #[test]
    fn directed_of_an_unmapped_kind_is_declined_not_dropped() {
        let (mut m, mut rx) = member();
        m.on_event(now(), directed_of(IrcKind::Tagmsg, 1));
        m.on_event(now(), directed_of(IrcKind::Wallops, 2));
        // No update for the core, and exactly one `known: false` reply each.
        assert!(drain(&mut rx).is_empty());
        assert_eq!(
            m.st.declined,
            vec![(origin(), RequestId(1)), (origin(), RequestId(2))]
        );
        assert_eq!(m.st.directed.len(), 0);
        // A mapped kind goes to the core and is not declined.
        m.on_event(now(), directed_of(IrcKind::Privmsg, 3));
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Message(_)]
        ));
        assert_eq!(m.st.declined.len(), 2);
    }

    #[test]
    fn directed_after_a_refusal_is_declined() {
        let (mut m, mut rx) = member();
        m.refuse("test");
        drain(&mut rx);
        m.on_event(now(), directed_of(IrcKind::Privmsg, 4));
        assert!(drain(&mut rx).is_empty());
        assert_eq!(m.st.declined, vec![(origin(), RequestId(4))]);
    }

    #[test]
    fn messages_from_unknown_senders_and_broadcasts_are_dropped_sasl_ignored() {
        let (mut m, mut rx) = member();
        let message = |target| Message {
            origin: origin(),
            msg_seq: 1,
            stamp: Stamp::ZERO,
            after_seq: 0,
            from: SessionId(42),
            target,
            kind: IrcKind::Privmsg,
            text: "hi".into(),
            tags: BTreeMap::new(),
        };
        // The sender is not in the live state: the message is dropped.
        m.on_event(
            now(),
            Event::Message {
                message: message(IrcTarget::User(SessionId(1))),
                recipients: vec![SessionId(1)],
            },
        );
        m.on_event(
            now(),
            Event::Message {
                message: message(IrcTarget::Broadcast),
                recipients: vec![SessionId(1)],
            },
        );
        m.on_event(
            now(),
            Event::SaslAbort {
                from: origin(),
                id: RequestId(1),
            },
        );
        // Spam verdicts are for the member holding `sline`, which RustWorld never does: nothing to forward.
        m.on_event(
            now(),
            Event::Spam {
                from: origin(),
                key: 4,
                sender: SessionId(42),
                target: ircu3_service::types::SpamTarget::Channel("#c".into()),
                captures: String::new(),
            },
        );
        m.on_event(
            now(),
            Event::SpamDone {
                from: origin(),
                key: 4,
            },
        );
        assert!(drain(&mut rx).is_empty());
    }

    fn at_ms(ms: u64) -> Time {
        Time {
            wall_ms: 2_000 + ms,
            mono_ns: ms * 1_000_000,
        }
    }

    /// A log event whose `seq` is `n`.
    fn hint(n: u64) -> LogEvent {
        LogEvent {
            origin: origin(),
            seq: n,
            stamp: stamp(n),
            session: None,
            payload: ircu3_service::types::Payload::Probe { value: n },
        }
    }

    fn stamp(n: u64) -> Stamp {
        Stamp {
            wall_ms: n,
            counter: 0,
            server: IrcServerId(1),
            incarnation: Incarnation(1),
        }
    }

    fn changed(seqs: &[u64], full: bool) -> Event {
        Event::StateChanged {
            inserted: seqs.iter().map(|n| hint(*n)).collect(),
            full,
        }
    }

    /// Opens no link: the runner of the unit tests never dials anything.
    struct NoLinks;

    impl ircu3_service::Connector for NoLinks {
        fn connect(
            &self,
            _peer: &NetMember,
            _address: &str,
        ) -> ircu3_service::runner::BoxFuture<std::io::Result<ircu3_service::runner::BoxStream>>
        {
            Box::pin(std::future::pending())
        }
    }

    /// A member with a runner handle whose calls are queued and never run: the tests run the scheduled flush
    /// themselves, at the time they choose. Keep the returned runner alive.
    fn scheduled_member() -> (
        Member,
        mpsc::Receiver<MeshUpdate>,
        ircu3_service::Runner<Member>,
    ) {
        let (mut m, rx) = member();
        let (idle, _) = member();
        let runner = ircu3_service::Runner::new(idle, Arc::new(NoLinks));
        m.set_handle(runner.handle());
        (m, rx, runner)
    }

    /// The member, linked at `at` (`Linked` and `Snapshot` drained).
    fn link_at(m: &mut Member, rx: &mut mpsc::Receiver<MeshUpdate>, at: Time) {
        m.on_event(at, Event::Ready);
        assert!(matches!(
            drain(rx).as_slice(),
            [MeshUpdate::Linked, MeshUpdate::Snapshot { .. }]
        ));
    }

    fn seqs(hints: &[LogEvent]) -> Vec<u64> {
        hints.iter().map(|h| h.seq).collect()
    }

    #[test]
    fn state_changes_before_ready_are_dropped_and_warnings_forwarded() {
        let (mut m, mut rx) = member();
        m.on_event(now(), changed(&[1], false));
        m.on_event(
            now(),
            Event::Warning {
                text: "careful".into(),
            },
        );
        let got = drain(&mut rx);
        assert_eq!(got.len(), 1);
        assert!(matches!(&got[0], MeshUpdate::Warning(w) if w == "careful"));
        assert!(m.st.live_batch.is_none());
    }

    #[tokio::test]
    async fn state_changes_of_one_drain_make_one_live() {
        let (mut m, mut rx, _runner) = scheduled_member();
        link_at(&mut m, &mut rx, at_ms(0));
        m.on_event(at_ms(100), changed(&[1], false));
        m.on_event(at_ms(100), changed(&[2, 3], true));
        m.on_event(at_ms(100), changed(&[4], false));
        // Waiting for the flush the first one scheduled.
        assert!(drain(&mut rx).is_empty());
        m.scheduled_flush(at_ms(100));
        let got = drain(&mut rx);
        let [
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            },
        ] = got.as_slice()
        else {
            panic!("{got:?}")
        };
        assert_eq!(seqs(hints), vec![1, 2, 3, 4]);
        assert!(*full);
        assert_eq!(*frontier, None);
        assert_eq!(**state, *m.core.state());
        // Nothing left: a second run of the flush sends nothing.
        m.scheduled_flush(at_ms(200));
        assert!(drain(&mut rx).is_empty());
    }

    #[tokio::test]
    async fn finals_only_set_the_frontier_of_the_next_live() {
        let (mut m, mut rx, _runner) = scheduled_member();
        link_at(&mut m, &mut rx, at_ms(0));
        m.on_event(
            at_ms(100),
            Event::Final {
                events: vec![hint(1)],
                frontier: stamp(5),
            },
        );
        m.on_event(at_ms(100), Event::FinalReset { frontier: stamp(7) });
        m.scheduled_flush(at_ms(100));
        assert!(drain(&mut rx).is_empty());
        m.on_event(at_ms(200), changed(&[2], false));
        m.scheduled_flush(at_ms(200));
        let got = drain(&mut rx);
        assert!(
            matches!(
                got.as_slice(),
                [MeshUpdate::Live { frontier: Some(f), hints, full: false, .. }]
                    if *f == stamp(7) && seqs(hints) == vec![2]
            ),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn a_message_after_a_state_change_follows_its_live_at_once() {
        let (mut m, mut rx, _runner) = scheduled_member();
        link_at(&mut m, &mut rx, at_ms(0));
        // Within the clone-rate floor of the snapshot: ordering beats the floor.
        m.on_event(at_ms(1), changed(&[1], false));
        m.on_event(at_ms(1), directed_of(IrcKind::Privmsg, 1));
        let got = drain(&mut rx);
        assert!(
            matches!(
                got.as_slice(),
                [MeshUpdate::Live { hints, .. }, MeshUpdate::Message(_)] if seqs(hints) == vec![1]
            ),
            "{got:?}"
        );
        // The scheduled flush finds nothing left.
        m.scheduled_flush(at_ms(100));
        assert!(drain(&mut rx).is_empty());
    }

    #[tokio::test]
    async fn flushes_closer_than_the_floor_are_delayed() {
        let (mut m, mut rx, _runner) = scheduled_member();
        link_at(&mut m, &mut rx, at_ms(1_000));
        // 10 ms after the snapshot's clone: delayed.
        m.on_event(at_ms(1_010), changed(&[1], false));
        m.scheduled_flush(at_ms(1_010));
        assert!(drain(&mut rx).is_empty());
        assert!(m.st.flush_scheduled, "a delayed flush is pending");
        // More changes meanwhile join the batch; they schedule nothing more.
        m.on_event(at_ms(1_020), changed(&[2], false));
        assert!(drain(&mut rx).is_empty());
        // The delayed flush runs once the floor passed.
        m.scheduled_flush(at_ms(1_025));
        let got = drain(&mut rx);
        assert!(
            matches!(got.as_slice(), [MeshUpdate::Live { hints, .. }] if seqs(hints) == vec![1, 2]),
            "{got:?}"
        );
        assert!(!m.st.flush_scheduled);
        // 24 ms after that flush: delayed again.
        m.on_event(at_ms(1_049), changed(&[3], false));
        m.scheduled_flush(at_ms(1_049));
        assert!(drain(&mut rx).is_empty());
        m.scheduled_flush(at_ms(1_050));
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Live { .. }]
        ));
    }

    #[tokio::test]
    async fn a_delayed_flush_runs_once_the_floor_passed() {
        // The member under a real runner: the change right after the snapshot waits out the floor in a sleep.
        let (m, mut rx) = member();
        let runner = ircu3_service::Runner::new(m, Arc::new(NoLinks));
        let handle = runner.handle();
        let me = handle.clone();
        handle.call(move |m: &mut Member, _| m.set_handle(me));
        let run = tokio::spawn(runner.run(|m: &mut Member, now, e| m.on_event(now, e)));
        let started = Instant::now();
        handle.call(|m: &mut Member, now| {
            m.on_event(now, Event::Ready);
            m.on_event(now, changed(&[1], false));
        });
        let mut got = Vec::new();
        while got.len() < 3 {
            let u = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            got.push(u);
        }
        assert!(
            matches!(
                got.as_slice(),
                [MeshUpdate::Linked, MeshUpdate::Snapshot { .. }, MeshUpdate::Live { hints, .. }]
                    if seqs(hints) == vec![1]
            ),
            "{got:?}"
        );
        assert!(started.elapsed() >= LIVE_FLUSH_MIN_INTERVAL);
        handle.stop();
        let _ = run.await;
    }

    #[tokio::test]
    async fn changes_queued_behind_a_flush_go_out_with_it() {
        // One runner drain can hold several `StateChanged`; `state()` already includes them all when the first is
        // handled. A flush in the middle (forced by a message) takes the later ones' hints along, and those are then
        // skipped.
        let (mut m, mut rx, _runner) = scheduled_member();
        link_at(&mut m, &mut rx, at_ms(0));
        m.st.ahead.push_back(Some((vec![hint(1)], false)));
        m.st.ahead.push_back(Some((vec![hint(2)], true)));
        m.on_event(at_ms(100), changed(&[], false));
        m.on_event(at_ms(100), directed_of(IrcKind::Privmsg, 1));
        m.on_event(at_ms(100), changed(&[], false));
        m.scheduled_flush(at_ms(100));
        let got = drain(&mut rx);
        assert!(
            matches!(
                got.as_slice(),
                [MeshUpdate::Live { hints, full: true, .. }, MeshUpdate::Message(_)]
                    if seqs(hints) == vec![1, 2]
            ),
            "{got:?}"
        );
        assert!(m.st.ahead.is_empty());
    }

    #[tokio::test]
    async fn a_link_skips_changes_queued_behind_it() {
        // The snapshot after `Ready` already holds the changes still queued in the same drain.
        let (mut m, mut rx, _runner) = scheduled_member();
        m.st.ahead.push_back(Some((vec![hint(1)], false)));
        link_at(&mut m, &mut rx, at_ms(0));
        m.on_event(at_ms(0), changed(&[], false));
        m.scheduled_flush(at_ms(100));
        assert!(drain(&mut rx).is_empty());
        assert!(m.st.ahead.is_empty());
    }

    /// A `Quit` of a session the core made up: valid for ircu3's checks up to readiness.
    fn quit(n: u128) -> Action {
        Action::Quit {
            session: SessionId(n),
            reason: "bye".into(),
        }
    }

    fn outcomes(updates: Vec<MeshUpdate>) -> Vec<(ActionId, Outcome)> {
        updates
            .into_iter()
            .filter_map(|u| match u {
                MeshUpdate::Outcome { id, outcome } => Some((id, outcome)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_restored_member_ready_without_a_hub_link_does_not_link() {
        let (mut m, mut rx) = member();
        m.st.restored = true;
        m.on_event(at_ms(0), Event::Ready);
        // Ready from the restored node state, but no hub link: nothing for the core yet.
        assert!(drain(&mut rx).is_empty());
        assert!(m.st.seen_ready && !m.st.up);
        // The tick's link watch agrees: not linked, nothing to report.
        m.tick(at_ms(1_000));
        assert!(drain(&mut rx).is_empty());
        // A member restored in place that was linked tells the core `Lost` first, and waits the same way.
        let (mut m, mut rx) = member();
        m.on_event(at_ms(0), Event::Ready);
        drain(&mut rx);
        m.st.resumed("rolled back");
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Lost { reason }] if reason == "rolled back"
        ));
        m.on_event(at_ms(10), Event::Ready);
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn a_submission_while_not_ready_is_held_not_refused() {
        let (mut m, mut rx) = member();
        m.command(
            at_ms(0),
            MeshCommand::Submit {
                id: ActionId(4),
                action: quit(1),
            },
        );
        // No refusal: the action waits for the member to be ready.
        assert!(drain(&mut rx).is_empty());
        assert_eq!(m.st.held.len(), 1);
        // `Ready` retries it; still not ready underneath, so it stays held with its first deadline.
        m.on_event(at_ms(5_000), Event::Ready);
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Linked, MeshUpdate::Snapshot { .. }]
        ));
        assert_eq!(m.st.held.len(), 1);
        // (The ticks also report the link lost: the unit-test member has no hub link.)
        m.tick(at_ms(9_999));
        assert_eq!(outcomes(drain(&mut rx)), vec![]);
        // Ten seconds after the submission it times out, as an unanswered submission does.
        m.tick(at_ms(10_000));
        assert_eq!(
            outcomes(drain(&mut rx)),
            vec![(ActionId(4), Outcome::TimedOut)]
        );
        assert!(m.st.held.is_empty());
    }

    #[test]
    fn held_submissions_keep_their_order() {
        let (mut m, mut rx) = member();
        for id in 1..=3 {
            m.command(
                at_ms(id),
                MeshCommand::Submit {
                    id: ActionId(id),
                    action: quit(u128::from(id)),
                },
            );
        }
        m.tick(at_ms(500));
        assert_eq!(outcomes(drain(&mut rx)), vec![]);
        let ids: Vec<ActionId> = m.st.held.iter().map(|h| h.id).collect();
        assert_eq!(ids, vec![ActionId(1), ActionId(2), ActionId(3)]);
    }

    #[test]
    fn other_submit_errors_are_still_refusals() {
        let (mut m, mut rx) = member();
        // An unknown query is refused by the adapter itself, ready or not.
        m.command(
            now(),
            MeshCommand::Submit {
                id: ActionId(2),
                action: Action::CheckReply {
                    query: QueryId(77),
                    reply: "OK".into(),
                },
            },
        );
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Outcome {
                id: ActionId(2),
                outcome: Outcome::Refused(_)
            }]
        ));
        assert!(m.st.held.is_empty());
    }

    #[test]
    fn unconfirmed_is_informational_and_confirmed_still_follows() {
        let (mut m, mut rx) = member();
        m.st.pending
            .insert(RequestId(3), (ActionId(8), 10_000_000_000));
        m.on_event(
            now(),
            Event::Unconfirmed {
                request: RequestId(3),
            },
        );
        // No outcome: the submission is still pending.
        assert!(drain(&mut rx).is_empty());
        assert!(m.st.pending.contains_key(&RequestId(3)));
        m.on_event(
            now(),
            Event::Confirmed {
                request: RequestId(3),
            },
        );
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Outcome {
                id: ActionId(8),
                outcome: Outcome::Confirmed
            }]
        ));
        // An `Unconfirmed` for a request no longer pending changes nothing.
        m.on_event(
            now(),
            Event::Unconfirmed {
                request: RequestId(3),
            },
        );
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn outcomes_time_out_after_ten_seconds() {
        let (mut m, mut rx) = member();
        m.st.pending.insert(RequestId(3), (ActionId(8), 10));
        m.tick(Time {
            wall_ms: 0,
            mono_ns: 9,
        });
        assert!(drain(&mut rx).is_empty());
        m.tick(Time {
            wall_ms: 0,
            mono_ns: 10,
        });
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [MeshUpdate::Outcome {
                id: ActionId(8),
                outcome: Outcome::TimedOut
            }]
        ));
        m.on_event(
            now(),
            Event::Confirmed {
                request: RequestId(3),
            },
        );
        assert!(drain(&mut rx).is_empty());
    }

    /// A member with no hub link warns after 30 s, naming the hub it dials, and again only every 5 minutes.
    #[test]
    fn no_hub_link_warns_naming_the_hubs_dialled() {
        let (mut m, mut rx) = member();
        let warnings = |rx: &mut mpsc::Receiver<MeshUpdate>| -> Vec<String> {
            drain(rx)
                .into_iter()
                .filter_map(|u| match u {
                    MeshUpdate::Warning(w) if w.starts_with("no hub link") => Some(w),
                    _ => None,
                })
                .collect()
        };
        m.tick(at_ms(0));
        m.tick(at_ms(29_999));
        assert!(warnings(&mut rx).is_empty());
        m.tick(at_ms(30_000));
        let w = warnings(&mut rx);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("dialling h1 at h1:7000"), "{w:?}");
        m.tick(at_ms(60_000));
        assert!(warnings(&mut rx).is_empty(), "not again within 5 minutes");
        m.tick(at_ms(330_000));
        assert_eq!(warnings(&mut rx).len(), 1);
    }

    /// A member the network config links to no hub says it has none to dial.
    #[test]
    fn no_link_in_the_config_says_there_is_no_hub_to_dial() {
        let (mut m, mut rx) = member_with(false);
        m.tick(at_ms(0));
        m.tick(at_ms(30_000));
        let w: Vec<String> = drain(&mut rx)
            .into_iter()
            .filter_map(|u| match u {
                MeshUpdate::Warning(w) if w.starts_with("no hub link") => Some(w),
                _ => None,
            })
            .collect();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].contains("no hub to dial") && w[0].contains("[[link]]"),
            "{w:?}"
        );
    }
}
