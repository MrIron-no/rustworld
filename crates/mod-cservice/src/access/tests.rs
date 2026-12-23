//! `getAdminAccessLevel` (cservice.cc 1868-1902) over the cache, and the missing `*` (R10).

use super::*;
use crate::cache::Row;
use crate::cache::records::level_flags;
use crate::cache::records::{Channel, Level as LevelRow};
use crate::testkit::{ALICE, logged, module};

/// A user with `flags`, id `id`.
pub(crate) fn user(id: i32, name: &str, flags: u32) -> User {
    User {
        id,
        user_name: name.into(),
        flags,
        maxlogins: 1,
        ..User::default()
    }
}

/// Puts `row` in `m`'s cache.
pub(crate) fn put(m: &mut Cservice, row: Row) {
    m.cache.apply(&row.key(), Some(row));
}

/// The channel `*` (id 1) and a level of `access` for user `user_id` on it, suspended until `suspend_expires`.
pub(crate) fn star(m: &mut Cservice, user_id: i32, access: i32, suspend_expires: i64) {
    put(
        m,
        Row::Channel(Channel {
            id: 1,
            name: "*".into(),
            registered_ts: 1,
            ..Channel::default()
        }),
    );
    put(
        m,
        Row::Level(LevelRow {
            channel_id: 1,
            user_id,
            access,
            suspend_expires,
            ..LevelRow::default()
        }),
    );
}

/// The access on `*` (1897), 0 without a level there (1900-1901), and 0 for each of the exclusions: GLOBAL_SUSPEND
/// (1874), NOADMIN (1878), ALUMNI unless `verify` (1883), a suspended level (`suspend_expires > currentTime()`,
/// 1895). The level is the admin level of a session bound to the user.
#[tokio::test]
async fn the_admin_level_is_the_access_on_star() {
    let (mut m, _ctx, _log, _net) = module("");
    star(&mut m, 2, 900, 0);
    let plain = user(2, "admin", 0);
    put(&mut m, Row::User(plain.clone()));
    assert_eq!(m.admin_access_level(None, &plain, false, 100), 900);
    assert_eq!(m.admin_access_level(None, &user(3, "x", 0), false, 100), 0);
    for flag in [user_flags::F_GLOBAL_SUSPEND, user_flags::F_NOADMIN] {
        assert_eq!(
            m.admin_access_level(None, &user(2, "a", flag), true, 100),
            0
        );
    }
    let alumnus = user(2, "a", user_flags::F_ALUMNI);
    assert_eq!(m.admin_access_level(None, &alumnus, false, 100), 0);
    assert_eq!(m.admin_access_level(None, &alumnus, true, 100), 900);
    star(&mut m, 2, 900, 101);
    assert_eq!(m.admin_access_level(None, &plain, false, 100), 0);
    assert_eq!(m.admin_access_level(None, &plain, false, 101), 900);
    assert_eq!(m.admin_level(None, ALICE, 101), 0);
    assert!(m.cache.bind(ALICE, 2, 1));
    assert_eq!(m.admin_level(None, ALICE, 101), 900);
}

/// R10: without `*` GNUWorld exits (cservice.cc 1886-1890); the port logs one error, every user is level 0, and a
/// later loss is logged again once `*` has been seen.
#[tokio::test]
async fn a_missing_star_is_logged_once() {
    let (mut m, ctx, _log, _net) = module("");
    let _ = logged();
    let u = user(2, "admin", 0);
    assert_eq!(m.admin_access_level(Some(&ctx), &u, false, 100), 0);
    assert_eq!(m.admin_access_level(Some(&ctx), &u, false, 100), 0);
    let errors = |l: Vec<(String, String)>| {
        l.into_iter()
            .filter(|(_, t)| t.contains("Unable to locate channel '*'"))
            .count()
    };
    assert_eq!(errors(logged()), 1);
    star(&mut m, 2, 500, 0);
    assert_eq!(m.admin_access_level(Some(&ctx), &u, false, 100), 500);
    m.cache.apply(&crate::cache::Key::Channel(1), None);
    assert_eq!(m.admin_access_level(Some(&ctx), &u, false, 100), 0);
    assert_eq!(errors(logged()), 1);
}

