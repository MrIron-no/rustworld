//! OP, DEOP, VOICE and DEVOICE against GNUWorld (OPCommand.cc, DEOPCommand.cc, VOICECommand.cc, DEVOICECommand.cc),
//! on the seeded database: `#cs-a` with alice 500, bob 200, carol 100 and Admin 75.

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Outcome, SessionId};
use sqlx::PgPool;

use super::*;
use crate::cache::load::{Key, Row};
use crate::cache::records::Ban;
use crate::commands::common::NOT_LOGGED_IN;
use crate::store::testdb::TestDb;
use crate::testkit::{ADMIN_IPR, ALICE, ASK_NOW, BOB, CAROL, ME, ask, module_started_on, user_id};

/// The network: X (`+k`) on `#cs-a` (opped when `x_op`, left out when `x_in` is false); alice opped there, bob, carol
/// (`+x`, account `carolacct`) voiced, dave (`+k`) opped; erin and gus (`+k`) on the network only; bob in
/// `#coder-com`.
fn network(x_in: bool, x_op: bool) -> Arc<State> {
    let mut b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .user(2, "bob", "bob", "oper.example", "192.0.2.1")
        .user(3, "carol", "ca", "real.example", "192.0.2.9")
        .account(3, "carolacct", 33, 0)
        .umodes(3, "+x")
        .user(4, "dave", "dave", "service.example", "192.0.2.4")
        .umodes(4, "+k")
        .user(5, "erin", "er", "plain.example", "198.51.100.5")
        .user(6, "gus", "gus", "service.example", "192.0.2.6")
        .umodes(6, "+k");
    if x_in {
        b = b.member("#cs-a", 1000, x_op, false);
    }
    Arc::new(
        b.member("#cs-a", 1, true, false)
            .member("#cs-a", 2, false, false)
            .member("#cs-a", 3, false, true)
            .member("#cs-a", 4, true, false)
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// The module on the seeded database after `setup` and on [`network`] with X opped: X in `#cs-a` (`in_chan`), alice,
/// bob and carol logged in as themselves; `#cs-a`'s id.
async fn started(
    test: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    let (mut m, ctx, log, net, db) =
        module_started_on(test, "", setup, network(true, true), |_: &Action| {
            Outcome::Confirmed
        })
        .await?;
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    for (s, name) in [(ALICE, "alice"), (BOB, "bob"), (CAROL, "carol")] {
        let u = user_id(&m, name);
        assert!(m.cache.bind(s, u, 1));
    }
    Some((m, ctx, log, net, id, db))
}

/// `text` from `from` on `net`: whether it succeeded (counted by `totalCommands`) and the acts it sent.
async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    log: &HostLog,
    net: &State,
    from: SessionId,
    text: &str,
) -> (bool, Vec<Action>) {
    let _ = log.take().await;
    let before = m.total_commands;
    ask(m, ctx, net, from, text).await;
    (m.total_commands > before, log.take().await.0)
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

/// X's mode act on `#cs-a`.
fn mode(modes: &str, args: &[&str]) -> Action {
    Action::Mode {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// X's `WALLCHOPS` to `#cs-a`.
fn wallchops(text: &str) -> Action {
    Action::Message {
        source: Source::Pseudo(ME),
        target: MsgTarget::Channel("#cs-a".into()),
        kind: MsgKind::Wallchops,
        text: text.into(),
    }
}

/// The target words: the sender with none, each word, a comma list from the third word with the rest of the line.
#[test]
fn the_target_words() {
    assert_eq!(targets(&["OP", "#c"], "me"), ["me"]);
    assert_eq!(targets(&["OP", "#c", "a", "b"], "me"), ["a", "b"]);
    assert_eq!(targets(&["OP", "#c", "a", "b,c"], "me"), ["a", "b,c"]);
    assert_eq!(targets(&["OP", "#c", "a,b,", "c"], "me"), ["a", "b", " c"]);
    assert_eq!(targets(&["OP", "#c", ",,a,,"], "me"), ["a"]);
}

/// OPCommand.cc 57-136 in order, each refusal returning false: the usage (true), not logged in, a channel not
/// registered (7, the name as given), X not in it (18), access below 100 (3), a channel not on the network (4), X not
/// on the network channel (no word), X not opped (171's default, T12), NOOP (84). The channel is marked used (T5).
#[tokio::test]
async fn op_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, _db)) = started("op_refusals", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP").await,
        (
            true,
            vec![notice(ALICE, "SYNTAX: OP <#channel> [nick] [nick] ..")]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #Nope bob").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #Nope doesn't appear to be registered"
            )]
        )
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #CS-A bob").await,
        (false, vec![notice(ALICE, "I'm not in that channel!")])
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, ASK_NOW);
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "OP #cs-a bob").await,
        (
            false,
            vec![notice(
                CAROL,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 100;
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-b").await,
        (
            false,
            vec![notice(ALICE, "Sorry, the channel #cs-b is empty")]
        )
    );
    let absent = network(false, false);
    assert_eq!(
        run(&mut m, &ctx, &log, &absent, ALICE, "OP #cs-a bob").await,
        (false, vec![])
    );
    let unopped = network(true, false);
    assert_eq!(
        run(&mut m, &ctx, &log, &unopped, ALICE, "OP #cs-a bob").await,
        (false, vec![notice(ALICE, "I'm not opped in #cs-a")])
    );
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOOP;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a bob").await,
        (false, vec![notice(ALICE, "The NOOP flag is set on #cs-a")])
    );
}

