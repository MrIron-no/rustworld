//! The instance the core runs: answers the registration checks on the core's delivery task and hands everything else
//! to the module task.
//!
//! The core delivers an instance's events one at a time, so an event that waits (a command reading the database, a
//! maintenance pass) holds back every event behind it, registration checks included; and the checks fail open, so a
//! check that waits past ircu3's timeout lets its client in unchecked. The [`Runner`] therefore never waits: it answers
//! `RegCheck` and `RegCheckDone`, and runs the post-connect limits of `UserConnected` and `Resync`, from the shared
//! [`Checks`](crate::checks::Checks) at once, then queues the event for the module task, which runs [`CControl`] (the
//! commands, the HTTP API, the tables, the maintenance) in event order on a task of its own.
//!
//! # Falling behind
//!
//! The queue keeps event order and is bounded whatever happens. Events fall in three classes:
//!
//! - **Discarded at once**: the `ActionOutcome` of an action the module task does not wait for (check answers,
//!   replies, notices, kicks: everything sent without waiting). Only the outcomes of the channel G-lines and the
//!   remote opers (`auto_op`) it waits for reach it; discarding the others is no loss and triggers nothing. A `LogRecord` (a log line to copy to the opers
//!   with `get_logs`) that finds the droppable events at their limit is discarded the same way: a `Resync` would not
//!   bring it back. The log lines discarded are counted and the count logged once there is room again.
//! - **Kept**: events no `Resync` replaces or that the module must not miss: timers, the outcomes it waits for, the end
//!   of paced batches and temporary users, the link signals (`Ready`, `LinkLost`, `Resync`, `Shutdown`), and servers
//!   linking and splitting (the servers table follows them). They are bounded by a separate, much larger limit
//!   ([`KEPT_QUEUE`]); past it, which only a module task stuck for a long time reaches, the oldest kept event is dropped
//!   with an error and a `Resync` is forced.
//! - **Droppable**: everything else (commands, API requests, network deltas). At most [`QUEUE`] wait; past that such
//!   an event is dropped rather than holding up the checks. A command from a known oper is answered that the service
//!   is busy ([`BUSY`], at most once per sender every [`BUSY_INTERVAL`]; an unknown sender gets nothing, so a flood
//!   cannot make the service talk); an HTTP API request is answered `503`; and a `Resync` with the network state of the
//!   next event is queued ahead of it once there is room again, as the core does for a module whose inbox overflows.
//!   The kinds dropped are counted and logged then. A dropped `Join` loses its auto-op (an IRC operator joining an
//!   oper channel is not opped): acceptable, the `Resync` does not replay joins.
//!
//! The `Resync` waits for the next event the runner receives. Some event always comes within the maintenance interval,
//! the module's own timer, so the delay is bounded by it.
//!
//! # Hot upgrade
//!
//! The runner hands over the clients authenticated as opers (see `auth`), which it shares with the module task, so a
//! login is announced once across an upgrade. Nothing else is carried.
//!
//! A panic of the module task ends the instance at its next event, as a panic in `handle` would. Dropping the runner
//! (an unload or a reload) ends the module task, and with it the tasks waiting for the network's answers.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustworld_core::{
    BoxFuture, CallEnvelope, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent,
};
use rustworld_mesh::{MsgKind, SessionId};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant};
use tracing::Instrument;

use crate::checks::{self, SharedChecks};
use crate::cmd_changline::{WantedOutcomes, lock_wanted};
use crate::{CControl, Config};

/// How many droppable events wait for the module task at most. Each queued event holds the network state it came with
/// (an `Arc<State>`); while the module task is behind, those states stay in memory alongside the live one, so the
/// bound is also what keeps a stalled module task from pinning an unbounded number of old states.
pub const QUEUE: usize = 4096;

/// How many kept events wait for the module task at most (see the module documentation).
pub const KEPT_QUEUE: usize = 16 * QUEUE;

/// The answer to a command from an oper dropped because the module task was too far behind.
pub const BUSY: &str =
    "The service is busy and could not run your command; please try again in a moment";

/// The shortest time between two [`BUSY`] answers to one sender.
pub const BUSY_INTERVAL: Duration = Duration::from_secs(5);

/// What the queue does with an event (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Discard,
    Kept,
    Droppable,
}

