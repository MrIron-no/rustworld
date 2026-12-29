//! SET's channel manager options against GNUWorld (SETCommand.cc 885-997, 1304-1630), on the seeded database with
//! phase 6's users ([`crate::commands::acltest`]) and phase 5's network ([`crate::commands::chantest`]): X in `#cs-a`
//! with alice opped, bob, carol voiced and dave (`+k`) opped; alice (500 on `#cs-a`) the sender, her level set by each
//! test. Every reply is checked with its return value (the command counter), every write in the row and the cache.

use std::collections::BTreeSet;
use std::sync::Arc;

use rustworld_core::Ctx;
use rustworld_core::ctx::HostLog;
use rustworld_mesh::{Action, Outcome, Source, State};
use sqlx::PgPool;

use crate::Cservice;
use crate::cache::Key;
use crate::cache::records::channel_flags;
use crate::commands::acltest::{ERIN, SETUP};
use crate::commands::chantest::{mode, network, network_state, notice, run, started_on};
use crate::store::testdb::TestDb;
use crate::testkit::{ALICE, ME, logged, user_id};

/// `insuf_access` (3) as the seeded English row has it.
const INSUF: &str = "Sorry, you have insufficient access to perform that command";

/// Each option with its level (levels.h 111-131) and whether its refusal counts as a success.
const LEVELS: [(&str, i32, bool); 10] = [
    ("OPLOG", 500, true),
    ("NOOP", 500, true),
    ("STRICTOP", 500, true),
    ("AUTOJOIN", 500, true),
    ("AUTOTOPIC", 450, true),
    ("USERFLAGS", 450, false),
    ("MODE", 450, true),
    ("DESCRIPTION", 450, true),
    ("DESC", 450, true),
    ("URL", 450, true),
];

/// The module started on `net` with phase 6's users and `setup`, every act confirmed.
async fn mgr_started_on(
    test: &str,
    setup: &str,
    net: Arc<State>,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    let setup = format!("{SETUP} {setup}");
    started_on(test, &setup, net, |_: &Action| Outcome::Confirmed).await
}

/// [`mgr_started_on`] the network with X in `#cs-a` and opped.
async fn mgr_started(
    test: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    mgr_started_on(test, setup, network(true, true)).await
}

/// alice's level on `#cs-a` set to `access` in the cache.
fn alice_at(m: &mut Cservice, id: i32, access: i32) {
    let alice = user_id(m, "alice");
    m.cache.level_mut(alice, id).unwrap().record.access = access;
}

/// `flags`, `description`, `url`, `channel_mode`, `userflags` of `#cs-a` in the database.
type Row = (i32, String, String, String, i16);

async fn chan_row(pool: &PgPool) -> Row {
    sqlx::query_as(
        "SELECT flags, COALESCE(description, ''), COALESCE(url, ''), COALESCE(channel_mode, ''), \
         COALESCE(userflags, 0::int2) FROM channels WHERE name = '#cs-a'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `#cs-a`'s cached flags.
fn cached(m: &Cservice, id: i32) -> u32 {
    m.cache.channel(id).unwrap().record.flags
}

/// X's topic on `#cs-a`.
fn topic(text: &str) -> Action {
    Action::Topic {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        text: text.into(),
    }
}

/// The NOTIFY echo of `#cs-a`'s row: reloaded as a notified key; the acts it sent.
async fn echo(m: &mut Cservice, ctx: &Ctx, log: &HostLog, net: &State, id: i32) -> Vec<Action> {
    let _ = log.take().await;
    let keys: BTreeSet<Key> = std::iter::once(Key::Channel(id)).collect();
    m.reload(ctx, net, keys).await;
    log.take().await.0
}

/// AUTOTOPIC set on `#cs-a` by the web, the cache following (its topic dropped).
async fn autotopic_on(
    m: &mut Cservice,
    ctx: &Ctx,
    log: &HostLog,
    net: &State,
    pool: &PgPool,
    id: i32,
) {
    sqlx::query("UPDATE channels SET flags = flags | $1 WHERE id = $2")
        .bind(channel_flags::F_AUTOTOPIC as i32)
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let _ = echo(m, ctx, log, net, id).await;
    assert_ne!(cached(m, id) & channel_flags::F_AUTOTOPIC, 0);
}

/// SETCommand.cc 885-1630: each option one below its level is `insuf_access` (3), true but USERFLAGS' (false, 1376),
/// with nothing written; at its level it is not refused.
#[tokio::test]
async fn each_option_at_its_level() {
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_levels", "").await else {
        return;
    };
    for (option, level, counted) in LEVELS {
        let before = chan_row(&db.pool).await;
        alice_at(&mut m, id, level - 1);
        let text = format!("SET #cs-a {} on", option.to_ascii_lowercase());
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &text).await,
            (counted, vec![notice(ALICE, INSUF)]),
            "{option} at {}",
            level - 1
        );
        assert_eq!(chan_row(&db.pool).await, before, "{option}");
        alice_at(&mut m, id, level);
        let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, &text).await;
        assert!(!acts.contains(&notice(ALICE, INSUF)), "{option} at {level}");
    }
}

