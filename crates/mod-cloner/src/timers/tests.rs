//! Tests of the timers.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeSet, VecDeque};

use rustworld_core::{CtxParts, HostRequest, PoolEvent, Scope};
use rustworld_mesh::Action;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_util::irc::casefold;
use rustworld_util::join::JoinRefusal;

use super::*;
use crate::commands::Busy;

/// The first clone; the clones are `CLONE..CLONE + CLONES`.
const CLONE: u128 = 0x100;
const CLONES: u128 = 4;

/// A recording [`Pool`]: `results` answer the spawns in turn (then `Ok`).
struct FakePool {
    state: State,
    granted: BTreeSet<Scope>,
    results: VecDeque<Result<(), SpawnError>>,
    spawned: Vec<Vec<UserSpec>>,
    actions: Vec<Action>,
    quits: Vec<SessionId>,
    stuck: BTreeSet<SessionId>,
    skipped: Vec<JoinRefusal>,
    /// How many more batches the host is too busy to take.
    busy: u32,
}

impl Net for FakePool {
    fn state(&self) -> &State {
        &self.state
    }
    fn granted(&self) -> &BTreeSet<Scope> {
        &self.granted
    }
    fn member_name(&self) -> &str {
        "test.member"
    }
    fn pool_fit(&self) -> usize {
        rustworld_core::pool::grant_fit(&self.state, "test.member", 0)
    }
    fn reply(&mut self, _text: &str) {}
    fn act(&mut self, action: Action) -> bool {
        self.actions.push(action);
        true
    }
    fn quit(&mut self, session: SessionId, _reason: &str) -> bool {
        if self.stuck.contains(&session) {
            return false;
        }
        self.quits.push(session);
        true
    }
    fn join_skipped(&mut self, refusal: &JoinRefusal) {
        self.skipped.push(*refusal);
    }
    fn act_all(&mut self, actions: Vec<Action>) -> Result<usize, Busy> {
        if self.busy > 0 {
            self.busy -= 1;
            return Err(Busy);
        }
        Ok(actions.into_iter().filter(|a| self.act(a.clone())).count())
    }
}

impl Pool for FakePool {
    fn spawn(&mut self, users: Vec<UserSpec>) -> Result<(), SpawnError> {
        let result = self.results.pop_front().unwrap_or(Ok(()));
        self.spawned.push(users);
        result
    }
}

/// Clones `clone0`..`clone3` with `+x`, on `#here` (`clone0` also on `#open`), the channels `#open` and `#invite`
/// (`+i`).
fn state() -> State {
    let mut b = StateBuilder::new()
        .user(0x20, "someone", "some", "host.example", "10.0.0.1")
        .member("#open", 0x20, true, false)
        .member("#invite", 0x20, true, false);
    for i in 0..CLONES {
        b = b
            .user(
                CLONE + i,
                &format!("clone{i}"),
                "bill",
                "clone.example",
                "10.1.0.1",
            )
            .umodes(CLONE + i, "+x")
            .member("#here", CLONE + i, false, false);
    }
    let mut state = b.member("#open", CLONE, false, false).build();
    if let Some(c) = state.channels.get_mut(&casefold("#invite")) {
        c.modes.invite_only = true;
    }
    state
}

fn pool(results: Vec<Result<(), SpawnError>>) -> FakePool {
    FakePool {
        state: state(),
        granted: BTreeSet::from([Scope::Pseudo]),
        results: results.into(),
        spawned: Vec::new(),
        actions: Vec::new(),
        quits: Vec::new(),
        stuck: BTreeSet::new(),
        skipped: Vec::new(),
        busy: 0,
    }
}

fn config(extra: &str) -> Config {
    let lists =
        "fakehost = [\"clone.example\"]\nfakeuser = [\"bill\"]\nfakeaccount = [\"rwclone1\"]\n";
    Config::parse(&toml::from_str(&format!("{lists}{extra}")).unwrap()).unwrap()
}

fn every(secs: u32, percent: f64) -> Option<Cycle> {
    Some(Cycle { secs, percent })
}

fn sid(i: u128) -> SessionId {
    SessionId(CLONE + i)
}

