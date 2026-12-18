//! Both sides of the upgrade protocol in one process, over a socket pair: the old side with a fake daemon and a fake
//! successor process, the new side with a fake taker (or a scripted peer).
#![allow(clippy::unwrap_used)]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::control::{Chan, Control, ControlError, Msg, Offer, Sent, blob_hash};
use super::new::{self, TakenOver, Taker};
use super::old::{self, FrozenDaemon, HandOver, RunningDaemon, SuccessorProcess, check_hello};
use super::state::{HandoverState, STATE_FORMAT};
use super::status::{UpgradeRequest, UpgradeState, UpgradeStatus, Upgrades};

/// A cancel that is never called off (its sender dropped without a reason).
fn never() -> old::Cancel {
    tokio::sync::watch::channel(None).1
}

fn pair() -> (Chan, Chan) {
    let (a, b) = UnixStream::pair().unwrap();
    (
        Chan::new(Control::new(a).unwrap()),
        Chan::new(Control::new(b).unwrap()),
    )
}

/// A daemon that freezes and rolls back on request, handing over one real descriptor (a listener).
struct FakeDaemon {
    frozen: bool,
    rollbacks: usize,
    fail_freeze: bool,
    /// Bytes added to the state blob (more than the socket buffers hold makes the transfer block).
    padding: usize,
    listener: std::net::TcpListener,
}

impl FakeDaemon {
    fn new() -> FakeDaemon {
        FakeDaemon {
            frozen: false,
            rollbacks: 0,
            fail_freeze: false,
            padding: 0,
            listener: std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        }
    }
}

fn state() -> HandoverState {
    HandoverState {
        format: STATE_FORMAT,
        core: b"core blob".to_vec(),
        mesh: Some(b"mesh blob".to_vec()),
    }
}

impl RunningDaemon for FakeDaemon {
    fn member(&self) -> (String, u32) {
        ("x.test".into(), 9)
    }

    async fn freeze(&mut self, _budget: Duration) -> Result<FrozenDaemon, String> {
        self.frozen = true;
        if self.fail_freeze {
            return Err("a module did not save its state".into());
        }
        let mut state = state();
        state.core.resize(state.core.len() + self.padding, 0);
        Ok(FrozenDaemon {
            blob: state.encode().unwrap(),
            fds: vec![OwnedFd::from(self.listener.try_clone().unwrap())],
            frozen_at_unix_ms: 1234,
        })
    }

    async fn rollback(&mut self) -> anyhow::Result<()> {
        self.frozen = false;
        self.rollbacks += 1;
        Ok(())
    }
}

/// A successor process that only records being killed.
#[derive(Clone, Default)]
struct FakeSuccessor(Arc<AtomicBool>);

