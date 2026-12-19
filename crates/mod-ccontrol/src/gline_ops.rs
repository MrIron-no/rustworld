//! G-lines set and removed by a command or the HTTP API, and other network actions of commands (JUPE, UNJUPE), waiting
//! for the network's answer without holding up the module task.
//!
//! An operation's actions are submitted at once, on the module task and in order; a small task per action then only
//! waits for the network's answer (at most the core's submit timeout, so no operation waits forever) and posts it back.
//! The waiting tasks belong to the table: dropping it (the module is unloaded) ends them. The module task then does the
//! rest when the answer comes: it stores or deletes the row and hands the results to the operation's `finish`, which
//! replies to the oper or answers the API call. Several actions started together (REMSGLINE `-fr`) finish once, when
//! the last is answered.
//!
//! Replies keep their order: while an operation a sender started waits, later replies to that sender (to other
//! commands, CTCP answers) wait behind it ([`GlineOps::send_or_queue`]), so a sender reads the answers in the order it
//! sent its commands, as when every command finished before the next.
//!
//! What an answer leads to is what the commands always did: a confirmed G-line is stored; an unanswered one is stored
//! too, as it may well be set; a refused one is not. A confirmed removal deletes the row; a refused or unanswered one
//! keeps it. Any other action ([`GlineOp::Plain`]) touches no table: its answer is handed to `finish` as it is.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::Ctx;
use rustworld_mesh::{Action, Outcome, SessionId};
use rustworld_util::irc::casefold;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Duration, Instant};

use crate::gline::{RemoveOutcome, SetOutcome};
use crate::store::{NewGline, Store, StoreError};

/// How long after the network answered a G-line this instance set, a removal event or a reconciliation leaves its row
/// alone: a removal event delivered after the answer may be older than the G-line (events and answers travel
/// separately). Channel G-lines get the same grace once confirmed.
///
/// The trade-off: a genuine removal of that G-line elsewhere within the grace period leaves its row in the table. The
/// row goes at the next `Resync` (which reconciles the table with the network) or when it expires, and SCANGLINE shows
/// it meanwhile. A longer grace covers slower event paths at the price of more such stale rows; 15 s is far above the
/// usual delay between an answer and the events before it.
pub const RECENT_GRACE: Duration = Duration::from_secs(15);

/// The casefolded masks of the G-lines this instance set whose answer came (or, for the automatic clone G-lines, whose
/// row was stored) within the grace period.
#[derive(Debug)]
pub(crate) struct RecentMasks {
    pub(crate) grace: Duration,
    at: BTreeMap<String, Instant>,
}

impl Default for RecentMasks {
    fn default() -> Self {
        RecentMasks {
            grace: RECENT_GRACE,
            at: BTreeMap::new(),
        }
    }
}

impl RecentMasks {
    /// Notes that the G-line on the casefolded `key` was answered at `now`, and forgets those past the grace period.
    pub(crate) fn note(&mut self, key: &str, now: Instant) {
        let grace = self.grace;
        self.at
            .retain(|_, at| now.saturating_duration_since(*at) < grace);
        self.at.insert(key.to_owned(), now);
    }

    /// The masks answered within the grace period before `now`.
    pub(crate) fn current(&self, now: Instant) -> impl Iterator<Item = String> + '_ {
        self.at
            .iter()
            .filter(move |(_, at)| now.saturating_duration_since(**at) < self.grace)
            .map(|(k, _)| k.clone())
    }
}

/// What one action of an operation does once answered.
#[derive(Debug, Clone)]
pub(crate) enum GlineOp {
    /// Sets the G-line of this row; the row is stored unless the network refuses.
    Set(NewGline),
    /// Removes the G-line on this mask; its row is deleted once the network confirms.
    Remove(String),
    /// Any other action, such as a jupe: nothing is stored, the outcome is the result.
    Plain,
}

/// The result of one action of an operation.
#[derive(Debug)]
pub(crate) enum OpResult {
    Set(SetOutcome),
    Remove(RemoveOutcome),
    Plain(Outcome),
}

/// What runs once every action of an operation is answered, with the results in the order the actions were given.
pub(crate) type Finish = Box<dyn FnOnce(&Ctx, Vec<OpResult>) + Send>;

/// A reply to send, once the replies before it to the same sender are sent.
pub(crate) type Deliver = Box<dyn FnOnce(&Ctx) + Send>;

