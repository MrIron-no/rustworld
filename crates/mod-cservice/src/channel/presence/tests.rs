//! X's presence against GNUWorld: `BurstChannels` and its trigger (T8), `handleChannelJoin`, `OnChannelModeO`, the
//! reop pass (T10), the idle part (T6) and the web's auto-topic (T4), on the seeded database.

use std::collections::BTreeSet;
use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Delivery, JoinKind, Module, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{MsgKind, MsgTarget, Outcome};

use super::*;
use crate::cache::load::Key;
use crate::cache::records::level_flags;
use crate::testkit::{ALICE, BOB, CAROL, ME, module_started_on, user_id};

/// `dave`, a channel service (`+k`).
const DAVE: SessionId = SessionId(4);

/// The database time of the tests.
const NOW: i64 = 1_700_000_000;

/// AUTOJOIN, FLOATLIM, AUTOTOPIC, NOOP, STRICTOP, SPECIAL.
const AUTOJOIN: u32 = channel_flags::F_AUTOJOIN;

/// X (`+k`), alice, bob, carol and dave (`+k`); `#coder-com` with bob in it.
fn users() -> StateBuilder {
    StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .user(2, "bob", "bob", "oper.example", "192.0.2.1")
        .user(3, "carol", "ca", "real.example", "192.0.2.9")
        .user(4, "dave", "dave", "service.example", "192.0.2.4")
        .umodes(4, "+k")
        .member("#coder-com", 2, false, false)
}

/// The module on the seeded database after `setup`, on `net`.
async fn started(
    test: &str,
    setup: &str,
    net: State,
) -> Option<(
    Cservice,
    Ctx,
    HostLog,
    Arc<State>,
    crate::store::testdb::TestDb,
)> {
    module_started_on(test, "", setup, Arc::new(net), |_: &Action| {
        Outcome::Confirmed
    })
    .await
}

/// The id of channel `name`.
fn chan(m: &Cservice, name: &str) -> i32 {
    m.cache.channel_by_name(name).unwrap().record.id
}

/// The acts sent since the last call.
async fn acts(log: &HostLog) -> Vec<Action> {
    log.take().await.0
}

