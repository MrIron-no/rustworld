//! Tests of the fake mesh backend and the `StateBuilder` test kit.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use ircu3_core::event::Payload;
use ircu3_core::ids::{AttachId, Generation, Incarnation};
use ircu3_core::rules::casefold_rfc1459;
use rustworld_mesh::fake::{FakeMesh, OutcomePolicy};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::*;
use tokio::sync::{mpsc, oneshot};

const QUIET: Duration = Duration::from_millis(100);

fn origin() -> OriginId {
    OriginId {
        server: ServerId(9),
        incarnation: Incarnation(1),
    }
}

fn hint(seq: u64) -> Event {
    Event {
        origin: origin(),
        seq,
        stamp: Stamp {
            wall_ms: seq,
            counter: 0,
            server: ServerId(9),
            incarnation: Incarnation(1),
        },
        session: None,
        payload: Payload::Probe { value: seq },
    }
}

fn state_with_nick(nick: &str) -> State {
    StateBuilder::new()
        .user(1, nick, "id", "host", "10.0.0.1")
        .build()
}

fn nick_of(state: &State) -> String {
    state.users.get(&sid(1)).unwrap().nick.clone()
}

async fn recv(rx: &mut mpsc::Receiver<MeshUpdate>) -> MeshUpdate {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for an update")
        .expect("update channel closed")
}

async fn assert_quiet(rx: &mut mpsc::Receiver<MeshUpdate>) {
    if let Ok(u) = tokio::time::timeout(QUIET, rx.recv()).await {
        panic!("unexpected update: {u:?}");
    }
}

fn gline_action() -> Action {
    Action::Gline {
        source: Source::Pseudo(sid(5)),
        mask: "*@bad.host".into(),
        reason: "r".into(),
        expire_ms: 1000,
        lifetime_ms: None,
        active: Some(true),
    }
}

fn introduce(session: SessionId, nick: &str) -> Action {
    Action::Introduce(PseudoSpec {
        tls: true,
        session,
        nick: nick.into(),
        ident: "svc".into(),
        host: "services.".into(),
        realname: "Service".into(),
        umodes: "+ik".into(),
        ip: None,
        account: None,
    })
}

async fn submit(handle: &MeshHandle, id: u64, action: Action) {
    handle
        .commands
        .send(MeshCommand::Submit {
            id: ActionId(id),
            action,
        })
        .await
        .unwrap();
}

async fn outcome(rx: &mut mpsc::Receiver<MeshUpdate>) -> (ActionId, Outcome) {
    match recv(rx).await {
        MeshUpdate::Outcome { id, outcome } => (id, outcome),
        other => panic!("expected Outcome, got {other:?}"),
    }
}

fn message(id: u64) -> InboundMessage {
    InboundMessage {
        id: MessageId(id),
        from: sid(42),
        from_nick: "someone".into(),
        from_account: None,
        secure: false,
        target: InboundTarget::Pseudo(sid(7)),
        kind: MsgKind::Privmsg,
        text: "hello".into(),
        seen_by: Vec::new(),
    }
}

#[tokio::test]
async fn handle_carries_member_identity() {
    let (handle, _ctl) = FakeMesh::new("rw.example", ServerId(77));
    assert_eq!(handle.member_name, "rw.example");
    assert_eq!(handle.member_id, ServerId(77));
}

