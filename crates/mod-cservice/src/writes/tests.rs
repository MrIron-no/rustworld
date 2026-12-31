//! SET's writes followed by the cache (specs/cservice-deviations.md V1), on the seeded database: only the columns
//! written change, with `last_updated` the database's time (and for `users` `last_updated_by`); the flags are written
//! as bit operations in SQL, so a bit the web set since the cache read the row is kept, and `F_LOGGEDIN` is never
//! written (R7); the cache holds the row as stored at once (`Origin::Own`), and the NOTIFY echo of the write changes
//! nothing; a failed write leaves the cache as it was.

use rustworld_mesh::Action;
use sqlx::PgPool;

use super::*;
use crate::cache::CacheChange;
use crate::cache::load::load_keys;
use crate::cache::records::{Channel, User, channel_flags, user_flags};
use crate::store::channels::ChannelColumn;
use crate::testkit::{CAROL, Sent, logged, module_started, sent, user_id};

/// What the reads of the sender's mask give: `last_updated_by` of these writes.
const BY: &str = "carol!ca@carolacct.users.undernet.org";

/// The database's time, as the writes set `last_updated`.
async fn db_now(pool: &PgPool) -> i64 {
    sqlx::query_scalar::<_, i32>("SELECT date_part('epoch', CURRENT_TIMESTAMP)::int")
        .fetch_one(pool)
        .await
        .unwrap()
        .into()
}

/// `flags`, `language_id`, `maxlogins`, `totp_key`, `last_updated`, `last_updated_by` of user `id`.
type UserRow = (i32, i32, i32, String, i32, String);