/// A mode act on `channel`.
fn mode(source: Source, channel: &str, modes: &str, args: &[&str]) -> Action {
    Action::Mode {
        source,
        channel: channel.into(),
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// A notice from X to `to`.
fn notice(to: SessionId, text: &str) -> Action {
    Action::Message {
        source: Source::Pseudo(ME),
        target: MsgTarget::User(to),
        kind: MsgKind::Notice,
        text: text.into(),
    }
}

/// X's topic on `channel`.
fn topic(channel: &str, text: &str) -> Action {
    Action::Topic {
        source: Source::PseudoAct(ME),
        channel: channel.into(),
        text: text.into(),
    }
}

/// `d` handled.
async fn deliver(m: &mut Cservice, ctx: &Ctx, net: &Arc<State>, event: NetEvent, seq: u64) {
    let d = Delivery {
        event,
        snapshot: Arc::clone(net),
        seq: Some(rustworld_core::StateSeq(seq)),
    };
    m.handle(ctx, d).await.unwrap();
}

/// cservice.cc 443-452: `+` for no modes, `R` added, `l` stripped under FLOATLIM.
#[test]
fn the_burst_modes() {
    assert_eq!(burst_modes("", false), "+R");
    assert_eq!(burst_modes("+nt", false), "+ntR");
    assert_eq!(burst_modes("+ntR", false), "+ntR");
    assert_eq!(burst_modes("+ntkl key 5", true), "+ntkR key");
    assert_eq!(burst_modes("+ntl 5", false), "+ntlR 5");
}

/// cservice.cc 414-481: the AUTOJOIN channels joined with their TS (an older network one taken) and modes, `in_chan`
/// and the join count set; `+R` for the other channels on the network; `*` and the channels not on the network
/// left; then the INFO line.
#[tokio::test]
async fn the_burst_joins_and_registers() {
    let setup = format!(
        "UPDATE channels SET flags = {aj}, channel_ts = 1000 WHERE name IN ('*', '#coder-com'); \
         UPDATE channels SET flags = {f}, channel_ts = 2000, channel_mode = '+ntl 5' WHERE name = '#cs-a'; \
         UPDATE channels SET flags = 0, channel_ts = 3000 WHERE name = '#cs-b'; \
         INSERT INTO channels (name, flags, channel_ts, registered_ts, last_updated) VALUES \
         ('#cs-c', 0, 4000, 1, 1)",
        aj = AUTOJOIN,
        f = AUTOJOIN | channel_flags::F_FLOATLIM
    );
    let mut net = users().member("#cs-b", 1, false, false).build();
    net.channels.get_mut("#coder-com").unwrap().created.wall_ms = 500_000;
    let Some((mut m, ctx, log, net, _db)) = started("burst", &setup, net).await else {
        return;
    };
    let _ = crate::testkit::logged();
    m.burst_channels(&ctx, &net, NOW);
    let join = |channel: &str, ts: u64, modes: &str, args: &[&str]| Action::BurstJoin {
        session: ME,
        channel: channel.into(),
        ts: Some(ts),
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        op: true,
        voice: false,
    };
    assert_eq!(
        acts(&log).await,
        [
            join("#coder-com", 500, "+R", &[]),
            join("#cs-a", 2000, "+ntR", &[]),
            mode(Source::Server, "#cs-b", "+R", &[]),
        ]
    );
    assert_eq!(m.join_count(), 2);
    for (name, in_chan) in [
        ("#coder-com", true),
        ("#cs-a", true),
        ("#cs-b", false),
        ("#cs-c", false),
        ("*", false),
    ] {
        assert_eq!(
            m.cache.channel(chan(&m, name)).unwrap().rt.in_chan,
            in_chan,
            "{name}"
        );
    }
    assert_eq!(
        m.cache
            .channel(chan(&m, "#coder-com"))
            .unwrap()
            .record
            .channel_ts,
        500
    );
    assert!(
        crate::testkit::logged()
            .iter()
            .any(|(_, t)| t == "Channel join complete.")
    );
}

/// T8: the burst runs at X's own `UserConnected` (not another user's), or at a `Ready` that finds X in the state when
/// this load has not burst; a `Ready` after a burst (a link loss X stayed through) joins nothing. After a hot upgrade
/// a channel X is already on is not joined again, and `doTheRightThing` runs at once.
#[tokio::test]
async fn the_burst_runs_once_per_link_up() {
    let setup = format!(
        "UPDATE channels SET flags = {}, channel_ts = 2000, description = 'D', url = '' WHERE name = '#cs-a'",
        AUTOJOIN | channel_flags::F_AUTOTOPIC
    );
    let Some((mut m, ctx, log, net, _db)) = started("burst_once", &setup, users().build()).await
    else {
        return;
    };
    let connected = |session| NetEvent::UserConnected {
        session,
        nick: "n".into(),
        kind: rustworld_core::ConnectKind::Live,
    };
    deliver(&mut m, &ctx, &net, connected(ALICE), 1).await;
    let _ = acts(&log).await;
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 2).await;
    let coder_r = mode(Source::Server, "#coder-com", "+R", &[]);
    let first = acts(&log).await;
    assert_eq!(first[0], coder_r);
    assert!(matches!(&first[1..], [Action::BurstJoin { channel, .. }] if channel == "#cs-a"));
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 3).await;
    assert_eq!(acts(&log).await, []);
    deliver(&mut m, &ctx, &net, connected(ME), 4).await;
    assert_eq!(acts(&log).await, first);

    // A fresh load whose X is already in the state and on #cs-a (a hot upgrade).
    let on = Arc::new(users().member("#cs-a", 1000, true, false).build());
    let Some((mut m, ctx, log, _, _db)) = started("burst_upgrade", &setup, (*on).clone()).await
    else {
        return;
    };
    deliver(&mut m, &ctx, &on, NetEvent::Ready, 1).await;
    assert_eq!(acts(&log).await, [coder_r.clone(), topic("#cs-a", "D")]);
    assert!(m.cache.channel(chan(&m, "#cs-a")).unwrap().rt.in_chan);
    // Without X in the state a Ready waits for its connect.
    let Some((mut m, ctx, log, net, _db)) = started("burst_wait", &setup, users().build()).await
    else {
        return;
    };
    let empty = Arc::new(State::new());
    deliver(&mut m, &ctx, &empty, NetEvent::Ready, 1).await;
    assert_eq!(acts(&log).await, []);
    deliver(&mut m, &ctx, &net, connected(ME), 2).await;
    assert_eq!(acts(&log).await, first);
}