/// cservice.cc 1936-1974 (`getEffectiveAccessLevel`): a forced level counts before the channel's suspension, so a
/// user with no access forced to 500 sets OPLOG; on a suspended channel alice's 500 is 0 (`insuf_access`) while the
/// forced user still passes.
#[tokio::test]
async fn a_forced_sender_and_a_suspended_channel() {
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_forced", "").await else {
        return;
    };
    let dan = user_id(&m, "dan");
    assert!(m.cache.bind(ERIN, dan, 1));
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(dan, (500, "dan".into()));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a OPLOG ON").await,
        (true, vec![notice(ERIN, "OPLOG for #cs-a is ON")])
    );
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_SUSPEND;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a OPLOG OFF").await,
        (true, vec![notice(ALICE, INSUF)])
    );
    assert_eq!(
        chan_row(&db.pool).await.0 as u32 & channel_flags::F_OPLOG,
        channel_flags::F_OPLOG
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a OPLOG OFF").await,
        (true, vec![notice(ERIN, "OPLOG for #cs-a is OFF")])
    );
}

/// SETCommand.cc 885-997, 1304-1330: OPLOG, NOOP, STRICTOP and AUTOTOPIC with X in `#cs-a` but not opped (so no deop)
/// and no description (so the auto-topic is empty): ON sets the flag in the row and the cache and answers
/// `set_cmd_status` (98) with the option upper and the registered name; another value and none are
/// `set_cmd_syntax_on_off` (99) with nothing written; OFF clears it. All true.
#[tokio::test]
async fn the_flags_on_and_off() {
    let Some((mut m, ctx, log, net, id, db)) =
        mgr_started_on("set_mgr_flags", "", network(true, false)).await
    else {
        return;
    };
    for (option, flag) in [
        ("OPLOG", channel_flags::F_OPLOG),
        ("NOOP", channel_flags::F_NOOP),
        ("STRICTOP", channel_flags::F_STRICTOP),
        ("AUTOTOPIC", channel_flags::F_AUTOTOPIC),
        ("AUTOJOIN", channel_flags::F_AUTOJOIN),
    ] {
        for bad in [" maybe", ""] {
            assert_eq!(
                run(
                    &mut m,
                    &ctx,
                    &log,
                    &net,
                    ALICE,
                    &format!("SET #cs-a {option}{bad}")
                )
                .await,
                (
                    true,
                    vec![notice(
                        ALICE,
                        &format!("value of {option} must be ON or OFF")
                    )]
                ),
                "{option} {bad:?}"
            );
            assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, 0, "{option}");
        }
        let (counted, acts) = run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #CS-A {} on", option.to_ascii_lowercase()),
        )
        .await;
        assert!(counted, "{option}");
        assert!(
            acts.contains(&notice(ALICE, &format!("{option} for #cs-a is ON"))),
            "{option}: {acts:?}"
        );
        assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, flag, "{option}");
        assert_eq!(cached(&m, id) & flag, flag, "{option}");
        let (counted, acts) = run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a {option} OFF"),
        )
        .await;
        assert!(counted, "{option}");
        assert!(
            acts.contains(&notice(ALICE, &format!("{option} for #cs-a is OFF"))),
            "{option}: {acts:?}"
        );
        assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, 0, "{option}");
        assert_eq!(cached(&m, id) & flag, 0, "{option}");
    }
}

