//! The old side's edge cases against a scripted new side: a transfer that stalls, a successor gone before `Ready`, a
//! `Commit` that cannot be written, the wait for `Started`, a stop during the upgrade, a successor behind a wrapper,
//! and a short blob.

use super::*;

/// The scripted new side up to the state: Hello, Offer, Accept; then it reads the blob, the descriptors and `Sent`.
fn accept_and_read_state(c: &Chan) {
    hello(c);
    let mut ctl = c.0.lock().unwrap();
    let t = Some(Duration::from_secs(10));
    assert!(matches!(ctl.recv(t).unwrap(), Msg::Offer(_)));
    ctl.send(&Msg::Accept).unwrap();
    let Msg::Blob { len } = ctl.recv(t).unwrap() else {
        panic!("no Blob")
    };
    ctl.recv_blob(len, t).unwrap();
    let Msg::Fds { count } = ctl.recv(t).unwrap() else {
        panic!("no Fds")
    };
    ctl.recv_fds(count, t).unwrap();
    assert!(matches!(ctl.recv(t).unwrap(), Msg::Sent(_)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_that_stops_reading_the_state_is_rolled_back_within_max_freeze() {
    let (old_end, new_end) = pair();
    let mut daemon = FakeDaemon::new();
    // Far more than the socket buffers hold: the writes block once the successor stops reading.
    daemon.padding = 16 << 20;
    let started = tokio::time::Instant::now();
    let (outcome, daemon, killed, s) = against_on(
        old_end,
        new_end,
        |c| {
            hello(&c);
            let mut ctl = c.0.lock().unwrap();
            assert!(matches!(
                ctl.recv(Some(Duration::from_secs(10))).unwrap(),
                Msg::Offer(_)
            ));
            ctl.send(&Msg::Accept).unwrap();
            // Reads nothing more, with its end open, well past max_freeze.
            std::thread::sleep(Duration::from_millis(1500));
        },
        daemon,
        Duration::from_millis(300),
        never(),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(daemon.rollbacks, 1);
    assert_eq!(s.phase.as_deref(), Some("transfer"), "{s:?}");
    assert_eq!(
        s.error.as_deref(),
        Some("sending the state: not done within max_freeze_ms (300 ms)")
    );
    // A rollback after the freeze holds the next upgrade back.
    assert!(s.retry_after_unix_ms.is_some(), "{s:?}");
    assert!(started.elapsed() >= Duration::from_millis(300));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_closing_before_ready_is_rolled_back() {
    let (outcome, daemon, killed, s) = against(
        |c| {
            accept_and_read_state(&c);
            // Dies before Ready.
            drop(c);
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(daemon.rollbacks, 1);
    assert_eq!(s.phase.as_deref(), Some("ready"));
    assert_eq!(
        s.error.as_deref(),
        Some("the new process is not ready: the other process closed the control socket")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_that_cannot_be_sent_is_rolled_back() {
    let (a, b) = UnixStream::pair().unwrap();
    // A second descriptor of the old side's socket: shutting its writing down makes the Commit write fail.
    let old_dup = a.try_clone().unwrap();
    let (old_end, new_end) = (
        Chan::new(Control::new(a).unwrap()),
        Chan::new(Control::new(b).unwrap()),
    );
    let (outcome, daemon, killed, s) = against_on(
        old_end,
        new_end,
        move |c| {
            accept_and_read_state(&c);
            old_dup.shutdown(std::net::Shutdown::Write).unwrap();
            block(&c, Msg::Ready);
            // Stays open until the old side has given up.
            let _ = c.0.lock().unwrap().recv(Some(Duration::from_secs(10)));
        },
        FakeDaemon::new(),
        Duration::from_secs(5),
        never(),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(daemon.rollbacks, 1);
    assert_eq!(s.phase.as_deref(), Some("commit"));
    assert!(s.error.unwrap().starts_with("sending Commit: "));
}

/// The old side run to `Commit` against a scripted new side that does `after_commit` next; returns the committed
/// upgrade.
async fn committed_against(after_commit: impl FnOnce(Chan) + Send + 'static) -> old::Committed {
    let (outcome, _, killed, _) = against(
        |c| {
            accept_and_read_state(&c);
            block(&c, Msg::Ready);
            let commit =
                c.0.lock()
                    .unwrap()
                    .recv(Some(Duration::from_secs(10)))
                    .unwrap();
            assert_eq!(commit, Msg::Commit);
            after_commit(c);
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(!killed);
    match outcome {
        Ok(HandOver::Committed(c)) => c,
        _ => panic!("not committed"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_old_process_waits_for_started_and_eof_ends_the_wait() {
    let committed = committed_against(|c| block(&c, Msg::Started)).await;
    committed
        .wait_started(Duration::from_secs(5))
        .await
        .unwrap();

    // A successor that dies after Commit: the end of the socket ends the wait, long before its limit.
    let committed = committed_against(drop).await;
    let started = tokio::time::Instant::now();
    let e = committed
        .wait_started(Duration::from_secs(30))
        .await
        .unwrap_err();
    assert!(matches!(e, ControlError::Eof), "{e}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_waiting_for_hello_calls_the_upgrade_off() {
    let (cancel, cancelled) = tokio::sync::watch::channel(None);
    let (old_end, new_end) = pair();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.send_replace(Some("SIGTERM".to_owned()));
        cancel
    });
    let (outcome, daemon, killed, s) = against_on(
        old_end,
        new_end,
        |c| {
            // Says nothing; the old side gives up when it is called off, not at its Hello time-out.
            let _ = c.0.lock().unwrap().recv(Some(Duration::from_secs(5)));
        },
        FakeDaemon::new(),
        Duration::from_secs(5),
        cancelled,
    )
    .await;
    drop(canceller.await.unwrap());
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(daemon.rollbacks, 0, "nothing was frozen");
    assert_eq!(s.phase.as_deref(), Some("hello"));
    assert_eq!(s.error.as_deref(), Some("called off: SIGTERM"));
    assert_eq!(s.retry_after_unix_ms, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_waiting_for_ready_rolls_back() {
    let (cancel, cancelled) = tokio::sync::watch::channel(None);
    let (old_end, new_end) = pair();
    let (outcome, daemon, killed, s) = against_on(
        old_end,
        new_end,
        move |c| {
            accept_and_read_state(&c);
            // The state is in; the stop comes before Ready.
            cancel.send_replace(Some("SIGTERM".to_owned()));
            let answer = c.0.lock().unwrap().recv(Some(Duration::from_secs(10)));
            assert!(
                matches!(&answer, Ok(Msg::Abort { reason }) if reason == "called off: SIGTERM"),
                "{answer:?}"
            );
        },
        FakeDaemon::new(),
        Duration::from_secs(5),
        cancelled,
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    assert!(killed && !daemon.frozen);
    assert_eq!(daemon.rollbacks, 1);
    // The stop may come before the old side has seen its last write of the state through.
    let phase = s.phase.unwrap();
    assert!(phase == "transfer" || phase == "ready", "{phase}");
    assert_eq!(s.error.as_deref(), Some("called off: SIGTERM"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_started_through_a_wrapper_declines() {
    let (old_end, new_end) = pair();
    let new_side = tokio::spawn(async move {
        let mut taker = FakeTaker::new();
        // Its parent is not the process that offers (a wrapper between them).
        new::take_over(&new_end, &mut taker, &fast_new(), 1, |_, _| false).await
    });
    let (upgrades, mut requests) = Upgrades::new(UpgradeStatus::idle());
    upgrades.request().unwrap();
    let request = requests.try_recv().unwrap();
    let successor = FakeSuccessor::default();
    let mut daemon = FakeDaemon::new();
    let outcome = old::hand_over(
        &mut daemon,
        old_end,
        Box::new(successor.clone()),
        &request,
        &upgrades,
        Duration::from_secs(5),
        &fast_old(),
        never(),
    )
    .await;
    assert!(matches!(outcome, Ok(HandOver::RolledBack)));
    let s = upgrades.status();
    assert_eq!(s.phase.as_deref(), Some("compat"));
    let error = s.error.unwrap();
    assert!(
        error.contains("must be exec'ed directly, not through a wrapper"),
        "{error}"
    );
    assert!(
        error.contains(&format!("pid {}", std::process::id())),
        "{error}"
    );
    assert!(new_side.await.unwrap().is_err());
    assert_eq!(new::check_parent(7, 7), Ok(()));
}

#[test]
fn a_blob_shorter_than_announced_ends_at_the_end_of_the_stream() {
    let (a, b) = UnixStream::pair().unwrap();
    let (mut a, mut b) = (Control::new(a).unwrap(), Control::new(b).unwrap());
    let t = Some(Duration::from_secs(5));
    a.send_blob(&[1, 2, 3]).unwrap();
    drop(a);
    let Msg::Blob { len } = b.recv(t).unwrap() else {
        panic!("no Blob")
    };
    assert_eq!(len, 3);
    // Announced as the largest blob allowed, sent as three bytes: the buffer holds what came, then the stream ends.
    assert!(matches!(
        b.recv_blob(crate::upgrade::control::MAX_BLOB, t),
        Err(ControlError::Eof)
    ));
    assert!(matches!(
        b.recv_blob(crate::upgrade::control::MAX_BLOB + 1, t),
        Err(ControlError::Protocol(_))
    ));
}
