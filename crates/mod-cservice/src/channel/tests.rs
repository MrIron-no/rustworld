//! The channel helpers against GNUWorld: `stripModes`, `banMatch`, `last_used` (T5), the deop and devoice helpers,
//! `doAutoTopic`, `doTheRightThing` and the join and part helpers.

use std::collections::BTreeSet;
use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, Source, State};

use super::bans::ban_match;
use super::*;
use crate::cache::load::{Key, Row};
use crate::cache::records::channel_flags;
use crate::testkit::{ALICE, ASK_NOW, CAROL, ME, answer, module_started_on, user_id};

/// The test network: X (`+k`) on `#cs-a`, opped when `x_op`; alice, bob, carol (also voiced) and dave (`+k`)
/// opped there; carol voiced on `#cs-b`, where X is not.
fn network(x_op: bool) -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .umodes(1000, "+k")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .user(4, "dave", "dave", "service.example", "192.0.2.4")
            .umodes(4, "+k")
            .member("#cs-a", 1000, x_op, false)
            .member("#cs-a", 1, true, false)
            .member("#cs-a", 2, true, false)
            .member("#cs-a", 3, true, true)
            .member("#cs-a", 4, true, true)
            .member("#cs-b", 3, false, true)
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// The module on the seeded database and `net`, X in `#cs-a` (`in_chan`); `#cs-a`'s id.
async fn started(
    test: &str,
    net: Arc<State>,
) -> Option<(
    Cservice,
    Ctx,
    HostLog,
    Arc<State>,
    i32,
    crate::store::testdb::TestDb,
)> {
    let (mut m, ctx, log, net, db) =
        module_started_on(test, "", "", net, |_: &Action| Outcome::Confirmed).await?;
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    Some((m, ctx, log, net, id, db))
}

/// The acts sent since the last call.
async fn acts(log: &HostLog) -> Vec<Action> {
    log.take().await.0
}

/// A mode act on `#cs-a` from `source`.
fn mode(source: Source, modes: &str, args: &[&str]) -> Action {
    Action::Mode {
        source,
        channel: "#cs-a".into(),
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// libgnuworld/misc.cc 618-660 and its own example.
#[test]
fn strip_modes_is_gnuworlds() {
    assert_eq!(strip_modes("+ntl 5", "l"), "+nt");
    assert_eq!(strip_modes("+lk 5 key", "l"), "+k key");
    assert_eq!(strip_modes("+kl key 5", "l"), "+k key");
    assert_eq!(strip_modes("+ntkl key 12", "l"), "+ntk key");
    assert_eq!(strip_modes("+nt", "l"), "+nt");
    assert_eq!(strip_modes("+l", "l"), "+");
    assert_eq!(strip_modes("", "l"), "");
    assert_eq!(strip_modes("+kl key", "k"), "+l");
}

/// `xServer::Mode`'s split of a mode string.
#[test]
fn split_modes_takes_the_first_word() {
    assert_eq!(
        split_modes("+ntk  key"),
        ("+ntk".to_owned(), vec!["key".to_owned()])
    );
    assert_eq!(split_modes(""), (String::new(), Vec::new()));
}

/// banMatcher.cc 40-55: the nick, the real host, the shown host, the IP and its block, and the hidden form of a client
/// with an account and no `+x`; a mask without `@` matches no one, and a `+x` client is not matched by the hidden form
/// unless it is the host shown.
#[test]
fn ban_match_is_gnuworlds() {
    let net = StateBuilder::new()
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .account(1, "aliceacct", 11, 0)
        .user(3, "carol", "ca", "real.example", "192.0.2.9")
        .account(3, "carolacct", 33, 0)
        .umodes(3, "+x")
        .user(5, "erin", "er", "plain.example", "198.51.100.5")
        .build();
    let (alice, carol, erin) = (
        &net.users[&ALICE],
        &net.users[&CAROL],
        &net.users[&SessionId(5)],
    );
    assert!(ban_match("alice!*@*", &net, alice));
    assert!(!ban_match("bob!*@*", &net, alice));
    assert!(!ban_match("alice", &net, alice));
    assert!(ban_match("*!*@host.example", &net, alice));
    assert!(ban_match("*!*@aliceacct.users.undernet.org", &net, alice));
    assert!(ban_match("*!*@real.example", &net, carol));
    assert!(ban_match("*!*@carolacct.users.undernet.org", &net, carol));
    assert!(ban_match("*!*@192.0.2.0/24", &net, carol));
    assert!(ban_match("*!*@198.51.100.5", &net, erin));
    assert!(!ban_match("*!*@198.51.101.0/24", &net, erin));
    assert!(!ban_match("*!*@.users.undernet.org", &net, erin));
}

/// cservice.cc 5023-5041: the first matching ban by id, with its row.
#[tokio::test]
async fn is_banned_on_chan_takes_the_first_ban() {
    let Some((mut m, _ctx, _log, net, id, _db)) = started("is_banned_on_chan", network(true)).await
    else {
        return;
    };
    assert!(m.is_banned_on_chan(&net, id, CAROL).is_none());
    for (ban, mask, level) in [
        (7, "*!*@real.example", 75),
        (3, "*!ca@*", 100),
        (9, "x!*@*", 500),
    ] {
        let row = crate::cache::records::Ban {
            id: ban,
            channel_id: id,
            banmask: mask.into(),
            level,
            ..Default::default()
        };
        m.cache.apply(
            &Key::Ban {
                id: ban,
                channel_id: id,
            },
            Some(Row::Ban(row)),
        );
    }
    let found = m.is_banned_on_chan(&net, id, CAROL).unwrap();
    assert_eq!((found.id, found.level), (3, 100));
    assert!(m.is_banned_on_chan(&net, id, ALICE).is_none());
    assert!(m.is_banned_on_chan(&net, id, SessionId(77)).is_none());
}

/// T5: `last_used` is set when a channel is loaded and when one is registered, touched by a command that looks the
/// channel up, kept across a reload of the row, and touched by a level change.
#[tokio::test]
async fn last_used_follows_gnuworld() {
    let before = Cservice::now();
    let Some((mut m, ctx, log, net, id, db)) = started("last_used", network(true)).await else {
        return;
    };
    let loaded = m.cache.channel(id).unwrap().rt.last_used;
    assert!(loaded >= m.current_time(before) && loaded <= m.current_time(Cservice::now()));
    answer(&mut m, &ctx, &log, &net, ALICE, "ISREG #CS-A").await;
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, ASK_NOW);
    let mut row = m.cache.channel(id).unwrap().record.clone();
    row.description = "changed".into();
    m.cache.apply(&Key::Channel(id), Some(Row::Channel(row)));
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, ASK_NOW);
    let new: (i32,) = sqlx::query_as(
        "INSERT INTO channels (name, flags, channel_ts, registered_ts, last_updated) VALUES ('#cs-new', 0, 1, 1, 1) \
         RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    m.reload(&ctx, &net, BTreeSet::from([Key::Channel(new.0)]))
        .await;
    let registered = m.cache.channel(new.0).unwrap().rt.last_used;
    assert!(registered >= m.current_time(before));
    let level = m
        .cache
        .level(user_id(&m, "alice"), id)
        .unwrap()
        .record
        .clone();
    m.cache.channel_mut(id).unwrap().rt.last_used = 5;
    let key = Key::Level {
        channel_id: id,
        user_id: level.user_id,
    };
    let mut changed = level.clone();
    changed.access = 499;
    let changes = m.cache.apply(&key, Some(Row::Level(changed)));
    m.mark_used(&changes, 77);
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, 77);
}

