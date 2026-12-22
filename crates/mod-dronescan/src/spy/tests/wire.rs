//! The spies through `handle`, on a database (`RUSTWORLD_TEST_PG`): what they see is checked for spam only for the
//! channel's primary, the `[S]` line names the spy, a message to a spy is no command, a spy's quit is not checked, a
//! kick of a spy is reported, the pool's events and the timer (dc:452-485, 773-853, 864-929, 508-531, 3354-3412).

use rustworld_core::{GoneReason, NetEvent, PoolEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{InboundMessage, InboundTarget, MessageId, MsgKind, SessionId};

use crate::commands::tests::{Fixture, ME, net};
use crate::spy::Live;

pub(super) const SPY: SessionId = SessionId(1001);
pub(super) const SECOND: SessionId = SessionId(1002);

/// [`net`] with the spies `spyone` (1001, also in the console channel) and `spytwo` (1002), dave (4) and both spies
/// in `#spam`.
pub(super) fn spy_net() -> rustworld_mesh::State {
    let mut state = net();
    let extra = StateBuilder::new()
        .user(1001, "spyone", "spy", "spy.example", "10.9.0.1")
        .user(1002, "spytwo", "spy", "spy.example", "10.9.0.2")
        .user(4, "dave", "d", "d.example", "10.0.0.4")
        .member("#spam", 4, false, false)
        .member("#spam", 1001, false, false)
        .member("#spam", 1002, false, false)
        .member("#ds.console", 1001, false, false)
        .build();
    for (session, user) in extra.users {
        let entry = state.users.entry(session).or_insert_with(|| user.clone());
        entry.channels.extend(user.channels);
    }
    state.channels.extend(extra.channels);
    state
}

/// A RUNNING module with a rule `r` (5 points for `buy` in channel PRIVMSGs, threshold 5), `#spam` monitored, spies
/// 1 `spyone` and 2 `spytwo` on the network, spyone `#spam`'s primary and spytwo its second.
pub(super) async fn fixture(test: &str, config: &str) -> Option<Fixture> {
    let mut f = Fixture::new_on(test, config, spy_net()).await?;
    f.deliver(NetEvent::Ready).await;
    for line in [
        "SPAM EVENT ADD buy TEXT chan buy 5 60",
        "SPAM RULE ADD r 5",
        "SPAM RULE ADDEVENT r buy",
        "SPAM CHAN ADD #spam",
        "SPAM S A spyone spy spy.example 10.9.0.1 x",
        "SPAM S A spytwo spy spy.example 10.9.0.2 x",
    ] {
        assert!(!f.send(1, line).await.is_empty(), "{line}");
    }
    let spies = &mut f.module_mut().spies;
    for (id, session, nick) in [(1, SPY, "spyone"), (2, SECOND, "spytwo")] {
        spies.live.insert(
            id,
            Live {
                session,
                nick: nick.to_owned(),
            },
        );
        spies
            .covers
            .entry(id)
            .or_default()
            .insert("#spam".to_owned());
    }
    spies.active.insert("#spam".to_owned(), 1);
    spies.second.insert("#spam".to_owned(), 2);
    spies.joins.clear();
    f.console().await;
    f.sent();
    f.take_logs();
    Some(f)
}

/// `text` from dave (4) to `target`, seen by `seen_by`.
fn from_dave(target: InboundTarget, kind: MsgKind, text: &str, seen_by: &[SessionId]) -> NetEvent {
    NetEvent::Message(InboundMessage {
        id: MessageId(1),
        from: SessionId(4),
        from_nick: "dave".to_owned(),
        from_account: None,
        secure: false,
        target,
        kind,
        text: text.to_owned(),
        seen_by: seen_by.to_vec(),
    })
}

/// The `[S]` lines in the console since the last call: WARN records, shown without their level.
async fn reports(f: &mut Fixture) -> Vec<String> {
    f.console()
        .await
        .into_iter()
        .filter_map(|l| {
            l.strip_prefix("[W] ")
                .filter(|t| t.starts_with("[S] "))
                .map(str::to_owned)
        })
        .collect()
}

/// dc:797-804, 3536-3546, 3365-3375: a channel message counts once for the channel's primary spy, never for its
/// second; the `[S]` line names the spy.
#[tokio::test]
async fn only_the_primary_spy_counts_and_is_named() {
    let Some(mut f) = fixture("only_the_primary_spy_counts_and_is_named", "").await else {
        return;
    };
    let chan = || InboundTarget::Channel("#spam".to_owned());
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[SPY, SECOND]))
        .await;
    assert_eq!(
        reports(&mut f).await,
        ["[S] r: dave!d@d.example 10.0.0.4 in #spam by spyone -> report only - \"buy\""]
    );
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[SECOND]))
        .await;
    assert!(reports(&mut f).await.is_empty());
    // With no primary on the network every spy on the channel counts (isPrimarySpyClient fails open).
    f.module_mut().spies.active.clear();
    f.deliver(from_dave(chan(), MsgKind::Notice, "buy", &[SPY, SECOND]))
        .await;
    assert_eq!(reports(&mut f).await.len(), 2);
}

