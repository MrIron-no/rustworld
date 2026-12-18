//! Paced submission: `Ctx::submit_paced` spreads a batch of actions over time through the module host.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use rustworld_core::config::{ModuleEntry, ModuleSettings};
use rustworld_core::ctx::HostRequest;
use rustworld_core::handover::SystemWallClock;
use rustworld_core::host::{HostDeps, HostEffect, ModuleHost};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, PacedId, Presence, Registry,
    Scope, SubmitError, Subscription,
};
use rustworld_mesh::{Action, ActionId, MsgKind, MsgTarget, Outcome, SessionId, Source, State};
use tokio::sync::mpsc;
use tokio::time::Instant;

// Probe module: reports its `Ctx` and every event to a per-test sink, looked up by the `tag` of its config table.

#[derive(Debug)]
enum Seen {
    Init(Ctx),
    Event(NetEvent),
}

type Sinks = Mutex<BTreeMap<String, mpsc::UnboundedSender<Seen>>>;
static SINKS: LazyLock<Sinks> = LazyLock::new(Sinks::default);

fn report(tag: &str, seen: Seen) {
    if let Some(tx) = SINKS.lock().unwrap().get(tag) {
        let _ = tx.send(seen);
    }
}

struct Probe {
    tag: String,
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Probe {
        tag: raw["tag"].as_str().unwrap_or_default().to_owned(),
    }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription::all(),
            scopes: [Scope::ServerNotice, Scope::Pseudo].into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            report(&self.tag, Seen::Init(ctx.clone()));
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            report(&self.tag, Seen::Event(d.event));
            Ok(())
        })
    }
}

fn host() -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("probe", probe);
    ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log: None,
        db: None,
        notify: None,
        audit: None,
        snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
        seq: Arc::new(RwLock::new(None)),
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(SystemWallClock),
    })
}

fn entry(instance: &str) -> ModuleEntry {
    ModuleEntry {
        instance: instance.into(),
        kind: "probe".into(),
        config: PathBuf::from(format!("{instance}.toml")),
        enabled: true,
        scopes: None,
        inbox: None,
        settings: ModuleSettings {
            inbox: Some(64),
            ..ModuleSettings::default()
        },
        databases: None,
        control: None,
        temp_nicks: None,
    }
}

fn table(tag: &str) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("tag".into(), tag.into());
    t
}

/// Loads probe `instance` and waits for its `init`.
async fn load(h: &mut ModuleHost, instance: &str) -> (mpsc::UnboundedReceiver<Seen>, Ctx) {
    // Tests run in parallel and share the sinks: every load gets its own tag.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let tag = format!("paced/{instance}/{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let (tx, mut rx) = mpsc::unbounded_channel();
    SINKS.lock().unwrap().insert(tag.clone(), tx);
    h.load(&entry(instance), &table(&tag)).unwrap();
    match next(&mut rx).await {
        Seen::Init(ctx) => (rx, ctx),
        other => panic!("expected init, got {other:?}"),
    }
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Seen>) -> Seen {
    tokio::time::timeout(Duration::from_secs(60), rx.recv())
        .await
        .expect("timed out waiting for the probe")
        .expect("sink closed")
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<Seen>) -> NetEvent {
    match next(rx).await {
        Seen::Event(e) => e,
        other => panic!("expected an event, got {other:?}"),
    }
}

/// Lets spawned tasks run, then handles every queued host request; returns the effects (taken effects included).
async fn pump(h: &mut ModuleHost) -> Vec<HostEffect> {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let mut effects = Vec::new();
    while let Ok(req) = h.requests().try_recv() {
        effects.extend(h.handle_request(req));
        effects.extend(h.take_effects());
    }
    effects
}

/// Advances the paused clock by `d`, then pumps.
async fn advance(h: &mut ModuleHost, d: Duration) -> Vec<HostEffect> {
    tokio::time::advance(d).await;
    pump(h).await
}

/// The submitted texts, in order.
fn texts(effects: &[HostEffect]) -> Vec<String> {
    effects
        .iter()
        .map(|e| match e {
            HostEffect::Submit {
                action: Action::Message { text, .. },
                reply: None,
                ..
            } => text.clone(),
            other => panic!("unexpected effect {other:?}"),
        })
        .collect()
}