/// cservice.cc 4516-4705: every helper returns unless the channel is registered, X is in it and opped; deop skips
/// `+k` members, devoice does not; STRICTOP's deop keeps the logged-in users at 100 or more; the suspended user's
/// sessions only. One mode act from X each.
#[tokio::test]
async fn the_deop_helpers_and_their_guards() {
    let Some((mut m, ctx, log, net, id, _db)) = started("deop_helpers", network(true)).await else {
        return;
    };
    let now = ASK_NOW;
    m.deop_all_on_chan(&ctx, &net, "#CS-A", now);
    assert_eq!(
        acts(&log).await,
        [mode(
            Source::PseudoAct(ME),
            "-ooo",
            &["alice", "bob", "carol"]
        )]
    );
    m.devoice_all_on_chan(&ctx, &net, "#cs-a", now);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "-vv", &["carol", "dave"])]
    );
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(CAROL, 1, 1));
    m.deop_all_unauthed_on_chan(&ctx, &net, "#cs-a", now);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "-oo", &["bob", "carol"])]
    );
    m.deop_suspended_on_chan(&ctx, &net, "#cs-a", 1, now);
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "-o", &["carol"])]
    );
    // Each guard: an unregistered channel, X not in it (in_chan), X not opped, no network channel.
    m.deop_all_on_chan(&ctx, &net, "#coder-com", now);
    m.deop_all_on_chan(&ctx, &net, "#nowhere", now);
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.deop_all_on_chan(&ctx, &net, "#cs-a", now);
    m.devoice_all_on_chan(&ctx, &net, "#cs-a", now);
    m.deop_all_unauthed_on_chan(&ctx, &net, "#cs-a", now);
    m.deop_suspended_on_chan(&ctx, &net, "#cs-a", 1, now);
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let unopped = network(false);
    m.deop_all_on_chan(&ctx, &unopped, "#cs-a", now);
    m.devoice_all_on_chan(&ctx, &unopped, "#cs-a", now);
    m.deop_all_unauthed_on_chan(&ctx, &unopped, "#cs-a", now);
    m.deop_suspended_on_chan(&ctx, &unopped, "#cs-a", 1, now);
    assert_eq!(acts(&log).await, []);
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, now);
}