#[tokio::test]
async fn link_sends_linked_then_snapshot_of_empty_state() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.link();
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Linked
    ));
    match recv(&mut handle.updates).await {
        MeshUpdate::Snapshot { state, .. } => assert_eq!(*state, State::new()),
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[tokio::test]
async fn link_seeds_a_snapshot_of_the_current_state() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.push_live(state_with_nick("Current"), vec![hint(1)]);
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Live { .. }
    ));
    ctl.link();
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Linked
    ));
    match recv(&mut handle.updates).await {
        MeshUpdate::Snapshot { state } => {
            assert_eq!(nick_of(&state), "Current");
            assert!(Arc::ptr_eq(&state, &ctl.state()));
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[tokio::test]
async fn push_live_sends_incremental_lives_in_order() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    for i in 0..5u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    for i in 0..5u64 {
        match recv(&mut handle.updates).await {
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            } => {
                assert_eq!(nick_of(&state), format!("N{i}"));
                assert_eq!(hints, vec![hint(i + 1)]);
                assert!(!full);
                assert_eq!(frontier, None);
            }
            other => panic!("expected Live, got {other:?}"),
        }
    }
    assert_eq!(nick_of(&ctl.state()), "N4");
}

#[tokio::test]
async fn push_rewind_sends_a_full_live() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.push_rewind(state_with_nick("Rewound"), vec![hint(7)]);
    match recv(&mut handle.updates).await {
        MeshUpdate::Live {
            state,
            hints,
            full,
            frontier,
        } => {
            assert_eq!(nick_of(&state), "Rewound");
            assert_eq!(hints, vec![hint(7)]);
            assert!(full);
            assert_eq!(frontier, None);
        }
        other => panic!("expected Live, got {other:?}"),
    }
    assert_eq!(nick_of(&ctl.state()), "Rewound");
}

#[tokio::test]
async fn snapshot_sends_snapshot_and_sets_the_state() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.snapshot(state_with_nick("Snap"));
    match recv(&mut handle.updates).await {
        MeshUpdate::Snapshot { state } => assert_eq!(nick_of(&state), "Snap"),
        other => panic!("expected Snapshot, got {other:?}"),
    }
    assert_eq!(nick_of(&ctl.state()), "Snap");
}

#[tokio::test]
async fn confirmed_kick_emits_live_before_its_outcome() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.snapshot(
        StateBuilder::new()
            .user(1, "Victim", "v", "h", "10.0.0.1")
            .user(2, "Other", "o", "h", "10.0.0.2")
            .member("#c", 1, false, false)
            .member("#c", 2, true, false)
            .build(),
    );
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Snapshot { .. }
    ));
    let kick = Action::Kick {
        source: Source::Server,
        channel: "#c".into(),
        target: sid(1),
        reason: "out".into(),
    };
    submit(&handle, 1, kick).await;
    match recv(&mut handle.updates).await {
        MeshUpdate::Live {
            state,
            hints,
            full,
            frontier,
        } => {
            assert!(!state.channels["#c"].members.contains_key(&sid(1)));
            assert!(hints.is_empty());
            assert!(!full);
            assert_eq!(frontier, None);
            assert!(Arc::ptr_eq(&state, &ctl.state()));
        }
        other => panic!("expected Live, got {other:?}"),
    }
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    assert_quiet(&mut handle.updates).await;
}

#[tokio::test]
async fn deliver_and_query_are_forwarded() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.deliver(message(1));
    let q = InboundQuery {
        id: QueryId(3),
        from: origin(),
        kind: QueryKind::Check {
            key: 1,
            query: "C 1.2.3.4 5 6.7.8.9 6667".into(),
        },
    };
    ctl.query(q.clone());
    match recv(&mut handle.updates).await {
        MeshUpdate::Message(m) => assert_eq!(m, message(1)),
        other => panic!("expected Message, got {other:?}"),
    }
    match recv(&mut handle.updates).await {
        MeshUpdate::Query(got) => assert_eq!(got, q),
        other => panic!("expected Query, got {other:?}"),
    }
}

#[tokio::test]
async fn default_policy_confirms_and_records_submissions() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    submit(&handle, 1, gline_action()).await;
    // The confirmed G-line changes the state: its `Live` comes first.
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Live { .. }
    ));
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    assert_eq!(ctl.submitted(), vec![(ActionId(1), gline_action())]);
}