/// The class of `event`; `wanted` holds the outcomes the module task waits for.
fn class(event: &NetEvent, wanted: &WantedOutcomes) -> Class {
    match event {
        NetEvent::ActionOutcome { id, .. } => {
            if lock_wanted(wanted).contains(id) {
                Class::Kept
            } else {
                Class::Discard
            }
        }
        NetEvent::Timer { .. }
        | NetEvent::PacedDone { .. }
        | NetEvent::TempDone { .. }
        | NetEvent::Ready
        | NetEvent::LinkLost { .. }
        | NetEvent::Resync
        | NetEvent::Shutdown { .. }
        | NetEvent::ServerLinked { .. }
        | NetEvent::ServerSplit { .. } => Class::Kept,
        _ => Class::Droppable,
    }
}

/// The events waiting for the module task, in order, each with whether it is droppable.
#[derive(Default)]
struct Queue {
    items: VecDeque<(Delivery, bool)>,
    droppable: usize,
    kept: usize,
    closed: bool,
}

/// The queue and its wake-up, shared by the runner and the module task.
#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    notify: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next event, waiting for one; `None` once closed.
    async fn next(&self) -> Option<Delivery> {
        loop {
            {
                let mut q = self.lock();
                if let Some((d, droppable)) = q.items.pop_front() {
                    if droppable {
                        q.droppable -= 1;
                    } else {
                        q.kept -= 1;
                    }
                    return Some(d);
                }
                if q.closed {
                    return None;
                }
            }
            // A push between the unlock and here leaves a permit, so this returns at once.
            self.notify.notified().await;
        }
    }
}

/// The module task and the queue to it.
struct Worker {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
    /// How many events the task has handled.
    handled: Arc<AtomicU64>,
    /// How many events were queued for it.
    queued: u64,
    /// G-line actions of commands and the API waiting for the network.
    in_flight: Arc<AtomicUsize>,
}

/// The ccontrol instance as the core runs it (see the module documentation).
pub struct Runner {
    config: Config,
    checks: SharedChecks,
    /// The outcomes the module task waits for.
    wanted: WantedOutcomes,
    /// The clients authenticated as opers, shared with the module task (saved and restored across a hot upgrade).
    auth: crate::auth::SharedSessions,
    /// The module, until `init` hands it to its task.
    module: Option<CControl>,
    worker: Option<Worker>,
    /// How many droppable events may wait ([`QUEUE`]).
    capacity: usize,
    /// How many kept events may wait ([`KEPT_QUEUE`]).
    kept_capacity: usize,
    /// The kinds of the events dropped since the queue last had room, with their counts.
    dropped: BTreeMap<String, u64>,
    /// Events were dropped: a `Resync` is due once the queue has room.
    resync_due: bool,
    /// How many `LogRecord`s were discarded since the queue last had room.
    logs_discarded: u64,
    /// When each sender was last answered [`BUSY`].
    busy: BTreeMap<SessionId, Instant>,
    /// A failed [`BUSY`] answer was logged in this drop episode.
    busy_failure_logged: bool,
    /// The kinds of the events queued, in order (tests only).
    #[cfg(test)]
    forwarded: Vec<rustworld_core::EventKind>,
}

impl Runner {
    /// The instance from its parsed config.
    pub fn new(config: Config) -> Runner {
        Runner::with_module(CControl::behind_runner(config), QUEUE, KEPT_QUEUE)
    }

    /// The runner of `module` with the given queue limits.
    fn with_module(module: CControl, capacity: usize, kept_capacity: usize) -> Runner {
        Runner {
            config: module.config.clone(),
            checks: module.checks.clone(),
            wanted: module.pending_glines.wanted(),
            auth: module.auth.shared(),
            module: Some(module),
            worker: None,
            capacity,
            kept_capacity,
            dropped: BTreeMap::new(),
            resync_due: false,
            logs_discarded: 0,
            busy: BTreeMap::new(),
            busy_failure_logged: false,
            #[cfg(test)]
            forwarded: Vec::new(),
        }
    }

    /// Starts the module task on `module`, which is initialised already.
    fn start(&mut self, ctx: &Ctx, mut module: CControl) {
        let shared = Arc::new(Shared::default());
        let handled = Arc::new(AtomicU64::new(0));
        let (task_shared, task_handled) = (Arc::clone(&shared), Arc::clone(&handled));
        let mut answers = module.gline_ops.take_receiver();
        let in_flight = module.gline_ops.in_flight();
        let task_ctx = ctx.clone();
        let span = ctx.log().clone();
        let task = tokio::spawn(
            async move {
                loop {
                    // The network's answers to G-lines of commands and the API come back here too, between events.
                    let answer = async {
                        match answers.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    };
                    // Events first: a network event queued before an answer (a G-line removed before this one was
                    // set, say) is handled before the answer, never after.
                    tokio::select! {
                        biased;
                        d = task_shared.next() => {
                            let Some(d) = d else { break };
                            if let Err(e) = module.handle(&task_ctx, d).await {
                                tracing::warn!(error = %e, "ccontrol event failed");
                            }
                            task_handled.fetch_add(1, Ordering::Release);
                        }
                        Some(answered) = answer => module.on_gline_answer(&task_ctx, answered).await,
                    }
                }
            }
            .instrument(span),
        );
        self.worker = Some(Worker {
            shared,
            task,
            handled,
            queued: 0,
            in_flight,
        });
    }