/// cservice.cc 5406-5421: only with AUTOTOPIC; the url in ` ( … )` when set; the last topic time set even when the
/// channel is not on the network.
#[tokio::test]
async fn the_auto_topic() {
    let Some((mut m, ctx, log, net, id, _db)) = started("auto_topic", network(true)).await else {
        return;
    };
    m.do_auto_topic(&ctx, &net, id, 10);
    assert_eq!(acts(&log).await, []);
    assert_eq!(m.cache.channel(id).unwrap().rt.last_topic, 0);
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_AUTOTOPIC;
    m.do_auto_topic(&ctx, &net, id, 11);
    m.cache.channel_mut(id).unwrap().record.url = String::new();
    m.do_auto_topic(&ctx, &net, id, 12);
    let topic = |text: &str| Action::Topic {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        text: text.into(),
    };
    assert_eq!(
        acts(&log).await,
        [
            topic("Differential test channel A ( http://example.test/a )"),
            topic("Differential test channel A"),
        ]
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.last_topic, 12);
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().record.flags = channel_flags::F_AUTOTOPIC;
    let empty = Arc::new(State::new());
    m.do_auto_topic(&ctx, &empty, b, 13);
    assert_eq!(acts(&log).await, []);
    assert_eq!(m.cache.channel(b).unwrap().rt.last_topic, 13);
}

/// cservice.cc 4739-4793 with X not opped: the server's `+R` and op of X, X's modes with their arguments, the INFO
/// line, then the auto-topic; NOOP's deop waits for X's op. With X opped: the auto-topic, NOOP's deop, then
/// STRICTOP's; nothing for a channel X is not in.
#[tokio::test]
async fn do_the_right_thing_order() {
    let Some((mut m, ctx, log, _net, id, _db)) = started("right_thing", network(false)).await
    else {
        return;
    };
    {
        let c = m.cache.channel_mut(id).unwrap();
        c.record.flags =
            channel_flags::F_AUTOTOPIC | channel_flags::F_NOOP | channel_flags::F_STRICTOP;
        c.record.channel_mode = "+ntk key".into();
    }
    let topic = Action::Topic {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        text: "Differential test channel A ( http://example.test/a )".into(),
    };
    let _ = crate::testkit::logged();
    m.do_the_right_thing(&ctx, &network(false), "#cs-a", ASK_NOW);
    assert_eq!(
        acts(&log).await,
        [
            mode(Source::Server, "+R", &[]),
            mode(Source::Server, "+o", &["X"]),
            mode(Source::PseudoAct(ME), "+ntk", &["key"]),
            topic.clone(),
        ]
    );
    assert!(
        crate::testkit::logged()
            .iter()
            .any(|(_, t)| t == "Performed reop for channel #cs-a")
    );
    m.do_the_right_thing(&ctx, &network(true), "#cs-a", ASK_NOW);
    assert_eq!(
        acts(&log).await,
        [
            topic,
            mode(Source::PseudoAct(ME), "-ooo", &["alice", "bob", "carol"]),
            mode(Source::PseudoAct(ME), "-ooo", &["alice", "bob", "carol"]),
        ]
    );
    m.cache.channel_mut(id).unwrap().record.channel_mode = String::new();
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    m.do_the_right_thing(&ctx, &network(false), "#cs-a", ASK_NOW);
    assert_eq!(
        acts(&log).await,
        [
            mode(Source::Server, "+R", &[]),
            mode(Source::Server, "+o", &["X"])
        ]
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.do_the_right_thing(&ctx, &network(false), "#cs-a", ASK_NOW);
    m.do_the_right_thing(&ctx, &network(false), "#cs-b", ASK_NOW);
    assert_eq!(acts(&log).await, []);
}

/// T23, as GNUWorld: `doTheRightThing`'s stored modes go through `changeModes`' filter (src/server.cc 2037-2096). On a
/// keyed channel a stored `+k` refuses them all; a stored ban the channel has is dropped; nothing left, no act.
#[tokio::test]
async fn do_the_right_thing_filters_the_stored_modes() {
    let Some((mut m, ctx, log, _net, id, _db)) =
        started("right_thing_filter", network(false)).await
    else {
        return;
    };
    let mut keyed = (*network(false)).clone();
    let banned = StateBuilder::new()
        .ban("#cs-a", "*!*@bad.example", "x")
        .build();
    {
        let chan = keyed.channels.get_mut("#cs-a").unwrap();
        chan.modes.key = Some("old".into());
        chan.bans.clone_from(&banned.channels["#cs-a"].bans);
    }
    let reop = [
        mode(Source::Server, "+R", &[]),
        mode(Source::Server, "+o", &["X"]),
    ];
    for (stored, sent) in [
        ("+ntk key", None),
        ("+ntb *!*@BAD.example", Some(("+nt", vec![]))),
        ("+b *!*@bad.example", None),
        (
            "-k+b old *!*@new.example",
            Some(("-k+b", vec!["old", "*!*@new.example"])),
        ),
        // T40: `Channel::parseModes` before the filter. `R` is in GNUWorld's table, so stored modes holding it go
        // (X's own `+R`); `u` and `M` at protocol 10, an unknown letter, an invalid key or limit, a missing
        // argument or a word that is no letters refuse the whole change; `Z` goes (the user's decision of 2026-12-26).
        ("+tnR", Some(("+tnR", vec![]))),
        ("+tnZ", Some(("+tnZ", vec![]))),
        ("+tnu", None),
        ("+tnM", None),
        ("+tnx", None),
        ("+ntl 0", None),
        ("+ntl", None),
        ("+-k a,b", None),
        ("+nt extra", None),
        ("+nt  l  5", Some(("+ntl", vec!["5"]))),
    ] {
        m.cache.channel_mut(id).unwrap().record.channel_mode = stored.into();
        m.do_the_right_thing(&ctx, &keyed, "#cs-a", ASK_NOW);
        let mut want = reop.to_vec();
        if let Some((modes, args)) = sent {
            want.push(mode(Source::PseudoAct(ME), modes, &args));
        }
        assert_eq!(acts(&log).await, want, "{stored}");
    }
}

/// JOINCommand.cc 87-89 and PARTCommand.cc 83-102: `in_chan`, the join count, the burst join with `+R`, the TS and
/// op, and the part with its reason. X already a member of the network channel (server.cc 1474-1479,
/// `JoinChannel`'s "more than once") sends no join but still sets `in_chan` and counts.
#[tokio::test]
async fn join_and_part_helpers() {
    let Some((mut m, ctx, log, net, id, _db)) = started("join_part", network(true)).await else {
        return;
    };
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.cache.channel_mut(id).unwrap().record.channel_ts = 1234;
    m.join_registered_channel(&ctx, &net, id);
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), 1);
    assert_eq!(acts(&log).await, []);
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    m.join_count = 0;
    let out = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .build();
    m.join_registered_channel(&ctx, &out, id);
    assert!(m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), 1);
    m.part_registered_channel(&ctx, id, "bye");
    assert!(!m.cache.channel(id).unwrap().rt.in_chan);
    assert_eq!(m.join_count(), 0);
    assert_eq!(
        acts(&log).await,
        [
            Action::BurstJoin {
                session: ME,
                channel: "#cs-a".into(),
                ts: Some(1234),
                modes: "+R".into(),
                args: Vec::new(),
                op: true,
                voice: false,
            },
            Action::Part {
                session: ME,
                channel: "#cs-a".into(),
                reason: "bye".into(),
            },
        ]
    );
}