/// One reply to a sender, in order.
enum Queued {
    /// Ready to send.
    Ready(Deliver),
    /// The reply of an operation still waiting for the network.
    Waiting(u64),
}

/// The network's answer to one action, posted back to the module task.
#[derive(Debug)]
pub struct Answered {
    group: u64,
    index: usize,
    op: GlineOp,
    outcome: Outcome,
}

/// An operation waiting for answers.
struct Group {
    results: Vec<Option<OpResult>>,
    remaining: usize,
    finish: Finish,
    /// The casefolded masks of its G-lines not answered yet.
    setting: BTreeSet<String>,
    /// The sender whose later replies wait for this one, if any.
    order: Option<SessionId>,
}

/// The operations waiting for the network (see the module documentation).
pub(crate) struct GlineOps {
    tx: mpsc::UnboundedSender<Answered>,
    /// The answers; taken by the runner, which hands them to the module task itself.
    rx: Option<mpsc::UnboundedReceiver<Answered>>,
    groups: BTreeMap<u64, Group>,
    next_group: u64,
    /// Actions sent and not yet acted on.
    in_flight: Arc<AtomicUsize>,
    /// The replies waiting behind an operation, per sender.
    queues: BTreeMap<SessionId, VecDeque<Queued>>,
    /// The tasks waiting for answers; dropped (and so ended) with the table.
    waiters: JoinSet<()>,
    /// The G-lines answered lately (see [`RecentMasks`]).
    pub(crate) recent: RecentMasks,
}

impl Default for GlineOps {
    fn default() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        GlineOps {
            tx,
            rx: Some(rx),
            groups: BTreeMap::new(),
            next_group: 0,
            in_flight: Arc::default(),
            queues: BTreeMap::new(),
            waiters: JoinSet::new(),
            recent: RecentMasks::default(),
        }
    }
}