/// SETCommand.cc 912-939: NOOP ON deops every op but channel services (`deopAllOnChan`, cservice.cc 4556-4593) when X
/// is in the channel and opped, before the reply; OFF deops nobody; with X out of the channel ON deops nobody.
#[tokio::test]
async fn noop_deops_every_op() {
    let Some((mut m, ctx, log, net, id, _db)) = mgr_started("set_mgr_noop", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a NOOP ON").await,
        (
            true,
            vec![
                mode("-o", &["alice"]),
                notice(ALICE, "NOOP for #cs-a is ON")
            ]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a NOOP OFF").await,
        (true, vec![notice(ALICE, "NOOP for #cs-a is OFF")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a NOOP ON").await,
        (true, vec![notice(ALICE, "NOOP for #cs-a is ON")])
    );
}

/// SETCommand.cc 970-997: STRICTOP ON deops the ops not logged in and those under 100 (`deopAllUnAuthedOnChan`,
/// cservice.cc 4618-4668), never channel services: alice (500) and bob (200) stay, carol at 99 and erin (not logged
/// in) are deopped, before the reply. OFF deops nobody.
#[tokio::test]
async fn strictop_deops_the_unauthenticated() {
    let mut state = network_state(true, true);
    {
        let chan = state.channels.get_mut("#cs-a").unwrap();
        let op = chan.members[&ALICE];
        for s in [crate::testkit::BOB, crate::testkit::CAROL, ERIN] {
            chan.members.insert(s, op);
        }
    }
    let Some((mut m, ctx, log, net, id, _db)) =
        mgr_started_on("set_mgr_strictop", "", Arc::new(state)).await
    else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a STRICTOP ON").await,
        (
            true,
            vec![
                mode("-oo", &["carol", "erin"]),
                notice(ALICE, "STRICTOP for #cs-a is ON")
            ]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a STRICTOP OFF").await,
        (true, vec![notice(ALICE, "STRICTOP for #cs-a is OFF")])
    );
}

/// SETCommand.cc 1304-1330 with cservice.cc 5406-5421: AUTOTOPIC ON sets X's topic `<description> ( <url> )` before
/// the reply, just the description with no url; the echo of the write sets no second topic (V1, T4). OFF sets none.
#[tokio::test]
async fn autotopic_sets_the_topic() {
    let setup = "UPDATE channels SET description = 'The channel', url = 'https://cs.example' WHERE name = '#cs-a';";
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_autotopic", setup).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOTOPIC ON").await,
        (
            true,
            vec![
                topic("The channel ( https://cs.example )"),
                notice(ALICE, "AUTOTOPIC for #cs-a is ON")
            ]
        )
    );
    assert_eq!(
        m.cache.channel(id).unwrap().rt.last_topic,
        crate::testkit::ASK_NOW
    );
    assert_eq!(echo(&mut m, &ctx, &log, &net, id).await, []);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOTOPIC OFF").await,
        (true, vec![notice(ALICE, "AUTOTOPIC for #cs-a is OFF")])
    );
    sqlx::raw_sql("UPDATE channels SET url = '' WHERE name = '#cs-a'")
        .execute(&db.pool)
        .await
        .unwrap();
    let _ = echo(&mut m, &ctx, &log, &net, id).await;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOTOPIC ON").await,
        (
            true,
            vec![
                topic("The channel"),
                notice(ALICE, "AUTOTOPIC for #cs-a is ON")
            ]
        )
    );
}

/// SETCommand.cc 1332-1371 (V8, V13h): AUTOJOIN ON sets the flag, X joins (`in_chan`, the burst join with `+R`, op
/// and the channel TS) and the join count goes up, then the reply; ON again with X in the channel sends no join
/// (server.cc 1474-1479: `JoinChannel` refuses a second join) and counts nothing. OFF
/// answers, then X parts with no reason and the count goes down; OFF again (X out) neither parts nor counts.
#[tokio::test]
async fn autojoin_joins_and_parts() {
    let Some((mut m, ctx, log, net, id, db)) =
        mgr_started_on("set_mgr_autojoin", "", network(false, false)).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.join_count = 0;
    let ts = m.cache.channel(id).unwrap().record.channel_ts;
    let join = Action::BurstJoin {
        session: ME,
        channel: "#cs-a".into(),
        ts: u64::try_from(ts).ok().filter(|t| *t > 0),
        modes: "+R".into(),
        args: Vec::new(),
        op: true,
        voice: false,
    };
    let part = Action::Part {
        session: ME,
        channel: "#cs-a".into(),
        reason: String::new(),
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOJOIN ON").await,
        (true, vec![join, notice(ALICE, "AUTOJOIN for #cs-a is ON")])
    );
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count, 1);
    let joined = network(true, true);
    assert_eq!(
        run(&mut m, &ctx, &log, &joined, ALICE, "SET #cs-a AUTOJOIN ON").await,
        (true, vec![notice(ALICE, "AUTOJOIN for #cs-a is ON")])
    );
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count, 1);
    let f = channel_flags::F_AUTOJOIN;
    assert_eq!(chan_row(&db.pool).await.0 as u32 & f, f);
    assert_eq!(cached(&m, id) & f, f);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOJOIN OFF").await,
        (true, vec![notice(ALICE, "AUTOJOIN for #cs-a is OFF"), part])
    );
    assert!(!m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count, 0);
    assert_eq!(chan_row(&db.pool).await.0 as u32 & f, 0);
    assert_eq!(cached(&m, id) & f, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a AUTOJOIN OFF").await,
        (true, vec![notice(ALICE, "AUTOJOIN for #cs-a is OFF")])
    );
    assert_eq!(m.join_count, 0);
}