#[tokio::test]
async fn refuse_gline_policy_refuses_gline_and_confirms_others() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.set_policy(OutcomePolicy::RefuseScope {
        scope: "gline".into(),
        reason: "no gline for you".into(),
    });
    submit(&handle, 1, gline_action()).await;
    let wallops = Action::Wallops {
        source: Source::Server,
        text: "w".into(),
    };
    submit(&handle, 2, wallops.clone()).await;
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Refused("no gline for you".into()))
    );
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(2), Outcome::Confirmed)
    );
    assert_eq!(
        ctl.submitted(),
        vec![(ActionId(1), gline_action()), (ActionId(2), wallops)]
    );
}

#[tokio::test]
async fn timeout_policy_sends_no_outcome_for_that_action() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.set_policy(OutcomePolicy::TimeOut(ActionId(1)));
    submit(&handle, 1, gline_action()).await;
    submit(&handle, 2, gline_action()).await;
    // The confirmed G-line is applied (a `Live` before its outcome); the timed-out one was not.
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Live { .. }
    ));
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(2), Outcome::Confirmed)
    );
    assert_quiet(&mut handle.updates).await;
    assert_eq!(ctl.submitted().len(), 2);
}

#[tokio::test]
async fn introduce_and_quit_track_pseudo_users_and_lose_clears_them() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    submit(&handle, 1, introduce(sid(100), "A")).await;
    submit(&handle, 2, introduce(sid(101), "B")).await;
    submit(&handle, 3, introduce(sid(102), "C")).await;
    submit(
        &handle,
        4,
        Action::Quit {
            session: sid(101),
            reason: "bye".into(),
        },
    )
    .await;
    // Each confirmed introduction and quit changes the state: a `Live`, then the outcome.
    for id in 1..=4 {
        assert!(matches!(
            recv(&mut handle.updates).await,
            MeshUpdate::Live { .. }
        ));
        assert_eq!(
            outcome(&mut handle.updates).await,
            (ActionId(id), Outcome::Confirmed)
        );
    }
    assert_eq!(ctl.pseudo_users(), vec![sid(100), sid(102)]);

    ctl.lose("link down");
    match recv(&mut handle.updates).await {
        MeshUpdate::Lost { reason } => assert_eq!(reason, "link down"),
        other => panic!("expected Lost, got {other:?}"),
    }
    assert!(ctl.pseudo_users().is_empty());
}

/// A pseudo-user introduced with `+o` is shown as an operator (ircu3's `pseudo_oper`) without an operator grant.
#[tokio::test]
async fn a_pseudo_user_introduced_with_o_shows_as_an_operator() {
    let (mut handle, _ctl) = FakeMesh::new("rw", ServerId(7));
    let Action::Introduce(spec) = introduce(sid(100), "Oper") else {
        unreachable!()
    };
    let action = Action::Introduce(PseudoSpec {
        umodes: "+iko".into(),
        ..spec
    });
    submit(&handle, 1, action).await;
    let MeshUpdate::Live { state, .. } = recv(&mut handle.updates).await else {
        panic!("expected the introduction's Live");
    };
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    let user = state.users.get(&sid(100)).expect("introduced user");
    assert!(user.umodes.pseudo_oper && user.shows_oper(), "+o");
    assert!(user.oper.is_none(), "no operator grant");
    assert!(user.invisible && user.umodes.chserv, "+ik");
}