fn ids(effects: &[HostEffect]) -> Vec<ActionId> {
    effects
        .iter()
        .filter_map(|e| match e {
            HostEffect::Submit { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

fn notice(source: Source, text: &str) -> Action {
    Action::Message {
        source,
        target: MsgTarget::User(SessionId(1)),
        kind: MsgKind::Notice,
        text: text.into(),
    }
}

fn notices(n: usize) -> Vec<Action> {
    (0..n)
        .map(|i| notice(Source::Server, &format!("n{i}")))
        .collect()
}

fn names(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|i| format!("n{i}")).collect()
}

const FIVE: Duration = Duration::from_secs(5);

/// 12 actions at 5 per 5 s go out 5 at once, 5 after 5 s and the last 2 after 10 s; then `PacedDone`.
#[tokio::test(start_paused = true)]
async fn twelve_at_five_per_five_seconds_go_out_five_five_two() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;

    let batch = ctx.submit_paced(notices(12), 5, FIVE).unwrap();
    let id = batch.id;
    let first = pump(&mut h).await;
    assert_eq!(texts(&first), names(0..5));

    // Nothing more before the interval has passed.
    assert!(
        advance(&mut h, Duration::from_millis(4_900))
            .await
            .is_empty()
    );
    let second = advance(&mut h, Duration::from_millis(100)).await;
    assert_eq!(texts(&second), names(5..10));

    assert!(
        advance(&mut h, Duration::from_millis(4_999))
            .await
            .is_empty()
    );
    let third = advance(&mut h, Duration::from_millis(1)).await;
    assert_eq!(texts(&third), names(10..12));

    // Each action went out with the id `submit_paced` returned for it, in order.
    let mut all = ids(&first);
    all.extend(ids(&second));
    all.extend(ids(&third));
    assert_eq!(all, batch.actions);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 12);

    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 12,
            cancelled: false
        }
    );
    // Finished: nothing more, and cancelling it now cancels nothing.
    assert!(advance(&mut h, FIVE * 3).await.is_empty());
    assert!(!ctx.cancel_paced(id));
}

/// Outcomes of paced actions arrive as normal `ActionOutcome` events of the submitter.
#[tokio::test(start_paused = true)]
async fn paced_outcomes_reach_the_submitter() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    ctx.submit_paced(notices(1), 1, FIVE).unwrap();
    let effects = pump(&mut h).await;
    let [id] = ids(&effects)[..] else {
        panic!("expected one submit, got {effects:?}")
    };
    assert!(matches!(
        next_event(&mut rx).await,
        NetEvent::PacedDone { sent: 1, .. }
    ));
    let outcome = NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    };
    h.deliver(Delivery {
        event: outcome.clone(),
        snapshot: Arc::new(State::new()),
        seq: None,
    });
    assert_eq!(next_event(&mut rx).await, outcome);
}

/// Paced ids come from the same counter as plain submits: interleaved submits never share an id, and the outcome
/// of each sent paced action is delivered under the id `submit_paced` returned for it.
#[tokio::test(start_paused = true)]
async fn paced_ids_are_unique_across_plain_and_paced_submits() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let before = ctx.submit(notice(Source::Server, "plain0")).unwrap();
    let batch = ctx.submit_paced(notices(3), 1, FIVE).unwrap();
    let after = ctx.submit(notice(Source::Server, "plain1")).unwrap();
    assert_eq!(batch.actions.len(), 3);

    let mut sent = ids(&pump(&mut h).await);
    sent.extend(ids(&advance(&mut h, FIVE).await));
    sent.extend(ids(&advance(&mut h, FIVE).await));
    // The two plain submits and the three paced actions, each with its own id.
    let mut all = sent.clone();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 5, "{sent:?}");
    let paced: Vec<ActionId> = sent
        .iter()
        .copied()
        .filter(|id| *id != before && *id != after)
        .collect();
    assert_eq!(paced, batch.actions);
    assert!(matches!(
        next_event(&mut rx).await,
        NetEvent::PacedDone { sent: 3, .. }
    ));

    for (i, id) in batch.actions.iter().enumerate() {
        let outcome = NetEvent::ActionOutcome {
            id: *id,
            outcome: if i == 1 {
                Outcome::Refused("no".into())
            } else {
                Outcome::Confirmed
            },
        };
        h.deliver(Delivery {
            event: outcome.clone(),
            snapshot: Arc::new(State::new()),
            seq: None,
        });
        assert_eq!(next_event(&mut rx).await, outcome);
    }
}