/// SETCommand.cc 1373-1429: no value shows the current `userflags` (an unknown one as nothing); `NONE`, `OP`,
/// `VOICE` (any case) and the numbers 0-2 are written and shown by name; any other word (3, the dummy), a number
/// outside 0-2 (`atoi`, an `int`: 99999999999 is 1215752191) or `-1` (not `IsNumeric`) is `userflags_syntax` (100),
/// false, nothing written.
#[tokio::test]
async fn userflags_by_name_or_number() {
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_userflags", "").await else {
        return;
    };
    let shows = |v: &str| {
        (
            true,
            vec![notice(ALICE, &format!("USERFLAGS for #cs-a is {v}"))],
        )
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a USERFLAGS").await,
        shows("NONE")
    );
    for (value, stored, name) in [
        ("op", 1, "OP"),
        ("VOICE", 2, "VOICE"),
        ("NONE", 0, "NONE"),
        ("2", 2, "VOICE"),
        ("0", 0, "NONE"),
        ("1", 1, "OP"),
    ] {
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET #cs-a USERFLAGS {value}")
            )
            .await,
            shows(name),
            "{value}"
        );
        assert_eq!(chan_row(&db.pool).await.4, stored, "{value}");
        assert_eq!(
            m.cache.channel(id).unwrap().record.userflags,
            i32::from(stored)
        );
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a USERFLAGS").await,
            shows(name)
        );
    }
    for value in ["3", "-1", "abc", "99999999999"] {
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET #cs-a USERFLAGS {value}")
            )
            .await,
            (
                false,
                vec![notice(
                    ALICE,
                    "Invalid USERFLAGS setting. Correct values are NONE, OP or VOICE."
                )]
            ),
            "{value}"
        );
        assert_eq!(chan_row(&db.pool).await.4, 1, "{value}");
    }
    m.cache.channel_mut(id).unwrap().record.userflags = 7;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a USERFLAGS").await,
        shows("")
    );
}

/// SETCommand.cc 1459-1496 (V9): the words from 3 on as typed; over 380 bytes is `desc_max_len` (106) with 380, over
/// 300 characters the same with 300 (the column's width); else written, `desc_status` (108) or, empty, `desc_cleared`
/// (107). DESC is the same. Without AUTOTOPIC no topic; with it one topic after the reply, none from the echo.
#[tokio::test]
async fn description_and_its_lengths() {
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_desc", "").await else {
        return;
    };
    let max = |n: i32| {
        (
            true,
            vec![notice(
                ALICE,
                &format!("The DESCRIPTION can be a maximum of {n} chars!"),
            )],
        )
    };
    let a300 = "a".repeat(300);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a DESC {a300}")
        )
        .await,
        (
            true,
            vec![notice(ALICE, &format!("DESCRIPTION for #cs-a is: {a300}"))]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, a300);
    assert_eq!(m.cache.channel(id).unwrap().record.description, a300);
    let a301 = "a".repeat(301);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a DESCRIPTION {a301}")
        )
        .await,
        max(300)
    );
    let a380 = "a".repeat(380);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a DESCRIPTION {a380}")
        )
        .await,
        max(300)
    );
    let a381 = "a".repeat(381);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a DESCRIPTION {a381}")
        )
        .await,
        max(380)
    );
    // 190 two-byte characters are 380 bytes: accepted; 191 are 382 bytes.
    let e190 = "é".repeat(190);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a desc {e190}")
        )
        .await,
        (
            true,
            vec![notice(ALICE, &format!("DESCRIPTION for #cs-a is: {e190}"))]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, e190);
    let e191 = "é".repeat(191);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a desc {e191}")
        )
        .await,
        max(380)
    );
    assert_eq!(chan_row(&db.pool).await.1, e190);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a DESC").await,
        (
            true,
            vec![notice(ALICE, "DESCRIPTION for #cs-a is cleared.")]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, "");
    autotopic_on(&mut m, &ctx, &log, &net, &db.pool, id).await;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "SET #cs-a DESC A  100%  channel"
        )
        .await,
        (
            true,
            vec![
                notice(ALICE, "DESCRIPTION for #cs-a is: A 100% channel"),
                topic("A 100% channel ( http://example.test/a )")
            ]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, "A 100% channel");
    assert_eq!(echo(&mut m, &ctx, &log, &net, id).await, []);
}