/// cservice.cc 3105-3115: X's own join runs `doTheRightThing`; X's op from the same update is the burst's and runs
/// nothing more; a later op of X does.
#[tokio::test]
async fn own_join_runs_the_right_thing_once() {
    let setup = format!(
        "UPDATE channels SET flags = {}, description = 'D', url = '' WHERE name = '#cs-a'",
        channel_flags::F_AUTOTOPIC
    );
    let net = users().member("#cs-a", 1000, true, false).build();
    let Some((mut m, ctx, log, net, _db)) = started("own_join", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let join = NetEvent::Join {
        channel: "#cs-a".into(),
        session: ME,
        kind: JoinKind::Burst,
    };
    let op = NetEvent::MemberStatus {
        channel: "#cs-a".into(),
        session: ME,
        op: true,
        voice: false,
        by: None,
        was_op: false,
        was_voice: false,
    };
    deliver(&mut m, &ctx, &net, join, 7).await;
    deliver(&mut m, &ctx, &net, op.clone(), 7).await;
    assert_eq!(acts(&log).await, [topic("#cs-a", "D")]);
    deliver(&mut m, &ctx, &net, op, 8).await;
    assert_eq!(acts(&log).await, [topic("#cs-a", "D")]);
}

/// cservice.cc 4910-5007 step by step: `+R` even when X is not in the channel; nothing more then; the auto-topic
/// after `topic_duration`; a client not logged in, at access 0 (a suspended level) or without a level gets nothing;
/// AUTOVOICE voices and stops, even under NOOP; NOOP and STRICTOP below 100 stop the AUTOOP; AUTOOP ops.
#[tokio::test]
async fn a_join_in_gnuworlds_order() {
    let setup = format!(
        "UPDATE channels SET flags = {}, description = 'D', url = '' WHERE name = '#cs-a'",
        channel_flags::F_AUTOTOPIC
    );
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, false, false)
        .member("#cs-a", 2, false, false)
        .member("#cs-a", 3, false, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("join_order", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    let join = |m: &mut Cservice, who, now| m.handle_channel_join(&ctx, &net, "#cs-a", who, now);
    join(&mut m, ALICE, NOW);
    assert_eq!(acts(&log).await, [mode(Source::Server, "#cs-a", "+R", &[])]);
    let mut registered = (*net).clone();
    registered
        .channels
        .get_mut("#cs-a")
        .unwrap()
        .modes
        .registered = true;
    let net = Arc::new(registered);
    let join = |m: &mut Cservice, who, now| m.handle_channel_join(&ctx, &net, "#cs-a", who, now);
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    join(&mut m, ALICE, NOW);
    assert_eq!(acts(&log).await, [topic("#cs-a", "D")]);
    assert_eq!(m.cache.channel(id).unwrap().rt.last_topic, NOW);
    let duration = i64::try_from(m.config.topic_duration.as_secs()).unwrap();
    join(&mut m, ALICE, NOW + duration - 1);
    assert_eq!(acts(&log).await, []);
    join(&mut m, ALICE, NOW + duration);
    assert_eq!(acts(&log).await, [topic("#cs-a", "D")]);
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    // alice 500 AUTOOP, bob 200 AUTOOP, carol 100 AUTOVOICE.
    let (alice, bob, carol) = (
        user_id(&m, "alice"),
        user_id(&m, "bob"),
        user_id(&m, "carol"),
    );
    m.cache.bind(BOB, bob, 1);
    m.cache.bind(CAROL, carol, 1);
    join(&mut m, ALICE, NOW);
    assert_eq!(acts(&log).await, [], "not logged in");
    m.cache.bind(ALICE, alice, 1);
    m.cache.level_mut(alice, id).unwrap().record.suspend_expires = NOW + 10;
    join(&mut m, ALICE, NOW);
    assert_eq!(acts(&log).await, [], "access 0");
    m.cache.level_mut(alice, id).unwrap().record.suspend_expires = 0;
    let other = user_id(&m, "Admin");
    m.cache.bind(DAVE, other, 1);
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(other, (1000, "Admin".into()));
    m.cache.apply(
        &Key::Level {
            channel_id: id,
            user_id: other,
        },
        None,
    );
    join(&mut m, DAVE, NOW);
    assert_eq!(acts(&log).await, [], "no level row");
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOOP;
    join(&mut m, CAROL, NOW);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "+v", &["carol"])]
    );
    join(&mut m, ALICE, NOW);
    assert_eq!(acts(&log).await, [], "NOOP");
    // T12: one rule with the login's. Both flags under NOOP voice; without NOOP they op.
    m.cache.level_mut(carol, id).unwrap().record.flags =
        level_flags::F_AUTOOP | level_flags::F_AUTOVOICE;
    join(&mut m, CAROL, NOW);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "+v", &["carol"])]
    );
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_STRICTOP;
    m.cache.level_mut(bob, id).unwrap().record.access = 99;
    join(&mut m, BOB, NOW);
    assert_eq!(acts(&log).await, [], "STRICTOP below 100");
    m.cache.level_mut(bob, id).unwrap().record.flags =
        level_flags::F_AUTOOP | level_flags::F_AUTOVOICE;
    join(&mut m, BOB, NOW);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "+v", &["bob"])],
        "STRICTOP below 100 voices a user with both"
    );
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    join(&mut m, CAROL, NOW);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "+o", &["carol"])],
        "both flags op"
    );
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_STRICTOP;
    m.cache.level_mut(bob, id).unwrap().record.access = 100;
    join(&mut m, BOB, NOW);
    join(&mut m, ALICE, NOW);
    assert_eq!(
        acts(&log).await,
        [
            mode(Source::PseudoAct(ME), "#cs-a", "+o", &["bob"]),
            mode(Source::PseudoAct(ME), "#cs-a", "+o", &["alice"]),
        ]
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, NOW);
}