#[tokio::test]
async fn an_introduced_pseudo_user_lands_in_the_state_and_leaves_on_quit() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(7));
    submit(&handle, 1, introduce(sid(100), "Svc")).await;
    let MeshUpdate::Live { state, full, .. } = recv(&mut handle.updates).await else {
        panic!("expected the introduction's Live");
    };
    assert!(!full);
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    let user = state
        .users
        .get(&sid(100))
        .expect("introduced user in the state");
    assert_eq!(
        (
            user.nick.as_str(),
            user.ident.as_str(),
            user.host.as_str(),
            user.realname.as_str()
        ),
        ("Svc", "svc", "services.", "Service")
    );
    assert_eq!(user.owner.server, ServerId(7));
    assert!(user.invisible, "+i");
    assert!(user.umodes.chserv, "+k");
    assert!(!user.umodes.wallops);
    assert!(!user.shows_oper(), "no +o");
    assert_eq!(state.nicks.get(&casefold_rfc1459("Svc")), Some(&sid(100)));
    assert_eq!(ctl.state().users.len(), 1);

    submit(
        &handle,
        2,
        Action::Quit {
            session: sid(100),
            reason: "bye".into(),
        },
    )
    .await;
    let MeshUpdate::Live { state, .. } = recv(&mut handle.updates).await else {
        panic!("expected the quit's Live");
    };
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(2), Outcome::Confirmed)
    );
    assert!(state.users.is_empty());
    assert!(state.nicks.is_empty());
}

#[tokio::test]
async fn quit_of_a_user_that_is_no_pseudo_user_changes_nothing() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(7));
    ctl.snapshot(state_with_nick("alice"));
    assert!(matches!(
        recv(&mut handle.updates).await,
        MeshUpdate::Snapshot { .. }
    ));
    submit(
        &handle,
        1,
        Action::Quit {
            session: sid(1),
            reason: "bye".into(),
        },
    )
    .await;
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    assert_eq!(nick_of(&ctl.state()), "alice");
}

#[tokio::test]
async fn without_landing_an_introduction_leaves_the_state_alone() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(7));
    ctl.set_land_pseudo_users(false);
    submit(&handle, 1, introduce(sid(100), "Svc")).await;
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(1), Outcome::Confirmed)
    );
    assert_eq!(ctl.pseudo_users(), vec![sid(100)]);
    assert!(ctl.state().users.is_empty());
    assert_quiet(&mut handle.updates).await;
}

#[tokio::test]
async fn lose_drops_the_landed_pseudo_users_so_a_relink_can_reintroduce_them() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(7));
    ctl.snapshot(state_with_nick("alice"));
    recv(&mut handle.updates).await;
    submit(&handle, 1, introduce(sid(100), "Svc")).await;
    recv(&mut handle.updates).await;
    outcome(&mut handle.updates).await;
    ctl.lose("down");
    recv(&mut handle.updates).await;
    assert!(!ctl.state().users.contains_key(&sid(100)));
    assert_eq!(nick_of(&ctl.state()), "alice");
    submit(&handle, 2, introduce(sid(101), "Svc")).await;
    recv(&mut handle.updates).await;
    assert_eq!(
        outcome(&mut handle.updates).await,
        (ActionId(2), Outcome::Confirmed)
    );
}

#[tokio::test]
async fn refused_introduce_does_not_add_a_pseudo_user() {
    let (mut handle, ctl) = FakeMesh::new("rw", ServerId(1));
    ctl.set_policy(OutcomePolicy::RefuseScope {
        scope: "pseudo".into(),
        reason: "no".into(),
    });
    submit(&handle, 1, introduce(sid(100), "A")).await;
    outcome(&mut handle.updates).await;
    assert!(ctl.pseudo_users().is_empty());
}

#[tokio::test]
async fn new_session_returns_distinct_sessions() {
    let (handle, _ctl) = FakeMesh::new("rw", ServerId(1));
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..10 {
        let (reply, rx) = oneshot::channel();
        handle
            .commands
            .send(MeshCommand::NewSession { reply })
            .await
            .unwrap();
        let s = rx.await.unwrap();
        assert!(s.0 >= 1 << 62, "{s:?}");
        assert!(seen.insert(s), "duplicate {s:?}");
    }
}

#[tokio::test]
async fn shutdown_closes_the_update_channel() {
    let (mut handle, _ctl) = FakeMesh::new("rw", ServerId(1));
    handle
        .commands
        .send(MeshCommand::Shutdown {
            reason: "bye".into(),
        })
        .await
        .unwrap();
    let r = tokio::time::timeout(Duration::from_secs(2), handle.updates.recv()).await;
    assert!(matches!(r, Ok(None)), "{r:?}");
}