impl std::fmt::Debug for GlineOps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlineOps")
            .field("groups", &self.groups.len())
            .field("in_flight", &self.in_flight.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl GlineOps {
    /// Submits `ops` (each action with what its answer leads to) and runs `finish` once all are answered; at once when
    /// there are none. With `order`, `finish` replies to that sender: its later replies wait behind this one.
    pub(crate) fn start(
        &mut self,
        ctx: &Ctx,
        ops: Vec<(Action, GlineOp)>,
        finish: Finish,
        order: Option<SessionId>,
    ) {
        if ops.is_empty() {
            match order {
                Some(sender) => {
                    self.send_or_queue(ctx, sender, Box::new(move |ctx| finish(ctx, Vec::new())));
                }
                None => finish(ctx, Vec::new()),
            }
            return;
        }
        let group = self.next_group;
        self.next_group += 1;
        if let Some(sender) = order {
            self.queues
                .entry(sender)
                .or_default()
                .push_back(Queued::Waiting(group));
        }
        let setting = ops
            .iter()
            .filter_map(|(_, op)| match op {
                GlineOp::Set(row) => Some(casefold(&row.mask)),
                GlineOp::Remove(_) | GlineOp::Plain => None,
            })
            .collect();
        self.groups.insert(
            group,
            Group {
                results: ops.iter().map(|_| None).collect(),
                remaining: ops.len(),
                finish,
                setting,
                order,
            },
        );
        for (index, (action, op)) in ops.into_iter().enumerate() {
            self.in_flight.fetch_add(1, Ordering::AcqRel);
            // Submitted here, in order; only the wait for the answer moves to the task.
            let answer = ctx.submit_with_outcome(action, None);
            let tx = self.tx.clone();
            self.waiters.spawn(async move {
                let outcome = answer.await;
                // The module is gone when nobody receives: nothing is left to do.
                let _ = tx.send(Answered {
                    group,
                    index,
                    op,
                    outcome,
                });
            });
        }
    }

    /// Sends a reply to `sender` with `send` now, or once the operations it started before have replied.
    pub(crate) fn send_or_queue(&mut self, ctx: &Ctx, sender: SessionId, send: Deliver) {
        match self.queues.get_mut(&sender) {
            Some(queue) => queue.push_back(Queued::Ready(send)),
            None => send(ctx),
        }
    }

    /// Sends the replies to `sender` that no longer wait for anything, in order.
    fn flush(&mut self, ctx: &Ctx, sender: SessionId) {
        let Some(queue) = self.queues.get_mut(&sender) else {
            return;
        };
        while let Some(Queued::Ready(_)) = queue.front() {
            if let Some(Queued::Ready(send)) = queue.pop_front() {
                send(ctx);
            }
        }
        if queue.is_empty() {
            self.queues.remove(&sender);
        }
    }

    /// The answers, for a runner that receives them itself; `None` once taken.
    pub(crate) fn take_receiver(&mut self) -> Option<mpsc::UnboundedReceiver<Answered>> {
        self.rx.take()
    }

    /// How many actions are sent and not yet acted on, shared.
    pub(crate) fn in_flight(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.in_flight)
    }

    /// The casefolded masks of the G-lines being set and not answered yet.
    pub(crate) fn setting(&self) -> BTreeSet<String> {
        self.groups
            .values()
            .flat_map(|g| g.setting.iter().cloned())
            .collect()
    }

    /// Acts on the answers already posted, when this table still receives them itself.
    pub(crate) async fn resolve_ready(&mut self, ctx: &Ctx, store: &Store) {
        while let Some(answered) = self.rx.as_mut().and_then(|rx| rx.try_recv().ok()) {
            self.resolve(ctx, store, answered).await;
        }
    }

    /// Waits for and acts on every answer still due (for tests: the module task never waits).
    pub(crate) async fn settle(&mut self, ctx: &Ctx, store: &Store) {
        while self.in_flight.load(Ordering::Acquire) > 0 {
            let Some(answered) = (match self.rx.as_mut() {
                Some(rx) => rx.recv().await,
                None => None,
            }) else {
                return;
            };
            self.resolve(ctx, store, answered).await;
        }
    }

    /// Acts on one answer: stores or deletes the row, and finishes the operation once it was the last.
    pub(crate) async fn resolve(&mut self, ctx: &Ctx, store: &Store, a: Answered) {
        let set_key = match &a.op {
            GlineOp::Set(row) => Some(casefold(&row.mask)),
            GlineOp::Remove(_) | GlineOp::Plain => None,
        };
        let result = match (a.op, a.outcome) {
            (GlineOp::Set(_), Outcome::Refused(why)) => OpResult::Set(SetOutcome::Refused(why)),
            (GlineOp::Set(row), outcome) => {
                let confirmed = outcome == Outcome::Confirmed;
                OpResult::Set(match store.upsert_gline(&row).await {
                    Ok(row) => SetOutcome::Set { confirmed, row },
                    Err(error) => SetOutcome::StoreFailed { confirmed, error },
                })
            }
            (GlineOp::Remove(mask), Outcome::Confirmed) => {
                OpResult::Remove(match store.remove_gline(&mask).await {
                    Ok(()) | Err(StoreError::NotFound) => RemoveOutcome::Removed,
                    Err(e) => RemoveOutcome::StoreFailed(e),
                })
            }
            (GlineOp::Remove(_), Outcome::Refused(why)) => {
                OpResult::Remove(RemoveOutcome::Refused(why))
            }
            (GlineOp::Remove(_), Outcome::TimedOut) => OpResult::Remove(RemoveOutcome::TimedOut),
            (GlineOp::Plain, outcome) => OpResult::Plain(outcome),
        };
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        while self.waiters.try_join_next().is_some() {}
        if let Some(key) = &set_key {
            self.recent.note(key, Instant::now());
        }
        let Some(group) = self.groups.get_mut(&a.group) else {
            return;
        };
        if let Some(key) = set_key {
            group.setting.remove(&key);
        }
        if let Some(slot) = group.results.get_mut(a.index) {
            *slot = Some(result);
            group.remaining = group.remaining.saturating_sub(1);
        }
        if group.remaining == 0
            && let Some(group) = self.groups.remove(&a.group)
        {
            let results: Vec<OpResult> = group.results.into_iter().flatten().collect();
            let finish = group.finish;
            match group.order {
                Some(sender) => {
                    let ready: Deliver = Box::new(move |ctx| finish(ctx, results));
                    if let Some(slot) = self.queues.get_mut(&sender).and_then(|q| {
                        q.iter_mut()
                            .find(|e| matches!(e, Queued::Waiting(g) if *g == a.group))
                    }) {
                        *slot = Queued::Ready(ready);
                    } else {
                        ready(ctx);
                    }
                    self.flush(ctx, sender);
                }
                None => finish(ctx, results),
            }
        }
    }
}