/// T12 (user decision 2026-12-23): the one auto-mode rule of a join and a login. AUTOOP first, when the channel has
/// no NOOP and STRICTOP is met (100 or more); else AUTOVOICE, which NOOP and STRICTOP do not stop; both flags op.
#[test]
fn the_auto_mode_rule() {
    use crate::cache::records::level_flags::{F_AUTOOP, F_AUTOVOICE};
    use channel_flags::{F_NOOP, F_STRICTOP};
    let both = F_AUTOOP | F_AUTOVOICE;
    let cases = [
        (0, 0, 500, None),
        (F_AUTOOP, 0, 1, Some(AutoMode::Op)),
        (F_AUTOVOICE, 0, 1, Some(AutoMode::Voice)),
        (both, 0, 1, Some(AutoMode::Op)),
        (F_AUTOOP, F_NOOP, 500, None),
        (both, F_NOOP, 500, Some(AutoMode::Voice)),
        (F_AUTOVOICE, F_NOOP, 500, Some(AutoMode::Voice)),
        (F_AUTOOP, F_STRICTOP, 99, None),
        (F_AUTOOP, F_STRICTOP, 100, Some(AutoMode::Op)),
        (both, F_STRICTOP, 99, Some(AutoMode::Voice)),
        (F_AUTOVOICE, F_STRICTOP, 1, Some(AutoMode::Voice)),
        (both, F_NOOP | F_STRICTOP, 500, Some(AutoMode::Voice)),
    ];
    for (level, chan, access, want) in cases {
        assert_eq!(
            auto_mode(level, chan, access),
            want,
            "level {level:#x}, channel {chan:#x}, access {access}"
        );
    }
}
