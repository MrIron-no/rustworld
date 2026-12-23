//! Live history with silent correction, end to end on the fake mesh.
//!
//! Modules receive events as the live state changes. An ordinary update (`push_live`) is announced exactly: the fold
//! of what a module receives equals the view of the latest state. A correction (`push_rewind`, a rewind in the mesh)
//! is swapped in silently: only events inside the footprint of its hints are delivered, so the fold may drift, but
//! `ctx.snapshot()` is always the latest state pushed.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use common::*;
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Scope,
    ServiceView, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{ServerId, State};
use tokio::time::Instant;

/// Folds `deliveries` the way a module would: reset to the snapshot view on `Resync`, apply every other event.
fn fold(deliveries: &[(NetEvent, Arc<State>)]) -> ServiceView {
    let mut view = ServiceView::default();
    for (event, snapshot) in deliveries {
        if matches!(event, NetEvent::Resync) {
            view = ServiceView::from_state(snapshot);
        } else {
            view.apply(event);
        }
    }
    view
}

// ---------------------------------------------------------------------------------------------------------------------
// Scripted scenario.
// ---------------------------------------------------------------------------------------------------------------------

/// A join is announced as soon as the live state has it. A rewind then puts it out of history (no hints): the module
/// is told nothing (no `Part`, no `ChannelDestroyed`, no `Resync`), and `ctx.snapshot()` no longer has the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_rolled_back_by_a_rewind_is_dropped_silently() {
    let (mut m, tag) = probe_mod("obs", &[], "normal");
    // No drops: a dropped delivery is a different guarantee (see `a_module_that_drops_deliveries_is_told_to_resync`).
    m.inbox = 1_000_000;
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let ctx = ctx_of(&tag).unwrap();

    let base = || {
        StateBuilder::new()
            .user(1, "alice", "a", "h", "10.0.0.1")
            .user(2, "bob", "b", "h", "10.0.0.2")
    };
    fake.push_live(base().build(), vec![]);
    until("state 0", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(2)),
        )
    })
    .await;

    // State 1: bob joins #c as op.
    fake.push_live(base().member("#c", 2, true, false).build(), vec![]);
    until("join seen", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::Join { session, .. } if *session == sid(2)),
        )
    })
    .await;
    let n1 = event_count(&tag);

    // State 2: a rewind without hints; in the corrected history bob never joined #c.
    let s2 = base().build();
    fake.push_rewind(s2.clone(), vec![]);
    // State 3, an ordinary update, is a barrier: its event is delivered after the rewind was handled.
    let s3 = base().user(3, "carol", "c", "h", "10.0.0.3").build();
    fake.push_live(s3.clone(), vec![]);
    until("carol", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(3)),
        )
    })
    .await;

    let after: Vec<NetEvent> = events(&tag).split_off(n1);
    assert_eq!(
        after,
        vec![NetEvent::UserConnected {
            session: sid(3),
            nick: "carol".into(),
            kind: rustworld_core::ConnectKind::Burst
        }],
        "the rewind was announced"
    );
    let snapshot = ctx.snapshot();
    assert_eq!(*snapshot, s3);
    assert!(
        !snapshot
            .channels
            .values()
            .any(|c| c.members.contains_key(&sid(2))),
        "bob is still a member in the snapshot"
    );
    // The module's fold still has the join: it drifted, by design. The snapshot is the truth.
    let folded = fold(&deliveries(&tag));
    assert_ne!(folded, ServiceView::from_state(&s3));
    assert_eq!(
        events(&tag)
            .iter()
            .filter(|e| matches!(e, NetEvent::Resync))
            .count(),
        1,
        "only the link-time snapshot made the module resync"
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// Random sequences.
// ---------------------------------------------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// A random but internally consistent state over a small universe of users, channels and lists.
fn random_state(rng: &mut Rng) -> State {
    let mut b = StateBuilder::new();
    let mut present = Vec::new();
    for i in 1..=6u128 {
        if !rng.chance(65) {
            continue;
        }
        present.push(i);
        let nick = if rng.chance(25) {
            format!("v{i}")
        } else {
            format!("u{i}")
        };
        b = b.user(i, &nick, "id", "host", &format!("10.0.0.{i}"));
        if rng.chance(40) {
            b = b.account(i, &format!("acc{}", rng.below(3)), i as u64, rng.below(4));
        }
        match rng.below(4) {
            0 => b = b.umodes(i, "+w"),
            1 => b = b.umodes(i, "+dk"),
            _ => {}
        }
        if rng.chance(15) {
            b = b.oper(i, "ircop");
        }
    }
    let mut populated = Vec::new();
    for ch in ["#a", "#B", "#c"] {
        let mut any = false;
        for &i in &present {
            if rng.chance(40) {
                b = b.member(ch, i, rng.chance(30), rng.chance(30));
                any = true;
            }
        }
        if any {
            populated.push(ch);
        }
    }
    for ch in populated {
        if rng.chance(40) {
            b = b.topic(ch, &format!("topic {}", rng.below(3)), "setter");
        }
        if rng.chance(30) {
            b = b.ban(ch, &format!("*!*@bad{}", rng.below(3)), "setter");
        }
    }
    if rng.chance(30) {
        b = b.gline(&format!("*@evil{}", rng.below(3)), "r");
    }
    b.build()
}

/// A short description of how two views differ.
fn view_diff(got: &ServiceView, want: &ServiceView) -> String {
    let mut out = String::new();
    for (k, v) in &want.users {
        if got.users.get(k) != Some(v) {
            out += &format!("user {k:?}: got {:?} want {v:?}\n", got.users.get(k));
        }
    }
    for k in got.users.keys().filter(|k| !want.users.contains_key(k)) {
        out += &format!("user {k:?}: extra {:?}\n", got.users[k]);
    }
    for (k, v) in &want.channels {
        if got.channels.get(k) != Some(v) {
            out += &format!("channel {k}: got {:?} want {v:?}\n", got.channels.get(k));
        }
    }
    for k in got
        .channels
        .keys()
        .filter(|k| !want.channels.contains_key(*k))
    {
        out += &format!("channel {k}: extra {:?}\n", got.channels[k]);
    }
    if got.glines != want.glines {
        out += &format!("glines: got {:?} want {:?}\n", got.glines, want.glines);
    }
    out
}

/// Waits until the fold of the module's deliveries equals the view of `expected`, then checks it stays equal.
async fn converges(tag: &str, expected: &State, seed: u64, step: usize) {
    converges_with(|| deliveries(tag), expected, seed, step).await;
}

/// [`converges`] for the deliveries `recorded` returns.
async fn converges_with(
    recorded: impl Fn() -> Vec<(NetEvent, Arc<State>)>,
    expected: &State,
    seed: u64,
    step: usize,
) {
    let want = ServiceView::from_state(expected);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let got = fold(&recorded());
        if got == want {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "seed {seed} step {step}: fold of delivered events != view of latest state\n{}",
            view_diff(&got, &want)
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert_eq!(
        fold(&recorded()),
        want,
        "seed {seed} step {step}: view diverged after settling"
    );
}

async fn run_sequence(seed: u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (mut m, tag) = probe_mod("obs", &[], "normal");
    // No drops: a dropped delivery is a different guarantee (see `a_module_that_drops_deliveries_is_told_to_resync`).
    m.inbox = 1_000_000;
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;

    let ops = 6 + rng.below(10) as usize;
    // Resyncs the sequence may legitimately cause: the first link, each snapshot, each re-link.
    let mut resync_budget = 1;
    for step in 0..ops {
        match rng.below(10) {
            // 60%: a new live state, as an ordinary update.
            0..=5 => {
                fake.push_live(random_state(&mut rng), vec![]);
            }
            // 15%: a snapshot.
            6 | 7 => {
                fake.snapshot(random_state(&mut rng));
                resync_budget += 1;
            }
            // 15%: link again (a Snapshot of the current state).
            8 => {
                fake.link();
                resync_budget += 1;
            }
            // 10%: link loss, then re-link.
            _ => {
                fake.lose("test loss");
                until("link lost", || {
                    has_event(&tag, |e| matches!(e, NetEvent::LinkLost { .. }))
                })
                .await;
                fake.link();
                resync_budget += 1;
            }
        }
        // Occasionally check mid-sequence, otherwise let several updates queue up.
        if rng.chance(40) {
            converges(&tag, &fake.state(), seed, step).await;
        }
    }
    converges(&tag, &fake.state(), seed, ops).await;
    // The fold is not trivially true: ordinary updates must be delivered as events, not hidden behind resyncs.
    let resyncs = events(&tag)
        .iter()
        .filter(|e| matches!(e, NetEvent::Resync))
        .count();
    assert!(
        resyncs <= resync_budget,
        "seed {seed}: {resyncs} resyncs for a budget of {resync_budget}"
    );
}

async fn run_seeds(range: std::ops::Range<u64>) {
    for seed in range {
        run_sequence(seed).await;
    }
}

/// Random sequences of live updates, snapshots and link losses fold to the latest state (first seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_sequences_fold_to_the_latest_state_0() {
    run_seeds(0..50).await;
}

/// Random sequences of live updates, snapshots and link losses fold to the latest state (second seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_sequences_fold_to_the_latest_state_1() {
    run_seeds(50..100).await;
}