/// Drains updates until a `Live` whose user 1 has nick `last` arrives; returns every update read.
async fn drain_until(rx: &mut mpsc::Receiver<MeshUpdate>, last: &str) -> Vec<MeshUpdate> {
    let mut out = Vec::new();
    loop {
        let u = recv(rx).await;
        let done = matches!(&u, MeshUpdate::Live { state, .. } if nick_of(state) == last);
        out.push(u);
        if done {
            return out;
        }
    }
}

/// The `Live`s among `updates`: state, hints and `full`.
fn lives(updates: &[MeshUpdate]) -> Vec<(Arc<State>, Vec<Event>, bool)> {
    updates
        .iter()
        .filter_map(|u| match u {
            MeshUpdate::Live {
                state, hints, full, ..
            } => Some((state.clone(), hints.clone(), *full)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn congested_push_live_never_blocks_and_coalesces() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 8);
    let states: Vec<State> = (0..10_000u64)
        .map(|i| state_with_nick(&format!("N{i}")))
        .collect();
    let start = tokio::time::Instant::now();
    for (i, s) in states.into_iter().enumerate() {
        ctl.push_live(s, vec![hint(i as u64 + 1)]);
    }
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");

    let updates = drain_until(&mut handle.updates, "N9999").await;
    let ls = lives(&updates);
    assert!(ls.len() < 10_000, "nothing was coalesced");
    assert!(ls.iter().all(|l| !l.2), "no update was a rewind");
    let (state, _, _) = ls.last().unwrap();
    assert_eq!(nick_of(state), "N9999");
    let all: Vec<Event> = ls.iter().flat_map(|l| l.1.clone()).collect();
    let want: Vec<Event> = (1..=10_000).map(hint).collect();
    assert_eq!(all, want);
    assert_quiet(&mut handle.updates).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deliver_during_congestion_is_not_lost_and_keeps_order() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 8);
    for i in 0..100u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    ctl.deliver(message(1));
    for i in 100..200u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    ctl.deliver(message(2));
    let mut updates = drain_until(&mut handle.updates, "N199").await;
    // Both messages may follow the last (coalesced) Live.
    while !updates
        .iter()
        .any(|u| matches!(u, MeshUpdate::Message(m) if m.id == MessageId(2)))
    {
        updates.push(recv(&mut handle.updates).await);
    }
    assert_quiet(&mut handle.updates).await;
    let msgs: Vec<MessageId> = updates
        .iter()
        .filter_map(|u| match u {
            MeshUpdate::Message(m) => Some(m.id),
            _ => None,
        })
        .collect();
    assert_eq!(msgs, vec![MessageId(1), MessageId(2)]);
    // Message 1 is never delivered before a state at least as new as N99.
    let idx = updates
        .iter()
        .position(|u| matches!(u, MeshUpdate::Message(m) if m.id == MessageId(1)))
        .unwrap();
    let before = lives(&updates[..idx]);
    let (s, _, _) = before.last().unwrap();
    let n: u64 = nick_of(s)[1..].parse().unwrap();
    assert!(n >= 99, "message 1 delivered after N{n} only");
    let all: Vec<Event> = lives(&updates).iter().flat_map(|l| l.1.clone()).collect();
    assert_eq!(all, (1..=200).map(hint).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outcomes_during_congestion_are_not_lost() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 4);
    for i in 0..50u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    for id in 1..=20 {
        submit(&handle, id, gline_action()).await;
    }
    // Wait until all 20 submissions were processed by the fake.
    while ctl.submitted().len() < 20 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut ids = Vec::new();
    while ids.len() < 20 {
        if let MeshUpdate::Outcome { id, outcome } = recv(&mut handle.updates).await {
            assert_eq!(outcome, Outcome::Confirmed);
            ids.push(id.0);
        }
    }
    assert_eq!(ids, (1..=20).collect::<Vec<_>>());
}

#[test]
fn state_builder_keeps_nicks_channels_and_members_consistent() {
    let primary = AttachId {
        origin: OriginId {
            server: ServerId(2),
            incarnation: Incarnation(5),
        },
        n: 1,
    };
    let standby = AttachId {
        origin: OriginId {
            server: ServerId(3),
            incarnation: Incarnation(1),
        },
        n: 7,
    };
    let state = StateBuilder::new()
        .user(1, "Alice", "alice", "a.host", "10.0.0.1")
        .user(2, "Bob", "bob", "b.host", "10.0.0.2")
        .account(1, "alice_acc", 11, 3)
        .umodes(1, "+wdkgRxzIc")
        .oper(2, "admin")
        .hydra(1, primary, &[(standby, true)])
        .channel("#Chan")
        .member("#Chan", 1, true, false)
        .member("#chan", 2, false, true)
        .member("#Other", 2, false, false)
        .topic("#Chan", "the topic", "Alice")
        .ban("#Chan", "*!*@bad", "Alice")
        .gline("*@evil.host", "go away")
        .build();

    // Nicks map: casefolded nick -> session, one per user.
    assert_eq!(state.nicks.len(), state.users.len());
    for (sid_, u) in &state.users {
        assert_eq!(state.nicks.get(&casefold_rfc1459(&u.nick)), Some(sid_));
    }
    // User channels and member sets agree both ways; channel keys are casefolded.
    for (key, chan) in &state.channels {
        assert_eq!(key, &casefold_rfc1459(&chan.name));
        for s in chan.members.keys() {
            assert!(state.users[s].channels.contains(key));
        }
    }
    for (s, u) in &state.users {
        for c in &u.channels {
            assert!(state.channels[c].members.contains_key(s));
        }
    }
    let chan = &state.channels["#chan"];
    assert_eq!(chan.name, "#Chan");
    assert!(chan.members[&sid(1)].op && !chan.members[&sid(1)].voice);
    assert!(chan.members[&sid(2)].voice && !chan.members[&sid(2)].op);
    assert_eq!(chan.topic.as_ref().unwrap().text, "the topic");
    assert!(chan.bans.contains_key("*!*@bad"));
    assert!(state.channels.contains_key("#other"));

    let alice = &state.users[&sid(1)];
    assert_eq!(alice.account.as_deref(), Some("alice_acc"));
    assert_eq!((alice.account_meta.id, alice.account_meta.flags), (11, 3));
    let m = alice.umodes;
    assert!(
        m.wallops
            && m.deaf
            && m.chserv
            && m.debug
            && m.block_unauth
            && m.hidden_host
            && m.tls
            && m.hide_idle
            && m.common_chans
    );
    let h = alice.hydra.as_ref().unwrap();
    assert_eq!(h.primary, primary);
    assert!(h.standbys[&standby].acked);
    assert_eq!(alice.owner, primary.origin);
    assert_eq!(alice.generation, Generation(0));
    assert_eq!(state.users[&sid(2)].oper.as_ref().unwrap().class(), "admin");
    assert!(state.glines.values().any(|g| g.reason == "go away"));
    state.hydra_invariants().unwrap();
}

#[test]
fn state_builder_renaming_a_user_updates_nicks() {
    let state = StateBuilder::new()
        .user(1, "Old", "i", "h", "1.1.1.1")
        .user(1, "New", "i", "h", "1.1.1.1")
        .build();
    assert_eq!(state.nicks.len(), 1);
    assert_eq!(state.nicks.get("new"), Some(&sid(1)));
}

#[test]
fn state_builder_umodes_clear_with_minus() {
    let state = StateBuilder::new()
        .user(1, "A", "i", "h", "1.1.1.1")
        .umodes(1, "+wx")
        .umodes(1, "-w")
        .build();
    let m = state.users[&sid(1)].umodes;
    assert!(!m.wallops && m.hidden_host);
}

#[test]
fn state_builder_netconfig_sets_network() {
    let cfg = ircu3_core::netconfig::NetConfig {
        version: 1,
        name: "net".into(),
        admin_key: [0; 32],
        members: vec![],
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
        services: Vec::new(),
    };
    let state = StateBuilder::new().netconfig(cfg.clone()).build();
    assert_eq!(state.network, Some(cfg));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn congestion_never_coalesces_a_live_across_a_snapshot() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 2);
    for i in 0..10u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    ctl.snapshot(state_with_nick("S"));
    for i in 10..20u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    let updates = drain_until(&mut handle.updates, "N19").await;
    let snap = updates
        .iter()
        .position(|u| matches!(u, MeshUpdate::Snapshot { .. }))
        .unwrap();
    let before = lives(&updates[..snap]);
    assert_eq!(nick_of(&before.last().unwrap().0), "N9");
    let after = lives(&updates[snap..]);
    for f in &after {
        let n: u64 = nick_of(&f.0)[1..].parse().unwrap();
        assert!(n >= 10, "N{n} delivered after the snapshot");
    }
    let all: Vec<Event> = lives(&updates).iter().flat_map(|l| l.1.clone()).collect();
    assert_eq!(all, (1..=20).map(hint).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn congestion_never_coalesces_a_live_across_linked() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 2);
    for i in 0..10u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    ctl.link();
    for i in 10..20u64 {
        ctl.push_live(state_with_nick(&format!("N{i}")), vec![hint(i + 1)]);
    }
    let updates = drain_until(&mut handle.updates, "N19").await;
    let linked = updates
        .iter()
        .position(|u| matches!(u, MeshUpdate::Linked))
        .unwrap();
    // The seed follows `Linked` at once, with the state current when it was sent.
    match &updates[linked + 1] {
        MeshUpdate::Snapshot { state } => assert_eq!(nick_of(state), "N9"),
        other => panic!("expected Snapshot, got {other:?}"),
    }
    let before = lives(&updates[..linked]);
    assert_eq!(nick_of(&before.last().unwrap().0), "N9");
    for l in lives(&updates[linked..]) {
        let n: u64 = nick_of(&l.0)[1..].parse().unwrap();
        assert!(n >= 10, "N{n} delivered after Linked");
    }
    let all: Vec<Event> = lives(&updates).iter().flat_map(|l| l.1.clone()).collect();
    assert_eq!(all, (1..=20).map(hint).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn congestion_coalescing_ors_full_and_concatenates_hints() {
    let (mut handle, ctl) = FakeMesh::with_capacity("rw", ServerId(1), 2);
    // Every 50th update is a rewind.
    let is_rewind = |seq: u64| seq.is_multiple_of(50);
    for seq in 1..=500u64 {
        let state = state_with_nick(&format!("N{seq}"));
        if is_rewind(seq) {
            ctl.push_rewind(state, vec![hint(seq)]);
        } else {
            ctl.push_live(state, vec![hint(seq)]);
        }
    }
    let updates = drain_until(&mut handle.updates, "N500").await;
    assert_quiet(&mut handle.updates).await;
    let ls = lives(&updates);
    assert!(ls.len() < 500, "nothing was coalesced");
    let all: Vec<Event> = ls.iter().flat_map(|l| l.1.clone()).collect();
    assert_eq!(all, (1..=500).map(hint).collect::<Vec<_>>());
    for (state, hints, full) in &ls {
        // Each delivered `Live` is full exactly when it absorbed a rewind, and carries the newest state it absorbed.
        let want_full = hints.iter().any(|h| is_rewind(h.seq));
        assert_eq!(
            *full,
            want_full,
            "hints {:?}",
            hints.iter().map(|h| h.seq).collect::<Vec<_>>()
        );
        assert_eq!(nick_of(state), format!("N{}", hints.last().unwrap().seq));
    }
}