/// msg_P.cc 48-115, dc:786-791, 3365-3375: the pseudo-user on the channel counts too (GNUWorld calls the bot's and
/// each spy's handler), named by the channel's primary spy; an empty seen_by is the pseudo-user.
#[tokio::test]
async fn the_pseudo_user_and_the_primary_both_count() {
    let Some(mut f) = fixture("the_pseudo_user_and_the_primary_both_count", "").await else {
        return;
    };
    let chan = || InboundTarget::Channel("#spam".to_owned());
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[ME, SPY]))
        .await;
    assert_eq!(
        reports(&mut f).await,
        [
            "[S] r: dave!d@d.example 10.0.0.4 in #spam by spyone -> report only - \"buy\"",
            "[S] r: dave!d@d.example 10.0.0.4 in #spam by spyone -> report only - \"buy\"",
        ]
    );
    f.module_mut().spies.active.clear();
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[]))
        .await;
    assert_eq!(
        reports(&mut f).await,
        ["[S] r: dave!d@d.example 10.0.0.4 in #spam by E -> report only - \"buy\""]
    );
}

/// dc:773-779, 847-853, 452-458: a PRIVMSG to a spy counts from anyone, an IRC operator too, and is no command; a
/// CTCP to a spy gets no answer.
#[tokio::test]
async fn a_message_to_a_spy_is_checked_and_never_a_command() {
    let Some(mut f) = fixture("a_message_to_a_spy_is_checked_and_never_a_command", "").await else {
        return;
    };
    run_rule(&mut f, "SPAM EVENT SET buy target privmsg,notice,ctcp_priv").await;
    // alice (1) is an IRC operator and a user: to a spy, her ACCESS is spam text, not a command.
    let to_spy = InboundMessage {
        from: SessionId(1),
        ..match from_dave(
            InboundTarget::Pseudo(SPY),
            MsgKind::Privmsg,
            "buy ACCESS",
            &[SPY],
        ) {
            NetEvent::Message(m) => m,
            _ => unreachable!(),
        }
    };
    assert!(f.send_message(to_spy).await.is_empty());
    assert_eq!(
        reports(&mut f).await,
        [
            "[S] r: alice!a@a.example 10.0.0.1 in (no channel) by spyone -> report only - \"buy ACCESS\""
        ]
    );
    f.deliver(from_dave(
        InboundTarget::Pseudo(SPY),
        MsgKind::Privmsg,
        "\u{1}buy\u{1}",
        &[SPY],
    ))
    .await;
    assert_eq!(reports(&mut f).await.len(), 1);
    assert!(f.sent().is_empty(), "no CTCP answer");
}

/// Sends `line` as alice and checks it was answered.
async fn run_rule(f: &mut Fixture, line: &str) {
    assert!(!f.send(1, line).await.is_empty(), "{line}");
}

/// dc:3396-3409: report_source SPYCLIENT sends the line as the spy when it is in the console channel (its message,
/// not a log line: logged under `log`, so the core does not post it again), else it is the pseudo-user's line, through
/// the console channel's log sink.
#[tokio::test]
async fn report_source_spyclient_speaks_as_the_spy_in_the_console() {
    let Some(mut f) = fixture(
        "report_source_spyclient_speaks_as_the_spy_in_the_console",
        "",
    )
    .await
    else {
        return;
    };
    run_rule(&mut f, "SPAM RULE SET r report_source SPYCLIENT").await;
    let chan = || InboundTarget::Channel("#spam".to_owned());
    let line = "[S] r: dave!d@d.example 10.0.0.4 in #spam by spyone -> report only - \"buy\"";
    crate::testlog::take();
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[SPY]))
        .await;
    let from_spy: Vec<rustworld_mesh::Action> = f
        .actions()
        .await
        .into_iter()
        .filter(|a| {
            matches!(a, rustworld_mesh::Action::Message { source: rustworld_mesh::Source::Pseudo(s), .. } if *s == SPY)
        })
        .collect();
    assert_eq!(
        from_spy,
        [rustworld_mesh::Action::Message {
            source: rustworld_mesh::Source::Pseudo(SPY),
            target: rustworld_mesh::MsgTarget::Channel("#ds.console".to_owned()),
            kind: MsgKind::Privmsg,
            text: line.to_owned(),
        }]
    );
    let records = crate::testlog::take();
    assert!(
        records
            .iter()
            .any(|r| r.target == "module::dronescan::log" && r.text == line),
        "{records:?}"
    );
    assert!(
        !records
            .iter()
            .any(|r| r.target == "module::dronescan" && r.text.starts_with("[S]")),
        "not posted twice: {records:?}"
    );
    // spytwo (not in the console) as the primary: the pseudo-user's line, through the sink.
    f.module_mut().spies.active.insert("#spam".to_owned(), 2);
    f.deliver(from_dave(chan(), MsgKind::Privmsg, "buy", &[SECOND]))
        .await;
    assert_eq!(
        reports(&mut f).await,
        ["[S] r: dave!d@d.example 10.0.0.4 in #spam by spytwo -> report only - \"buy\""]
    );
    assert!(
        !f.actions()
            .await
            .iter()
            .any(|a| matches!(a, rustworld_mesh::Action::Message { .. })),
        "nothing sent directly"
    );
}

