//! The records and their loads, against PostgreSQL loaded with GNUWorld's schema, `cservice.addme.sql` and the
//! differential seed ([`crate::store::testdb`]).

use crate::cache::load::{Key, Row, Table, load_all, load_channel_rows, load_keys, load_row};
use crate::cache::records::*;
use crate::store::schema::{self, SchemaError};
use crate::store::testdb::{Encoding, gnuworld_database_in, seeded_database};

/// The row of `key`, which must exist.
async fn row(pool: &sqlx::PgPool, key: Key) -> Row {
    load_row(pool, &key).await.unwrap().unwrap()
}

async fn exec(pool: &sqlx::PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(pool).await.unwrap();
}

/// A user, channel, level and ban written as GNUWorld writes them (sqlUser.cc 333-343, sqlChannel.cc 296-302,
/// sqlLevel.cc 139-147, sqlBan.cc 107-114) load with every column.
#[tokio::test]
async fn records_load_every_column_from_gnuworlds_inserts() {
    let Some(db) = seeded_database("records_gnuworld").await else {
        return;
    };
    let p = &db.pool;
    exec(
        p,
        "INSERT INTO users (user_name,password,language_id,flags,last_updated_by,last_updated,post_forms,signup_ts,\
         email,scram_record) VALUES ('Dave','abcdefgh0123456789abcdef0123456789abcdef',1,0,'X!x@y',1700000000,\
         1700432000,1700000000,'dave@example.test','SCRAM-SHA-256$4096:c2FsdA==$a:b');\
         UPDATE users SET url='http://d.example', flags=1036, maxlogins=3, verificationdata='42', \
         totp_key='JBSWY3DPEHPK3PXP' WHERE user_name='Dave';\
         INSERT INTO channels (name, flags, registered_ts, channel_ts, channel_mode, last_updated, no_take) VALUES \
         ('#gnu', 33554432, 1690000000, 1680000000, '+tn', 1700000001, 1);\
         UPDATE channels SET mass_deop_pro=7, flood_pro=6247695, url='http://c', description='desc', comment='cmt', \
         keywords='kw', userflags=1, limit_offset=4, limit_period=30, limit_grace=2, limit_max=50, max_bans=20, \
         welcome='hi', limit_joinmax=5, limit_joinsecs=2, limit_joinperiod=120, limit_joinmode='+r' \
         WHERE name='#gnu';",
    )
    .await;
    let uid: i32 = sqlx::query_scalar("SELECT id FROM users WHERE user_name='Dave'")
        .fetch_one(p)
        .await
        .unwrap();
    let cid: i32 = sqlx::query_scalar("SELECT id FROM channels WHERE name='#gnu'")
        .fetch_one(p)
        .await
        .unwrap();
    exec(
        p,
        &format!(
            "INSERT INTO levels (channel_id,user_id,access,flags,added,added_by,last_modif,last_modif_by,last_updated) \
             VALUES ({cid}, {uid}, 450, 9, 1690000100, 'Admin', 1690000200, 'Admin', 1700000002);\
             UPDATE levels SET suspend_expires=1800000000, suspend_level=400, suspend_by='Admin', \
             suspend_reason='why' WHERE channel_id={cid} AND user_id={uid};\
             INSERT INTO bans (channel_id,banmask,set_by,set_ts,level,expires,reason,last_updated) VALUES \
             ({cid}, '*!*@bad.example', 'Dave', 1690000300, 75, 1690086700, 'go away', 1700000003);"
        ),
    )
    .await;
    let Row::User(u) = row(p, Key::User(uid)).await else {
        panic!()
    };
    assert_eq!(
        u,
        User {
            id: uid,
            user_name: "Dave".into(),
            password: "abcdefgh0123456789abcdef0123456789abcdef".into(),
            url: "http://d.example".into(),
            language_id: 1,
            flags: 1036,
            last_updated_by: "X!x@y".into(),
            last_updated: 1700000000,
            signup_ts: 1700000000,
            email: "dave@example.test".into(),
            maxlogins: 3,
            verificationdata: "42".into(),
            totp_key: "JBSWY3DPEHPK3PXP".into(),
            scram_record: "SCRAM-SHA-256$4096:c2FsdA==$a:b".into(),
        }
    );
    assert!(u.has(user_flags::F_TOTP_ENABLED) && u.has(user_flags::F_FRAUD));
    let Row::Channel(c) = row(p, Key::Channel(cid)).await else {
        panic!()
    };
    let mut want = Channel {
        id: cid,
        name: "#gnu".into(),
        flags: channel_flags::F_FLOODPRO,
        mass_deop_pro: 7,
        flood_pro: 6247695,
        url: "http://c".into(),
        description: "desc".into(),
        comment: "cmt".into(),
        keywords: "kw".into(),
        registered_ts: 1690000000,
        channel_ts: 1680000000,
        channel_mode: "+tn".into(),
        userflags: 1,
        last_updated: c.last_updated,
        limit_offset: 4,
        limit_period: 30,
        limit_grace: 2,
        limit_max: 50,
        max_bans: 20,
        no_take: 1,
        welcome: "hi".into(),
        limit_joinmax: 5,
        limit_joinsecs: 2,
        limit_joinperiod: 120,
        limit_joinmode: "+r".into(),
        flood: FloodPeriods {
            msg_period: 15,
            notice_period: 5,
            ctcp_period: 5,
            flood_period: 15,
            repeat_count: 5,
        },
    };
    assert_eq!(c, want);
    assert!(c.registered() && c.has(channel_flags::F_FLOODPRO));
    let Row::Level(l) = row(
        p,
        Key::Level {
            channel_id: cid,
            user_id: uid,
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(
        l,
        Level {
            channel_id: cid,
            user_id: uid,
            access: 450,
            flags: level_flags::F_AUTOOP | level_flags::F_AUTOVOICE,
            suspend_expires: 1800000000,
            suspend_level: 400,
            suspend_by: "Admin".into(),
            added: 1690000100,
            added_by: "Admin".into(),
            last_modif: 1690000200,
            last_modif_by: "Admin".into(),
            last_updated: 1700000002,
            suspend_reason: "why".into(),
        }
    );
    let ban_id: i32 = sqlx::query_scalar("SELECT id FROM bans WHERE banmask='*!*@bad.example'")
        .fetch_one(p)
        .await
        .unwrap();
    let Row::Ban(b) = row(
        p,
        Key::Ban {
            id: ban_id,
            channel_id: cid,
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(
        b,
        Ban {
            id: ban_id,
            channel_id: cid,
            banmask: "*!*@bad.example".into(),
            set_by: "Dave".into(),
            set_ts: 1690000300,
            level: 75,
            expires: 1690086700,
            reason: "go away".into(),
            last_updated: 1700000003,
        }
    );
    // The full load holds the same records, and only registered channels.
    exec(
        p,
        "UPDATE channels SET registered_ts = 0 WHERE name = '#gnu'",
    )
    .await;
    want.registered_ts = 0;
    assert_eq!(
        row(p, Key::Channel(cid)).await,
        Row::Channel(want.clone()),
        "a load by key reads an unregistered channel too"
    );
    let all = load_all(p).await.unwrap();
    let (_, channels) = all.iter().find(|(t, _)| *t == Table::Channels).unwrap();
    assert!(channels.iter().all(|r| r.key() != Key::Channel(cid)));
    let (_, users) = all.iter().find(|(t, _)| *t == Table::Users).unwrap();
    assert!(users.contains(&Row::User(u)));
    assert_eq!(
        load_channel_rows(p, cid).await.unwrap(),
        [Row::Level(l), Row::Ban(b)]
    );
}

/// The web's writes (cservice-api db/queries: user.sql `CreateUser`, channel.sql
/// `CreateChannelForInstantRegistration` 166-190 and `AddChannelOwner` 192-206) load with every column.
#[tokio::test]
async fn records_load_from_cservice_apis_inserts() {
    let Some(db) = seeded_database("records_api").await else {
        return;
    };
    let p = &db.pool;
    exec(
        p,
        "INSERT INTO users (user_name, password, flags, email, last_updated, last_updated_by, language_id, \
         question_id, verificationdata, post_forms, signup_ts, signup_ip, maxlogins) VALUES \
         ('webby', 'saltsaltdeadbeefdeadbeefdeadbeefdeadbeef', 0, 'webby@example.test', 1700000000, \
         'cservice-api', 1, 2, 'answer', 0, 1700000000, '192.0.2.4', 1);\
         INSERT INTO channels (name, mass_deop_pro, flood_pro, flags, limit_offset, limit_period, limit_grace, \
         limit_max, userflags, url, description, keywords, registered_ts, channel_ts, channel_mode, comment, \
         last_updated) VALUES ('#web', 0, 0, 0, 3, 20, 1, 0, 0, '', '', '', 1700000000, 1700000000, '', '', \
         1700000000);\
         INSERT INTO levels (channel_id, user_id, access, added, added_by, last_modif, last_modif_by, last_updated) \
         SELECT c.id, u.id, 500, 1700000000, '*** REGPROC ***', 1700000000, '*** REGPROC ***', 1700000000 \
         FROM channels c, users u WHERE c.name = '#web' AND u.user_name = 'webby';",
    )
    .await;
    let all = load_all(p).await.unwrap();
    let rows = |t: Table| all.iter().find(|(x, _)| *x == t).unwrap().1.clone();
    let u = rows(Table::Users)
        .into_iter()
        .find_map(|r| match r {
            Row::User(u) if u.user_name == "webby" => Some(u),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        u,
        User {
            id: u.id,
            user_name: "webby".into(),
            password: "saltsaltdeadbeefdeadbeefdeadbeefdeadbeef".into(),
            url: String::new(),
            language_id: 1,
            flags: 0,
            last_updated_by: "cservice-api".into(),
            last_updated: 1700000000,
            signup_ts: 1700000000,
            email: "webby@example.test".into(),
            maxlogins: 1,
            verificationdata: "answer".into(),
            totp_key: String::new(),
            scram_record: String::new(),
        }
    );
    let c = rows(Table::Channels)
        .into_iter()
        .find_map(|r| match r {
            Row::Channel(c) if c.name == "#web" => Some(c),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            c.flood_pro,
            c.flood,
            c.limit_grace,
            c.max_bans,
            c.welcome.as_str()
        ),
        (0, FloodPeriods::default(), 1, 0, "")
    );
    assert_eq!(
        (c.limit_joinmax, c.limit_joinsecs, c.limit_joinperiod),
        (3, 1, 180),
        "the schema's defaults"
    );
    assert_eq!(c.limit_joinmode, "+rb *!~*@*");
    let l = rows(Table::Levels)
        .into_iter()
        .find_map(|r| match r {
            Row::Level(l) if l.channel_id == c.id => Some(l),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        l,
        Level {
            channel_id: c.id,
            user_id: u.id,
            access: 500,
            flags: 0,
            suspend_expires: 0,
            suspend_level: 0,
            suspend_by: String::new(),
            added: 1700000000,
            added_by: "*** REGPROC ***".into(),
            last_modif: 1700000000,
            last_modif_by: "*** REGPROC ***".into(),
            last_updated: 1700000000,
            suspend_reason: String::new(),
        }
    );
}

/// NULL reads as GNUWorld's `atoi("")` and `""`: 0 and the empty string; so does every other table's.
#[tokio::test]
async fn nulls_read_as_zero_and_empty() {
    let Some(db) = seeded_database("records_nulls").await else {
        return;
    };
    let p = &db.pool;
    exec(
        p,
        "INSERT INTO users (user_name, password, last_updated, language_id, maxlogins, totp_key) VALUES \
         ('nully', '', 5, NULL, NULL, NULL);\
         INSERT INTO channels (name, channel_ts, last_updated, registered_ts, userflags, limit_offset, \
         limit_period, limit_grace, limit_max, no_take, max_bans, welcome, limit_joinmax, limit_joinsecs, \
         limit_joinperiod, limit_joinmode) VALUES ('#nully', 1, 2, 3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
         NULL, NULL, NULL, NULL, NULL);\
         INSERT INTO noreg (type) VALUES (3);\
         INSERT INTO ip_restrict (user_id, added, added_by, value, expiry) VALUES (1, 1, 1, '10.0.0.0/8', 0);\
         INSERT INTO whitelist (ip, addedby, addedon, expiresat) VALUES ('192.0.2.7', 'Admin', 1, 2);\
         INSERT INTO glines (host, addedby, addedon, expiresat) VALUES ('*@bad.example', 'Admin', 1, 2);",
    )
    .await;
    let all = load_all(p).await.unwrap();
    let rows = |t: Table| all.iter().find(|(x, _)| *x == t).unwrap().1.clone();
    let u = rows(Table::Users)
        .into_iter()
        .find_map(|r| match r {
            Row::User(u) if u.user_name == "nully" => Some(u),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            u.language_id,
            u.maxlogins,
            u.signup_ts,
            u.url,
            u.email,
            u.totp_key,
            u.scram_record
        ),
        (
            0,
            0,
            0,
            String::new(),
            String::new(),
            String::new(),
            String::new()
        )
    );
    let c = rows(Table::Channels)
        .into_iter()
        .find_map(|r| match r {
            Row::Channel(c) if c.name == "#nully" => Some(c),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        Channel {
            id: 0,
            last_updated: 0,
            channel_ts: 0,
            registered_ts: 0,
            name: String::new(),
            mass_deop_pro: 0,
            ..c
        },
        Channel::default()
    );
    let [Row::NoReg(n)] = &rows(Table::NoReg)[..] else {
        panic!()
    };
    assert_eq!(
        NoReg {
            id: 0,
            kind: 0,
            ..n.clone()
        },
        NoReg::default(),
        "{n:?}"
    );
    let [Row::IpRestrict(r)] = &rows(Table::IpRestrict)[..] else {
        panic!()
    };
    assert_eq!(
        (r.value.as_str(), r.description.as_str()),
        ("10.0.0.0/8", "")
    );
    assert!(
        r.last_updated > 0,
        "the column's default, the time of the insert"
    );
    let [Row::Whitelist(w)] = &rows(Table::Whitelist)[..] else {
        panic!()
    };
    assert_eq!(
        (w.ip.as_str(), w.added_by.as_str(), w.reason.as_str()),
        ("192.0.2.7", "Admin", ""),
        "an inet as PostgreSQL writes it: a host address without /32"
    );
    let [Row::Gline(g)] = &rows(Table::Glines)[..] else {
        panic!()
    };
    assert_eq!(
        (g.host.as_str(), g.added_on, g.expires_at, g.reason.as_str()),
        ("*@bad.example", 1, 2, "")
    );
}

/// `setAllFlood` (sqlChannel.cc 312-329) unpacks `flood_pro`: GNUWorld's defaults (`setDefaultFloodproValues`,
/// 379-387: 15, 5, 5, 15, 5, packed by the setters 331-377 as 0x5F550F), a value with bits above the repeat count,
/// and a negative value (C's truncating `div`, each remainder in an `unsigned short`).
#[test]
fn flood_pro_unpacks_as_set_all_flood() {
    let p = |m, n, c, f, r| FloodPeriods {
        msg_period: m,
        notice_period: n,
        ctcp_period: c,
        flood_period: f,
        repeat_count: r,
    };
    assert_eq!(FloodPeriods::unpack(0x5F_550F), p(15, 5, 5, 15, 5));
    assert_eq!(FloodPeriods::unpack(0x1234_5678), p(0x78, 6, 5, 4, 3));
    assert_eq!(FloodPeriods::unpack(-1), p(65535, 0, 0, 0, 0));
    assert_eq!(FloodPeriods::unpack(-0x101), p(65535, 65535, 0, 0, 0));
    assert_eq!(FloodPeriods::unpack(0), FloodPeriods::default());
}

/// A row of values parses as `atoi` reads them: missing columns and junk read as 0 and "".
#[test]
fn values_read_as_atoi_and_get_value() {
    let v: Vec<Vec<u8>> = vec![b"12abc".to_vec(), b"bob".to_vec(), b"".to_vec()];
    let u = User::from_values(&v);
    assert_eq!(
        (u.id, u.user_name.as_str(), u.password.as_str()),
        (12, "bob", "")
    );
    assert_eq!((u.flags, u.scram_record.as_str()), (0, ""));
    let l = Level::from_values(&[b"1".to_vec(), b"2".to_vec(), b"3".to_vec(), b"-1".to_vec()]);
    assert_eq!(l.flags, u32::MAX, "C's int to unsigned conversion");
}

/// Text in a `SQL_ASCII` database holding Latin-1 bytes reads as Latin-1 (phase 1's rule); UTF-8 stays UTF-8.
#[tokio::test]
async fn latin1_text_reads_as_latin1() {
    let Some(db) = gnuworld_database_in("records_latin1", Encoding::SqlAscii).await else {
        return;
    };
    let p = &db.pool;
    exec(
        p,
        "INSERT INTO users (user_name, password, url, email, last_updated) VALUES \
         (E'jos\\xe9', '', E'caf\\xe9', E'na\\xc3\\xafve', 1)",
    )
    .await;
    let all = load_all(p).await.unwrap();
    let [Row::User(u)] = &all[0].1[..] else {
        panic!("{:?}", all[0])
    };
    assert_eq!(
        (u.user_name.as_str(), u.url.as_str(), u.email.as_str()),
        ("josé", "café", "naïve")
    );
}

/// The schema check covers the cache's columns: a missing `levels.suspend_reason` is named.
#[tokio::test]
async fn the_schema_check_names_a_missing_cache_column() {
    let Some(db) = seeded_database("records_schema").await else {
        return;
    };
    assert_eq!(schema::check(&db.pool).await.unwrap(), Ok(()));
    exec(&db.pool, "ALTER TABLE levels DROP COLUMN suspend_reason").await;
    assert_eq!(
        schema::check(&db.pool).await.unwrap(),
        Err(SchemaError::MissingColumn {
            table: "levels".into(),
            column: "suspend_reason".into()
        })
    );
}

/// Q2 and S1 (the user's decision of 2026-12-23): a level cservice-api removed softly (`RemoveChannelMember`,
/// cservice-api db/queries/channel.sql 67-70, `deleted = 1`) is read nowhere: not by the full load, by its key, by
/// its channel's rows or by a batch of keys, as if the row were gone (GNUWorld does not read the column). A NULL or
/// 0 `deleted` is read.
#[tokio::test]
async fn a_soft_deleted_level_is_not_loaded() {
    let Some(db) = seeded_database("records_deleted").await else {
        return;
    };
    let p = &db.pool;
    let ids: (i32, i32) = sqlx::query_as(
        "SELECT (SELECT id FROM channels WHERE name = '#cs-a'), (SELECT id FROM users WHERE user_name = 'carol')",
    )
    .fetch_one(p)
    .await
    .unwrap();
    let key = Key::Level {
        channel_id: ids.0,
        user_id: ids.1,
    };
    let count = async || {
        let all = load_all(p).await.unwrap();
        let (_, levels) = all.iter().find(|(t, _)| *t == Table::Levels).unwrap();
        levels.len()
    };
    let set = async |deleted: &str| {
        exec(
            p,
            &format!(
                "UPDATE levels SET deleted = {deleted} WHERE channel_id = {} AND user_id = {}",
                ids.0, ids.1
            ),
        )
        .await;
    };
    assert_eq!(count().await, 10);
    set("1").await;
    assert_eq!(count().await, 9);
    assert_eq!(load_row(p, &key).await.unwrap(), None);
    assert_eq!(
        load_keys(p, Table::Levels, std::slice::from_ref(&key))
            .await
            .unwrap(),
        []
    );
    let carol = |rows: &[Row]| {
        rows.iter()
            .any(|r| matches!(r, Row::Level(l) if l.user_id == ids.1))
    };
    assert!(!carol(&load_channel_rows(p, ids.0).await.unwrap()));
    for live in ["0", "NULL"] {
        set(live).await;
        assert_eq!(count().await, 10, "deleted = {live}");
        assert!(load_row(p, &key).await.unwrap().is_some());
        assert_eq!(
            load_keys(p, Table::Levels, std::slice::from_ref(&key))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(carol(&load_channel_rows(p, ids.0).await.unwrap()));
    }
}