/// SETCommand.cc 1498-1535: over 128 bytes is `url_max_len` (109) with 128; else written, `url_status` (111) or,
/// empty, `url_cleared` (110); with AUTOTOPIC the topic follows, once.
#[tokio::test]
async fn url_and_its_length() {
    let setup = "UPDATE channels SET description = 'Desc' WHERE name = '#cs-a';";
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_url", setup).await else {
        return;
    };
    let u128 = "u".repeat(128);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a URL {u128}")
        )
        .await,
        (
            true,
            vec![notice(ALICE, &format!("URL for #cs-a is: {u128}"))]
        )
    );
    assert_eq!(chan_row(&db.pool).await.2, u128);
    assert_eq!(m.cache.channel(id).unwrap().record.url, u128);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a URL {u128}u")
        )
        .await,
        (
            true,
            vec![notice(ALICE, "The URL can be a maximum of 128 chars!")]
        )
    );
    assert_eq!(chan_row(&db.pool).await.2, u128);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a URL").await,
        (true, vec![notice(ALICE, "URL for #cs-a is cleared.")])
    );
    assert_eq!(chan_row(&db.pool).await.2, "");
    autotopic_on(&mut m, &ctx, &log, &net, &db.pool, id).await;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "SET #cs-a URL https://x.example"
        )
        .await,
        (
            true,
            vec![
                notice(ALICE, "URL for #cs-a is: https://x.example"),
                topic("Desc ( https://x.example )")
            ]
        )
    );
    assert_eq!(echo(&mut m, &ctx, &log, &net, id).await, []);
}

/// The network with `#cs-a`'s modes set by `f`.
fn moded(f: impl FnOnce(&mut rustworld_mesh::ChannelModes)) -> Arc<State> {
    let mut state = network_state(true, true);
    f(&mut state.channels.get_mut("#cs-a").unwrap().modes);
    Arc::new(state)
}

/// SETCommand.cc 1602-1630 (V13c, V10): the channel not on the network is `no_such_chan` (116) with word 1 as typed,
/// false; else the network channel's modes (`getModeString`) are written to `channel_mode` and shown in
/// `set_cmd_status` (98).
#[tokio::test]
async fn mode_stores_the_channels_modes() {
    let Some((mut m, ctx, log, _net, id, db)) =
        mgr_started_on("set_mgr_mode", "", network(true, true)).await
    else {
        return;
    };
    let empty = Arc::new(rustworld_mesh::testkit::StateBuilder::new().build());
    assert_eq!(
        run(&mut m, &ctx, &log, &empty, ALICE, "SET #CS-a MODE").await,
        (
            false,
            vec![notice(ALICE, "Can't locate channel #CS-a on the network!")]
        )
    );
    let net = moded(|md| {
        md.topic_ops = true;
        md.no_external = true;
        md.key = Some("key".into());
    });
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a MODE").await,
        (true, vec![notice(ALICE, "MODE for #cs-a is +tnk key ")])
    );
    assert_eq!(chan_row(&db.pool).await.3, "+tnk key ");
    assert_eq!(
        m.cache.channel(id).unwrap().record.channel_mode,
        "+tnk key "
    );
    // FLOATLIM: the limit is not stored (`stripModes(tempModes, "l")`).
    let net = moded(|md| {
        md.no_external = true;
        md.limit = Some(50);
    });
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a MODE").await,
        (true, vec![notice(ALICE, "MODE for #cs-a is +nl 50")])
    );
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_FLOATLIM;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a MODE").await,
        (true, vec![notice(ALICE, "MODE for #cs-a is +n")])
    );
    assert_eq!(chan_row(&db.pool).await.3, "+n");
    m.cache.channel_mut(id).unwrap().record.flags &= !channel_flags::F_FLOATLIM;
    // The longest string `mode_string` makes: 52 characters (V10), stored and cached on the widened column.
    let key = "k".repeat(23);
    let net = moded(|md| {
        md.topic_ops = true;
        md.no_external = true;
        md.secret = true;
        md.private = true;
        md.moderated = true;
        md.invite_only = true;
        md.reg_only = true;
        md.registered = true;
        md.del_joins = true;
        md.no_colour = true;
        md.no_ctcp = true;
        md.no_part_msgs = true;
        md.moderate_noreg = true;
        md.tls_only = true;
        md.key = Some(key.clone());
        md.limit = Some(4_294_967_295);
    });
    let longest = format!("+tnspmirRDcCuMZkl {key} 4294967295");
    assert_eq!(longest.len(), 52);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a MODE").await,
        (
            true,
            vec![notice(ALICE, &format!("MODE for #cs-a is {longest}"))]
        )
    );
    assert_eq!(chan_row(&db.pool).await.3, longest);
    assert_eq!(m.cache.channel(id).unwrap().record.channel_mode, longest);
    // A database still at VARCHAR(26): the write fails (logged at ERROR), the reply is GNUWorld's, the cache unchanged.
    sqlx::raw_sql(
        "UPDATE channels SET channel_mode = '+n' WHERE name = '#cs-a'; \
         ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(26)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let _ = echo(&mut m, &ctx, &log, &net, id).await;
    let _ = logged();
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a MODE").await,
        (
            true,
            vec![notice(ALICE, &format!("MODE for #cs-a is {longest}"))]
        )
    );
    assert!(
        logged()
            .iter()
            .any(|(_, t)| t.contains("channel_mode") && t.contains(&format!("channel {id}"))),
        "the failed write logged"
    );
    assert_eq!(chan_row(&db.pool).await.3, "+n");
    assert_eq!(m.cache.channel(id).unwrap().record.channel_mode, "+n");
}