/// A `MemberStatus` op by `by` of `session`, from update `seq`.
fn opped(session: SessionId, by: Option<SessionId>) -> NetEvent {
    NetEvent::MemberStatus {
        channel: "#cs-a".into(),
        session,
        op: true,
        voice: false,
        by,
        was_op: false,
        was_voice: false,
    }
}

/// cservice.cc 4180-4330: NOOP deops the target (not a `+k` one) and tells the setter, without deopping it; a user
/// suspended globally is deopped with the setter, who is told; STRICTOP deops a client not logged in or below 100 and
/// the setter (not a `+k` setter); a ban at 75 or less deops with both notices, one above 75 does not; nothing for a
/// channel X is not in, or a voice change.
#[tokio::test]
async fn member_status_enforcement() {
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-a", 2, true, false)
        .member("#cs-a", 3, true, false)
        .member("#cs-a", 4, true, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("member_status", "", net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOOP;
    deliver(&mut m, &ctx, &net, opped(BOB, Some(ALICE)), 1).await;
    assert_eq!(acts(&log).await, [], "X not in the channel");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    deliver(&mut m, &ctx, &net, opped(BOB, Some(ALICE)), 1).await;
    deliver(&mut m, &ctx, &net, opped(DAVE, Some(ALICE)), 2).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(ALICE, "The NOOP flag is set on #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-o", &["bob"]),
        ]
    );
    let voiced = NetEvent::MemberStatus {
        channel: "#cs-a".into(),
        session: BOB,
        op: true,
        voice: true,
        by: Some(ALICE),
        was_op: true,
        was_voice: false,
    };
    deliver(&mut m, &ctx, &net, voiced, 3).await;
    assert_eq!(acts(&log).await, []);

    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let carol = user_id(&m, "carol");
    m.cache.bind(CAROL, carol, 1);
    m.cache.user_mut(carol).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 4).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(
                ALICE,
                "The user carol (carol) has been suspended by a CService Administrator."
            ),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["carol", "alice"]),
        ]
    );
    m.cache.user_mut(carol).unwrap().record.flags = 0;

    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_STRICTOP;
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 5).await;
    deliver(&mut m, &ctx, &net, opped(BOB, Some(DAVE)), 6).await;
    m.cache.level_mut(carol, id).unwrap().record.access = 100;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 7).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(ALICE, "The STRICTOP flag is set on #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["carol", "alice"]),
            notice(DAVE, "The STRICTOP flag is set on #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-o", &["bob"]),
        ]
    );

    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let ban = |level| crate::cache::records::Ban {
        id: 1,
        channel_id: id,
        banmask: "*!*@real.example".into(),
        level,
        ..Default::default()
    };
    let key = Key::Ban {
        id: 1,
        channel_id: id,
    };
    m.cache
        .apply(&key, Some(crate::cache::load::Row::Ban(ban(76))));
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 8).await;
    assert_eq!(acts(&log).await, []);
    m.cache
        .apply(&key, Some(crate::cache::load::Row::Ban(ban(75))));
    deliver(&mut m, &ctx, &net, opped(CAROL, None), 9).await;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 10).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(CAROL, "You are not allowed to be opped on #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-o", &["carol"]),
            notice(CAROL, "You are not allowed to be opped on #cs-a"),
            notice(ALICE, "carol isn't allowed to be opped on #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["carol", "alice"]),
        ]
    );
}