/// Clones with the landed clones of [`state`].
fn landed() -> Clones {
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), usize::try_from(CLONES).unwrap());
    for (tag, _) in c.drain(usize::MAX) {
        c.on_pool(&PoolEvent::Landed {
            tag,
            session: SessionId(CLONE + u128::from(tag)),
        });
    }
    c
}

fn tags(batch: &[UserSpec]) -> Vec<u64> {
    batch.iter().map(|u| u.tag).collect()
}

fn joins(p: &FakePool) -> Vec<(SessionId, String)> {
    p.actions
        .iter()
        .filter_map(|a| match a {
            Action::Join { session, channel } => Some((*session, channel.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_burst_takes_cloneburstcount_clones() {
    let cfg = config("cloneburstcount = 3");
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), 7);
    let mut p = pool(Vec::new());
    let mut r = random::rng(1);
    let asked = |b: Burst| (b.asked, b.requeued, b.dropped);
    assert_eq!(asked(load(&mut c, &cfg, &mut r, &mut p)), (3, 0, 0));
    assert_eq!(asked(load(&mut c, &cfg, &mut r, &mut p)), (3, 0, 0));
    assert_eq!(asked(load(&mut c, &cfg, &mut r, &mut p)), (1, 0, 0));
    assert_eq!(load(&mut c, &cfg, &mut r, &mut p), Burst::default());
    let sizes: Vec<usize> = p.spawned.iter().map(Vec::len).collect();
    assert_eq!(sizes, [3, 3, 1]);
    assert_eq!(tags(&p.spawned[1]), [3, 4, 5]);
    assert_eq!((c.queued(), c.pending()), (0, 7));
}

#[test]
fn too_many_spawns_what_fits_and_requeues_the_rest() {
    let cfg = config("cloneburstcount = 4");
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), 5);
    let mut p = pool(vec![Err(SpawnError::TooMany { fit: 1 })]);
    let b = load(&mut c, &cfg, &mut random::rng(1), &mut p);
    assert_eq!((b.asked, b.requeued, b.dropped), (1, 3, 0));
    assert_eq!(tags(&p.spawned[0]), [0, 1, 2, 3]);
    assert_eq!(tags(&p.spawned[1]), [0]);
    assert_eq!((c.queued(), c.pending(), c.total()), (4, 1, 5));
    // The rest is first in the queue, then the clone never drained.
    let next = c.drain(10);
    assert_eq!(next.len(), 4);
}

#[test]
fn nothing_fitting_or_no_link_keeps_the_clones_queued() {
    let cfg = config("cloneburstcount = 2");
    for results in [
        vec![Err(SpawnError::TooMany { fit: 0 })],
        vec![Err(SpawnError::NotLinked)],
        vec![
            Err(SpawnError::TooMany { fit: 1 }),
            Err(SpawnError::NotLinked),
        ],
    ] {
        let mut c = Clones::new();
        c.enqueue(&CloneSettings::default(), 3);
        let mut p = pool(results.clone());
        let b = load(&mut c, &cfg, &mut random::rng(1), &mut p);
        assert_eq!((b.asked, b.requeued, b.dropped), (0, 2, 0), "{results:?}");
        assert_eq!((c.queued(), c.pending()), (3, 0), "{results:?}");
    }
}

#[test]
fn an_invalid_batch_is_drawn_again_once_then_dropped() {
    let cfg = config("cloneburstcount = 2");
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), 3);
    let mut p = pool(vec![Err(SpawnError::Invalid("nick".into()))]);
    let b = load(&mut c, &cfg, &mut random::rng(1), &mut p);
    assert_eq!((b.asked, b.requeued, b.dropped), (2, 0, 0));
    assert_eq!(p.spawned.len(), 2);
    assert_eq!(tags(&p.spawned[0]), tags(&p.spawned[1]));
    assert_ne!(p.spawned[0][0].nick, p.spawned[1][0].nick);

    let mut p = pool(vec![
        Err(SpawnError::Invalid("ident".into())),
        Err(SpawnError::Invalid("ident".into())),
    ]);
    let b = load(&mut c, &cfg, &mut random::rng(1), &mut p);
    assert_eq!((b.asked, b.requeued, b.dropped), (0, 0, 1));
    assert_eq!((c.queued(), c.pending()), (0, 2));
}