    /// Queues `d` for the module task by its class (see the module documentation), after a due `Resync` once there is
    /// room. A module task that ended (it panicked) passes its panic on.
    async fn forward(&mut self, ctx: &Ctx, d: Delivery) -> Result<(), ModuleError> {
        let Some(worker) = self.worker.as_ref() else {
            return Ok(());
        };
        if worker.task.is_finished() {
            return self.ended().await;
        }
        let class = class(&d.event, &self.wanted);
        if class == Class::Discard {
            return Ok(());
        }
        let full = worker.shared.lock().droppable >= self.capacity;
        if full && matches!(d.event, NetEvent::LogRecord { .. }) {
            self.logs_discarded += 1;
            return Ok(());
        }
        if !full && self.logs_discarded > 0 {
            let text = format!(
                "the module task was behind; {} log lines were not copied to the opers with get_logs",
                std::mem::take(&mut self.logs_discarded)
            );
            ctx.log_event(tracing::Level::WARN, None, &text);
        }
        if full && class == Class::Droppable {
            self.drop_event(ctx, &d);
            return Ok(());
        }
        if !full && self.resync_due {
            // A Resync or Shutdown behind it, or a Resync already queued, makes another Resync pointless.
            let queued = worker
                .shared
                .lock()
                .items
                .iter()
                .any(|(d, _)| matches!(d.event, NetEvent::Resync));
            self.caught_up(ctx);
            if !queued && !matches!(d.event, NetEvent::Resync | NetEvent::Shutdown { .. }) {
                let resync = Delivery {
                    event: NetEvent::Resync,
                    snapshot: Arc::clone(&d.snapshot),
                    seq: None,
                };
                self.push(ctx, resync, false);
            }
        }
        self.push(ctx, d, class == Class::Droppable);
        Ok(())
    }