/// cservice.cc 4299-4305: X deopped relays "I've been deopped on %s!" and ops itself; X opped runs
/// `doTheRightThing` (here the NOOP deop).
#[tokio::test]
async fn x_deopped_and_opped() {
    let net = users()
        .member("#cs-a", 1000, false, false)
        .member("#cs-a", 1, true, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("x_deopped", "", net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let deopped = NetEvent::MemberStatus {
        channel: "#cs-a".into(),
        session: ME,
        op: false,
        voice: false,
        by: Some(ALICE),
        was_op: true,
        was_voice: false,
    };
    deliver(&mut m, &ctx, &net, deopped, 1).await;
    assert_eq!(
        acts(&log).await,
        [
            Action::Message {
                source: Source::Server,
                target: MsgTarget::Channel("#coder-com".into()),
                kind: MsgKind::Notice,
                text: "[X] I've been deopped on #cs-a!".into(),
            },
            mode(Source::PseudoAct(ME), "#cs-a", "+o", &["X"]),
        ]
    );
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOOP;
    let opped_net = Arc::new(
        users()
            .member("#cs-a", 1000, true, false)
            .member("#cs-a", 1, true, false)
            .build(),
    );
    deliver(&mut m, &ctx, &opped_net, opped(ME, None), 2).await;
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "-o", &["alice"])]
    );
}

/// T10 (cservice.cc 2489-2502): the reop timer runs `doTheRightThing` on each channel X is on without op, and arms
/// itself again.
#[tokio::test]
async fn the_reop_timer() {
    let net = users()
        .member("#cs-a", 1000, false, false)
        .member("#cs-b", 1000, true, false)
        .member("#unreg", 1000, false, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("reop", "", net).await else {
        return;
    };
    for name in ["#cs-a", "#cs-b"] {
        let id = chan(&m, name);
        m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    }
    m.arm_reop(&ctx).unwrap();
    let timer = m.reop_timer.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: timer }, 1).await;
    assert_eq!(
        acts(&log).await,
        [
            mode(Source::Server, "#cs-a", "+R", &[]),
            mode(Source::Server, "#cs-a", "+o", &["X"]),
        ]
    );
    assert!(m.reop_timer.is_some_and(|t| t != timer));
}

/// T6 (cservice.cc 2459-2477): a channel unused for `part_idle_chan` is parted, its AUTOJOIN cleared in the database
/// and the cache, a channellog row 11 written; a SPECIAL channel, one X is not in and one used since are kept.
#[tokio::test]
async fn the_idle_part() {
    let setup = format!(
        "UPDATE channels SET flags = {} WHERE name IN ('#cs-a', '#cs-b', '#coder-com')",
        AUTOJOIN
    );
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-b", 1000, true, false)
        .build();
    let Some((mut m, ctx, log, net, db)) = started("idle_part", &setup, net).await else {
        return;
    };
    let idle = i64::try_from(m.config.part_idle_chan.as_secs()).unwrap();
    let (a, b, coder) = (chan(&m, "#cs-a"), chan(&m, "#cs-b"), chan(&m, "#coder-com"));
    for (id, used) in [(a, NOW - idle), (b, NOW - idle + 1), (coder, NOW - idle)] {
        let c = m.cache.channel_mut(id).unwrap();
        c.rt.in_chan = true;
        c.rt.last_used = used;
    }
    m.cache.channel_mut(coder).unwrap().record.flags |= channel_flags::F_SPECIAL;
    m.join_count = 3;
    let _ = crate::testkit::logged();
    m.part_idle_channels(&ctx, &net, NOW).await;
    assert_eq!(
        acts(&log).await,
        [Action::Part {
            session: ME,
            channel: "#cs-a".into(),
            reason: IDLE_PART_REASON.into(),
        }]
    );
    assert!(!m.cache.channel(a).unwrap().rt.in_chan);
    assert!(!m.cache.channel(a).unwrap().record.has(AUTOJOIN));
    assert!(m.cache.channel(b).unwrap().rt.in_chan && m.cache.channel(coder).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), 2);
    let flags: (i32,) = sqlx::query_as("SELECT flags FROM channels WHERE name = '#cs-a'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(flags.0, 0);
    let row: (i32, i16, String) =
        sqlx::query_as("SELECT ts, event, message FROM channellog WHERE channelid = $1")
            .bind(a)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            i32::try_from(NOW).unwrap(),
            11,
            "[X]: X!cservice@undernet.org (Not Logged In) ".into()
        )
    );
    assert!(
        crate::testkit::logged()
            .iter()
            .any(|(_, t)| t == "I've just left #cs-a because its too quiet.")
    );
    // A last use in the future is no time.
    m.cache.channel_mut(b).unwrap().rt.last_used = NOW + 5;
    m.part_idle_channels(&ctx, &net, NOW + idle - 6).await;
    assert_eq!(acts(&log).await, []);
}