/// Random sequences of live updates, snapshots and link losses fold to the latest state (third seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_sequences_fold_to_the_latest_state_2() {
    run_seeds(100..150).await;
}

/// Random sequences of live updates, snapshots and link losses fold to the latest state (fourth seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_sequences_fold_to_the_latest_state_3() {
    run_seeds(150..200).await;
}

/// Waits until `ctx.snapshot()` is the state `fake` last sent.
async fn snapshot_converges(ctx: &Ctx, fake: &FakeControl, seed: u64, step: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !Arc::ptr_eq(&ctx.snapshot(), &fake.state()) {
        assert!(
            Instant::now() < deadline,
            "seed {seed} step {step}: ctx.snapshot() is not the last state pushed"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// One random sequence of ordinary updates, rewinds (with and without hints' footprint), snapshots and link losses:
/// `ctx.snapshot()` is always, once settled, the state last pushed, and every delivered event's snapshot is a state
/// that was pushed.
async fn run_rewind_sequence(seed: u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (mut m, tag) = probe_mod("obs", &[], "normal");
    m.inbox = 1_000_000;
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let ctx = ctx_of(&tag).unwrap();

    let mut pushed = vec![fake.state()];
    let ops = 6 + rng.below(12) as usize;
    for step in 0..ops {
        match rng.below(10) {
            // 40%: an ordinary update.
            0..=3 => fake.push_live(random_state(&mut rng), vec![]),
            // 40%: a rewind, silent (no hints).
            4..=7 => fake.push_rewind(random_state(&mut rng), vec![]),
            // 10%: a snapshot.
            8 => fake.snapshot(random_state(&mut rng)),
            // 10%: link loss, then re-link.
            _ => {
                fake.lose("test loss");
                fake.link();
            }
        }
        pushed.push(fake.state());
        if rng.chance(40) {
            snapshot_converges(&ctx, &fake, seed, step).await;
        }
    }
    snapshot_converges(&ctx, &fake, seed, ops).await;
    for (e, snap) in deliveries(&tag) {
        assert!(
            pushed.iter().any(|p| Arc::ptr_eq(p, &snap)),
            "seed {seed}: {e:?} delivered with a state that was never pushed"
        );
    }
}

/// Random sequences with rewinds converge on `ctx.snapshot()` being the last state pushed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_sequences_with_rewinds_converge_on_the_snapshot() {
    for seed in 0..100 {
        run_rewind_sequence(seed).await;
    }
}

/// Without any intermediate waiting, a burst of live updates (which the mesh may coalesce) still converges.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_of_live_updates_converges_to_the_last() {
    let (mut m, tag) = probe_mod("obs", &[], "normal");
    // No drops: a dropped delivery is a different guarantee (see `a_module_that_drops_deliveries_is_told_to_resync`).
    m.inbox = 1_000_000;
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let mut rng = Rng(0xDEAD_BEEF);
    for _ in 0..500 {
        fake.push_live(random_state(&mut rng), vec![]);
    }
    converges(&tag, &fake.state(), 0xDEAD_BEEF, 500).await;
}

/// The same burst with the default inbox of 256 and a module that takes about 1 ms per event: it falls behind and
/// loses deliveries, and must then be resynced, so its view still converges to the last state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_of_live_updates_converges_to_the_last_with_a_normal_inbox() {
    let (m, tag) = jitter_mod(256, 1, 1, 1);
    assert_eq!(m.inbox, 256);
    let (core, fake) = start_jitter(&m);
    fake.link();
    until("ready", || jitter_ready(&tag)).await;
    let mut rng = Rng(0xDEAD_BEEF);
    for _ in 0..500 {
        fake.push_live(random_state(&mut rng), vec![]);
    }
    converges_with(|| jitter_deliveries(&tag), &fake.state(), 0xDEAD_BEEF, 500).await;
    let status = &core.status().await.unwrap().modules[0];
    assert!(
        status.resyncs > 0,
        "the 256-entry inbox must overflow and be resynced: {status:?}"
    );
}

