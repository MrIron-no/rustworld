//! The login's auto-op, auto-voice and auto-invite (cservice.cc 8563-8685) against GNUWorld, on the seeded database:
//! `#cs-a` with alice 500 (AUTOOP), bob 200 (AUTOOP), carol 100 (AUTOVOICE) and Admin 75; `#cs-b` with bob 500
//! (AUTOOP), alice 100 (AUTOOP) and carol 50, not on the network.

use std::sync::Arc;

use rustworld_core::ConnectKind;
use rustworld_core::ctx::HostLog;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, SessionId, Source, State};

use crate::Cservice;
use crate::cache::load::{Key, Row};
use crate::cache::records::{Ban, channel_flags, level_flags};
use crate::commands::chantest::{mode, notice, started_on};
use crate::store::testdb::TestDb;
use crate::testkit::{ALICE, ASK_NOW, BOB, CAROL, ME, user_id};
use rustworld_core::Ctx;

/// The time of the tests.
const NOW: i64 = ASK_NOW;

/// The network: X (`+k`, opped when `x_op`, left out when `x_in` is false) on `#cs-a` with alice opped, carol voiced
/// when `carol_voiced`, and bob when `bob_in`; bob's client carries the account `bob`.
fn net(x_in: bool, x_op: bool, bob_in: bool, carol_voiced: bool) -> Arc<State> {
    let mut b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .user(2, "bob", "bob", "oper.example", "192.0.2.1")
        .account(2, "bob", 2, 0)
        .user(3, "carol", "ca", "real.example", "192.0.2.9");
    if x_in {
        b = b.member("#cs-a", 1000, x_op, false);
    }
    if bob_in {
        b = b.member("#cs-a", 2, false, false);
    }
    Arc::new(
        b.member("#cs-a", 1, true, false)
            .member("#cs-a", 3, false, carol_voiced)
            .build(),
    )
}

/// The module started on `net`, X in `#cs-a` (`in_chan`), every act confirmed.
async fn on(
    test: &str,
    net: Arc<State>,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    started_on(test, "", net, |_: &Action| Outcome::Confirmed).await
}

/// The hook for `session` (its user `name`) at [`NOW`]: the acts it sent.
async fn hook(
    m: &mut Cservice,
    ctx: &Ctx,
    log: &HostLog,
    net: &State,
    session: SessionId,
    name: &str,
) -> Vec<Action> {
    let _ = log.take().await;
    let user = user_id(m, name);
    m.auto_modes_at_login(ctx, net, session, user, NOW);
    log.take().await.0
}

/// X's invite of `to` to `#cs-a`.
fn invited(to: SessionId) -> Action {
    Action::Invite {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        target: to,
    }
}

/// 8650-8680: AUTOOP ops a member not opped, AUTOVOICE voices a member not voiced, AUTOOP wins over AUTOVOICE, and a
/// member already opped or voiced gets nothing. Each channel looked up is marked used.
#[tokio::test]
async fn auto_op_and_auto_voice() {
    let Some((mut m, ctx, log, net, id, _db)) =
        on("login_automode", net(true, true, true, false)).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    assert_eq!(
        hook(&mut m, &ctx, &log, &net, BOB, "bob").await,
        [mode("+o", &["bob"])]
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, NOW);
    assert_eq!(hook(&mut m, &ctx, &log, &net, ALICE, "alice").await, []);
    assert_eq!(
        hook(&mut m, &ctx, &log, &net, CAROL, "carol").await,
        [mode("+v", &["carol"])]
    );
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.flags =
        level_flags::F_AUTOOP | level_flags::F_AUTOVOICE;
    assert_eq!(
        hook(&mut m, &ctx, &log, &net, BOB, "bob").await,
        [mode("+o", &["bob"])]
    );
    // An opped member with AUTOOP and AUTOVOICE is not voiced: the AUTOVOICE branch is the else of AUTOOP.
    m.cache
        .level_mut(user_id(&m, "alice"), id)
        .unwrap()
        .record
        .flags = level_flags::F_AUTOOP | level_flags::F_AUTOVOICE;
    assert_eq!(hook(&mut m, &ctx, &log, &net, ALICE, "alice").await, []);
    let voiced = net_with_carol_voiced();
    assert_eq!(hook(&mut m, &ctx, &log, &voiced, CAROL, "carol").await, []);
}

