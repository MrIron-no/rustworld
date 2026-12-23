//! The phase 5 audit fixes and user decisions (2026-12-23) of X's presence: the enforcement notices in the
//! recipient's language (T12), the sweep after a resync, the re-burst's join count, the hot upgrade's parts (T18),
//! X never deopping itself, and a part marking the channel used.

use super::*;
use crate::channel::responses;

/// T12 (user decision 2026-12-23): `OnChannelModeO`'s notices (cservice.cc 4233-4314, hard-coded English there) are
/// looked up in the recipient's language, GNUWorld's text the default; a client not logged in gets English.
#[tokio::test]
async fn enforcement_notices_in_the_recipients_language() {
    let rows: Vec<String> = responses::DEFAULTS
        .iter()
        .map(|(id, text)| {
            let args = " %s".repeat(text.matches("%s").count());
            format!("(5, {id}, 'fr{id}{args}', 0, 0)")
        })
        .collect();
    let setup = format!(
        "INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES {}",
        rows.join(", ")
    );
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-a", 2, true, false)
        .member("#cs-a", 3, true, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("enforce_lang", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let alice = user_id(&m, "alice");
    m.cache.bind(ALICE, alice, 1);
    m.cache.user_mut(alice).unwrap().record.language_id = 5;
    m.cache.channel_mut(id).unwrap().record.flags =
        channel_flags::F_NOOP | channel_flags::F_STRICTOP;
    deliver(&mut m, &ctx, &net, opped(BOB, Some(ALICE)), 1).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(ALICE, "fr1004 #cs-a"),
            notice(ALICE, "fr1005 #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["bob", "alice"]),
        ]
    );
    // The setter not logged in: English, the default.
    m.cache.unbind(ALICE);
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let carol = user_id(&m, "carol");
    m.cache.bind(CAROL, carol, 1);
    m.cache.user_mut(carol).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 2).await;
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
}

/// Q4 and B1 (audit, 2026-12-23): a channel purged on the web is left as PURGE leaves it (PURGECommand.cc 224-235):
/// the server's `-R`, then, for a channel X was in, X's part with no reason and the join count down. A channel X was
/// not in only loses its `+R`.
#[tokio::test]
async fn a_web_purge_leaves_the_channel() {
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, false, false)
        .member("#cs-b", 1, false, false)
        .build();
    let Some((mut m, ctx, log, net, db)) = started("web_purge", "", net).await else {
        return;
    };
    let (a, b) = (chan(&m, "#cs-a"), chan(&m, "#cs-b"));
    m.cache.channel_mut(a).unwrap().rt.in_chan = true;
    m.join_count = 1;
    sqlx::raw_sql("UPDATE channels SET registered_ts = 0 WHERE name IN ('#cs-a', '#cs-b')")
        .execute(&db.pool)
        .await
        .unwrap();
    m.reload(&ctx, &net, BTreeSet::from([Key::Channel(a)]))
        .await;
    assert!(m.cache.channel(a).is_none());
    assert_eq!(
        acts(&log).await,
        [
            mode(Source::Server, "#cs-a", "-R", &[]),
            Action::Part {
                session: ME,
                channel: "#cs-a".into(),
                reason: String::new(),
            },
        ]
    );
    assert_eq!(m.join_count(), 0);
    m.reload(&ctx, &net, BTreeSet::from([Key::Channel(b)]))
        .await;
    assert!(m.cache.channel(b).is_none());
    assert_eq!(acts(&log).await, [mode(Source::Server, "#cs-b", "-R", &[])]);
    assert_eq!(m.join_count(), 0, "X was not in it");
}

/// B2 (audit, security M1): after a `Resync`, and at a `Ready` once this load has burst, `doTheRightThing` runs on
/// every channel X is in, so an op whose member status was missed is undone under NOOP; a channel X is not in is
/// left alone.
#[tokio::test]
async fn resync_and_ready_sweep_the_channels() {
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-b", 1000, true, false)
        .member("#cs-b", 2, true, false)
        .build();
    let setup = format!(
        "UPDATE channels SET flags = {} WHERE name IN ('#cs-a', '#cs-b')",
        channel_flags::F_NOOP
    );
    let Some((mut m, ctx, log, net, _db)) = started("sweep", &setup, net).await else {
        return;
    };
    m.cache.channel_mut(chan(&m, "#cs-a")).unwrap().rt.in_chan = true;
    let deop = mode(Source::PseudoAct(ME), "#cs-a", "-o", &["alice"]);
    deliver(&mut m, &ctx, &net, NetEvent::Resync, 1).await;
    assert_eq!(acts(&log).await, std::slice::from_ref(&deop));
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 2).await;
    assert_ne!(
        acts(&log).await,
        std::slice::from_ref(&deop),
        "the first Ready bursts"
    );
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 3).await;
    assert_eq!(acts(&log).await, [deop]);
}