/// The levels (100 for OP and DEOP, 25 for VOICE and DEVOICE), DEOP's hard-coded "I'm not opped" in the sender's
/// language too, and VOICE and DEVOICE without X's op (T12).
#[tokio::test]
async fn levels_and_x_not_opped() {
    let Some((mut m, ctx, log, net, id, _db)) = started("op_levels", "").await else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    let insuf = notice(
        CAROL,
        "Sorry, you have insufficient access to perform that command",
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "DEOP #cs-a").await,
        (false, vec![insuf.clone()])
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 24;
    for cmd in ["VOICE #cs-a", "DEVOICE #cs-a"] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, CAROL, cmd).await,
            (false, vec![insuf.clone()])
        );
    }
    m.cache.level_mut(carol, id).unwrap().record.access = 25;
    let unopped = network(true, false);
    m.cache
        .user_mut(user_id(&m, "alice"))
        .unwrap()
        .record
        .language_id = 5;
    assert_eq!(
        run(&mut m, &ctx, &log, &unopped, ALICE, "DEOP #cs-a").await,
        (false, vec![notice(ALICE, "I'm not opped in #cs-a")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &unopped, CAROL, "DEVOICE #cs-a").await,
        (true, vec![mode("-v", &["carol"])])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &unopped, BOB, "VOICE #cs-a").await,
        (true, vec![mode("+v", &["bob"])])
    );
}

/// OPCommand.cc 173-297: a nick not on the network (5, as typed), not on the channel (6), already opped (11); the
/// others opped in one act, each told in English (8) but the sender, a nick named twice once.
#[tokio::test]
async fn op_targets() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("op_targets", "").await else {
        return;
    };
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "OP #cs-a Bob nobody erin carol alice dave BOB",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(BOB, "You're opped by alice (alice) on #cs-a"),
            notice(ALICE, "I don't see nobody anywhere"),
            notice(ALICE, "I can't find erin on channel #cs-a"),
            notice(CAROL, "You're opped by alice (alice) on #cs-a"),
            notice(ALICE, "alice is already opped in #cs-a"),
            notice(ALICE, "dave is already opped in #cs-a"),
            mode("+oo", &["bob", "carol"]),
        ]
    );
    // Nobody kept: nothing sent but the refusals, and still a success.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a").await,
        (true, vec![notice(ALICE, "alice is already opped in #cs-a")])
    );
}