/// Cancelling drops the rest and returns true; an unknown or finished id returns false.
#[tokio::test(start_paused = true)]
async fn cancel_stops_the_rest() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;

    assert!(!ctx.cancel_paced(PacedId(999)));
    let id = ctx.submit_paced(notices(12), 5, FIVE).unwrap().id;
    assert_eq!(texts(&pump(&mut h).await), names(0..5));

    assert!(ctx.cancel_paced(id));
    assert!(!ctx.cancel_paced(id), "already cancelled");
    assert!(advance(&mut h, FIVE * 4).await.is_empty());
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 5,
            cancelled: true
        }
    );
}

/// A batch cancelled before the host started it sends nothing.
#[tokio::test(start_paused = true)]
async fn cancel_before_the_host_sees_the_batch() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(notices(3), 1, FIVE).unwrap().id;
    assert!(ctx.cancel_paced(id));
    assert!(pump(&mut h).await.is_empty());
    assert!(advance(&mut h, FIVE * 2).await.is_empty());
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 0,
            cancelled: true
        }
    );
}

/// More than 10 000 queued paced actions per module: `Busy`, nothing queued.
#[tokio::test(start_paused = true)]
async fn batch_over_the_cap_is_busy() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;

    assert_eq!(
        ctx.submit_paced(notices(10_001), 100, FIVE),
        Err(SubmitError::Busy)
    );
    assert!(pump(&mut h).await.is_empty());

    // The cap counts every queued batch of the module.
    let first = ctx.submit_paced(notices(6_000), 1, FIVE).unwrap().id;
    assert_eq!(
        ctx.submit_paced(notices(4_001), 1, FIVE),
        Err(SubmitError::Busy)
    );
    let second = ctx.submit_paced(notices(4_000), 1, FIVE).unwrap().id;
    let effects = pump(&mut h).await;
    // One action of the first batch was sent; the second waits its turn. 9 999 remain queued, so one more fits, but
    // not two.
    assert_eq!(texts(&effects), ["n0"]);
    assert_eq!(
        ctx.submit_paced(notices(2), 1, FIVE),
        Err(SubmitError::Busy)
    );
    ctx.submit_paced(notices(1), 1, FIVE).unwrap();
    // Cancelling frees the room again.
    assert!(ctx.cancel_paced(first));
    assert!(ctx.cancel_paced(second));
    ctx.submit_paced(notices(9_999), 1, FIVE).unwrap();
    assert_eq!(
        ctx.submit_paced(notices(1), 1, FIVE),
        Err(SubmitError::Busy)
    );
}

/// One action without scope: `Scope` error and nothing queued.
#[tokio::test(start_paused = true)]
async fn batch_with_an_action_lacking_scope_is_refused_whole() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    let mut actions = notices(3);
    actions.push(Action::Kill {
        source: Source::Server,
        target: SessionId(2),
        reason: "no".into(),
    });
    assert!(matches!(
        ctx.submit_paced(actions, 5, FIVE),
        Err(SubmitError::Scope(_))
    ));
    assert!(pump(&mut h).await.is_empty());
    assert!(advance(&mut h, FIVE * 2).await.is_empty());
}

/// `per_interval` 0 or an interval under 100 ms is `InvalidPacing`.
#[tokio::test(start_paused = true)]
async fn invalid_pacing() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    assert_eq!(
        ctx.submit_paced(notices(2), 0, FIVE),
        Err(SubmitError::InvalidPacing)
    );
    assert_eq!(
        ctx.submit_paced(notices(2), 1, Duration::from_millis(99)),
        Err(SubmitError::InvalidPacing)
    );
    assert!(pump(&mut h).await.is_empty());
    ctx.submit_paced(notices(2), 1, Duration::from_millis(100))
        .unwrap();
    assert_eq!(texts(&pump(&mut h).await), names(0..1));
    assert_eq!(
        texts(&advance(&mut h, Duration::from_millis(100)).await),
        names(1..2)
    );
}