/// A DESCRIPTION the database refuses (here a column narrowed to `VARCHAR(10)`): the write fails (logged), the reply
/// is still GNUWorld's echo (U3), the row and the cache keep the old description, and no topic is set.
#[tokio::test]
async fn a_failed_description_write() {
    let setup = "UPDATE channels SET description = 'old' WHERE name = '#cs-a';";
    let Some((mut m, ctx, log, net, id, db)) = mgr_started("set_mgr_desc_fail", setup).await else {
        return;
    };
    sqlx::raw_sql(
        "ALTER TABLE channels ALTER COLUMN description TYPE VARCHAR(10) USING left(description, 10)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let _ = logged();
    let long = "a much longer description";
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET #cs-a DESC {long}")
        )
        .await,
        (
            true,
            vec![notice(ALICE, &format!("DESCRIPTION for #cs-a is: {long}"))]
        )
    );
    assert!(
        logged()
            .iter()
            .any(|(_, t)| t.contains("description") && t.contains(&format!("channel {id}"))),
        "the failed write logged"
    );
    assert_eq!(chan_row(&db.pool).await.1, "old");
    assert_eq!(m.cache.channel(id).unwrap().record.description, "old");
}

/// SETCommand.cc 998-1303, 1431-1457, 1661-2027 (V2): phase 9's options, and any other name, are `mode_invalid`
/// (117), true, for a channel manager too.
#[tokio::test]
async fn phase_9_options_are_unknown() {
    let Some((mut m, ctx, log, net, _id, _db)) = mgr_started("set_mgr_phase9", "").await else {
        return;
    };
    for option in [
        "FLOODPRO",
        "FLOODPROGLINE",
        "MSGFLOOD",
        "MESSAGEFLOOD",
        "PRIVMSGFLOOD",
        "NOTICEFLOOD",
        "CTCPFLOOD",
        "FLOODPERIOD",
        "FLOODPRD",
        "REPEATFLOOD",
        "REPFLOOD",
        "MASSDEOPPRO",
        "NOTAKE",
        "TAKEREVENGE",
        "JOINLIM",
        "JOINMAX",
        "JOINMODE",
        "JOINPERIOD",
        "FLOATLIM",
        "FLOATMARGIN",
        "FLOATPERIOD",
        "FLOATGRACE",
        "FLOATMAX",
        "KEYWORDS",
        "NOVOICE",
        "WELCOME",
    ] {
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET #cs-a {option} 1")
            )
            .await,
            (true, vec![notice(ALICE, "ERROR: Invalid channel setting.")]),
            "{option}"
        );
    }
}