/// OPCommand.cc 199-252: a global suspension, STRICTOP not logged in (85, the nick) and below 100 (86, the user), a ban
/// at 75 or less; a ban above 75 and STRICTOP at 100 let the op through.
#[tokio::test]
async fn op_suspended_strictop_and_banned() {
    let Some((mut m, ctx, log, net, id, _db)) = started("op_strictop", "").await else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.cache.user_mut(carol).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a carol").await,
        (
            true,
            vec![notice(
                ALICE,
                "The user carol (carol) has been suspended by a CService Administrator."
            )]
        )
    );
    m.cache.user_mut(carol).unwrap().record.flags = 0;
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_STRICTOP;
    m.cache.unbind(BOB);
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a bob carol").await,
        (
            true,
            vec![
                notice(
                    ALICE,
                    "The STRICTOP flag is set on #cs-a (and bob isn't authenticated)"
                ),
                notice(
                    ALICE,
                    "The STRICTOP flag is set on #cs-a (and carol has insufficient access)"
                ),
            ]
        )
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 100;
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let ban = |level| Ban {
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
    m.cache.apply(&key, Some(Row::Ban(ban(75))));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a carol").await,
        (
            true,
            vec![notice(ALICE, "carol isn't allowed to be opped on #cs-a")]
        )
    );
    m.cache.apply(&key, Some(Row::Ban(ban(76))));
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_STRICTOP;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a carol").await,
        (
            true,
            vec![
                notice(CAROL, "You're opped by alice (alice) on #cs-a"),
                mode("+o", &["carol"]),
            ]
        )
    );
}

/// DEOPCommand.cc 147-221: not on the network (5), a channel service before the channel check (66), not on the channel
/// (6), not opped (15); the sender deops itself without a notice.
#[tokio::test]
async fn deop_targets() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("deop_targets", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "DEOP #cs-a").await,
        (true, vec![mode("-o", &["alice"])])
    );
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "DEOP #cs-a nobody gus dave erin bob alice ALICE",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "I don't see nobody anywhere"),
            notice(ALICE, "I don't think gus would appreciate that."),
            notice(ALICE, "I don't think dave would appreciate that."),
            notice(ALICE, "I can't find erin on channel #cs-a"),
            notice(ALICE, "bob is not opped in #cs-a"),
            mode("-o", &["alice"]),
        ]
    );
}

/// VOICECommand.cc 112-212 and DEVOICECommand.cc 107-187: already voiced (12), not voiced (16), the comma form from the
/// third word (the rest of the line, a piece with a space a nick nobody has) and commas past the third word in the
/// space form; NOVOICE is never read (T2).
#[tokio::test]
async fn voice_and_devoice_targets() {
    let Some((mut m, ctx, log, net, id, _db)) = started("voice_targets", "").await else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOVOICE;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "VOICE #cs-a bob,carol, erin"
        )
        .await,
        (
            true,
            vec![
                notice(BOB, "You're voiced by alice (alice) on #cs-a"),
                notice(ALICE, "carol is already voiced in #cs-a"),
                notice(ALICE, "I don't see  erin anywhere"),
                mode("+v", &["bob"]),
            ]
        )
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "VOICE #cs-a bob carol,erin"
        )
        .await,
        (
            true,
            vec![
                notice(BOB, "You're voiced by alice (alice) on #cs-a"),
                notice(ALICE, "I don't see carol,erin anywhere"),
                mode("+v", &["bob"]),
            ]
        )
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "DEVOICE #cs-a carol bob erin carol"
        )
        .await,
        (
            true,
            vec![
                notice(CAROL, "You're devoiced by alice (alice) on #cs-a"),
                notice(ALICE, "bob is not voiced in #cs-a"),
                notice(ALICE, "I can't find erin on channel #cs-a"),
                mode("-v", &["carol"]),
            ]
        )
    );
}