/// [`net`] with carol voiced.
fn net_with_carol_voiced() -> Arc<State> {
    net(true, true, true, true)
}

/// 8601-8642: no AUTOOP, AUTOVOICE or AUTOINVITE, a suspended channel, X not in it (`in_chan`), X not on the network
/// channel, X not opped and a suspended level (`suspend_expires > now`) each skip the channel; a level suspended
/// until now does not.
#[tokio::test]
async fn each_skip() {
    let Some((mut m, ctx, log, n, id, _db)) =
        on("login_automode_skip", net(true, true, true, false)).await
    else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.flags = level_flags::F_PROTECT;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.level_mut(bob, id).unwrap().record.flags = level_flags::F_AUTOOP;
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_SUSPEND;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.channel_mut(id).unwrap().record.flags &= !channel_flags::F_SUSPEND;
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let absent = net(false, false, true, false);
    assert_eq!(hook(&mut m, &ctx, &log, &absent, BOB, "bob").await, []);
    let unopped = net(true, false, true, false);
    assert_eq!(hook(&mut m, &ctx, &log, &unopped, BOB, "bob").await, []);
    m.cache.level_mut(bob, id).unwrap().record.suspend_expires = NOW + 1;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.level_mut(bob, id).unwrap().record.suspend_expires = NOW;
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [mode("+o", &["bob"])]
    );
    // `#cs-b` is not on the network: even an auto-invite there is skipped.
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    m.cache.level_mut(bob, b).unwrap().record.flags = level_flags::F_AUTOINVITE;
    m.cache.level_mut(bob, id).unwrap().record.flags = 0;
    m.cache.channel_mut(b).unwrap().rt.last_used = 0;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    assert_eq!(m.cache.channel(b).unwrap().rt.last_used, NOW);
}

/// T12 (user decision 2026-12-23): the join's rule. NOOP stops AUTOOP but not AUTOVOICE; STRICTOP stops AUTOOP
/// below 100 (GNUWorld's login checks no STRICTOP, 8643); a user with both flags whose AUTOOP is stopped is voiced.
#[tokio::test]
async fn noop_and_strictop() {
    let Some((mut m, ctx, log, n, id, _db)) =
        on("login_automode_noop", net(true, true, true, false)).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_NOOP;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, CAROL, "carol").await,
        [mode("+v", &["carol"])]
    );
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.flags =
        level_flags::F_AUTOOP | level_flags::F_AUTOVOICE;
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [mode("+v", &["bob"])]
    );
    m.cache.channel_mut(id).unwrap().record.flags &= !channel_flags::F_NOOP;
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_STRICTOP;
    m.cache.level_mut(bob, id).unwrap().record.access = 99;
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [mode("+v", &["bob"])]
    );
    m.cache.level_mut(bob, id).unwrap().record.flags = level_flags::F_AUTOOP;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.level_mut(bob, id).unwrap().record.access = 100;
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [mode("+o", &["bob"])]
    );
}