/// An action the host refuses at send time is reported through its outcome; the others still go out.
#[tokio::test(start_paused = true)]
async fn host_refusal_does_not_stop_the_rest() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let own = SessionId(42);
    assert!(h.set_pseudo("a", Some(own)));

    let actions = vec![
        notice(Source::Server, "n0"),
        notice(Source::Pseudo(own), "mine"),
        notice(Source::Server, "n1"),
    ];
    let batch = ctx.submit_paced(actions, 1, FIVE).unwrap();
    let id = batch.id;
    assert_eq!(texts(&pump(&mut h).await), names(0..1));

    // The pseudo-user is gone before the second action is sent: the host refuses it.
    assert!(h.set_pseudo("a", None));
    assert!(advance(&mut h, FIVE).await.is_empty());
    match next_event(&mut rx).await {
        NetEvent::ActionOutcome {
            id: refused,
            outcome: Outcome::Refused(reason),
        } => {
            assert!(reason.contains("not owned"), "{reason}");
            assert_eq!(
                refused, batch.actions[1],
                "the refusal carries the pre-allocated id"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }

    assert_eq!(texts(&advance(&mut h, FIVE).await), names(1..2));
    // The refused action counts as sent: it was sent, and refused.
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 3,
            cancelled: false
        }
    );
}

/// Unloading the module drops its paced queue; a reload does not inherit it.
#[tokio::test(start_paused = true)]
async fn unload_drops_the_queue() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(notices(10), 2, FIVE).unwrap().id;
    assert_eq!(texts(&pump(&mut h).await), names(0..2));

    let effects = h.unload("a", "bye").unwrap();
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, HostEffect::Submit { .. }))
    );
    assert!(advance(&mut h, FIVE * 5).await.is_empty());
    assert!(!ctx.cancel_paced(id), "the queue is gone");

    // The old context cannot queue a batch any more.
    assert!(ctx.submit_paced(notices(1), 1, FIVE).is_err());
    assert!(pump(&mut h).await.is_empty());

    // A reload gets a fresh, empty queue.
    for _ in 0..100 {
        h.reap();
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    let (_rx2, ctx2) = load(&mut h, "a").await;
    assert!(advance(&mut h, FIVE * 2).await.is_empty());
    ctx2.submit_paced(notices(1), 1, FIVE).unwrap();
    assert_eq!(texts(&pump(&mut h).await), names(0..1));
}

/// A batch request from a stale load is dropped like any other stale request.
#[tokio::test(start_paused = true)]
async fn stale_generation_batch_is_dropped() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    // Queued but not yet handled when the module is reloaded.
    ctx.submit_paced(notices(3), 1, FIVE).unwrap();
    h.unload("a", "reload").unwrap();
    for _ in 0..100 {
        h.reap();
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    let (_rx2, _ctx2) = load(&mut h, "a").await;
    assert!(pump(&mut h).await.is_empty());
    assert!(advance(&mut h, FIVE * 3).await.is_empty());
}

/// A full host request queue holds the pacing task's tick back; once it gets through, the next round still waits a
/// whole interval: rounds are never closer than `interval`, however late a tick was.
#[tokio::test(start_paused = true)]
async fn host_queue_backpressure_does_not_burst() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(notices(4), 1, FIVE).unwrap().id;
    let mut rounds: Vec<(Instant, Vec<String>)> =
        vec![(Instant::now(), texts(&pump(&mut h).await))];
    assert_eq!(rounds[0].1, names(0..1));

    // Fill the host queue, then let the first tick come due: the pacing task's send blocks.
    let mut filled = 0;
    while ctx.submit(notice(Source::Server, "fill")).is_ok() {
        filled += 1;
    }
    assert!(filled > 0);
    tokio::time::advance(FIVE).await;
    tokio::time::advance(Duration::from_secs(4)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }

    // Drain the queue and watch the rounds, 100 ms at a time.
    let mut sent = Vec::new();
    for _ in 0..300 {
        let paced: Vec<String> = texts(&advance(&mut h, Duration::from_millis(100)).await)
            .into_iter()
            .filter(|t| t != "fill")
            .collect();
        if !paced.is_empty() {
            rounds.push((Instant::now(), paced));
        }
    }
    for (_, t) in &rounds {
        sent.extend(t.iter().cloned());
    }
    assert_eq!(sent, names(0..4));
    for pair in rounds.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(
            gap >= FIVE,
            "rounds {:?} and {:?} only {gap:?} apart",
            pair[0].1,
            pair[1].1
        );
    }
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 4,
            cancelled: false
        }
    );
}