impl crate::CControl {
    /// Acts on the network's answer to an action of a command or the HTTP API (see [`GlineOps`]).
    pub(crate) async fn on_gline_answer(&mut self, ctx: &Ctx, answered: Answered) {
        if let Some(store) = self.store.as_ref() {
            self.gline_ops.resolve(ctx, store, answered).await;
        }
        self.publish_tables();
    }

    /// Waits for the network's answers to every G-line set or removed so far and acts on them. For tests: the module
    /// never waits for the network itself.
    #[doc(hidden)]
    pub async fn settle(&mut self, ctx: &Ctx) {
        if let Some(store) = self.store.as_ref() {
            self.gline_ops.settle(ctx, store).await;
        }
    }

    /// The casefolded masks of the G-lines this instance sent and the network has not answered about yet, or answered
    /// within [`RECENT_GRACE`], and of the automatic clone G-lines stored within it (sent without waiting, so the
    /// network may not show them yet): removals and reconciliation leave their rows alone.
    pub(crate) fn glines_being_set(&self) -> BTreeSet<String> {
        let now = Instant::now();
        let mut masks = self.gline_ops.setting();
        masks.extend(self.gline_ops.recent.current(now));
        masks.extend(self.auto_glines.current(now));
        masks.extend(self.pending_glines.masks());
        masks.extend(self.pending_glines.recent.current(now));
        masks
    }

    /// After a `Resync`, when events may have been lost: stores the channel G-lines whose confirmation may be among
    /// them and the network shows set, drops those overdue, and brings the G-line table in line with the network.
    pub(crate) async fn resync_glines(&mut self, ctx: &Ctx) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        self.pending_glines.on_resync(ctx, store).await;
        self.pending_glines.expire(ctx, store, Instant::now()).await;
        let setting = self.glines_being_set();
        let setting = |mask: &str| setting.contains(&casefold(mask));
        // Before the `Ready` of a link the stored G-lines are kept (they are sent again then, see `burst_glines`).
        let keep = self.bursting;
        let setting = |mask: &str| keep || setting(mask);
        match crate::gline::reconcile(ctx, store, setting).await {
            Ok(r) if r == crate::gline::Reconciled::default() => {}
            Ok(r) => {
                let text = format!(
                    "[Resync] G-line table: {} removed, {} copied from the network, {} of this member's restored",
                    r.removed, r.copied, r.restored
                );
                ctx.log_event(tracing::Level::INFO, None, &text);
            }
            Err(e) => {
                let text = format!("[Resync] reconciling the G-line table failed: {e}");
                ctx.log_event(tracing::Level::WARN, None, &text);
            }
        }
    }
}

