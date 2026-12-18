//! Isolation and hot reload, end to end on the fake mesh: one module's panic, blockage or overflow never affects
//! another module, the mesh updates stay drained, and unload/load of mod.debug under traffic leaves no duplicate
//! pseudo-user and no Introduce for a stealth module.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use rustworld_core::actor::CoreHandle;
use rustworld_core::{ModuleState, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MessageId, SessionId};
use tokio::time::Instant;

fn users_state(nick_suffix: &str) -> rustworld_mesh::State {
    let mut b = StateBuilder::new();
    for i in 1..=4u128 {
        b = b.user(
            i,
            &format!("user{i}{nick_suffix}"),
            "id",
            "host.example",
            &format!("10.0.0.{i}"),
        );
    }
    b.build()
}

async fn state_of(core: &CoreHandle, instance: &str) -> Option<ModuleState> {
    core.modules()
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.instance == instance)
        .map(|m| m.state)
}

async fn wait_state(core: &CoreHandle, instance: &str, want: ModuleState, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let got = state_of(core, instance).await;
        if got.as_ref() == Some(&want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{instance}: wanted {want:?}, still {got:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Asks mod.debug a question from a permitted account and waits for the reply; panics after `secs`.
async fn debug_answers(fake: &rustworld_mesh::fake::FakeControl, from: u128, secs: u64) {
    let before = messages_to(fake, from).len();
    let m = stealth_msg(from, "asker", Some("admin"), "debug", "USERINFO user1");
    fake.deliver(m);
    until_secs(secs, "mod.debug to answer", || {
        messages_to(fake, from).len() > before
    })
    .await;
}

// ---------------------------------------------------------------------------------------------------------------------

/// A module that panics leaves mod.debug running and answering.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_module_does_not_stop_mod_debug() {
    let (boom, boom_tag) = probe_mod("boom", &[], "panic");
    let dbg = debug_mod("debug", &["admin"], &[]);
    let (core, fake, _) = start(&[boom, dbg]);
    fake.link();
    wait_core_ready(&core).await;
    debug_answers(&fake, 11, 2).await;

    // The next state connects a user: the probe panics on it.
    fake.push_live(users_state(""), vec![]);
    wait_state(&core, "boom", ModuleState::Failed, 3).await;
    assert!(has_event(&boom_tag, |e| matches!(
        e,
        NetEvent::UserConnected { .. }
    )));
    assert_eq!(state_of(&core, "debug").await, Some(ModuleState::Running));

    // mod.debug still answers a stealth USERINFO, with data from the latest state, and keeps doing so.
    for from in [12, 13, 14] {
        debug_answers(&fake, from, 2).await;
    }
    let replies = messages_to(&fake, 12);
    assert!(
        replies.iter().any(|a| text_of(a).contains("user1")),
        "USERINFO reply: {replies:?}"
    );
    // The failed module is not silently restarted, and the core is responsive.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(state_of(&core, "boom").await, Some(ModuleState::Failed));
    assert!(core.status().await.unwrap().ready);
}

/// Inbox overflow unloads only the slow module, after about five seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_overflow_unloads_only_the_slow_module_after_about_five_seconds() {
    let (mut slow, slow_tag) = probe_mod("slow", &[], "block");
    slow.inbox = 4;
    let (mut obs, obs_tag) = probe_mod("obs", &[], "normal");
    obs.inbox = 100_000;
    let dbg = debug_mod("debug", &["admin"], &[]);
    let (core, fake, _) = start(&[slow, obs, dbg]);
    fake.link();
    wait_core_ready(&core).await;
    until("slow blocked", || event_count(&slow_tag) > 0).await;

    let started = Instant::now();
    let mut first_drop: Option<Instant> = None;
    let mut unloaded_at: Option<Instant> = None;
    let mut i = 0u64;
    while started.elapsed() < Duration::from_secs(12) {
        i += 1;
        fake.push_live(users_state(&format!("x{i}")), vec![]);
        let status = core.status().await.unwrap();
        let slow_status = status
            .modules
            .iter()
            .find(|m| m.instance == "slow")
            .unwrap();
        if first_drop.is_none() && slow_status.dropped > 0 {
            first_drop = Some(Instant::now());
        }
        if slow_status.state != ModuleState::Running {
            assert_eq!(
                slow_status.state,
                ModuleState::Unloaded,
                "overflow is an unload, not a failure"
            );
            unloaded_at = Some(Instant::now());
            break;
        }
        // The others are untouched all the while.
        for m in status.modules.iter().filter(|m| m.instance != "slow") {
            assert_eq!(
                m.state,
                ModuleState::Running,
                "{} affected by the slow module",
                m.instance
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let first_drop = first_drop.expect("the blocked module's inbox never filled");
    let unloaded_at = unloaded_at.expect("the slow module was never unloaded within 12 s");
    let grace = unloaded_at - first_drop;
    assert!(
        grace >= Duration::from_millis(4_500) && grace <= Duration::from_secs(8),
        "overflow unload came {grace:?} after the first drop (expected about 5 s)"
    );

    // Others: still running, still receiving, mod.debug still answering.
    assert_eq!(state_of(&core, "obs").await, Some(ModuleState::Running));
    assert_eq!(state_of(&core, "debug").await, Some(ModuleState::Running));
    let last = fake.state();
    until("observer has the last state", || {
        deliveries(&obs_tag)
            .last()
            .is_some_and(|(_, s)| Arc::ptr_eq(s, &last))
    })
    .await;
    debug_answers(&fake, 31, 2).await;
}

/// A module blocked forever does not hold up ten thousand live updates for the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_blocked_forever_does_not_hold_up_ten_thousand_updates() {
    let (mut blk, blk_tag) = probe_mod("blk", &[], "block");
    blk.inbox = 8;
    let (mut obs, obs_tag) = probe_mod("obs", &[], "normal");
    obs.inbox = 100_000;
    let dbg = debug_mod("debug", &["admin"], &[]);
    let (core, fake, _) = start(&[blk, obs, dbg]);
    fake.link();
    wait_core_ready(&core).await;
    until("blk blocked", || event_count(&blk_tag) > 0).await;

    let started = Instant::now();
    for i in 0..10_000u32 {
        fake.push_live(
            StateBuilder::new()
                .user(1, &format!("n{i}"), "a", "h", "10.0.0.1")
                .build(),
            vec![],
        );
        if i == 5_000 {
            // Mid-flood, mod.debug still answers within 2 s.
            debug_answers(&fake, 41, 2).await;
        }
    }
    let pushed_in = started.elapsed();
    assert!(
        pushed_in < Duration::from_secs(2),
        "10,000 pushes took {pushed_in:?}"
    );
    let last = fake.state();
    until_secs(2, "the healthy module to receive the last state", || {
        deliveries(&obs_tag)
            .last()
            .is_some_and(|(_, s)| Arc::ptr_eq(s, &last))
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    // The core actor is still responsive and nothing but the blocked module is unhappy.
    let status = tokio::time::timeout(Duration::from_secs(1), core.status())
        .await
        .unwrap()
        .unwrap();
    assert!(status.ready);
    for m in &status.modules {
        if m.instance != "blk" {
            assert_eq!(m.state, ModuleState::Running, "{}", m.instance);
        }
    }
    debug_answers(&fake, 42, 2).await;
}

// ---------------------------------------------------------------------------------------------------------------------
// Hot reload.
// ---------------------------------------------------------------------------------------------------------------------

fn introduces(fake: &rustworld_mesh::fake::FakeControl) -> Vec<SessionId> {
    actions(fake)
        .into_iter()
        .filter_map(|a| match a {
            Action::Introduce(spec) => Some(spec.session),
            _ => None,
        })
        .collect()
}

fn quits(fake: &rustworld_mesh::fake::FakeControl) -> usize {
    actions(fake)
        .iter()
        .filter(|a| matches!(a, Action::Quit { .. }))
        .count()
}

/// The stealth mod.debug keeps answering across unload and load while live updates keep arriving.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stealth_debug_survives_unload_and_load_under_traffic() {
    let dbg = debug_mod("debug", &["admin"], &[]);
    let (core, fake, _) = start(&[dbg]);
    fake.push_live(users_state(""), vec![]);
    fake.link();
    wait_core_ready(&core).await;
    debug_answers(&fake, 10, 2).await;

    // Traffic: a stealth message every 3 ms from a permitted account, for the whole churn.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sender = {
        let fake = fake.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut ids = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let m = stealth_msg(50, "flow", Some("admin"), "DeBuG", "USERINFO user1");
                ids.push(m.id);
                fake.deliver(m);
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            ids
        })
    };

    for round in 0..5 {
        core.unload("debug").await.unwrap();
        wait_state(&core, "debug", ModuleState::Unloaded, 3).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        core.load("debug").await.unwrap();
        wait_state(&core, "debug", ModuleState::Running, 3).await;
        debug_answers(&fake, 60 + round, 2).await; // replies resume after each load
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let ids: Vec<MessageId> = sender.await.unwrap();
    assert!(ids.len() > 50, "only {} messages flowed", ids.len());
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Exactly one DirectedReply per stealth message, whatever the module's state was at the time.
    let mut directed: BTreeMap<MessageId, Vec<bool>> = BTreeMap::new();
    for a in actions(&fake) {
        if let Action::DirectedReply { message, known } = a {
            directed.entry(message).or_default().push(known);
        }
    }
    for id in &ids {
        let got = directed
            .get(id)
            .unwrap_or_else(|| panic!("message {id:?} never got a DirectedReply"));
        assert_eq!(got.len(), 1, "message {id:?}: {got:?}");
    }
    // A stealth module never causes an Introduce, a Quit or a visible pseudo-user.
    assert!(
        introduces(&fake).is_empty(),
        "Introduce for a stealth module"
    );
    assert_eq!(quits(&fake), 0);
    assert!(fake.pseudo_users().is_empty());
    // And after the churn the name is known again.
    let m = stealth_msg(70, "last", Some("admin"), "debug", "USERINFO user1");
    let id = m.id;
    fake.deliver(m);
    until("last reply", || !messages_to(&fake, 70).is_empty()).await;
    assert_eq!(directed_reply(&fake, id), vec![true]);
}

/// A stealth name is unknown while its module is unloaded and answers again once it is loaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_that_is_unloaded_is_unknown_until_it_is_loaded_again() {
    let dbg = debug_mod("debug", &["admin"], &[]);
    let (core, fake, _) = start(&[dbg]);
    fake.link();
    wait_core_ready(&core).await;
    core.unload("debug").await.unwrap();
    wait_state(&core, "debug", ModuleState::Unloaded, 3).await;
    let m = stealth_msg(80, "n", Some("admin"), "debug", "USERINFO user1");
    let id = m.id;
    fake.deliver(m);
    until("directed reply", || !directed_reply(&fake, id).is_empty()).await;
    assert_eq!(directed_reply(&fake, id), vec![false]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(messages_to(&fake, 80).is_empty());
    core.load("debug").await.unwrap();
    wait_state(&core, "debug", ModuleState::Running, 3).await;
    debug_answers(&fake, 81, 2).await;
}

/// Repeated reloads never leave two pseudo-users for mod.debug on the network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pseudo_debug_is_never_duplicated_across_reloads() {
    let dbg = debug_mod(
        "debug",
        &["admin"],
        &[
            ("presence", "pseudo".into()),
            ("nick", "dbg".into()),
            ("channels", vec!["#c".to_owned()].into()),
        ],
    );
    let (core, fake, _) = start(&[dbg]);
    fake.push_live(users_state(""), vec![]);
    fake.link();
    wait_core_ready(&core).await;
    until("introduced", || fake.pseudo_users().len() == 1).await;

    for _ in 0..4 {
        core.unload("debug").await.unwrap();
        wait_state(&core, "debug", ModuleState::Unloaded, 3).await;
        until("pseudo gone after unload", || {
            fake.pseudo_users().is_empty()
        })
        .await;
        core.load("debug").await.unwrap();
        wait_state(&core, "debug", ModuleState::Running, 3).await;
        until("pseudo back", || fake.pseudo_users().len() == 1).await;
        assert!(fake.pseudo_users().len() <= 1);
    }
    core.reload("debug").await.unwrap();
    until_secs(5, "reloaded pseudo", || fake.pseudo_users().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(fake.pseudo_users().len(), 1, "{:?}", fake.pseudo_users());
    let intro = introduces(&fake);
    let mut sessions = intro.clone();
    sessions.sort();
    sessions.dedup();
    assert_eq!(
        sessions.len(),
        intro.len(),
        "a session was introduced twice: {intro:?}"
    );
    assert_eq!(
        intro.len() - quits(&fake),
        1,
        "introduces {} quits {}",
        intro.len(),
        quits(&fake)
    );
    // The surviving pseudo-user is the one the module owns.
    let status = core.status().await.unwrap();
    assert_eq!(status.modules[0].pseudo, Some(fake.pseudo_users()[0]));
}