#[test]
fn a_batch_not_allowed_or_not_sent_is_dropped() {
    let cfg = config("cloneburstcount = 2");
    for err in [
        SpawnError::NotAllowed("no pseudo".into()),
        SpawnError::Host(rustworld_core::SubmitError::Busy),
    ] {
        let mut c = Clones::new();
        c.enqueue(&CloneSettings::default(), 3);
        let mut p = pool(vec![Err(err.clone())]);
        let b = load(&mut c, &cfg, &mut random::rng(1), &mut p);
        assert_eq!((b.asked, b.requeued, b.dropped), (0, 0, 2), "{err:?}");
        assert_eq!((c.queued(), c.pending(), c.total()), (1, 0, 1), "{err:?}");
    }
}

#[test]
fn the_same_seed_spawns_the_same_clones_in_the_same_order() {
    let cfg = config("cloneburstcount = 5");
    let run = |seed| {
        let mut c = landed();
        c.enqueue(&CloneSettings::default(), 5);
        let mut p = pool(Vec::new());
        load(&mut c, &cfg, &mut random::rng(seed), &mut p);
        (p.spawned, c.clones)
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7).0, run(8).0);
}

#[test]
fn a_burst_draws_no_nick_twice() {
    let cfg = config("cloneburstcount = 20\nminnicklength = 1\nmaxnicklength = 2");
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), 20);
    let mut p = pool(Vec::new());
    load(&mut c, &cfg, &mut random::rng(9), &mut p);
    let nicks: BTreeSet<String> = p.spawned[0].iter().map(|u| casefold(&u.nick)).collect();
    assert_eq!(nicks.len(), 20);
}

#[test]
fn a_burst_shuffles_the_clones() {
    let cfg = config("");
    let mut c = Clones::new();
    c.enqueue(&CloneSettings::default(), 20);
    for (tag, _) in c.drain(20) {
        c.on_pool(&PoolEvent::Landed {
            tag,
            session: SessionId(u128::from(tag)),
        });
    }
    let before = c.clones.clone();
    c.enqueue(&CloneSettings::default(), 1);
    load(&mut c, &cfg, &mut random::rng(3), &mut pool(Vec::new()));
    assert_ne!(c.clones, before);
    let mut sorted = c.clones.clone();
    sorted.sort();
    assert_eq!(sorted, before);
}

#[test]
fn cycle_count_takes_the_product_first() {
    assert_eq!(cycle_count(50, 10.0), 5);
    assert_eq!(cycle_count(5, 50.0), 2);
    assert_eq!(cycle_count(99, 1.0), 0);
    assert_eq!(cycle_count(150, 10.0), 15);
    assert_eq!(cycle_count(8, 12.5), 1);
    assert_eq!(cycle_count(100, 100.0), 100);
    assert_eq!(cycle_count(0, 50.0), 0);
    assert_eq!(cycle_count(40, 0.0), 0);
    assert_eq!(cycle_count(1000, 0.7), 7);
    assert_eq!(cycle_count(1000, 0.3), 3);
    assert_eq!(cycle_count(10_000, 0.07), 7);
}

#[test]
fn a_cycle_quits_and_queues_clones_with_their_settings_and_channels() {
    let mut c = landed();
    c.cycle = every(1, 50.0);
    let mut p = pool(Vec::new());
    let mut r = random::rng(11);
    // 4 clones at 50%: 2.
    let cycled = cycle(&mut c, &mut r, &mut p);
    assert_eq!((cycled, p.quits.len()), (2, 2));
    assert_eq!((c.clones.len(), c.queued(), c.total()), (2, 2, 4));
    for (_, s) in c.drain(10) {
        assert!(s.mode_x);
        assert!(s.channels.contains(&"#here".to_owned()));
    }
    for q in &p.quits {
        assert!(!c.clones.contains(q));
    }
    // A clone whose quit the core does not take stays.
    c.cycle = every(1, 100.0);
    p.stuck.insert(c.clones[0]);
    assert_eq!(cycle(&mut c, &mut r, &mut p), 1);
    assert_eq!((c.clones.len(), c.queued()), (1, 1));
    // Without a CYCLE nothing happens.
    c.cycle = None;
    assert_eq!(cycle(&mut c, &mut r, &mut p), 0);
}