/// A target is told in its own language (`getResponse(tmpTargetUser, …)`), one not logged in in English
/// (`getResponse(NULL, …)`); the sender's refusals in the sender's.
#[tokio::test]
async fn target_language() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("op_language", "").await else {
        return;
    };
    m.cache
        .user_mut(user_id(&m, "carol"))
        .unwrap()
        .record
        .language_id = 5;
    m.cache.unbind(BOB);
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a carol bob").await;
    assert_eq!(
        acts,
        [
            notice(CAROL, "Du wurdest von alice (alice) in #cs-a geopt"),
            notice(BOB, "You're opped by alice (alice) on #cs-a"),
            mode("+oo", &["carol", "bob"]),
        ]
    );
    let (_, acts) = run(&mut m, &ctx, &log, &net, CAROL, "DEOP #cs-a alice").await;
    assert_eq!(
        acts,
        [
            notice(ALICE, "You're deopped by carol (carol) on #cs-a"),
            mode("-o", &["alice"]),
        ]
    );
    m.cache
        .user_mut(user_id(&m, "alice"))
        .unwrap()
        .record
        .language_id = 5;
    let german = m.texts().response(Some(5), ALREADY_VOICED, "");
    assert_ne!(german, "%s is already voiced in %s");
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "VOICE #cs-a carol").await;
    assert_eq!(
        acts,
        [notice(
            ALICE,
            &fill(&german, &[Arg::Str("carol"), Arg::Str("#cs-a")])
        )]
    );
}

/// OPLOG: `<nick> (<user>) <verb>: <nicks>` as a `WALLCHOPS` from X after the act, for each command; none when nobody
/// is kept or OPLOG is off.
#[tokio::test]
async fn oplog_as_wallchops() {
    let Some((mut m, ctx, log, net, id, _db)) = started("op_oplog", "").await else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_OPLOG;
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "OP #cs-a bob carol").await;
    assert_eq!(
        acts[2..],
        [
            mode("+oo", &["bob", "carol"]),
            wallchops("alice (alice) opped: bob, carol"),
        ]
    );
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "DEOP #cs-a").await;
    assert_eq!(
        acts,
        [
            mode("-o", &["alice"]),
            wallchops("alice (alice) deopped: alice")
        ]
    );
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "VOICE #cs-a").await;
    assert_eq!(
        acts,
        [
            mode("+v", &["alice"]),
            wallchops("alice (alice) voiced: alice")
        ]
    );
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "DEVOICE #cs-a carol").await;
    assert_eq!(
        acts[1..],
        [
            mode("-v", &["carol"]),
            wallchops("alice (alice) devoiced: carol")
        ]
    );
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "DEVOICE #cs-a bob").await;
    assert_eq!(acts, [notice(ALICE, "bob is not voiced in #cs-a")]);
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "VOICE #cs-a").await;
    assert_eq!(acts, [mode("+v", &["alice"])]);
}

/// The `adminlog` rows: user, command, arguments.
async fn adminlog(pool: &PgPool) -> Vec<(i32, String, String)> {
    sqlx::query_as("SELECT user_id, cmd, args FROM adminlog ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// An admin's command that succeeds gets its `adminlog` row (cservice.cc 866-880); one refused (false) does not.
/// Admin has 75 on `#cs-a`: VOICE passes, OP does not.
#[tokio::test]
async fn adminlog_rows() {
    let Some((mut m, ctx, log, net, _id, db)) = started("op_adminlog", ADMIN_IPR).await else {
        return;
    };
    m.cache.unbind(BOB);
    assert!(m.cache.bind(BOB, 1, 1));
    let (ok, _) = run(&mut m, &ctx, &log, &net, BOB, "OP #cs-a").await;
    assert!(!ok);
    let (ok, acts) = run(&mut m, &ctx, &log, &net, BOB, "VOICE  #cs-a").await;
    assert!(ok);
    assert_eq!(acts, [mode("+v", &["bob"])]);
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "VOICE".to_owned(), "#cs-a".to_owned())]
    );
}