/// A channel `name` (id `id`) with `flags`, and a level of `access` for user `user_id` on it, suspended until
/// `suspend_expires`.
pub(crate) fn channel_level(
    m: &mut Cservice,
    id: i32,
    name: &str,
    flags: u32,
    user_id: i32,
    access: i32,
    suspend_expires: i64,
) {
    put(
        m,
        Row::Channel(Channel {
            id,
            name: name.into(),
            flags,
            registered_ts: 1,
            ..Channel::default()
        }),
    );
    put(
        m,
        Row::Level(LevelRow {
            channel_id: id,
            user_id,
            access,
            suspend_expires,
            ..LevelRow::default()
        }),
    );
}

/// Forces `level` for user `user_id` on channel `channel_id` (FORCECommand.cc 89-90).
pub(crate) fn force(m: &mut Cservice, channel_id: i32, user_id: i32, level: u16) {
    m.cache
        .channel_mut(channel_id)
        .unwrap()
        .rt
        .force
        .insert(user_id, (level, "u".into()));
}

/// getEffectiveAccessLevel (cservice.cc 1936-2008) step by step: no level (1959-1962), the access (2007), a suspended
/// level (1981-1988, `>` the database time), a suspended channel (1966-1974), the admin level on `*` (1994-1997:
/// ALUMNI gives 0 there, not on another channel); the notices only with `notify` and only to a user with sessions.
#[tokio::test]
async fn effective_access_follows_gnuworlds_steps() {
    use crate::testkit::{BOB, notices_to};
    let (mut m, ctx, log, _net) = module("");
    put(&mut m, Row::User(user(2, "u", 0)));
    channel_level(&mut m, 10, "#plain", 0, 2, 300, 0);
    assert_eq!(m.effective_access_level(&ctx, 2, 10, true, 100), 300);
    assert_eq!(m.effective_access_level(&ctx, 3, 10, true, 100), 0);
    assert_eq!(m.effective_access_level(&ctx, 2, 99, true, 100), 0);
    channel_level(&mut m, 11, "#lvlsusp", 0, 2, 300, 101);
    // Not logged in: no notice.
    assert_eq!(m.effective_access_level(&ctx, 2, 11, true, 100), 0);
    assert!(notices_to(&log, ALICE).await.is_empty());
    assert!(m.cache.bind(ALICE, 2, 1));
    assert!(m.cache.bind(BOB, 2, 1));
    assert_eq!(m.effective_access_level(&ctx, 2, 11, false, 100), 0);
    assert!(crate::testkit::sent(&log).await.is_empty());
    assert_eq!(m.effective_access_level(&ctx, 2, 11, true, 100), 0);
    assert_eq!(m.effective_access_level(&ctx, 2, 11, true, 101), 300);
    let sent = crate::testkit::sent(&log).await;
    assert_eq!(
        sent,
        [
            crate::testkit::Sent::ToUser(
                ALICE,
                "Your access on #lvlsusp has been suspended.".into()
            ),
            crate::testkit::Sent::ToUser(BOB, "Your access on #lvlsusp has been suspended.".into()),
        ]
    );
    channel_level(
        &mut m,
        12,
        "#chansusp",
        crate::cache::records::channel_flags::F_SUSPEND,
        2,
        300,
        0,
    );
    assert_eq!(m.effective_access_level(&ctx, 2, 12, true, 100), 0);
    let text = "The channel #chansusp has been suspended by a cservice administrator.";
    assert_eq!(
        crate::testkit::sent(&log).await,
        [
            crate::testkit::Sent::ToUser(ALICE, text.into()),
            crate::testkit::Sent::ToUser(BOB, text.into()),
        ]
    );
    star(&mut m, 2, 800, 0);
    assert_eq!(m.effective_access_level(&ctx, 2, 1, true, 100), 800);
    put(&mut m, Row::User(user(2, "u", user_flags::F_ALUMNI)));
    assert_eq!(m.effective_access_level(&ctx, 2, 1, true, 100), 0);
    assert_eq!(m.effective_access_level(&ctx, 2, 10, true, 100), 300);
}