/// dc:516-531 (server.cc 2763-2777, Network.cc 333-362: a departing spy has no channels left, so GNUWorld scores
/// nothing): a spy's quit is not checked for spam; another user's is. The core reports the quit before the pool's
/// `Gone` (actor/mesh.rs); the other order is covered too, and leaves nothing behind either way.
#[tokio::test]
async fn a_spys_quit_is_not_checked() {
    let Some(mut f) = fixture("a_spys_quit_is_not_checked", "").await else {
        return;
    };
    run_rule(&mut f, "SPAM EVENT SET buy target quit").await;
    let quit = |session| NetEvent::UserQuit {
        session,
        nick: "x".to_owned(),
        reason: "buy".to_owned(),
        hinted: true,
    };
    let gone = |session| {
        NetEvent::PoolUser(PoolEvent::Gone {
            session,
            tag: 1,
            reason: GoneReason::Killed,
        })
    };
    // The quit is read in the state of the previous network delivery.
    let before = std::sync::Arc::new(spy_net());
    let mut after = spy_net();
    after.users.remove(&SPY);
    let after = std::sync::Arc::new(after);
    f.deliver_at(NetEvent::Resync, &before, 1).await;
    // The real order: the quit, then Gone in a state without the spy.
    f.deliver_at(quit(SPY), &after, 2).await;
    assert!(reports(&mut f).await.is_empty());
    f.deliver_on(gone(SPY), &after).await;
    assert!(f.module_mut().spies.former.is_empty());
    // The other order: Gone while the state still has the spy, then the quit.
    f.deliver_at(NetEvent::Resync, &before, 3).await;
    f.deliver_on(gone(SECOND), &before).await;
    f.deliver_at(quit(SECOND), &after, 4).await;
    assert!(reports(&mut f).await.is_empty());
    assert!(f.module_mut().spies.former.is_empty());
    f.deliver_at(quit(SessionId(4)), &after, 5).await;
    assert_eq!(reports(&mut f).await.len(), 1);
}

/// dc:864-929: a kick of a spy is reported by the pseudo-user with the kicker's nick.
#[tokio::test]
async fn a_kick_of_a_spy_is_reported() {
    let Some(mut f) = fixture("a_kick_of_a_spy_is_reported", "").await else {
        return;
    };
    f.deliver(NetEvent::Kick {
        channel: "#SPAM".to_owned(),
        target: SPY,
        by: Some(SessionId(4)),
        reason: "out".to_owned(),
    })
    .await;
    assert_eq!(
        f.console().await,
        ["[W] [SpyClient] spyone was kicked from #spam by dave (out)."]
    );
    // Its second spy is the primary now.
    assert_eq!(f.module_mut().spies.active["#spam"], 2);
    f.deliver(NetEvent::Kick {
        channel: "#spam".to_owned(),
        target: SessionId(4),
        by: None,
        reason: "out".to_owned(),
    })
    .await;
    assert!(f.console().await.is_empty());
}

/// dc:508-518, 4160-4190: a spy killed is retired and replaced: its second spy takes over, and it comes back after
/// the backoff (10 seconds the first time).
#[tokio::test]
async fn a_killed_spy_is_replaced() {
    let Some(mut f) = fixture("a_killed_spy_is_replaced", "").await else {
        return;
    };
    f.deliver(NetEvent::PoolUser(PoolEvent::Gone {
        session: SPY,
        tag: 1,
        reason: GoneReason::Killed,
    }))
    .await;
    let spies = &f.module_mut().spies;
    assert!(!spies.live.contains_key(&1));
    assert_eq!(spies.active["#spam"], 2);
    assert!(spies.returns.contains_key(&1));
    assert!(spies.timer.is_some());
}