#[test]
fn a_cycle_reads_each_clones_flags_from_the_state() {
    let mut p = pool(Vec::new());
    p.state = StateBuilder::new()
        .user(0x200, "flagged", "~ted", "clone.example", "10.1.0.2")
        .umodes(0x200, "+kxo")
        .account(0x200, "rwclone1", 1, 0)
        .user(0x201, "plain", "ted", "clone.example", "10.1.0.3")
        .umodes(0x201, "+dw")
        .build();
    assert_eq!(
        respawn_settings(&p.state, SessionId(0x200)),
        Some(CloneSettings {
            ident: true,
            mode_o: true,
            mode_k: true,
            mode_r: true,
            mode_x: true,
            ..CloneSettings::default()
        })
    );
    assert_eq!(
        respawn_settings(&p.state, SessionId(0x201)),
        Some(CloneSettings::default())
    );
    assert_eq!(respawn_settings(&p.state, SessionId(0x999)), None);
    // Clones re-announced after a hot upgrade, which this instance never introduced, cycle with their flags.
    let mut c = Clones::new();
    for (tag, session) in [(3, 0x200), (4, 0x201)] {
        c.on_pool(&PoolEvent::Landed {
            tag,
            session: SessionId(session),
        });
    }
    c.cycle = every(1, 100.0);
    assert_eq!(cycle(&mut c, &mut random::rng(1), &mut p), 2);
    let mut flags: Vec<bool> = c
        .drain(2)
        .into_iter()
        .map(|(_, s)| s.mode_o && s.mode_r)
        .collect();
    flags.sort();
    assert_eq!(flags, [false, true]);
}

#[test]
fn a_clone_not_in_the_state_is_not_cycled() {
    let mut c = landed();
    c.on_pool(&PoolEvent::Landed {
        tag: 50,
        session: SessionId(0x999),
    });
    c.cycle = every(1, 100.0);
    let mut p = pool(Vec::new());
    assert_eq!(cycle(&mut c, &mut random::rng(1), &mut p), 4);
    assert!(!p.quits.contains(&SessionId(0x999)));
    assert_eq!(c.clones, [SessionId(0x999)]);
}

#[test]
fn a_refused_cycled_clone_is_queued_again_with_its_channels() {
    let mut c = landed();
    c.cycle = every(1, 100.0);
    let mut p = pool(Vec::new());
    cycle(&mut c, &mut random::rng(1), &mut p);
    let drained = c.drain(10);
    let (tag, settings) = drained
        .iter()
        .find(|(_, s)| s.channels.len() == 2)
        .cloned()
        .unwrap();
    let refused = PoolEvent::Refused {
        tag,
        reason: "nick in use".into(),
    };
    assert_eq!(c.on_pool(&refused), crate::commands::Followed::Retried);
    let again = c.drain(10);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].1.channels, ["#here", "#open"]);
    assert_eq!(again[0].1.channels, settings.channels);
    assert!(again[0].1.mode_x);
}

#[test]
fn a_cycled_clone_keeps_every_channel() {
    let mut c = landed();
    c.cycle = every(1, 100.0);
    let mut p = pool(Vec::new());
    assert_eq!(cycle(&mut c, &mut random::rng(1), &mut p), 4);
    let mut channels: Vec<Vec<String>> = c.drain(10).into_iter().map(|(_, s)| s.channels).collect();
    channels.sort();
    assert_eq!(channels[3], ["#here", "#open"]);
    assert_eq!(channels[0], ["#here"]);
}

#[test]
fn a_cycled_clone_rejoins_its_channels_once_landed() {
    let mut p = pool(Vec::new());
    let settings = CloneSettings {
        channels: vec![
            "#open".into(),
            "#invite".into(),
            "#gone".into(),
            "#here".into(),
        ],
        ..CloneSettings::default()
    };
    assert_eq!(rejoin(&mut p, sid(1), &settings), 1);
    assert_eq!(joins(&p), [(sid(1), "#open".to_owned())]);
    assert_eq!(
        p.skipped,
        [JoinRefusal::InviteOnly, JoinRefusal::AlreadyMember]
    );
    // A clone not in the state joins nothing.
    assert_eq!(rejoin(&mut p, SessionId(0x999), &settings), 0);
}