/// A module whose inbox overflowed lost deliveries. The fold is only a guarantee if the module can tell: the
/// host must make it resync (a `Resync` carrying the snapshot) after drops, or the view silently diverges for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_that_drops_deliveries_is_told_to_resync() {
    let (mut m, tag) = probe_mod("slow", &[], "slow");
    m.inbox = 4;
    let (core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let mut rng = Rng(42);
    for _ in 0..60 {
        fake.push_live(random_state(&mut rng), vec![]);
    }
    // Let the module drain whatever it has.
    let status = core.status().await.unwrap();
    assert!(
        status.modules[0].dropped > 0,
        "the scenario must drop deliveries"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        fold(&deliveries(&tag)),
        ServiceView::from_state(&fake.state()),
        "module view diverged after {} dropped deliveries",
        core.status().await.unwrap().modules[0].dropped
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// Randomized interleaving: a module with a tiny inbox and random handling delays.
// ---------------------------------------------------------------------------------------------------------------------

type Recorded = Vec<(NetEvent, Arc<State>)>;
static JITTER: LazyLock<Mutex<BTreeMap<String, Recorded>>> = LazyLock::new(Default::default);

fn jitter_deliveries(tag: &str) -> Recorded {
    JITTER.lock().unwrap().get(tag).cloned().unwrap_or_default()
}

fn jitter_ready(tag: &str) -> bool {
    jitter_deliveries(tag)
        .iter()
        .any(|(e, _)| matches!(e, NetEvent::Ready))
}

/// The last link signal the module was delivered: `Some(true)` for `Ready`, `Some(false)` for `LinkLost`.
fn last_link_signal(recorded: &Recorded) -> Option<bool> {
    recorded.iter().rev().find_map(|(e, _)| match e {
        NetEvent::Ready => Some(true),
        NetEvent::LinkLost { .. } => Some(false),
        _ => None,
    })
}

/// Records every delivery, then waits a random `min_ms..=max_ms` before taking the next.
struct Jitter {
    tag: String,
    rng: Rng,
    min_ms: u64,
    max_ms: u64,
}

fn int_of(raw: &toml::Table, key: &str) -> u64 {
    raw.get(key)
        .and_then(|v| v.as_integer())
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

fn jitter(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Jitter {
        tag: raw
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned(),
        rng: Rng(int_of(raw, "seed") | 1),
        min_ms: int_of(raw, "min_ms"),
        max_ms: int_of(raw, "max_ms"),
    }))
}

impl Module for Jitter {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription::all(),
            scopes: Scope::ALL.into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            JITTER
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .push((d.event, d.snapshot));
            let ms = self.min_ms + self.rng.below(self.max_ms - self.min_ms + 1);
            if ms > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            Ok(())
        })
    }
}