/// T4: a notified change of the description, the url or the AUTOTOPIC bit sets the topic; X's own AUTOJOIN write, a
/// change of another flag and a reconcile do not.
#[tokio::test]
async fn the_web_sets_the_auto_topic() {
    let setup = format!(
        "UPDATE channels SET flags = {} WHERE name = '#cs-a'",
        channel_flags::F_AUTOTOPIC
    );
    let net = users().member("#cs-a", 1000, true, false).build();
    let Some((mut m, ctx, log, net, db)) = started("web_topic", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    let keys = BTreeSet::from([Key::Channel(id)]);
    for sql in [
        "UPDATE channels SET description = 'New' WHERE name = '#cs-a'",
        "UPDATE channels SET url = '' WHERE name = '#cs-a'",
    ] {
        sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        m.reload(&ctx, &net, keys.clone()).await;
    }
    assert_eq!(
        acts(&log).await,
        [
            topic("#cs-a", "New ( http://example.test/a )"),
            topic("#cs-a", "New"),
        ]
    );
    let set = |f: u32| format!("UPDATE channels SET flags = {f} WHERE name = '#cs-a'");
    for sql in [
        set(channel_flags::F_AUTOTOPIC | AUTOJOIN),
        set(channel_flags::F_AUTOTOPIC | AUTOJOIN | channel_flags::F_NOOP),
        set(0),
    ] {
        sqlx::raw_sql(&sql).execute(&db.pool).await.unwrap();
        m.reload(&ctx, &net, keys.clone()).await;
    }
    assert_eq!(acts(&log).await, []);
    sqlx::raw_sql(&set(channel_flags::F_AUTOTOPIC))
        .execute(&db.pool)
        .await
        .unwrap();
    m.reload(&ctx, &net, keys.clone()).await;
    assert_eq!(acts(&log).await, [topic("#cs-a", "New")]);
    sqlx::raw_sql("UPDATE channels SET description = 'Other' WHERE name = '#cs-a'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(acts(&log).await, []);
}

/// The `last_used` of `#cs-a` after a message in it, for an X configured with `cfg`.
async fn last_used_after_a_channel_message(test: &str, cfg: &str) -> Option<i64> {
    let net = Arc::new(users().member("#cs-a", 1000, true, false).build());
    let (mut m, ctx, _log, net, _db) =
        module_started_on(test, cfg, "", net, |_: &Action| Outcome::Confirmed).await?;
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.last_used = 5;
    let mut msg = crate::testkit::privmsg(ALICE, "hello", false);
    msg.target = rustworld_mesh::InboundTarget::Channel("#CS-A".into());
    deliver(&mut m, &ctx, &net, NetEvent::Message(msg), 1).await;
    Some(m.cache.channel(id).unwrap().rt.last_used)
}

/// T5: a message in a channel marks it used, for an X that is not deaf.
#[tokio::test]
async fn a_channel_message_marks_the_channel_used() {
    if let Some(used) =
        last_used_after_a_channel_message("chan_message", "umodes = \"+ik\"\n").await
    {
        assert!(used > 5);
    }
}

/// A deaf X (the default `+idk`) never receives a channel message in GNUWorld, so none marks the channel used.
#[tokio::test]
async fn a_channel_message_marks_nothing_for_a_deaf_x() {
    if let Some(used) = last_used_after_a_channel_message("chan_message_deaf", "").await {
        assert_eq!(used, 5);
    }
}

mod fixes;
mod sweep;