#[test]
fn the_cycle_runs_every_secs_ticks() {
    let mut t = Timers::new();
    let mut c = Clones::new();
    c.cycle = every(3, 10.0);
    let due: Vec<bool> = (0..6).map(|_| t.cycle_due(&c)).collect();
    assert_eq!(due, [false, false, true, false, false, true]);
    t.cycle_due(&c);
    // Another CYCLE starts the count again.
    c.cycle = every(2, 10.0);
    assert!(!t.cycle_due(&c));
    assert!(t.cycle_due(&c));
    c.cycle = None;
    assert!(!t.cycle_due(&c));
    c.cycle = every(1, 1.0);
    assert!(t.cycle_due(&c));
    assert!(t.cycle_due(&c));
}

#[test]
fn setting_the_same_cycle_again_restarts_its_interval() {
    let mut t = Timers::new();
    let mut c = Clones::new();
    c.set_cycle(every(3, 10.0));
    assert!(!t.cycle_due(&c));
    assert!(!t.cycle_due(&c));
    c.set_cycle(every(3, 10.0));
    assert!(!t.cycle_due(&c));
    assert!(!t.cycle_due(&c));
    assert!(t.cycle_due(&c));
}

#[test]
fn the_delayed_join_paces_and_ends() {
    let mut c = landed();
    let mut p = pool(Vec::new());
    c.delayed_join = Some(DelayedJoin {
        channel: "#OPEN".into(),
        per_second: 2,
        remaining: 3,
        busy_rounds: 0,
    });
    assert_eq!(paced_join(&mut c, &mut p), 2);
    assert_eq!(c.delayed_join.as_ref().map(|d| d.remaining), Some(1));
    assert_eq!(paced_join(&mut c, &mut p), 1);
    assert_eq!(c.delayed_join, None);
    // clone0 is on #open already: skipped each round.
    assert_eq!(
        joins(&p),
        [
            (sid(1), "#open".to_owned()),
            (sid(2), "#open".to_owned()),
            (sid(1), "#open".to_owned())
        ]
    );
    assert_eq!(paced_join(&mut c, &mut p), 0);
}

#[test]
fn the_delayed_join_stops_when_a_round_joins_none() {
    let mut c = landed();
    let mut p = pool(Vec::new());
    for channel in ["#invite", "#nowhere"] {
        c.delayed_join = Some(DelayedJoin {
            channel: channel.into(),
            per_second: 2,
            remaining: 4,
            busy_rounds: 0,
        });
        assert_eq!(paced_join(&mut c, &mut p), 0);
        assert_eq!(c.delayed_join, None, "{channel}");
    }
    assert!(p.actions.is_empty());
}

#[test]
fn a_delayed_join_round_the_host_is_too_busy_for_is_tried_again() {
    let mut c = landed();
    let mut p = pool(Vec::new());
    p.busy = 2;
    c.delayed_join = Some(DelayedJoin {
        channel: "#open".into(),
        per_second: 2,
        remaining: 3,
        busy_rounds: 0,
    });
    assert_eq!(paced_join(&mut c, &mut p), 0);
    assert_eq!(paced_join(&mut c, &mut p), 0);
    assert_eq!(
        c.delayed_join
            .as_ref()
            .map(|d| (d.remaining, d.busy_rounds)),
        Some((3, 2)),
        "kept, nothing counted as tried"
    );
    assert_eq!(paced_join(&mut c, &mut p), 2);
    assert_eq!(
        c.delayed_join
            .as_ref()
            .map(|d| (d.remaining, d.busy_rounds)),
        Some((1, 0))
    );
}