impl crate::CControl {
    /// GNUWorld's `BurstGlines` (ccontrol.cc:685-697): on the `Ready` of a link, sends every stored G-line that has
    /// not expired again, paced as the channel G-lines are. A G-line the network already holds active is left alone,
    /// so nothing the network has is changed; one it lacks is set again with its stored reason and expiry.
    pub(crate) async fn burst_glines(&mut self, ctx: &Ctx) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let rows = match store.glines().await {
            Ok(rows) => rows,
            Err(e) => {
                let text = format!("[Burst] reading the G-line table failed: {e}");
                ctx.log_event(tracing::Level::WARN, None, &text);
                return;
            }
        };
        let now = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap_or(i64::MAX);
        let net = ctx.net();
        let actions: Vec<Action> = rows
            .into_iter()
            .filter(|g| g.expires_at.is_none_or(|at| at > now))
            .filter(|g| !net.gline(&g.mask).is_some_and(|n| n.active))
            .map(|g| {
                let expire_ms = g.expires_at.unwrap_or_else(|| {
                    let perm = i64::try_from(crate::gline::PERM_SECS * 1000).unwrap_or(i64::MAX);
                    now.saturating_add(perm)
                });
                Action::Gline {
                    source: rustworld_mesh::Source::Server,
                    mask: g.mask,
                    reason: g.reason,
                    expire_ms: u64::try_from(expire_ms).unwrap_or(0),
                    lifetime_ms: None,
                    active: Some(true),
                }
            })
            .collect();
        if actions.is_empty() {
            return;
        }
        let count = actions.len();
        let settings = store.settings();
        match ctx.submit_paced(
            actions,
            settings.gline_burst_count,
            settings.gline_burst_interval,
        ) {
            Ok(_) => {
                let text =
                    format!("[Burst] sending {count} stored G-lines the network does not hold");
                ctx.log_event(tracing::Level::INFO, None, &text);
            }
            Err(e) => {
                let text = format!("[Burst] sending the stored G-lines failed: {e}");
                ctx.log_event(tracing::Level::WARN, None, &text);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Mutex;

    use rustworld_core::{HostRequest, Scope};
    use rustworld_mesh::Source;

    use super::*;

    /// A context whose host answers nothing by itself, and the requests it was sent.
    fn ctx() -> (Ctx, mpsc::Receiver<HostRequest>) {
        Ctx::new_for_test("ccontrol", [Scope::Gline].into(), None)
    }

    /// A store that is never reached (removals that are not confirmed and refused G-lines touch no table).
    fn store() -> Store {
        Store::unloaded(sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap())
    }

    fn remove(mask: &str) -> (Action, GlineOp) {
        let action = Action::GlineRemove {
            source: Source::Server,
            mask: mask.to_owned(),
        };
        (action, GlineOp::Remove(mask.to_owned()))
    }

    fn set(mask: &str) -> (Action, GlineOp) {
        let action = Action::Gline {
            source: Source::Server,
            mask: mask.to_owned(),
            reason: "r".to_owned(),
            expire_ms: 1,
            lifetime_ms: None,
            active: Some(true),
        };
        let row = NewGline {
            mask: mask.to_owned(),
            reason: "r".to_owned(),
            set_by: "x".to_owned(),
            set_at: 0,
            expires_at: None,
            tracking_id: String::new(),
            updated_at: 0,
        };
        (action, GlineOp::Set(row))
    }

    /// The results `finish` got, once it ran.
    type Got = Arc<Mutex<Option<Vec<String>>>>;

    fn recorder() -> (Got, Finish) {
        let got = Got::default();
        let slot = Arc::clone(&got);
        let finish: Finish = Box::new(move |_, results| {
            *slot.lock().unwrap() = Some(results.iter().map(|r| format!("{r:?}")).collect());
        });
        (got, finish)
    }

    /// Answers the next submitted action with `outcome`; returns its mask.
    async fn answer(rx: &mut mpsc::Receiver<HostRequest>, outcome: Outcome) -> String {
        match rx.recv().await.unwrap() {
            HostRequest::Submit {
                action,
                reply: Some(reply),
                ..
            } => {
                reply.send(outcome).unwrap();
                match action {
                    Action::Gline { mask, .. } | Action::GlineRemove { mask, .. } => mask,
                    other => panic!("{other:?}"),
                }
            }
            _ => panic!("not a submit"),
        }
    }

    #[tokio::test]
    async fn starting_never_waits_and_the_answer_finishes_the_operation() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        let (got, finish) = recorder();
        ops.start(&ctx, vec![remove("*@a")], finish, None);
        // Nothing is answered yet: the operation waits, and the caller went on.
        assert_eq!(ops.in_flight().load(Ordering::Acquire), 1);
        assert!(got.lock().unwrap().is_none());
        assert_eq!(
            answer(&mut rx, Outcome::Refused("no".to_owned())).await,
            "*@a"
        );
        ops.settle(&ctx, &store()).await;
        assert_eq!(ops.in_flight().load(Ordering::Acquire), 0);
        assert_eq!(
            got.lock().unwrap().clone().unwrap(),
            vec!["Remove(Refused(\"no\"))"]
        );
    }

    #[tokio::test]
    async fn an_operation_finishes_once_with_its_results_in_order() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        let (got, finish) = recorder();
        ops.start(&ctx, vec![remove("*@a"), remove("*@b")], finish, None);
        for _ in 0..2 {
            // The waiting tasks may submit in either order; each mask gets its own answer.
            match rx.recv().await.unwrap() {
                HostRequest::Submit {
                    action: Action::GlineRemove { mask, .. },
                    reply: Some(reply),
                    ..
                } => {
                    let outcome = if mask == "*@a" {
                        Outcome::TimedOut
                    } else {
                        Outcome::Refused("b".to_owned())
                    };
                    reply.send(outcome).unwrap();
                }
                _ => panic!("not a removal"),
            }
            ops.resolve_ready(&ctx, &store()).await;
        }
        ops.settle(&ctx, &store()).await;
        assert_eq!(
            got.lock().unwrap().clone().unwrap(),
            vec!["Remove(TimedOut)", "Remove(Refused(\"b\"))"]
        );
    }