/// dc:4052-4061: the spies' timer runs the due joins (spyone is in `#spam` already: no join is sent, it is recorded).
#[tokio::test]
async fn the_timer_runs_the_due_joins() {
    let Some(mut f) = fixture("the_timer_runs_the_due_joins", "").await else {
        return;
    };
    f.module_mut().spies.active.clear();
    f.module_mut().spies.second.clear();
    f.module_mut().spies.covers.clear();
    run_rule(&mut f, "SPAM CHAN SET #spam enabled 0").await;
    run_rule(&mut f, "SPAM CHAN SET #spam enabled 1").await;
    let (id, due) = f.module_mut().spies.timer.unwrap();
    assert_eq!(f.module_mut().spies.next_due(), Some(due));
    f.module_mut().spies.joins[0].due_ms = 0;
    f.deliver(NetEvent::Timer { id }).await;
    assert!(f.module_mut().spies.joins.is_empty());
    assert_eq!(f.module_mut().spies.active["#spam"], 1);
}

/// Ledger Y38: across a hot upgrade (the state saved, restored in a fresh module, `init` applying it after the load,
/// then the core's `Ready` and its announcements of the carried spies) the spies are kept: none is quit or introduced
/// again, and the primary still counts and is named.
#[tokio::test]
async fn the_spies_are_kept_across_a_hot_upgrade() {
    let Some(mut f) = fixture("the_spies_are_kept_across_a_hot_upgrade", "").await else {
        return;
    };
    let old = f.module_mut();
    let (version, bytes) = rustworld_core::Module::save_state(old).unwrap();
    let mut fresh = crate::Dronescan::new(crate::Config::parse(&toml::Table::new()).unwrap());
    fresh.store = old.store.take();
    rustworld_core::Module::restore_state(&mut fresh, version, &bytes).unwrap();
    let tables = fresh.store.as_ref().unwrap().spam().clone();
    fresh.spam.load(&tables);
    fresh.apply_restored();
    *f.module_mut() = fresh;
    f.deliver(NetEvent::Ready).await;
    for (tag, session) in [(1, SPY), (2, SECOND)] {
        f.deliver(NetEvent::PoolUser(PoolEvent::Landed { tag, session }))
            .await;
    }
    let (_, log) = f.take_logs();
    assert!(
        !log.iter()
            .any(|l| l.contains("spy quit") || l.contains("introduced")),
        "{log:?}"
    );
    let spies = &f.module_mut().spies;
    assert_eq!(spies.active["#spam"], 1);
    assert_eq!(spies.second["#spam"], 2);
    let chan = InboundTarget::Channel("#spam".to_owned());
    f.deliver(from_dave(chan, MsgKind::Privmsg, "buy", &[SPY, SECOND]))
        .await;
    assert_eq!(
        reports(&mut f).await,
        ["[S] r: dave!d@d.example 10.0.0.4 in #spam by spyone -> report only - \"buy\""]
    );
}

/// The milestone's order after a hot upgrade: the state restored, `Ready`, the carried spy announced, then SPAM
/// SPYCLIENT DEL: the deleted spy parts and quits (`Spy client disabled`).
#[tokio::test]
async fn a_spy_carried_across_a_hot_upgrade_is_deleted_and_quits() {
    let Some(mut f) = fixture(
        "a_spy_carried_across_a_hot_upgrade_is_deleted_and_quits",
        "",
    )
    .await
    else {
        return;
    };
    let old = f.module_mut();
    let (version, bytes) = rustworld_core::Module::save_state(old).unwrap();
    let mut fresh = crate::Dronescan::new(crate::Config::parse(&toml::Table::new()).unwrap());
    fresh.store = old.store.take();
    rustworld_core::Module::restore_state(&mut fresh, version, &bytes).unwrap();
    let tables = fresh.store.as_ref().unwrap().spam().clone();
    fresh.spam.load(&tables);
    fresh.apply_restored();
    *f.module_mut() = fresh;
    f.deliver(NetEvent::Ready).await;
    for (tag, session) in [(1, SPY), (2, SECOND)] {
        f.deliver(NetEvent::PoolUser(PoolEvent::Landed { tag, session }))
            .await;
    }
    f.take_logs();
    let reply = f.send(1, "SPAM SPYCLIENT DEL spyone").await;
    assert_eq!(reply, ["Spy client 'spyone' deleted."]);
    let spies = &f.module_mut().spies;
    assert!(!spies.live.contains_key(&1), "{:?}", spies.live);
    assert!(spies.leaving.contains_key(&SPY), "{:?}", spies.leaving);
    let (_, log) = f.take_logs();
    assert!(
        !log.iter().any(|l| l.contains("spy quit failed")),
        "{log:?}"
    );
}