/// A jitter module instance with a fresh tag; returns it and the tag.
fn jitter_mod(inbox: usize, min_ms: u64, max_ms: u64, seed: u64) -> (Mod, String) {
    let tag = unique("jitter");
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.clone().into());
    table.insert("seed".into(), (seed as i64).into());
    table.insert("min_ms".into(), (min_ms as i64).into());
    table.insert("max_ms".into(), (max_ms as i64).into());
    (
        Mod {
            instance: "jitter".to_owned(),
            kind: "jitter",
            scopes: Vec::new(),
            inbox,
            control: false,
            enabled: true,
            table,
        },
        tag,
    )
}

fn start_jitter(m: &Mod) -> (CoreHandle, FakeControl) {
    let (cfg, path) = write_config(std::slice::from_ref(m));
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
    let mut registry = registry();
    registry.register("jitter", jitter);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    (Core::start(cfg, mesh, registry, services), fake)
}

/// One randomized run: random bursts of random live updates (and the odd link loss) against a module with an inbox of 2 to
/// 4 and handling delays of 0 to 5 ms. The fold of what it was delivered converges to the latest state, and its last
/// link signal is `Ready`. Returns its `resyncs`.
async fn run_interleaving(seed: u64) -> u64 {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let inbox = 2 + rng.below(3) as usize;
    let (m, tag) = jitter_mod(inbox, 0, 5, rng.next());
    let (core, fake) = start_jitter(&m);
    fake.link();
    until("ready", || jitter_ready(&tag)).await;

    let bursts = 3 + rng.below(6);
    for _ in 0..bursts {
        if rng.chance(10) {
            fake.lose("test loss");
            fake.link();
        }
        for _ in 0..1 + rng.below(30) {
            fake.push_live(random_state(&mut rng), vec![]);
        }
        tokio::time::sleep(Duration::from_millis(rng.below(10))).await;
    }
    converges_with(
        || jitter_deliveries(&tag),
        &fake.state(),
        seed,
        bursts as usize,
    )
    .await;
    // The `Ready` after a `Resync` does not change the view: it may still be queued once the fold has converged.
    until("the last link signal to be Ready", || {
        last_link_signal(&jitter_deliveries(&tag)) == Some(true)
    })
    .await;
    let status = &core.status().await.unwrap().modules[0];
    assert_eq!(
        status.state,
        rustworld_core::module::ModuleState::Running,
        "seed {seed}"
    );
    status.resyncs
}