    #[tokio::test]
    async fn an_operation_without_actions_finishes_at_once() {
        let (ctx, _rx) = ctx();
        let mut ops = GlineOps::default();
        let (got, finish) = recorder();
        ops.start(&ctx, Vec::new(), finish, None);
        assert_eq!(got.lock().unwrap().clone().unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_g_line_is_being_set_until_the_network_answers() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        let (got, finish) = recorder();
        ops.start(&ctx, vec![set("*@Host.example")], finish, None);
        assert_eq!(ops.setting(), BTreeSet::from(["*@host.example".to_owned()]));
        answer(&mut rx, Outcome::Refused("no".to_owned())).await;
        ops.settle(&ctx, &store()).await;
        assert!(ops.setting().is_empty());
        assert_eq!(
            got.lock().unwrap().clone().unwrap(),
            vec!["Set(Refused(\"no\"))"]
        );
    }

    #[tokio::test]
    async fn later_replies_to_a_sender_wait_behind_its_operation() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        let say = |what: &'static str| -> Deliver {
            let order = Arc::clone(&order);
            Box::new(move |_| order.lock().unwrap().push(what))
        };
        let first = say("gline");
        ops.start(
            &ctx,
            vec![remove("*@a")],
            Box::new(move |ctx, _| first(ctx)),
            Some(SessionId(1)),
        );
        ops.send_or_queue(&ctx, SessionId(1), say("ping"));
        // Another sender is not held up.
        ops.send_or_queue(&ctx, SessionId(2), say("other"));
        assert_eq!(*order.lock().unwrap(), ["other"]);
        answer(&mut rx, Outcome::Refused("no".to_owned())).await;
        ops.settle(&ctx, &store()).await;
        assert_eq!(*order.lock().unwrap(), ["other", "gline", "ping"]);
        // With nothing waiting any more, a reply goes at once.
        ops.send_or_queue(&ctx, SessionId(1), say("now"));
        assert_eq!(order.lock().unwrap().last(), Some(&"now"));
        assert!(ops.queues.is_empty());
    }

    /// A SET then a REMOVE of the same mask reach the host in that order, at once: nothing waits for a task to run.
    #[tokio::test]
    async fn actions_are_submitted_in_order_when_started() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        ops.start(&ctx, vec![set("*@a")], recorder().1, None);
        ops.start(&ctx, vec![remove("*@a")], recorder().1, None);
        let kinds: Vec<&str> = (0..2)
            .map(|_| match rx.try_recv().unwrap() {
                HostRequest::Submit {
                    action: Action::Gline { .. },
                    ..
                } => "set",
                HostRequest::Submit {
                    action: Action::GlineRemove { .. },
                    ..
                } => "remove",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["set", "remove"]);
    }

    /// Dropping the table (an unload) ends the tasks still waiting for answers.
    #[tokio::test]
    async fn dropping_the_table_ends_its_waiting_tasks() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        ops.start(&ctx, vec![remove("*@a")], recorder().1, None);
        let HostRequest::Submit {
            reply: Some(reply), ..
        } = rx.recv().await.unwrap()
        else {
            panic!("not a submit")
        };
        tokio::task::yield_now().await;
        assert!(!reply.is_closed(), "the task waits for the answer");
        drop(ops);
        tokio::task::yield_now().await;
        assert!(reply.is_closed(), "the waiting task outlived its table");
    }

    #[test]
    fn recent_masks_last_for_the_grace_period() {
        let mut recent = RecentMasks::default();
        let t0 = Instant::now();
        recent.note("*@a", t0);
        assert_eq!(
            recent.current(t0 + RECENT_GRACE / 2).collect::<Vec<_>>(),
            ["*@a"]
        );
        assert_eq!(recent.current(t0 + RECENT_GRACE).count(), 0);
        recent.note("*@b", t0 + RECENT_GRACE);
        assert_eq!(recent.at.len(), 1, "the stale entry is forgotten");
    }

    /// A network that never answers does not keep an operation for ever: the wait ends with the submit timeout.
    #[tokio::test(start_paused = true)]
    async fn an_unanswered_removal_finishes_after_the_submit_timeout() {
        let (ctx, mut rx) = ctx();
        let mut ops = GlineOps::default();
        let (got, finish) = recorder();
        ops.start(&ctx, vec![remove("*@a")], finish, None);
        // The host takes the request and never answers it.
        let _held = rx.recv().await.unwrap();
        ops.settle(&ctx, &store()).await;
        assert_eq!(
            got.lock().unwrap().clone().unwrap(),
            vec!["Remove(TimedOut)"]
        );
    }
}