impl SuccessorProcess for FakeSuccessor {
    fn kill_and_reap(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What a fake taker saw.
#[derive(Default)]
struct Seen {
    offer: Option<Offer>,
    state: Option<HandoverState>,
    fds: Vec<OwnedFd>,
}

struct FakeTaker {
    seen: Arc<Mutex<Seen>>,
    decline: Option<String>,
    refuse_state: Option<String>,
    restore_delay: Duration,
}

impl FakeTaker {
    fn new() -> FakeTaker {
        FakeTaker {
            seen: Arc::default(),
            decline: None,
            refuse_state: None,
            restore_delay: Duration::ZERO,
        }
    }
}

impl Taker for FakeTaker {
    async fn prepare(&mut self, offer: &Offer) -> Result<(), String> {
        self.seen.lock().unwrap().offer = Some(offer.clone());
        match &self.decline {
            Some(r) => Err(r.clone()),
            None => Ok(()),
        }
    }

    fn restore(&mut self, state: HandoverState, fds: Vec<OwnedFd>) -> Result<(), String> {
        std::thread::sleep(self.restore_delay);
        let mut seen = self.seen.lock().unwrap();
        seen.state = Some(state);
        seen.fds = fds;
        match &self.refuse_state {
            Some(r) => Err(r.clone()),
            None => Ok(()),
        }
    }
}

fn fast_old() -> old::HandOverTimeouts {
    old::HandOverTimeouts {
        hello: Duration::from_millis(300),
        accept: Duration::from_millis(500),
        abort_write: Duration::from_millis(100),
    }
}

fn fast_new() -> new::TakeOverTimeouts {
    new::TakeOverTimeouts {
        offer: Duration::from_millis(500),
        transfer: Duration::from_millis(1000),
        commit: Duration::from_millis(1000),
        death_confirm: Duration::from_millis(50),
    }
}

struct Run {
    outcome: anyhow::Result<HandOver>,
    taken: anyhow::Result<TakenOver>,
    daemon: FakeDaemon,
    killed: bool,
    upgrades: Upgrades,
    seen: Arc<Mutex<Seen>>,
}

/// Runs both sides: the old one with `daemon` and `max_freeze`, the new one with `taker`.
async fn run(mut daemon: FakeDaemon, taker: FakeTaker, max_freeze: Duration) -> Run {
    let (old_end, new_end) = pair();
    let seen = taker.seen.clone();
    let new_side = tokio::spawn(async move {
        let mut taker = taker;
        let parent = std::process::id();
        let taken = new::take_over(&new_end, &mut taker, &fast_new(), parent, |_, _| false).await;
        if taken.is_ok() {
            new::report_started(&new_end, Duration::from_secs(5))
                .await
                .unwrap();
        }
        taken
    });
    let (upgrades, mut requests) = Upgrades::new(UpgradeStatus::idle());
    upgrades.request().unwrap();
    let request: UpgradeRequest = requests.try_recv().unwrap();
    let successor = FakeSuccessor::default();
    let outcome = old::hand_over(
        &mut daemon,
        old_end,
        Box::new(successor.clone()),
        &request,
        &upgrades,
        max_freeze,
        &fast_old(),
        never(),
    )
    .await;
    let taken = new_side.await.unwrap();
    Run {
        outcome,
        taken,
        daemon,
        killed: successor.0.load(Ordering::SeqCst),
        upgrades,
        seen,
    }
}

fn rolled_back(r: &Run, phase: &str) -> String {
    assert!(
        matches!(r.outcome, Ok(HandOver::RolledBack)),
        "not rolled back"
    );
    let s = r.upgrades.status();
    assert_eq!(s.state, UpgradeState::Failed, "{s:?}");
    assert_eq!(s.phase.as_deref(), Some(phase), "{s:?}");
    assert!(r.killed, "the successor was not killed");
    assert!(!r.daemon.frozen, "the daemon stayed frozen");
    s.error.unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_happy_path_commits_with_the_state_and_the_listener() {
    let daemon = FakeDaemon::new();
    let addr = daemon.listener.local_addr().unwrap();
    let r = run(daemon, FakeTaker::new(), Duration::from_secs(5)).await;
    let Ok(HandOver::Committed(committed)) = &r.outcome else {
        panic!("not committed")
    };
    assert_eq!(committed.pid, std::process::id());
    // The successor reports that it started; the old process waits for it before it exits.
    committed
        .wait_started(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(!r.killed, "a committed successor must not be killed");
    assert!(r.daemon.frozen);
    assert_eq!(r.daemon.rollbacks, 0);
    let s = r.upgrades.status();
    assert_eq!(s.state, UpgradeState::Running);
    assert_eq!(s.phase.as_deref(), Some("commit"));
    assert_eq!(s.to_pid, Some(std::process::id()));

    let taken = r.taken.unwrap();
    assert_eq!(Some(taken.id.clone()), s.id);
    assert_eq!(taken.from_pid, std::process::id());
    assert_eq!(taken.frozen_at_unix_ms, 1234);
    let mut seen = r.seen.lock().unwrap();
    let offer = seen.offer.clone().unwrap();
    assert_eq!((offer.member.as_str(), offer.member_id), ("x.test", 9));
    assert_eq!(offer.upgrade_id, taken.id);
    assert_eq!(seen.state, Some(state()));
    // The descriptor is the same listening socket.
    let fd = seen.fds.pop().unwrap();
    let listener = std::net::TcpListener::from(fd);
    assert_eq!(listener.local_addr().unwrap(), addr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decline_rolls_back_before_the_freeze() {
    let mut taker = FakeTaker::new();
    taker.decline = Some("rustworld.toml: member id changed from 9 to 10".into());
    let r = run(FakeDaemon::new(), taker, Duration::from_secs(5)).await;
    let error = rolled_back(&r, "compat");
    assert_eq!(
        error,
        "the new process declined: rustworld.toml: member id changed from 9 to 10"
    );
    assert_eq!(r.daemon.rollbacks, 0, "nothing was frozen");
    let e = r.taken.unwrap_err().to_string();
    assert!(e.contains("declined the handover"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_freeze_rolls_back_and_aborts_the_successor() {
    let mut daemon = FakeDaemon::new();
    daemon.fail_freeze = true;
    let r = run(daemon, FakeTaker::new(), Duration::from_secs(5)).await;
    let error = rolled_back(&r, "freeze");
    assert_eq!(error, "a module did not save its state");
    assert_eq!(r.daemon.rollbacks, 1);
    let e = r.taken.unwrap_err().to_string();
    assert!(e.contains("called the upgrade off"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_not_ready_within_max_freeze_is_rolled_back() {
    let mut taker = FakeTaker::new();
    taker.restore_delay = Duration::from_millis(600);
    let r = run(FakeDaemon::new(), taker, Duration::from_millis(200)).await;
    let error = rolled_back(&r, "ready");
    assert_eq!(
        error,
        "the new process was not ready within max_freeze_ms (200 ms)"
    );
    assert_eq!(r.daemon.rollbacks, 1);
    // The successor got Abort (or its socket closed) instead of Commit.
    assert!(r.taken.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_from_the_successor_rolls_back_before_commit() {
    let mut taker = FakeTaker::new();
    taker.refuse_state = Some("decoding the core blob: bad".into());
    let r = run(FakeDaemon::new(), taker, Duration::from_secs(5)).await;
    let error = rolled_back(&r, "ready");
    assert_eq!(
        error,
        "the new process is not ready: Abort: decoding the core blob: bad"
    );
    assert_eq!(r.daemon.rollbacks, 1);
    let e = r.taken.unwrap_err().to_string();
    assert!(e.contains("cannot take the state over"), "{e}");
}

/// Runs the old side against a scripted new side.
async fn against(
    script: impl FnOnce(Chan) + Send + 'static,
    max_freeze: Duration,
) -> (anyhow::Result<HandOver>, FakeDaemon, bool, UpgradeStatus) {
    let (old_end, new_end) = pair();
    against_on(
        old_end,
        new_end,
        script,
        FakeDaemon::new(),
        max_freeze,
        never(),
    )
    .await
}

/// [`against`] on given ends, daemon and cancel.
async fn against_on(
    old_end: Chan,
    new_end: Chan,
    script: impl FnOnce(Chan) + Send + 'static,
    mut daemon: FakeDaemon,
    max_freeze: Duration,
    cancel: old::Cancel,
) -> (anyhow::Result<HandOver>, FakeDaemon, bool, UpgradeStatus) {
    let peer = std::thread::spawn(move || script(new_end));
    let (upgrades, mut requests) = Upgrades::new(UpgradeStatus::idle());
    upgrades.request().unwrap();
    let request = requests.try_recv().unwrap();
    let successor = FakeSuccessor::default();
    let outcome = old::hand_over(
        &mut daemon,
        old_end,
        Box::new(successor.clone()),
        &request,
        &upgrades,
        max_freeze,
        &fast_old(),
        cancel,
    )
    .await;
    let _ = peer.join();
    (
        outcome,
        daemon,
        successor.0.load(Ordering::SeqCst),
        upgrades.status(),
    )
}

/// The new side's messages, sent blocking from a scripted peer.
fn hello(c: &Chan) {
    let core = rustworld_core::handover::HANDOVER_FORMAT;
    block(
        c,
        Msg::Hello {
            control_ver: super::control::CONTROL_VERSION,
            formats: (1, STATE_FORMAT),
            core_formats: (core, core),
            build: "next".into(),
            pid: 77,
        },
    );
}

fn block(c: &Chan, msg: Msg) {
    c.0.lock().unwrap().send(&msg).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_hello_in_time_kills_the_successor() {
    let (outcome, daemon, killed, s) = against(
        |c| {
            // Says nothing for longer than the Hello time-out.
            std::thread::sleep(Duration::from_millis(1000));
            drop(c);
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(s.phase.as_deref(), Some("hello"));
    assert!(s.error.unwrap().contains("no Hello"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_dying_after_accept_is_rolled_back() {
    let (outcome, daemon, killed, s) = against(
        |c| {
            hello(&c);
            let offer =
                c.0.lock()
                    .unwrap()
                    .recv(Some(Duration::from_secs(5)))
                    .unwrap();
            assert!(matches!(offer, Msg::Offer(_)), "{offer:?}");
            block(&c, Msg::Accept);
            // Dies: its end closes before it reads the state.
            drop(c);
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed);
    assert!(!daemon.frozen);
    assert_eq!(daemon.rollbacks, 1);
    let phase = s.phase.unwrap();
    assert!(phase == "transfer" || phase == "ready", "{phase}");
    assert_eq!(s.to_pid, Some(77));
    assert_eq!(s.to_build.as_deref(), Some("next"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hello_of_another_protocol_is_refused() {
    let (outcome, daemon, killed, s) = against(
        |c| {
            block(
                &c,
                Msg::Hello {
                    control_ver: 99,
                    formats: (1, 1),
                    core_formats: (1, 1),
                    build: "far future".into(),
                    pid: 78,
                },
            );
            let refused =
                c.0.lock()
                    .unwrap()
                    .recv(Some(Duration::from_secs(5)))
                    .unwrap();
            assert!(matches!(refused, Msg::Refuse { .. }), "{refused:?}");
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(s.phase.as_deref(), Some("hello"));
    assert!(s.error.unwrap().contains("control protocol 99"));
}

#[test]
fn hello_and_offer_formats_are_checked() {
    let core = rustworld_core::handover::HANDOVER_FORMAT;
    assert_eq!(check_hello(1, (1, STATE_FORMAT), (core, core)), Ok(()));
    assert!(
        check_hello(1, (STATE_FORMAT + 1, STATE_FORMAT + 2), (core, core))
            .unwrap_err()
            .contains("state formats")
    );
    assert!(
        check_hello(1, (1, STATE_FORMAT), (core + 1, core + 1))
            .unwrap_err()
            .contains("core formats")
    );
    let offer = Offer {
        format: STATE_FORMAT,
        core_format: core,
        build: "b".into(),
        pid: 1,
        member: "x".into(),
        member_id: 1,
        upgrade_id: "u".into(),
    };
    assert_eq!(new::check_offer(&offer), Ok(()));
    let bad = Offer {
        format: STATE_FORMAT + 1,
        ..offer.clone()
    };
    assert!(new::check_offer(&bad).unwrap_err().contains("state format"));
    let bad = Offer {
        core_format: core + 1,
        ..offer
    };
    assert!(new::check_offer(&bad).unwrap_err().contains("core format"));
}

/// A scripted old side up to `Ready`; then `after_ready` decides what it does.
async fn new_side_against(
    after_ready: impl FnOnce(&mut Control) + Send + 'static,
    gone: bool,
) -> anyhow::Result<TakenOver> {
    let (old_end, new_end) = pair();
    let old = std::thread::spawn(move || {
        let mut c = old_end.0.lock().unwrap();
        let t = Some(Duration::from_secs(5));
        assert!(matches!(c.recv(t).unwrap(), Msg::Hello { .. }));
        let core = rustworld_core::handover::HANDOVER_FORMAT;
        c.send(&Msg::Offer(Offer {
            format: STATE_FORMAT,
            core_format: core,
            build: "old".into(),
            pid: 5,
            member: "x".into(),
            member_id: 1,
            upgrade_id: "u9".into(),
        }))
        .unwrap();
        assert!(matches!(c.recv(t).unwrap(), Msg::Accept));
        let blob = state().encode().unwrap();
        c.send_blob(&blob).unwrap();
        c.send_fds(&[]).unwrap();
        c.send(&Msg::Sent(Sent {
            blob_hash: blob_hash(&blob),
            frozen_at_unix_ms: 99,
        }))
        .unwrap();
        assert!(matches!(c.recv(t).unwrap(), Msg::Ready));
        after_ready(&mut c);
    });
    let mut taker = FakeTaker::new();
    let taken = new::take_over(&new_end, &mut taker, &fast_new(), 5, move |pid, _| {
        assert_eq!(pid, 5);
        gone
    })
    .await;
    old.join().unwrap();
    taken
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_successor_takes_over_on_commit() {
    let taken = new_side_against(|c| c.send(&Msg::Commit).unwrap(), false)
        .await
        .unwrap();
    assert_eq!(
        taken,
        TakenOver {
            id: "u9".into(),
            from_pid: 5,
            frozen_at_unix_ms: 99
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_successor_takes_over_from_a_dead_predecessor_after_ready() {
    // The old process dies between Ready and Commit: its end closes; it is confirmed gone.
    let taken = new_side_against(|_| {}, true).await.unwrap();
    assert_eq!(taken.from_pid, 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_successor_gives_up_when_the_predecessor_closes_but_lives() {
    let e = new_side_against(|_| {}, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("still running"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_successor_gives_up_on_abort_after_ready() {
    let e = new_side_against(
        |c| {
            c.send(&Msg::Abort {
                reason: "too slow".into(),
            })
            .unwrap()
        },
        true,
    )
    .await
    .unwrap_err()
    .to_string();
    assert_eq!(e, "the old process called the upgrade off: too slow");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_corrupt_blob_is_aborted_before_ready() {
    let (old_end, new_end) = pair();
    let old = std::thread::spawn(move || {
        let mut c = old_end.0.lock().unwrap();
        let t = Some(Duration::from_secs(5));
        assert!(matches!(c.recv(t).unwrap(), Msg::Hello { .. }));
        let core = rustworld_core::handover::HANDOVER_FORMAT;
        c.send(&Msg::Offer(Offer {
            format: STATE_FORMAT,
            core_format: core,
            build: "old".into(),
            pid: 5,
            member: "x".into(),
            member_id: 1,
            upgrade_id: "u".into(),
        }))
        .unwrap();
        assert!(matches!(c.recv(t).unwrap(), Msg::Accept));
        let blob = state().encode().unwrap();
        let mut corrupt = blob.clone();
        if let Some(b) = corrupt.last_mut() {
            *b ^= 0xff;
        }
        c.send_blob(&corrupt).unwrap();
        c.send_fds(&[]).unwrap();
        c.send(&Msg::Sent(Sent {
            blob_hash: blob_hash(&blob),
            frozen_at_unix_ms: 1,
        }))
        .unwrap();
        c.recv(t).unwrap()
    });
    let mut taker = FakeTaker::new();
    let e = new::take_over(&new_end, &mut taker, &fast_new(), 5, |_, _| true)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("hash does not match"), "{e}");
    let answer = old.join().unwrap();
    assert!(
        matches!(&answer, Msg::Abort { reason } if reason.contains("hash")),
        "{answer:?}"
    );
}

#[test]
fn control_frames_round_trip_and_refusals_carry_their_reason() {
    let (a, b) = UnixStream::pair().unwrap();
    let (mut a, mut b) = (Control::new(a).unwrap(), Control::new(b).unwrap());
    a.send(&Msg::Accept).unwrap();
    a.send(&Msg::Decline {
        reason: "no".into(),
    })
    .unwrap();
    let big = vec![7u8; super::control::CHUNK * 2 + 5];
    let sent = big.clone();
    // More than the socket buffers: written while the other end reads.
    let writer = std::thread::spawn(move || {
        a.send_blob(&sent).unwrap();
        a
    });
    let t = Some(Duration::from_secs(5));
    assert_eq!(b.recv(t).unwrap(), Msg::Accept);
    let e = b
        .expect(t, "Accept", |m| match m {
            Msg::Accept => Ok(()),
            other => Err(other),
        })
        .unwrap_err();
    assert!(matches!(&e, ControlError::Refused { by: "Decline", reason } if reason == "no"));
    assert_eq!(e.to_string(), "Decline: no");
    let Msg::Blob { len } = b.recv(t).unwrap() else {
        panic!("no Blob")
    };
    assert_eq!(b.recv_blob(len, t).unwrap(), big);
    let a = writer.join().unwrap();
    // Nothing more: a time-out; then the peer closes: the end of the stream.
    assert!(matches!(
        b.recv(Some(Duration::from_millis(50))),
        Err(ControlError::Timeout(_))
    ));
    drop(a);
    assert!(matches!(b.recv(t), Err(ControlError::Eof)));
}

mod edges;