/// Runs `seeds`; asserts that most of them really dropped deliveries and were resynced.
async fn run_interleavings(seeds: std::ops::Range<u64>) {
    let total = seeds.end - seeds.start;
    let mut resynced = 0;
    let mut resyncs = 0;
    for seed in seeds.clone() {
        let r = run_interleaving(seed).await;
        resyncs += r;
        resynced += u64::from(r > 0);
    }
    eprintln!("seeds {seeds:?}: {resynced}/{total} resynced, {resyncs} resyncs in all");
    assert!(
        resynced * 4 >= total * 3,
        "seeds {seeds:?}: only {resynced}/{total} seeds resynced; drops are not exercised"
    );
}

/// Random interleavings with a slow module still converge, resyncing as needed (first seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_interleavings_converge_to_the_latest_state_0() {
    run_interleavings(0..25).await;
}

/// Random interleavings with a slow module still converge, resyncing as needed (second seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_interleavings_converge_to_the_latest_state_1() {
    run_interleavings(25..50).await;
}

/// Random interleavings with a slow module still converge, resyncing as needed (third seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_interleavings_converge_to_the_latest_state_2() {
    run_interleavings(50..75).await;
}

/// Random interleavings with a slow module still converge, resyncing as needed (fourth seed range).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_interleavings_converge_to_the_latest_state_3() {
    run_interleavings(75..100).await;
}
