//! JOIN and PART against GNUWorld (JOINCommand.cc, PARTCommand.cc), on the seeded database: `#cs-a` with alice 500,
//! bob 200, carol 100 and Admin 75.

use rustworld_mesh::Action;
use sqlx::PgPool;

use crate::cache::records::channel_flags;
use crate::commands::chantest::{network, notice, run, started};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, ASK_NOW, BOB, CAROL, ME, user_id};

/// X's join of `#cs-a` with `+R`, its TS `ts` and op.
fn joined(ts: Option<u64>) -> Action {
    Action::BurstJoin {
        session: ME,
        channel: "#cs-a".into(),
        ts,
        modes: "+R".into(),
        args: Vec::new(),
        op: true,
        voice: false,
    }
}

/// X's part of `#cs-a` with `reason`.
fn parted(reason: &str) -> Action {
    Action::Part {
        session: ME,
        channel: "#cs-a".into(),
        reason: reason.into(),
    }
}

/// The `channellog` rows of `#cs-a` (`id`): time, event, message.
async fn channellog(pool: &PgPool, id: i32) -> Vec<(i32, i16, String)> {
    sqlx::query_as("SELECT ts, event, message FROM channellog WHERE channelid = $1 ORDER BY ts, event, message")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// JOINCommand.cc 41-92 in order: the usage (true), not logged in, not registered (7, as typed), access below 450
/// (3) before X's presence, X already in it (167); then the `EV_JOIN` row, `in_chan`, X's join with `+R`, the
/// channel's TS and op, and the join count (true). The channel looked up is marked used.
#[tokio::test]
async fn join_in_order() {
    let Some((mut m, ctx, log, net, id, db)) = started("join_order", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "JOIN").await,
        (true, vec![notice(ALICE, "SYNTAX: JOIN <#channel>")])
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "JOIN #cs-a").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "JOIN #Nope").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #Nope doesn't appear to be registered"
            )]
        )
    );
    // Access is checked before X's presence: bob (200) is refused for access while X is in the channel.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "JOIN #cs-a").await,
        (
            false,
            vec![notice(
                BOB,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache
        .level_mut(user_id(&m, "bob"), id)
        .unwrap()
        .record
        .access = 449;
    assert!(!run(&mut m, &ctx, &log, &net, BOB, "JOIN #cs-a").await.0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "JOIN #cs-a").await,
        (false, vec![notice(ALICE, "I'm already in that channel!")])
    );
    assert!(channellog(&db.pool, id).await.is_empty());
    m.cache
        .level_mut(user_id(&m, "bob"), id)
        .unwrap()
        .record
        .access = 450;
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.cache.channel_mut(id).unwrap().record.channel_ts = 1234;
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    let count = m.join_count();
    let out = network(false, false);
    assert_eq!(
        run(&mut m, &ctx, &log, &out, BOB, "JOIN #CS-A").await,
        (true, vec![joined(Some(1234))])
    );
    let c = m.cache.channel(id).unwrap();
    assert!(c.rt.in_chan);
    assert_eq!(c.rt.last_used, ASK_NOW);
    assert_eq!(m.join_count(), count + 1);
    assert_eq!(
        channellog(&db.pool, id).await,
        [(
            i32::try_from(ASK_NOW).unwrap(),
            2,
            "[X]: bob!bob@oper.example (bob) ".into()
        )]
    );
}

/// JOINCommand.cc 89: a channel TS of 0 joins with the channel's own TS.
#[tokio::test]
async fn join_without_a_channel_ts() {
    let Some((mut m, ctx, log, _net, id, _db)) = started("join_no_ts", "").await else {
        return;
    };
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.cache.channel_mut(id).unwrap().record.channel_ts = 0;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &network(false, false),
            ALICE,
            "JOIN #cs-a"
        )
        .await,
        (true, vec![joined(None)])
    );
}

/// JOINCommand.cc 81-89 with X not `in_chan` but a member of the network channel: the `EV_JOIN` row, `in_chan` and
/// the join count, but no join (server.cc 1474-1479: `JoinChannel` refuses a second join); true.
#[tokio::test]
async fn join_with_x_already_a_member() {
    let Some((mut m, ctx, log, net, id, db)) = started("join_member", "").await else {
        return;
    };
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    let count = m.join_count();
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "JOIN #cs-a").await,
        (true, vec![])
    );
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), count + 1);
    assert_eq!(channellog(&db.pool, id).await.len(), 1);
}

/// PARTCommand.cc 42-80 in order: the usage (true), not logged in, not registered (7, as typed), X not in it (18)
/// before access, access below 500 (3).
#[tokio::test]
async fn part_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, db)) = started("part_refusals", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "PART").await,
        (true, vec![notice(ALICE, "SYNTAX: PART <#channel>")])
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "PART #cs-a").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "PART #Nope").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #Nope doesn't appear to be registered"
            )]
        )
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    // X's presence is checked before access: bob (200) is told X is not there.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "PART #cs-a").await,
        (false, vec![notice(BOB, "I'm not in that channel!")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    m.cache
        .level_mut(user_id(&m, "bob"), id)
        .unwrap()
        .record
        .access = 499;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "PART #cs-a").await,
        (
            false,
            vec![notice(
                BOB,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert!(channellog(&db.pool, id).await.is_empty());
}

/// PARTCommand.cc 83-102: `in_chan` cleared and the join count down, then for a user with access the `EV_PART` row
/// with an empty message and the reason "At the request of <user>"; for a forced admin the reason "At the request
/// of a CService Administrator" and the row `[CS-ADMIN]`. AUTOJOIN stays set, in the cache and the database (T7).
#[tokio::test]
async fn part_normal_and_forced() {
    let setup = format!(
        "UPDATE channels SET flags = flags | {} WHERE name = '#cs-a';",
        channel_flags::F_AUTOJOIN
    );
    let Some((mut m, ctx, log, net, id, db)) = started("part_forms", &setup).await else {
        return;
    };
    let count = m.join_count();
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "PART #cs-a").await,
        (true, vec![parted("At the request of alice")])
    );
    assert!(!m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), count - 1);
    let carol = user_id(&m, "carol");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(carol, (500, "carol".into()));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "PART #cs-a").await,
        (
            true,
            vec![parted("At the request of a CService Administrator")]
        )
    );
    assert!(!m.cache.channel(id).unwrap().rt.in_chan);
    let at = i32::try_from(ASK_NOW).unwrap();
    assert_eq!(
        channellog(&db.pool, id).await,
        [
            (at, 3, "[X]: alice!~al@host.example (alice) ".into()),
            (
                at,
                3,
                "[X]: carol!ca@carolacct.users.undernet.org (carol) [CS-ADMIN]".into()
            ),
        ]
    );
    assert!(
        m.cache
            .channel(id)
            .unwrap()
            .record
            .has(channel_flags::F_AUTOJOIN)
    );
    let flags: i32 = sqlx::query_scalar("SELECT flags FROM channels WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_ne!(u32::try_from(flags).unwrap() & channel_flags::F_AUTOJOIN, 0);
}