/// B6 (audit, security L4): X never deops itself, `+k` or not: not in `doTheRightThing`'s deop of every op, nor as
/// the bad setter of an op it made (`by` X counts as X).
#[tokio::test]
async fn x_never_deops_itself() {
    let mut net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-a", 3, true, false)
        .build();
    net.users.get_mut(&ME).unwrap().umodes.chserv = false;
    let Some((mut m, ctx, log, net, _db)) = started("self_deop", "", net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    m.cache.channel_mut(id).unwrap().record.flags = channel_flags::F_NOOP;
    m.do_the_right_thing(&ctx, &net, "#cs-a", NOW);
    assert_eq!(
        acts(&log).await,
        [mode(
            Source::PseudoAct(ME),
            "#cs-a",
            "-oo",
            &["alice", "carol"]
        )]
    );
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let carol = user_id(&m, "carol");
    m.cache.bind(CAROL, carol, 1);
    m.cache.user_mut(carol).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ME)), 1).await;
    assert_eq!(
        acts(&log).await,
        [mode(Source::PseudoAct(ME), "#cs-a", "-o", &["carol"])]
    );
}

/// B10 and B11 (audit, parity M4 and M5): a burst at a second link-up counts a channel held already once; after a
/// hot upgrade X parts a registered channel it is on that is not AUTOJOIN (T18), and joins nothing.
#[tokio::test]
async fn the_reburst_count_and_the_hot_upgrade_part() {
    let setup = format!(
        "UPDATE channels SET flags = {AUTOJOIN} WHERE name = '#cs-a'; \
         UPDATE channels SET flags = 0 WHERE name = '#cs-b'"
    );
    let Some((mut m, ctx, log, net, _db)) = started("reburst", &setup, users().build()).await
    else {
        return;
    };
    m.burst_channels(&ctx, &net, NOW);
    assert_eq!(m.join_count(), 1);
    m.burst_channels(&ctx, &net, NOW);
    assert_eq!(m.join_count(), 1, "not counted twice");
    let _ = acts(&log).await;

    let on = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-b", 1000, true, false)
        .build();
    let Some((mut m, ctx, log, on, _db)) = started("hot_upgrade_part", &setup, on).await else {
        return;
    };
    deliver(&mut m, &ctx, &on, NetEvent::Ready, 1).await;
    let sent = acts(&log).await;
    assert!(sent.contains(&mode(Source::Server, "#cs-b", "+R", &[])));
    assert!(sent.contains(&Action::Part {
        session: ME,
        channel: "#cs-b".into(),
        reason: String::new(),
    }));
    assert!(
        !sent.iter().any(|a| matches!(a, Action::BurstJoin { .. })),
        "{sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|a| matches!(a, Action::Part { channel, .. } if channel == "#cs-a"))
    );
    assert_eq!(m.join_count(), 1);
}

/// B8 (audit, parity M1): a part from a registered channel marks it used (`handleChannelPart`'s lookup, T5).
#[tokio::test]
async fn a_part_marks_the_channel_used() {
    let net = users().member("#cs-a", 1000, true, false).build();
    let Some((mut m, ctx, _log, net, _db)) = started("part_used", "", net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    let part = NetEvent::Part {
        channel: "#CS-A".into(),
        session: ALICE,
        reason: String::new(),
    };
    deliver(&mut m, &ctx, &net, part, 1).await;
    assert!(m.cache.channel(id).unwrap().rt.last_used > 0);
}

/// B9 (audit, parity M2): the idle part clears AUTOJOIN in the row itself (`flags & ~AUTOJOIN`), so a flag the web
/// set since the cache read the row is kept, and the cache takes the flags written.
#[tokio::test]
async fn the_idle_part_clears_autojoin_in_the_row() {
    let setup = format!("UPDATE channels SET flags = {AUTOJOIN} WHERE name = '#cs-a'");
    let net = users().member("#cs-a", 1000, true, false).build();
    let Some((mut m, ctx, _log, net, db)) = started("idle_atomic", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    m.join_count = 1;
    let web = AUTOJOIN | channel_flags::F_NOOP;
    sqlx::raw_sql(&format!(
        "UPDATE channels SET flags = {web} WHERE id = {id}"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    m.part_idle_channels(&ctx, &net, NOW).await;
    let flags: i32 = sqlx::query_scalar("SELECT flags FROM channels WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(flags, i32::try_from(channel_flags::F_NOOP).unwrap());
    assert_eq!(
        m.cache.channel(id).unwrap().record.flags,
        channel_flags::F_NOOP
    );
}

/// B3 (audit, security M2): channel acts refused while one event is handled are logged once, as a count with the
/// last reason, not a line per act.
#[tokio::test]
async fn refused_acts_are_logged_once() {
    let setup = format!("UPDATE channels SET flags = {AUTOJOIN} WHERE name IN ('#cs-a', '#cs-b')");
    let Some((mut m, _ctx, _log, net, _db)) = started("refusals", &setup, users().build()).await
    else {
        return;
    };
    // A host that granted nothing: every channel act is refused at submit.
    let (bare, _bare_log) = Ctx::new_for_test_answering(
        "cservice",
        BTreeSet::new(),
        Some(ME),
        Arc::clone(&net),
        |_: &Action| Outcome::Confirmed,
    );
    let _ = crate::testkit::logged();
    m.burst_channels(&bare, &net, NOW);
    m.log_refusals(&bare);
    let refused: Vec<String> = crate::testkit::logged()
        .into_iter()
        .map(|(_, text)| text)
        .filter(|t| t.contains("refused"))
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].starts_with("3 channel act(s) refused, the last: "),
        "{refused:?}"
    );
    m.log_refusals(&bare);
    assert!(
        crate::testkit::logged()
            .iter()
            .all(|(_, t)| !t.contains("refused"))
    );
}