/// The order of the steps: a forced level (1954-1957) comes before the channel's and the level's suspensions, and
/// before a missing level; a global suspension (1943-1948) comes before the forced level, and is told to every
/// session.
#[tokio::test]
async fn force_and_global_suspension_come_first() {
    use crate::testkit::{BOB, Sent, sent};
    let (mut m, ctx, log, _net) = module("");
    put(&mut m, Row::User(user(2, "admin", 0)));
    channel_level(
        &mut m,
        12,
        "#chansusp",
        crate::cache::records::channel_flags::F_SUSPEND,
        2,
        100,
        500,
    );
    force(&mut m, 12, 2, 750);
    assert!(m.cache.bind(ALICE, 2, 1));
    assert_eq!(m.effective_access_level(&ctx, 2, 12, true, 100), 750);
    assert!(sent(&log).await.is_empty());
    // A forced level on a channel where the user has no level at all.
    put(
        &mut m,
        Row::Channel(Channel {
            id: 13,
            name: "#nolevel".into(),
            registered_ts: 1,
            ..Channel::default()
        }),
    );
    force(&mut m, 13, 2, 600);
    assert_eq!(m.effective_access_level(&ctx, 2, 13, true, 100), 600);
    assert!(m.cache.bind(BOB, 2, 1));
    put(
        &mut m,
        Row::User(user(2, "admin", user_flags::F_GLOBAL_SUSPEND)),
    );
    assert_eq!(m.effective_access_level(&ctx, 2, 12, true, 100), 0);
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(ALICE, ACCOUNT_SUSPENDED.into()),
            Sent::ToUser(BOB, ACCOUNT_SUSPENDED.into()),
        ]
    );
    assert_eq!(m.effective_access_level(&ctx, 2, 12, false, 100), 0);
    assert!(sent(&log).await.is_empty());
}

/// getCoderAccessLevel (cservice.cc 1907-1927): the access on `coder_channel` whatever its suspension, 0 for a user
/// suspended globally; a missing coder channel is logged once and gives 0 (S5).
#[tokio::test]
async fn the_coder_level_is_the_access_on_the_coder_channel() {
    let (mut m, ctx, _log, _net) = module("");
    let _ = logged();
    let u = user(2, "coder", 0);
    assert_eq!(m.coder_access_level(Some(&ctx), &u), 0);
    assert_eq!(m.coder_access_level(Some(&ctx), &u), 0);
    let errors = logged()
        .into_iter()
        .filter(|(_, t)| t.contains("Unable to locate channel '#coder-com'"))
        .count();
    assert_eq!(errors, 1);
    channel_level(&mut m, 20, "#coder-com", 0, 2, 450, i64::MAX);
    assert_eq!(m.coder_access_level(Some(&ctx), &u), 450);
    let suspended = user(2, "coder", user_flags::F_GLOBAL_SUSPEND);
    assert_eq!(m.coder_access_level(Some(&ctx), &suspended), 0);
    assert_eq!(m.coder_access_level(Some(&ctx), &user(3, "x", 0)), 0);
}

/// outputChannelAccesses (cservice.cc 8836-8883): highest first, ties by name (S11), auto-invite in bold, the `min`
/// filter, a line sent before one would reach 450 bytes, always a last line (even empty).
#[tokio::test]
async fn channel_accesses_are_flushed_at_450() {
    use crate::testkit::notices_to;
    let (mut m, ctx, log, _net) = module("");
    put(&mut m, Row::User(user(2, "u", 0)));
    m.output_channel_accesses(&ctx, ALICE, 2, None, 0);
    assert_eq!(notices_to(&log, ALICE).await, ["Channels: "]);
    for i in 0..40 {
        let name = format!("#channel-number-{i:02}");
        channel_level(&mut m, 100 + i, &name, 0, 2, 100 + (i % 3), 0);
    }
    m.cache.level_mut(2, 100).unwrap().record.flags = level_flags::F_AUTOINVITE;
    m.output_channel_accesses(&ctx, ALICE, 2, None, 0);
    let lines = notices_to(&log, ALICE).await;
    assert!(lines.len() > 1);
    let mut joined = Vec::new();
    for line in &lines {
        let list = line.strip_prefix("Channels: ").unwrap();
        assert!(list.len() < 450, "{}", list.len());
        joined.extend(list.split(", ").map(str::to_owned));
    }
    assert_eq!(joined.len(), 40);
    assert_eq!(joined[0], "#channel-number-02 (102)");
    assert_eq!(joined[1], "#channel-number-05 (102)");
    assert!(joined.contains(&"\u{2}#channel-number-00\u{2} (100)".to_owned()));
    // The first line was sent just before the next entry would have reached 450 bytes.
    let first = lines[0].strip_prefix("Channels: ").unwrap();
    assert!(first.len() + "#channel-number-xx".len() + 3 + 5 >= 450);
    m.output_channel_accesses(&ctx, ALICE, 2, None, 102);
    let only = notices_to(&log, ALICE).await;
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].matches("(102)").count(), 13);
}