async fn user_row(pool: &PgPool, id: i32) -> UserRow {
    sqlx::query_as(
        "SELECT flags, language_id, COALESCE(maxlogins, 0), COALESCE(totp_key, ''), last_updated, \
         COALESCE(last_updated_by, '') FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `flags`, `description`, `url`, `comment`, `channel_mode`, `userflags`, `last_updated` of channel `id`.
type ChannelRow = (i32, String, String, String, String, i16, i32);

async fn channel_row(pool: &PgPool, id: i32) -> ChannelRow {
    sqlx::query_as(
        "SELECT flags, COALESCE(description, ''), COALESCE(url, ''), COALESCE(comment, ''), \
         COALESCE(channel_mode, ''), COALESCE(userflags, 0::int2), last_updated FROM channels WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The notify echo of `key`: the row reloaded as the sync reloads a notified key and applied; what it changed.
async fn echo(m: &mut Cservice, pool: &PgPool, key: Key) -> Vec<CacheChange> {
    let row = load_keys(pool, key.table(), std::slice::from_ref(&key))
        .await
        .unwrap()
        .into_iter()
        .next();
    m.cache.apply(&key, row)
}

fn cached_user(m: &Cservice, id: i32) -> User {
    m.cache.user(id).unwrap().record.clone()
}

fn cached_channel(m: &Cservice, id: i32) -> Channel {
    m.cache.channel(id).unwrap().record.clone()
}

/// The ERROR records logged since the last call.
fn errors() -> Vec<String> {
    logged().into_iter().map(|(_, t)| t).collect()
}

/// sqlUser.cc 150-175 (V1, R7): the flags written as `(flags | set) & ~clear`, a bit the web set since the load kept,
/// `F_LOGGEDIN` neither set nor cleared; `last_updated` the database's time and `last_updated_by` the sender's mask;
/// the cache holds the row at once, the account flags follow for a bound session (U8, V6), and the echo changes
/// nothing.
#[tokio::test]
async fn user_flags_are_bit_operations_and_cached() {
    let Some((mut m, ctx, log, net, db)) = module_started("writes_user_flags", "", "").await else {
        return;
    };
    let carol = user_id(&m, "carol");
    assert!(m.cache.bind(CAROL, carol, 1));
    // The web sets NOADDUSER and F_LOGGEDIN after the load: both are kept, and the clear below must keep F_LOGGEDIN.
    sqlx::query("UPDATE users SET flags = flags | 514 WHERE id = $1")
        .bind(carol)
        .execute(&db.pool)
        .await
        .unwrap();
    let before = db_now(&db.pool).await;
    let set = user_flags::F_CERTONLY | user_flags::F_LOGGEDIN;
    assert_eq!(
        m.write_user_flags(&ctx, &net, carol, set, 0, BY).await,
        Written::Done(true)
    );
    let row = user_row(&db.pool, carol).await;
    assert_eq!(row.0, 0x1000 | 0x200 | 0x02, "the web's bits kept");
    assert!(i64::from(row.4) >= before && i64::from(row.4) <= db_now(&db.pool).await);
    assert_eq!(row.5, BY);
    assert_eq!(cached_user(&m, carol).flags, 0x1000 | 0x200 | 0x02);
    assert_eq!(cached_user(&m, carol).last_updated_by, BY);
    assert!(
        sent(&log)
            .await
            .iter()
            .any(|s| matches!(s, Sent::Account(CAROL, a, _, _) if a == "carolacct")),
        "the account flags pushed"
    );
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
    // Clearing: CERTONLY goes, F_LOGGEDIN is not written either way.
    let clear = user_flags::F_CERTONLY | user_flags::F_LOGGEDIN;
    assert!(
        m.write_user_flags(&ctx, &net, carol, 0, clear, BY)
            .await
            .ok()
    );
    assert_eq!(user_row(&db.pool, carol).await.0, 0x200 | 0x02);
    assert_eq!(cached_user(&m, carol).flags, 0x200 | 0x02);
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
    // Setting: with F_LOGGEDIN clear in the row, a set that names it leaves it clear, in the row and the cache.
    sqlx::query("UPDATE users SET flags = flags & ~2 WHERE id = $1")
        .bind(carol)
        .execute(&db.pool)
        .await
        .unwrap();
    let set = user_flags::F_LOGGEDIN | user_flags::F_CERTONLY;
    assert!(m.write_user_flags(&ctx, &net, carol, set, 0, BY).await.ok());
    assert_eq!(user_row(&db.pool, carol).await.0, 0x1000 | 0x200);
    assert_eq!(cached_user(&m, carol).flags, 0x1000 | 0x200);
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
}

/// sqlUser.cc 150-175 (V1): `language_id`, `maxlogins` and `totp_key` each written alone with `last_updated` and
/// `last_updated_by`; the flags untouched; the cache follows; the echo changes nothing.
#[tokio::test]
async fn user_columns_are_written_alone_and_cached() {
    let Some((mut m, ctx, _log, net, db)) = module_started("writes_user_columns", "", "").await
    else {
        return;
    };
    let carol = user_id(&m, "carol");
    let (flags, ..) = user_row(&db.pool, carol).await;
    sqlx::query("UPDATE users SET last_updated_by = 'web' WHERE id = $1")
        .bind(carol)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(m.write_user_language(&ctx, &net, carol, 2, BY).await.ok());
    assert_eq!(user_row(&db.pool, carol).await.1, 2);
    assert_eq!(cached_user(&m, carol).language_id, 2);
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
    assert!(m.write_user_maxlogins(&ctx, &net, carol, 3, BY).await.ok());
    assert_eq!(user_row(&db.pool, carol).await.2, 3);
    assert_eq!(cached_user(&m, carol).maxlogins, 3);
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
    let key = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    assert!(m.write_user_totp_key(&ctx, &net, carol, key, BY).await.ok());
    let row = user_row(&db.pool, carol).await;
    assert_eq!(
        (row.0, row.1, row.2, row.3.as_str(), row.5.as_str()),
        (flags, 2, 3, key, BY)
    );
    assert_eq!(cached_user(&m, carol).totp_key, key);
    assert_eq!(cached_user(&m, carol).last_updated, i64::from(row.4));
    assert_eq!(echo(&mut m, &db.pool, Key::User(carol)).await, []);
}

/// sqlChannel.cc 252-292 (V1, T36): the channel flags as bit operations, a web bit kept; `last_updated` the
/// database's time; each text column and `userflags` alone; the cache follows; the echo changes nothing.
#[tokio::test]
async fn channel_writes_are_alone_and_cached() {
    let Some((mut m, ctx, _log, net, db)) = module_started("writes_channel", "", "").await else {
        return;
    };
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    sqlx::query("UPDATE channels SET flags = flags | $1 WHERE id = $2")
        .bind(channel_flags::F_NOOP as i32)
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    let before = channel_row(&db.pool, id).await;
    let now = db_now(&db.pool).await;
    assert!(
        m.write_channel_flags(&ctx, &net, id, channel_flags::F_OPLOG, 0)
            .await
            .ok()
    );
    let row = channel_row(&db.pool, id).await;
    assert_eq!(
        row.0 as u32,
        before.0 as u32 | channel_flags::F_OPLOG,
        "the web's NOOP kept"
    );
    assert!(i64::from(row.6) >= now);
    assert_eq!(cached_channel(&m, id).flags, row.0 as u32);
    assert_eq!(echo(&mut m, &db.pool, Key::Channel(id)).await, []);
    assert!(
        m.write_channel_flags(
            &ctx,
            &net,
            id,
            0,
            channel_flags::F_OPLOG | channel_flags::F_NOOP
        )
        .await
        .ok()
    );
    assert_eq!(
        channel_row(&db.pool, id).await.0,
        before.0 & !(channel_flags::F_NOOP as i32)
    );
    assert_eq!(echo(&mut m, &db.pool, Key::Channel(id)).await, []);
    for column in [
        ChannelColumn::Description("a description"),
        ChannelColumn::Url("https://example.test"),
        ChannelColumn::Comment("a comment"),
        ChannelColumn::ChannelMode("+ntk key"),
        ChannelColumn::Userflags(2),
    ] {
        assert_eq!(
            m.write_channel_column(&ctx, &net, id, column).await,
            Written::Done(true),
            "{column:?}"
        );
        assert_eq!(
            echo(&mut m, &db.pool, Key::Channel(id)).await,
            [],
            "{column:?}"
        );
    }
    let row = channel_row(&db.pool, id).await;
    assert_eq!(
        (&row.1[..], &row.2[..], &row.3[..], &row.4[..], row.5),
        (
            "a description",
            "https://example.test",
            "a comment",
            "+ntk key",
            2
        )
    );
    let c = cached_channel(&m, id);
    assert_eq!(
        (
            &c.description[..],
            &c.url[..],
            &c.comment[..],
            &c.channel_mode[..],
            c.userflags
        ),
        (
            "a description",
            "https://example.test",
            "a comment",
            "+ntk key",
            2
        )
    );
    assert_eq!(c.flags, row.0 as u32);
}

/// V1, U3: a write that fails leaves the cache as it was and is logged at ERROR: a row deleted since the load (no
/// row: the cache is not reloaded), a column gone, no database.
#[tokio::test]
async fn a_failed_write_leaves_the_cache() {
    let setup = "INSERT INTO users (user_name, password, email, language_id, flags, last_updated, last_updated_by) \
                 VALUES ('dan', 'x', 'dan@example.test', 1, 0, 1, 'test');";
    let Some((mut m, ctx, _log, net, db)) = module_started("writes_failed", "", setup).await else {
        return;
    };
    let dan = user_id(&m, "dan");
    sqlx::raw_sql(&format!(
        "DELETE FROM users_lastseen WHERE user_id = {dan}; DELETE FROM users WHERE id = {dan};"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let _ = errors();
    assert_eq!(
        m.write_user_flags(&ctx, &net, dan, user_flags::F_INVIS, 0, BY)
            .await,
        Written::Done(false)
    );
    assert_eq!(cached_user(&m, dan).flags, 0, "no row: the cache keeps dan");
    assert!(errors().iter().any(|t| t.contains(&format!("user {dan}"))));
    let carol = user_id(&m, "carol");
    sqlx::raw_sql("ALTER TABLE users DROP COLUMN maxlogins")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        m.write_user_maxlogins(&ctx, &net, carol, 2, BY).await,
        Written::Failed
    );
    assert_eq!(cached_user(&m, carol).maxlogins, 1);
    assert!(errors().iter().any(|t| t.contains("maxlogins")));
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    sqlx::raw_sql("ALTER TABLE channels DROP COLUMN comment")
        .execute(&db.pool)
        .await
        .unwrap();
    let comment = cached_channel(&m, id).comment;
    assert_eq!(
        m.write_channel_column(&ctx, &net, id, ChannelColumn::Comment("x"))
            .await,
        Written::Failed
    );
    assert_eq!(cached_channel(&m, id).comment, comment);
    m.store = None;
    assert_eq!(
        m.write_channel_flags(&ctx, &net, id, channel_flags::F_OPLOG, 0)
            .await,
        Written::Failed
    );
    assert_eq!(cached_channel(&m, id).flags & channel_flags::F_OPLOG, 0);
}

/// T4, V1: a description written on an AUTOTOPIC channel through `Origin::Own` sets no topic (SET sets its own), and
/// its echo, reloaded as a notified key, sets none either; a description the web changes does (the control).
#[tokio::test]
async fn an_own_write_sets_no_web_topic() {
    let setup = format!(
        "UPDATE channels SET flags = flags | {} WHERE name = '#cs-a';",
        channel_flags::F_AUTOTOPIC
    );
    let Some((mut m, ctx, log, net, id, db)) =
        crate::commands::chantest::started("writes_own_topic", &setup).await
    else {
        return;
    };
    let topics = |acts: &[Action]| {
        acts.iter()
            .filter(|a| matches!(a, Action::Topic { .. }))
            .count()
    };
    let _ = log.take().await;
    assert!(
        m.write_channel_column(&ctx, &net, id, ChannelColumn::Description("ours"))
            .await
            .ok()
    );
    assert_eq!(cached_channel(&m, id).description, "ours");
    let keys: std::collections::BTreeSet<Key> = std::iter::once(Key::Channel(id)).collect();
    m.reload(&ctx, &net, keys.clone()).await;
    assert_eq!(
        topics(&log.take().await.0),
        0,
        "no topic from the write or its echo"
    );
    sqlx::query("UPDATE channels SET description = 'the web''s' WHERE id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    m.reload(&ctx, &net, keys).await;
    assert_eq!(
        topics(&log.take().await.0),
        1,
        "the web's change sets the topic"
    );
}
