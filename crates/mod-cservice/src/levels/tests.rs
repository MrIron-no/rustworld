//! The level writes followed by the cache, on the seeded database (`#cs-a`: alice 500, bob 200, carol 100, Admin 75;
//! `#cs-b`: bob 500, alice 100, carol 50, Admin 400 suspended): the cache holds what was written at once, the notify
//! echo of the same write changes nothing, and a failed write leaves the cache as it was.

use sqlx::PgPool;

use super::*;
use crate::cache::load::load_keys;
use crate::cache::{CacheChange, Table};
use crate::testkit::{module_started, user_id};

/// The notify echo of the level row `(channel_id, user_id)`: the row reloaded as the sync reloads a notified key
/// (`Cservice::reload`) and applied; what it changed.
async fn echo(m: &mut Cservice, pool: &PgPool, channel_id: i32, user_id: i32) -> Vec<CacheChange> {
    let key = Key::Level {
        channel_id,
        user_id,
    };
    let row = load_keys(pool, Table::Levels, std::slice::from_ref(&key))
        .await
        .unwrap()
        .into_iter()
        .next();
    m.cache.apply(&key, row)
}

/// The cached level of `(channel_id, user_id)`.
fn cached(m: &Cservice, channel_id: i32, user_id: i32) -> Option<Level> {
    m.cache.level(user_id, channel_id).map(|l| l.record.clone())
}

/// ADDUSERCommand.cc 163-195: the INSERT, then the cache holds the new row (as the database has it); the echo of the
/// insert changes nothing.
#[tokio::test]
async fn an_added_level_is_cached_and_its_echo_changes_nothing() {
    let setup = "DELETE FROM levels WHERE user_id = 1 AND channel_id = (SELECT id FROM channels WHERE name = '#cs-b')";
    let Some((mut m, ctx, _log, net, db)) = module_started("levels_add_cached", "", setup).await
    else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    assert_eq!(cached(&m, chan, 1), None);
    let level = Level {
        channel_id: chan,
        user_id: 1,
        access: 300,
        flags: 1,
        added: 1_700_000_000,
        added_by: "(bob) bob!bob@oper.example".into(),
        last_modif: 1_700_000_000,
        last_modif_by: "(bob) bob!bob@oper.example".into(),
        last_updated: 1_700_000_000,
        ..Level::default()
    };
    assert_eq!(m.add_level(&ctx, &net, &level).await, Written::Done(true));
    assert_eq!(cached(&m, chan, 1), Some(level));
    assert_eq!(echo(&mut m, &db.pool, chan, 1).await, []);
    // The same key again: the primary key refuses it, the cache is as it was.
    let again = Level {
        access: 10,
        ..cached(&m, chan, 1).unwrap()
    };
    assert_eq!(m.add_level(&ctx, &net, &again).await, Written::Failed);
    assert_eq!(cached(&m, chan, 1).unwrap().access, 300);
}

/// sqlLevel.cc 109-132: the committed record is cached with the database's `last_updated`; its echo changes
/// nothing. A commit the database refuses (a `suspend_by` longer than its 128 characters) leaves the cache as it was.
#[tokio::test]
async fn a_committed_level_is_cached_and_its_echo_changes_nothing() {
    let Some((mut m, ctx, _log, net, db)) = module_started("levels_commit_cached", "", "").await
    else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let carol = user_id(&m, "carol");
    let mut level = cached(&m, chan, carol).unwrap();
    level.access = 150;
    level.suspend_reason = "because".into();
    assert_eq!(
        m.commit_level(&ctx, &net, &level).await,
        Written::Done(true)
    );
    let now = cached(&m, chan, carol).unwrap();
    assert_eq!(
        now,
        Level {
            last_updated: now.last_updated,
            ..level.clone()
        }
    );
    assert_eq!(echo(&mut m, &db.pool, chan, carol).await, []);
    level.suspend_by = "x".repeat(129);
    assert_eq!(m.commit_level(&ctx, &net, &level).await, Written::Failed);
    assert_eq!(cached(&m, chan, carol), Some(now));
}

/// REMUSERCommand.cc 159-181: the DELETE, then the level is gone from the cache; its echo changes nothing. A DELETE
/// the database refuses keeps the level cached (U3).
#[tokio::test]
async fn a_removed_level_leaves_the_cache_and_its_echo_changes_nothing() {
    let refuse = "CREATE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$ \
                  LANGUAGE plpgsql; CREATE TRIGGER refuse BEFORE DELETE ON levels FOR EACH ROW \
                  WHEN (OLD.access = 100) EXECUTE FUNCTION refuse();";
    let Some((mut m, ctx, _log, net, db)) =
        module_started("levels_remove_cached", "", refuse).await
    else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let bob = user_id(&m, "bob");
    assert_eq!(
        m.remove_level(&ctx, &net, chan, bob).await,
        Written::Done(true)
    );
    assert_eq!(cached(&m, chan, bob), None);
    assert_eq!(echo(&mut m, &db.pool, chan, bob).await, []);
    let carol = user_id(&m, "carol");
    assert_eq!(
        m.remove_level(&ctx, &net, chan, carol).await,
        Written::Failed
    );
    assert_eq!(cached(&m, chan, carol).unwrap().access, 100);
}

/// The row read back is the database's: a write it changes (a trigger, here doubling the access) is cached as
/// stored, so the echo still changes nothing.
#[tokio::test]
async fn the_cache_holds_the_row_as_stored() {
    let double = "CREATE FUNCTION double() RETURNS trigger AS $$ BEGIN NEW.access := NEW.access * 2; RETURN NEW; END \
                  $$ LANGUAGE plpgsql; CREATE TRIGGER double BEFORE UPDATE ON levels FOR EACH ROW EXECUTE FUNCTION \
                  double();";
    let Some((mut m, ctx, _log, net, db)) = module_started("levels_as_stored", "", double).await
    else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let carol = user_id(&m, "carol");
    let level = Level {
        access: 60,
        ..cached(&m, chan, carol).unwrap()
    };
    assert!(m.commit_level(&ctx, &net, &level).await.ok());
    assert_eq!(cached(&m, chan, carol).unwrap().access, 120);
    assert_eq!(echo(&mut m, &db.pool, chan, carol).await, []);
}