#[test]
fn a_delayed_join_gives_up_on_a_host_busy_for_too_long() {
    let mut c = landed();
    let mut p = pool(Vec::new());
    p.busy = u32::MAX;
    c.delayed_join = Some(DelayedJoin {
        channel: "#open".into(),
        per_second: 2,
        remaining: 3,
        busy_rounds: 0,
    });
    for _ in 1..MAX_BUSY_ROUNDS {
        assert_eq!(paced_join(&mut c, &mut p), 0);
        assert!(c.delayed_join.is_some());
    }
    assert_eq!(paced_join(&mut c, &mut p), 0);
    assert_eq!(c.delayed_join, None);
    assert!(p.actions.is_empty());
}

#[test]
fn a_tick_loads_joins_and_cycles() {
    let cfg = config("cloneburstcount = 2");
    let mut c = landed();
    c.enqueue(&CloneSettings::default(), 3);
    c.delayed_join = Some(DelayedJoin {
        channel: "#open".into(),
        per_second: 1,
        remaining: 5,
        busy_rounds: 0,
    });
    c.cycle = every(2, 50.0);
    let mut t = Timers::new();
    let mut r = random::rng(5);
    let mut p = pool(Vec::new());
    let first = t.tick(&mut c, &cfg, &mut r, &mut p);
    assert_eq!((first.burst.asked, first.joined, first.cycled), (2, 1, 0));
    let second = t.tick(&mut c, &cfg, &mut r, &mut p);
    assert_eq!(
        (second.burst.asked, second.joined, second.cycled),
        (1, 1, 2)
    );
    assert_eq!(c.queued(), 2);
}

fn ctx() -> (Ctx, tokio::sync::mpsc::Receiver<HostRequest>) {
    let (parts, rx) = CtxParts::for_test("cloner");
    (Ctx::new(parts), rx)
}

#[test]
fn the_timer_is_armed_only_for_work_and_stops_for_good() {
    let (ctx, mut rx) = ctx();
    let mut t = Timers::new();
    let mut c = Clones::new();
    t.arm(&ctx, &c);
    assert!(rx.try_recv().is_err());
    assert_eq!(t.armed(), None);

    c.enqueue(&CloneSettings::default(), 1);
    t.arm(&ctx, &c);
    t.arm(&ctx, &c);
    let Ok(HostRequest::SetTimer { id, after, .. }) = rx.try_recv() else {
        panic!("no timer");
    };
    assert_eq!(after, TICK);
    assert!(rx.try_recv().is_err());
    assert!(!t.fired(id + 100));
    assert_eq!(t.armed(), Some(id));
    assert!(t.fired(id));
    assert_eq!(t.armed(), None);

    t.arm(&ctx, &c);
    let Ok(HostRequest::SetTimer { id, .. }) = rx.try_recv() else {
        panic!("no timer");
    };
    t.stop(&ctx);
    assert!(t.stopped());
    let Ok(HostRequest::CancelTimer { id: cancelled, .. }) = rx.try_recv() else {
        panic!("not cancelled");
    };
    assert_eq!(cancelled, id);
    t.arm(&ctx, &c);
    assert!(rx.try_recv().is_err());
    assert!(!t.fired(id));
}

#[test]
fn work_is_queued_clones_a_delayed_join_or_a_cycle() {
    let mut c = Clones::new();
    assert!(!Timers::needed(&c));
    c.cycle = every(5, 1.0);
    assert!(Timers::needed(&c));
    c.cycle = None;
    c.delayed_join = Some(DelayedJoin {
        channel: "#c".into(),
        per_second: 1,
        remaining: 1,
        busy_rounds: 0,
    });
    assert!(Timers::needed(&c));
    c.delayed_join = None;
    c.enqueue(&CloneSettings::default(), 1);
    assert!(Timers::needed(&c));
    c.drain(1);
    assert!(!Timers::needed(&c));
}

/// Clones being quit keep the timer running, so its ticks reconcile them and notice a lost quit.
#[test]
fn clones_being_quit_keep_the_timer_needed() {
    let mut c = Clones::new();
    assert!(!Timers::needed(&c));
    c.on_pool(&PoolEvent::Landed {
        tag: 0,
        session: SessionId(CLONE),
    });
    c.quitting(SessionId(CLONE));
    assert!(Timers::needed(&c));
    c.link_lost();
    assert!(!Timers::needed(&c));
}