/// A `PacedTick` that comes too early (forged, or late from a congested queue) sends nothing.
#[tokio::test(start_paused = true)]
async fn early_tick_is_ignored() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(notices(3), 1, FIVE).unwrap().id;
    assert_eq!(texts(&pump(&mut h).await), names(0..1));

    let forged = HostRequest::PacedTick {
        instance: "a".into(),
        generation: ctx.generation(),
        id,
    };
    assert!(h.handle_request(forged).is_none());
    assert!(h.take_effects().is_empty());
    assert!(
        advance(&mut h, Duration::from_millis(4_900))
            .await
            .is_empty()
    );
    assert_eq!(
        texts(&advance(&mut h, Duration::from_millis(100)).await),
        names(1..2)
    );
}

/// An empty batch is accepted and ends at once: `PacedDone { sent: 0, cancelled: false }`.
#[tokio::test(start_paused = true)]
async fn empty_batch_is_done_at_once() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(Vec::new(), 1, FIVE).unwrap().id;
    assert!(pump(&mut h).await.is_empty());
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::PacedDone {
            id,
            sent: 0,
            cancelled: false
        }
    );
    assert!(advance(&mut h, FIVE * 2).await.is_empty());
    assert!(!ctx.cancel_paced(id));
}

/// Reloading the module drops its batches without `PacedDone`; the new load starts with an empty queue.
#[tokio::test(start_paused = true)]
async fn reload_drops_the_queue() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, "a").await;
    let id = ctx.submit_paced(notices(10), 2, FIVE).unwrap().id;
    assert_eq!(texts(&pump(&mut h).await), names(0..2));

    let tag = "paced/reload/a".to_owned();
    let (tx, mut rx2) = mpsc::unbounded_channel();
    SINKS.lock().unwrap().insert(tag.clone(), tx);
    let (effects, result) = h.reload("a", &entry("a"), &table(&tag));
    result.unwrap();
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, HostEffect::Submit { .. }))
    );
    let Seen::Init(ctx2) = next(&mut rx2).await else {
        panic!("expected init")
    };
    assert!(advance(&mut h, FIVE * 5).await.is_empty());
    assert!(!ctx.cancel_paced(id), "the queue is gone");
    assert!(!ctx2.cancel_paced(id), "not inherited");
    while let Ok(seen) = rx.try_recv() {
        assert!(
            !matches!(seen, Seen::Event(NetEvent::PacedDone { .. })),
            "no PacedDone for a dropped batch"
        );
    }
    while let Ok(seen) = rx2.try_recv() {
        assert!(!matches!(seen, Seen::Event(NetEvent::PacedDone { .. })));
    }
    ctx2.submit_paced(notices(1), 1, FIVE).unwrap();
    assert_eq!(texts(&pump(&mut h).await), names(0..1));
}

/// Two batches of one module go one after the other: the second sends nothing while the first has actions left, then
/// takes its turn at its own pace once the first has ended.
#[tokio::test(start_paused = true)]
async fn a_modules_batches_go_one_after_the_other() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, "a").await;
    ctx.submit_paced(notices(3), 2, FIVE).unwrap();
    ctx.submit_paced(notices(2), 2, FIVE).unwrap();
    assert_eq!(
        texts(&pump(&mut h).await),
        ["n0", "n1"],
        "the first batch only"
    );
    // The first batch ends; the second's pacing task, started while it waited, takes its turn on the same tick, and
    // then goes at its own pace.
    assert_eq!(texts(&advance(&mut h, FIVE).await), ["n2", "n0", "n1"]);
    assert!(advance(&mut h, FIVE * 2).await.is_empty());
}