/// 8622-8637: a user not in the channel is invited with AUTOINVITE at an access of 100 or more, as X; a ban at 75 or
/// more refuses it with its notice, one at 74 does not; AUTOOP alone or an access of 99 sends nothing. NOOP does not
/// stop the invite.
#[tokio::test]
async fn auto_invite_and_the_ban_notice() {
    let Some((mut m, ctx, log, n, id, _db)) =
        on("login_autoinvite", net(true, true, false, false)).await
    else {
        return;
    };
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.flags = level_flags::F_AUTOINVITE;
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_NOOP;
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [invited(BOB)]
    );
    m.cache.level_mut(bob, id).unwrap().record.access = 99;
    assert_eq!(hook(&mut m, &ctx, &log, &n, BOB, "bob").await, []);
    m.cache.level_mut(bob, id).unwrap().record.access = 100;
    let ban = |level| Ban {
        id: 1,
        channel_id: id,
        banmask: "*!*@oper.example".into(),
        level,
        ..Default::default()
    };
    let key = Key::Ban {
        id: 1,
        channel_id: id,
    };
    m.cache.apply(&key, Some(Row::Ban(ban(75))));
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [notice(
            BOB,
            "Can't invite you to channel #cs-a, you are banned"
        )]
    );
    m.cache.apply(&key, Some(Row::Ban(ban(74))));
    assert_eq!(
        hook(&mut m, &ctx, &log, &n, BOB, "bob").await,
        [invited(BOB)]
    );
}

/// The hook runs on a real login only: a LOGIN (`doCommonAuth`) and a live connect with an account op bob, a burst
/// (a net heal bringing bob back logged in) binds him and sends nothing.
#[tokio::test]
async fn only_a_real_login_runs_the_hook() {
    let Some((mut m, ctx, log, n, _id, _db)) =
        on("login_automode_heal", net(true, true, true, false)).await
    else {
        return;
    };
    let bob = user_id(&m, "bob");
    let now_ms = u64::try_from(NOW).unwrap() * 1000;
    m.cache.unbind(BOB);
    let _ = log.take().await;
    m.on_user_connected(&ctx, &n, BOB, ConnectKind::Burst, now_ms, NOW)
        .await;
    assert_eq!(m.cache.bound_user(BOB), Some(bob));
    assert_eq!(log.take().await.0, []);
    m.cache.unbind(BOB);
    m.on_user_connected(&ctx, &n, BOB, ConnectKind::Live, now_ms, NOW)
        .await;
    assert!(log.take().await.0.contains(&mode("+o", &["bob"])));
    m.cache.unbind(BOB);
    assert!(m.do_common_auth(&ctx, &n, BOB, bob, NOW, NOW).await);
    assert!(log.take().await.0.contains(&mode("+o", &["bob"])));
}

/// A globally suspended user stops before the hook (8545-8549).
#[tokio::test]
async fn a_suspended_user_gets_no_auto_modes() {
    let Some((mut m, ctx, log, n, _id, _db)) =
        on("login_automode_susp", net(true, true, true, false)).await
    else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.user_mut(bob).unwrap().record.flags |=
        crate::cache::records::user_flags::F_GLOBAL_SUSPEND;
    m.cache.unbind(BOB);
    let _ = log.take().await;
    assert!(m.do_common_auth(&ctx, &n, BOB, bob, NOW, NOW).await);
    assert!(
        !log.take()
            .await
            .0
            .iter()
            .any(|a| matches!(a, Action::Mode { .. }))
    );
}

/// 8554-8561: before the auto-modes, each of the client's channels is looked up (`getChannelRecord(name)`, marked
/// used, T5) and, with X in it, its bans checked (`checkBansOnJoin`, inert until phase 8, T3); a level without
/// auto-modes does not stop the lookup.
#[tokio::test]
async fn the_clients_channels_are_looked_up_for_bans() {
    let Some((mut m, ctx, log, n, id, _db)) =
        on("login_ban_lookup", net(true, true, true, false)).await
    else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.flags = 0;
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    m.cache.unbind(BOB);
    let _ = log.take().await;
    assert!(m.do_common_auth(&ctx, &n, BOB, bob, NOW, NOW).await);
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, NOW);
    assert!(
        !log.take()
            .await
            .0
            .iter()
            .any(|a| matches!(a, Action::Mode { .. }))
    );
}