    /// The module task ended (it panicked): passes its panic on.
    async fn ended(&mut self) -> Result<(), ModuleError> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        match worker.task.await {
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            _ => Err(ModuleError::Other("the module task has ended".to_owned())),
        }
    }

    /// Puts `d` on the queue. A kept event past [`Self::kept_capacity`] drops the oldest kept event and forces a
    /// `Resync`.
    fn push(&mut self, ctx: &Ctx, d: Delivery, droppable: bool) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        #[cfg(test)]
        let kind = d.event.kind();
        let mut evicted = None;
        let resync_queued;
        {
            let mut q = worker.shared.lock();
            if droppable {
                q.droppable += 1;
            } else {
                if q.kept >= self.kept_capacity
                    && let Some(at) = q.items.iter().position(|(_, droppable)| !droppable)
                    && let Some((old, _)) = q.items.remove(at)
                {
                    q.kept -= 1;
                    evicted = Some(old.event.kind());
                }
                q.kept += 1;
            }
            q.items.push_back((d, droppable));
            resync_queued = q
                .items
                .iter()
                .any(|(d, _)| matches!(d.event, NetEvent::Resync));
        }
        worker.shared.notify.notify_one();
        worker.queued += 1;
        if let Some(kind) = evicted {
            // The evicted event was counted as queued and will never be handled.
            worker.queued -= 1;
            let text = format!(
                "the module task is stuck: {} events it must not miss are waiting; dropped the oldest ({kind:?}) and \
                 resyncing",
                self.kept_capacity
            );
            ctx.log_event(tracing::Level::ERROR, None, &text);
            *self.dropped.entry(format!("{kind:?}")).or_default() += 1;
            // A Resync already queued comes after the evicted event and stands for it.
            self.resync_due = !resync_queued;
        }
        #[cfg(test)]
        self.forwarded.push(kind);
    }

    /// Drops `d`: answers a dropped command or API request that the service is busy, counts its kind and makes a
    /// `Resync` due.
    fn drop_event(&mut self, ctx: &Ctx, d: &Delivery) {
        if self.dropped.is_empty() {
            ctx.log_event(
                tracing::Level::WARN,
                None,
                "the module task is too far behind; dropping events until it catches up",
            );
        }
        *self
            .dropped
            .entry(format!("{:?}", d.event.kind()))
            .or_default() += 1;
        self.resync_due = true;
        match &d.event {
            NetEvent::Message(msg) if msg.kind != MsgKind::Notice => {
                let oper = msg.from_account.as_deref().is_some_and(|account| {
                    checks::lock(&self.checks)
                        .tables()
                        .is_some_and(|t| t.oper(account).is_some())
                });
                if oper
                    && self.busy_due(msg.from, Instant::now())
                    && let Err(e) = ctx.reply(msg, BUSY)
                    && !std::mem::replace(&mut self.busy_failure_logged, true)
                {
                    let text = format!("busy reply to {} failed: {e}", msg.from_nick);
                    ctx.log_event(tracing::Level::WARN, None, &text);
                }
            }
            NetEvent::Custom {
                from,
                topic,
                payload,
            } if topic == crate::routes::TOPIC && from == ctx.instance() => {
                if let Some(envelope) = payload.downcast_ref::<CallEnvelope>() {
                    envelope.reply(Arc::new(crate::routes::busy_reply()));
                }
            }
            _ => {}
        }
    }

    /// Whether `sender` may be answered [`BUSY`] at `now` (once per [`BUSY_INTERVAL`]); records it if so.
    fn busy_due(&mut self, sender: SessionId, now: Instant) -> bool {
        self.busy
            .retain(|_, at| now.saturating_duration_since(*at) < BUSY_INTERVAL);
        if self.busy.contains_key(&sender) {
            return false;
        }
        self.busy.insert(sender, now);
        true
    }

    /// The queue has room again: logs what was dropped.
    fn caught_up(&mut self, ctx: &Ctx) {
        self.resync_due = false;
        self.busy_failure_logged = false;
        let kinds: Vec<String> = std::mem::take(&mut self.dropped)
            .into_iter()
            .map(|(kind, n)| format!("{kind} x{n}"))
            .collect();
        let text = format!(
            "the module task caught up; dropped while it was behind: {}; resyncing",
            kinds.join(", ")
        );
        ctx.log_event(tracing::Level::WARN, None, &text);
    }

    /// A runner on `module` (not initialised: tests set up what they need), its task started, queueing at most
    /// `capacity` droppable and `kept_capacity` kept events.
    #[cfg(test)]
    fn started(ctx: &Ctx, module: CControl, capacity: usize, kept_capacity: usize) -> Runner {
        let mut runner = Runner::with_module(module, capacity, kept_capacity);
        if let Some(module) = runner.module.take() {
            runner.start(ctx, module);
        }
        runner
    }

    /// How many events wait in the queue (tests only).
    #[cfg(test)]
    fn queue_len(&self) -> usize {
        self.worker
            .as_ref()
            .map_or(0, |w| w.shared.lock().items.len())
    }

    /// Waits until the module task has handled every event queued so far and the network has answered every G-line of
    /// a command or the API. For tests: the core never waits.
    #[doc(hidden)]
    pub async fn settle(&self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        while (worker.handled.load(Ordering::Acquire) < worker.queued
            || worker.in_flight.load(Ordering::Acquire) > 0)
            && !worker.task.is_finished()
        {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }
}

impl Drop for Runner {
    /// Ends the module task (an unload or reload drops the runner): it holds the module, whose waiting tasks end with
    /// it, so nothing of this load keeps running for the next.
    fn drop(&mut self) {
        if let Some(worker) = self.worker.as_ref() {
            worker.shared.lock().closed = true;
            worker.task.abort();
        }
    }
}

