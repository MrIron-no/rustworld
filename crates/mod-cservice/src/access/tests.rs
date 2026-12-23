//! `getAdminAccessLevel` (cservice.cc 1868-1902) over the cache, and the missing `*` (R10).

use super::*;
use crate::cache::Row;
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