impl Module for Runner {
    fn manifest(&self) -> Manifest {
        crate::manifest(&self.config)
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let Some(mut module) = self.module.take() else {
                return Err(ModuleError::Other("initialised twice".to_owned()));
            };
            module.init(ctx).await?;
            self.start(ctx, module);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            checks::lock(&self.checks).handle(ctx, &d.event, &d.snapshot, &self.config);
            match d.event {
                NetEvent::RegCheck { .. } | NetEvent::RegCheckDone { .. } => Ok(()),
                _ => self.forward(ctx, d).await,
            }
        })
    }

    fn routes(&self, ctx: Ctx) -> Option<axum::Router> {
        Some(crate::routes::router(ctx))
    }

    /// The clients authenticated as opers (see `auth`).
    fn save_state(&self) -> Option<(u32, Vec<u8>)> {
        match crate::auth::save(&self.auth) {
            Ok(bytes) => Some((crate::auth::STATE_VERSION, bytes)),
            Err(e) => {
                tracing::error!(error = %e, "ccontrol state not handed over");
                None
            }
        }
    }

    /// Takes the clients authenticated as opers that the old process handed over.
    fn restore_state(&mut self, version: u32, bytes: &[u8]) -> Result<(), ModuleError> {
        crate::auth::restore(&self.auth, version, bytes)
    }

    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        crate::reload_config(&self.config, raw)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::Duration;

    use rustworld_core::ctx::HostLog;
    use rustworld_core::{HostRequest, Module, RegCheck};
    use rustworld_db::{DbConfig, DbRegistry};
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{
        Action, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, Outcome, QueryId,
        SessionId, Source, State,
    };

    use super::*;

    const ME: SessionId = SessionId(99);

    const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    fn config() -> Config {
        Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap()
    }

    fn deliver(event: NetEvent, net: &Arc<State>) -> Delivery {
        Delivery {
            event,
            snapshot: Arc::clone(net),
            seq: None,
        }
    }

    /// The reply line given to check `query`, if any, among `actions`.
    fn check_reply(actions: &[Action], query: QueryId) -> Option<String> {
        actions.iter().find_map(|a| match a {
            Action::CheckReply { query: q, reply } if *q == query => Some(reply.clone()),
            _ => None,
        })
    }

    /// The lines the pseudo-user sent to session 1 among `actions`.
    fn replies(actions: &[Action]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Message {
                    source: Source::Pseudo(ME),
                    target: MsgTarget::User(SessionId(1)),
                    text,
                    ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// A CODER of the service with services account `account`.
    fn oper(account: &str) -> crate::store::Oper {
        crate::store::Oper {
            id: 1,
            account: account.to_owned(),
            account_id: Some(1),
            level: 5,
            server: None,
            need_op: false,
            auto_op: false,
            get_logs: false,
            use_notice: true,
            email: None,
            suspended_until: None,
            suspend_level: None,
            suspended_by: None,
            suspend_reason: None,
            created_at: 0,
            updated_at: 0,
            updated_by: None,
        }
    }

    fn check(key: u64) -> NetEvent {
        NetEvent::RegCheck {
            query: QueryId(key),
            check: RegCheck {
                key,
                nick: "newbie".to_owned(),
                ident: "n".to_owned(),
                ip: "192.0.2.7".parse().unwrap(),
                host: "192.0.2.7".to_owned(),
                account: None,
                realname: "x".to_owned(),
                server: None,
            },
        }
    }

    fn message(id: u64, account: Option<&str>) -> NetEvent {
        NetEvent::Message(InboundMessage {
            id: MessageId(id),
            from: SessionId(1),
            from_nick: "alice".to_owned(),
            from_account: account.map(str::to_owned),
            secure: false,
            target: InboundTarget::Pseudo(ME),
            kind: MsgKind::Privmsg,
            text: "HELP".to_owned(),
            seen_by: Vec::new(),
        })
    }

    /// A store whose database accepts connections and never answers: every query waits.
    async fn silent_store() -> (crate::store::Store, tokio::net::TcpListener) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("postgres://rw:rw@{}/rw", listener.local_addr().unwrap());
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_secs(60))
            .connect_lazy(&url)
            .unwrap();
        (crate::store::Store::unloaded(pool), listener)
    }

    /// The non-database variant: while the module task waits on a database that never answers (a maintenance pass),
    /// registration checks are still answered at once.
    #[tokio::test]
    async fn a_check_is_answered_while_the_module_task_waits_on_a_silent_database() {
        let (store, _listener) = silent_store().await;
        let net = Arc::new(State::new());
        let (ctx, log) = Ctx::new_for_test_answering(
            "ccontrol",
            crate::manifest(&config()).scopes,
            Some(ME),
            Arc::clone(&net),
            |_: &Action| Outcome::Confirmed,
        );
        let mut module = CControl::behind_runner(config());
        module.store = Some(store);
        module.maintenance_timer = Some(7);
        let mut runner = Runner::started(&ctx, module, QUEUE, KEPT_QUEUE);
        runner
            .handle(&ctx, deliver(NetEvent::Timer { id: 7 }, &net))
            .await
            .unwrap();
        // Let the module task reach the database and wait there.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let asked = tokio::time::Instant::now();
        runner.handle(&ctx, deliver(check(3), &net)).await.unwrap();
        let (actions, _) = log.take().await;
        assert_eq!(check_reply(&actions, QueryId(3)).as_deref(), Some("OK"));
        assert!(asked.elapsed() < Duration::from_millis(100));
        let worker = runner.worker.as_ref().unwrap();
        assert_eq!(
            worker.handled.load(Ordering::Acquire),
            0,
            "the maintenance pass is still waiting"
        );
    }

    #[tokio::test]
    async fn a_full_queue_drops_commands_with_a_busy_answer_keeps_timers_and_resyncs_after() {
        let net = Arc::new(State::new());
        let (ctx, log) = Ctx::new_for_test_answering(
            "ccontrol",
            crate::manifest(&config()).scopes,
            Some(ME),
            Arc::clone(&net),
            |_: &Action| Outcome::Confirmed,
        );
        let module = CControl::behind_runner(config());
        // alice is an oper of the service, as far as the check path's tables know.
        let mut tables = crate::store::Snapshot::default();
        tables.opers.insert("alice".to_owned(), oper("alice"));
        checks::lock(&module.checks).set_tables(Arc::new(tables));
        let mut runner = Runner::started(&ctx, module, 2, KEPT_QUEUE);
        // The module task does not run until this task yields: the queue fills.
        for (id, account) in [
            (1, Some("alice")),
            (2, Some("alice")),
            (3, Some("alice")),
            (4, None),
        ] {
            runner
                .handle(&ctx, deliver(message(id, account), &net))
                .await
                .unwrap();
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let call = Arc::new(CallEnvelope {
            payload: Arc::new(()),
            reply: std::sync::Mutex::new(Some(tx)),
        });
        let custom = NetEvent::Custom {
            from: "ccontrol".to_owned(),
            topic: crate::routes::TOPIC.to_owned(),
            payload: call,
        };
        runner.handle(&ctx, deliver(custom, &net)).await.unwrap();
        // A timer is never dropped, full queue or not.
        runner
            .handle(&ctx, deliver(NetEvent::Timer { id: 9 }, &net))
            .await
            .unwrap();
        use rustworld_core::EventKind as K;
        assert_eq!(runner.forwarded, [K::Message, K::Message, K::Timer]);
        // The dropped command from an oper is told the service is busy; the unknown sender gets nothing.
        let (actions, _) = log.take().await;
        let busy: Vec<&Action> = actions
            .iter()
            .filter(|a| matches!(a, Action::Message { text, .. } if text == BUSY))
            .collect();
        assert_eq!(busy.len(), 1, "{actions:?}");
        let reply = rx.await.unwrap();
        let reply = reply.downcast_ref::<crate::routes::ApiReply>().unwrap();
        assert_eq!(reply.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        // Once the task caught up, a Resync goes ahead of the next event.
        runner.settle().await;
        runner
            .handle(&ctx, deliver(message(5, None), &net))
            .await
            .unwrap();
        assert_eq!(
            runner.forwarded,
            [K::Message, K::Message, K::Timer, K::Resync, K::Message]
        );
        assert!(runner.dropped.is_empty() && !runner.resync_due);
    }

    fn runner_ctx(net: &Arc<State>) -> (Ctx, HostLog) {
        Ctx::new_for_test_answering(
            "ccontrol",
            crate::manifest(&config()).scopes,
            Some(ME),
            Arc::clone(net),
            |_: &Action| Outcome::Confirmed,
        )
    }

    /// While the module task is stalled, a flood of registration checks never grows the queue: the checks are answered
    /// on the spot and the outcomes of their answers (which nobody waits for) are discarded. Only an outcome the module
    /// task waits for is queued.
    #[tokio::test]
    async fn a_check_flood_with_the_module_task_stalled_keeps_the_queue_bounded() {
        let (store, _listener) = silent_store().await;
        let net = Arc::new(State::new());
        let (ctx, log) = runner_ctx(&net);
        let mut module = CControl::behind_runner(config());
        module.store = Some(store);
        module.maintenance_timer = Some(7);
        let wanted = module.pending_glines.wanted();
        let mut runner = Runner::started(&ctx, module, QUEUE, KEPT_QUEUE);
        // The module task stalls in a maintenance pass on a database that never answers.
        runner
            .handle(&ctx, deliver(NetEvent::Timer { id: 7 }, &net))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(runner.queue_len(), 0);
        for key in 0..10_000u64 {
            runner
                .handle(&ctx, deliver(check(key), &net))
                .await
                .unwrap();
            // Let the host take the answers.
            tokio::task::yield_now().await;
            let outcome = NetEvent::ActionOutcome {
                id: rustworld_mesh::ActionId(key),
                outcome: Outcome::Confirmed,
            };
            runner.handle(&ctx, deliver(outcome, &net)).await.unwrap();
        }
        assert_eq!(runner.queue_len(), 0);
        assert!(!runner.resync_due, "discarded outcomes are no drop");
        lock_wanted(&wanted).insert(rustworld_mesh::ActionId(77));
        let outcome = NetEvent::ActionOutcome {
            id: rustworld_mesh::ActionId(77),
            outcome: Outcome::Confirmed,
        };
        runner.handle(&ctx, deliver(outcome, &net)).await.unwrap();
        assert_eq!(runner.queue_len(), 1);
        let (actions, _) = log.take().await;
        assert_eq!(
            actions
                .iter()
                .filter(|a| matches!(a, Action::CheckReply { .. }))
                .count(),
            10_000
        );
    }

    /// Past the limit on kept events, the oldest is dropped with an error and a Resync is forced.
    #[tokio::test]
    async fn kept_events_past_their_limit_drop_the_oldest_and_force_a_resync() {
        let net = Arc::new(State::new());
        let (ctx, _log) = runner_ctx(&net);
        let mut runner = Runner::started(&ctx, CControl::behind_runner(config()), QUEUE, 3);
        for id in 1..=5 {
            let timer = deliver(NetEvent::Timer { id }, &net);
            runner.handle(&ctx, timer).await.unwrap();
        }
        use rustworld_core::EventKind as K;
        let kinds = |runner: &Runner| -> Vec<K> {
            runner
                .worker
                .as_ref()
                .unwrap()
                .shared
                .lock()
                .items
                .iter()
                .map(|(d, _)| d.event.kind())
                .collect()
        };
        // Timers 1 to 3 were dropped; the forced Resync went ahead of timer 5 and stands for them.
        assert_eq!(kinds(&runner), [K::Timer, K::Resync, K::Timer]);
        let ids: Vec<u64> = runner
            .worker
            .as_ref()
            .unwrap()
            .shared
            .lock()
            .items
            .iter()
            .filter_map(|(d, _)| match d.event {
                NetEvent::Timer { id } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [4, 5]);
        assert!(!runner.resync_due);
        // ServerLinked is kept too; the queued Resync still stands for what is dropped, so no second one is added.
        let linked = NetEvent::ServerLinked {
            name: "leaf.example.net".to_owned(),
        };
        runner.handle(&ctx, deliver(linked, &net)).await.unwrap();
        assert_eq!(kinds(&runner), [K::Resync, K::Timer, K::ServerLinked]);
        assert!(!runner.resync_due);
    }

    /// A log line to copy to the opers with get_logs that finds the queue full is discarded and counted, with no
    /// Resync: a Resync does not bring it back, and the copies are no loss to the module's state.
    #[tokio::test]
    async fn a_full_queue_discards_log_records_without_a_resync() {
        let net = Arc::new(State::new());
        let (ctx, _log) = runner_ctx(&net);
        let mut runner = Runner::started(&ctx, CControl::behind_runner(config()), 1, KEPT_QUEUE);
        runner
            .handle(&ctx, deliver(message(1, None), &net))
            .await
            .unwrap();
        for _ in 0..3 {
            let record = NetEvent::LogRecord {
                target: "module::ccontrol".to_owned(),
                level: tracing::Level::INFO,
                text: "a line".to_owned(),
            };
            runner.handle(&ctx, deliver(record, &net)).await.unwrap();
        }
        use rustworld_core::EventKind as K;
        assert_eq!(runner.forwarded, [K::Message]);
        assert_eq!(runner.logs_discarded, 3);
        assert!(!runner.resync_due, "discarded log lines are no drop");
        assert!(runner.dropped.is_empty());
        // With room again, a log line is queued as usual, and no Resync goes ahead of it.
        runner.settle().await;
        let record = NetEvent::LogRecord {
            target: "module::ccontrol".to_owned(),
            level: tracing::Level::INFO,
            text: "another line".to_owned(),
        };
        runner.handle(&ctx, deliver(record, &net)).await.unwrap();
        assert_eq!(runner.forwarded, [K::Message, K::LogRecord]);
        assert_eq!(runner.logs_discarded, 0, "reported once there was room");
    }

    /// A sender whose commands keep being dropped is told the service is busy once per interval, not per command.
    #[tokio::test]
    async fn the_busy_answer_is_rate_limited_per_sender() {
        let net = Arc::new(State::new());
        let (ctx, log) = runner_ctx(&net);
        let module = CControl::behind_runner(config());
        let mut tables = crate::store::Snapshot::default();
        tables.opers.insert("alice".to_owned(), oper("alice"));
        checks::lock(&module.checks).set_tables(Arc::new(tables));
        let mut runner = Runner::started(&ctx, module, 0, KEPT_QUEUE);
        for id in 1..=5 {
            let m = deliver(message(id, Some("alice")), &net);
            runner.handle(&ctx, m).await.unwrap();
        }
        let (actions, _) = log.take().await;
        let busy = actions
            .iter()
            .filter(|a| matches!(a, Action::Message { text, .. } if text == BUSY))
            .count();
        assert_eq!(busy, 1, "{actions:?}");
        assert!(runner.busy_due(SessionId(1), Instant::now() + BUSY_INTERVAL));
    }

    /// Unloading (dropping the runner) ends the module task and the tasks waiting for the network's answers.
    #[tokio::test]
    async fn dropping_the_runner_ends_its_tasks() {
        let (ctx, mut rx) =
            Ctx::new_for_test("ccontrol", crate::manifest(&config()).scopes, Some(ME));
        let mut module = CControl::behind_runner(config());
        let (action, op) = crate::gline::prepare_remove("*@a");
        module
            .gline_ops
            .start(&ctx, vec![(action, op)], Box::new(|_, _| {}), None);
        let runner = Runner::started(&ctx, module, QUEUE, KEPT_QUEUE);
        let handled = Arc::clone(&runner.worker.as_ref().unwrap().handled);
        let Some(HostRequest::Submit {
            reply: Some(reply), ..
        }) = rx.recv().await
        else {
            panic!("not a submit")
        };
        tokio::task::yield_now().await;
        assert!(!reply.is_closed());
        drop(runner);
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(reply.is_closed(), "a waiting task outlived the unload");
        assert_eq!(
            Arc::strong_count(&handled),
            1,
            "the module task outlived the unload"
        );
    }

    /// While a command waits on the database for 5 s, a registration check is still answered at once: the checks
    /// never queue behind the module task.
    #[tokio::test]
    async fn a_check_is_answered_while_a_command_waits_on_the_database() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!(
                "skipping a_check_is_answered_while_a_command_waits: RUSTWORLD_TEST_PG is not set"
            );
            return;
        };
        let db = crate::tests::create_test_database(&url).await;
        let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
        rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ccontrol.opers (account, level, account_id) VALUES ('alice', 5, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let registry = DbRegistry::connect(&BTreeMap::from([(
            "ccdb".to_owned(),
            DbConfig {
                url: db.url.clone(),
                max_connections: 4,
                min_connections: 0,
                connect_timeout_secs: 5,
            },
        )]));
        let net = Arc::new(
            StateBuilder::new()
                .user(1, "alice", "a", "a.example", "10.0.0.1")
                .account(1, "alice", 1, 0)
                .oper(1, "opers")
                .build(),
        );
        let mut runner = Runner::new(config());
        let (ctx, log): (Ctx, HostLog) = Ctx::new_for_test_answering_with(
            "ccontrol",
            runner.manifest().scopes,
            Some(ME),
            Arc::clone(&net),
            |_: &Action| Outcome::Confirmed,
            move |parts| {
                parts.db = Some(registry);
                parts.databases = BTreeSet::from(["ccdb".to_owned()]);
                parts.database = Some("ccdb".to_owned());
            },
        );
        runner.init(&ctx).await.unwrap();
        log.take().await;

        // Another session holds the table MAXUSERS reads, so the command waits on the database.
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE ccontrol.max_users IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let msg = InboundMessage {
            id: MessageId(1),
            from: SessionId(1),
            from_nick: "alice".to_owned(),
            from_account: Some("alice".to_owned()),
            secure: false,
            target: InboundTarget::Pseudo(ME),
            kind: MsgKind::Privmsg,
            text: "MAXUSERS".to_owned(),
            seen_by: Vec::new(),
        };
        let started = tokio::time::Instant::now();
        runner
            .handle(&ctx, deliver(NetEvent::Message(msg), &net))
            .await
            .unwrap();
        // Give the module task time to reach the database and block there.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let check = RegCheck {
            key: 7,
            nick: "newbie".to_owned(),
            ident: "n".to_owned(),
            ip: "192.0.2.7".parse().unwrap(),
            host: "192.0.2.7".to_owned(),
            account: None,
            realname: "x".to_owned(),
            server: None,
        };
        let asked = tokio::time::Instant::now();
        runner
            .handle(
                &ctx,
                deliver(
                    NetEvent::RegCheck {
                        query: QueryId(7),
                        check,
                    },
                    &net,
                ),
            )
            .await
            .unwrap();
        let (actions, _) = log.take().await;
        assert_eq!(check_reply(&actions, QueryId(7)).as_deref(), Some("OK"));
        assert!(
            asked.elapsed() < Duration::from_millis(100),
            "the check took {:?}",
            asked.elapsed()
        );
        // The command is still waiting: the check did not wait for it.
        assert!(replies(&actions).is_empty(), "{actions:?}");

        // Once the table is free the command finishes and answers.
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(replies(&log.take().await.0).is_empty());
        lock.rollback().await.unwrap();
        runner.settle().await;
        let (actions, _) = log.take().await;
        let lines = replies(&actions);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Current number of users is")),
            "{lines:?}"
        );
        assert!(started.elapsed() >= Duration::from_secs(5));
        drop(runner);
        pool.close().await;
    }
}
