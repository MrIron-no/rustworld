//! Tests of the store: key normalisation and netblock order, and the reads and writes of every table against a test
//! database.

use std::time::Duration;

use rustworld_util::ip::Cidr;

use super::*;

const T0: i64 = 1_700_000_000_123;

/// A [`Store`] together with the guard of its test database, which is dropped with it.
struct TestStore {
    store: Store,
    _db: crate::tests::TestDb,
}

impl std::ops::Deref for TestStore {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl std::ops::DerefMut for TestStore {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.store
    }
}

/// A store on a fresh, migrated database, or `None` without `RUSTWORLD_TEST_PG`.
async fn store(test: &str) -> Option<TestStore> {
    let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
        return None;
    };
    let db = crate::tests::create_test_database(&url).await;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    Some(TestStore {
        store: Store::open(pool).await.unwrap(),
        _db: db,
    })
}

/// The cache matches what a fresh load reads from the database.
async fn assert_cache_in_sync(s: &Store) {
    assert_eq!(&s.load_all().await.unwrap(), s.snapshot());
}

fn new_oper(account: &str, level: i16) -> NewOper {
    NewOper {
        account: account.to_owned(),
        account_id: None,
        level,
        server: None,
        email: None,
        created_by: Some("admin".to_owned()),
        at: T0,
    }
}

#[test]
fn netblock_order_is_longest_prefix_first() {
    let nb = |c: &str| Netblock {
        cidr: Cidr::parse(c).unwrap(),
        group_id: 1,
        added_by: None,
        added_at: None,
    };
    let mut v = vec![
        nb("0.0.0.0/0"),
        nb("10.1.0.0/16"),
        nb("::/0"),
        nb("10.1.2.0/24"),
    ];
    sort_netblocks(&mut v);
    let bits: Vec<u8> = v.iter().map(|n| n.cidr.bits()).collect();
    assert_eq!(bits, [24, 16, 0, 0]);
}

#[test]
fn mixed_families_pick_their_own_longest_prefix() {
    let nb = |c: &str, group_id: i32| Netblock {
        cidr: Cidr::parse(c).unwrap(),
        group_id,
        added_by: None,
        added_at: None,
    };
    let mut v = vec![
        nb("::/0", 1),
        nb("10.0.0.0/8", 2),
        nb("2001:db8::/32", 3),
        nb("0.0.0.0/0", 4),
        nb("2001:db8:1::/48", 5),
        nb("10.1.2.0/24", 6),
        nb("2001:db8:1:2::/64", 7),
        nb("10.1.0.0/16", 8),
    ];
    sort_netblocks(&mut v);
    let best = |ip: &str| {
        let ip = ip.parse().unwrap();
        v.iter().find(|n| n.cidr.contains(ip)).unwrap().group_id
    };
    assert_eq!(best("2001:db8:1:2::1"), 7);
    assert_eq!(best("2001:db8:1:3::1"), 5);
    assert_eq!(best("2001:db8:2::1"), 3);
    assert_eq!(best("2001:db9::1"), 1);
    assert_eq!(best("10.1.2.3"), 6);
    assert_eq!(best("10.1.3.3"), 8);
    assert_eq!(best("10.2.0.1"), 2);
    assert_eq!(best("192.0.2.1"), 4);
}

#[test]
fn account_keys_fold_ascii_only() {
    assert_eq!(account_key("Alice"), "alice");
    assert_eq!(account_key("ÅSA"), "Åsa");
}

#[tokio::test]
async fn non_ascii_accounts_are_invalid() {
    let Some(mut store) = store("non_ascii_accounts_are_invalid").await else {
        return;
    };
    let err = store.add_oper(&new_oper("Åsa", 2)).await.unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
}

#[tokio::test]
async fn open_loads_the_seed_rows() {
    let Some(s) = store("open_loads_the_seed_rows").await else {
        return;
    };
    assert_eq!(s.settings(), &Settings::default());
    let groups: Vec<&str> = s.limit_groups().map(|g| g.name.as_str()).collect();
    assert_eq!(groups, ["default32", "default24", "default48", "default64"]);
    let blocks: Vec<String> = s.netblocks().iter().map(|n| n.cidr.to_string()).collect();
    assert_eq!(blocks, ["0.0.0.0/0", "0.0.0.0/0", "::/0", "::/0"]);
    assert_eq!(s.opers().count(), 0);
    assert_eq!(s.max_users().await.unwrap(), None);
}

#[tokio::test]
async fn opers_crud() {
    let Some(mut s) = store("opers_crud").await else {
        return;
    };
    let o = s.add_oper(&new_oper("Alice", 3)).await.unwrap();
    assert_eq!(o.account, "alice");
    assert_eq!(o.level, 3);
    assert!(o.need_op && !o.auto_op && !o.get_logs && o.use_notice);
    assert_eq!(o.created_at, T0);
    assert_eq!(o.updated_by.as_deref(), Some("admin"));
    // Lookups ignore case.
    assert_eq!(s.oper_by_account("ALICE"), Some(&o));
    assert_eq!(s.opers().count(), 1);

    // Duplicate account (any case) and an out-of-range level.
    assert!(matches!(
        s.add_oper(&new_oper("alice", 2)).await,
        Err(StoreError::Exists(_))
    ));
    assert!(matches!(
        s.add_oper(&new_oper("bob", 6)).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(s.oper_by_account("bob").is_none());

    let patch = OperPatch {
        level: Some(2),
        server: Some(Some("hub.example.net".to_owned())),
        need_op: Some(false),
        auto_op: Some(true),
        get_logs: Some(false),
        use_notice: Some(false),
        email: Some(Some("a@example.net".to_owned())),
        suspension: Some(Some(Suspension {
            until: T0 + 60_000,
            level: Some(2),
            by: "root".to_owned(),
            reason: "testing".to_owned(),
        })),
    };
    let u = s
        .update_oper("ALICE", &patch, "root", T0 + 1000)
        .await
        .unwrap();
    assert_eq!(u.level, 2);
    assert_eq!(u.server.as_deref(), Some("hub.example.net"));
    assert!(!u.need_op && u.auto_op && !u.get_logs && !u.use_notice);
    assert_eq!(u.email.as_deref(), Some("a@example.net"));
    assert_eq!(u.suspended_until, Some(T0 + 60_000));
    assert_eq!(u.suspend_level, Some(2));
    assert_eq!(u.suspended_by.as_deref(), Some("root"));
    assert_eq!(u.suspend_reason.as_deref(), Some("testing"));
    assert_eq!(u.updated_by.as_deref(), Some("root"));
    assert_eq!(u.updated_at, T0 + 1000);
    assert_eq!(u.created_at, T0);
    assert_cache_in_sync(&s).await;

    // Unsuspend and clear the server; untouched fields stay.
    let clear = OperPatch {
        server: Some(None),
        suspension: Some(None),
        ..OperPatch::default()
    };
    let u = s
        .update_oper("alice", &clear, "root", T0 + 2000)
        .await
        .unwrap();
    assert_eq!(u.server, None);
    assert_eq!(u.suspended_until, None);
    assert_eq!(u.suspend_level, None);
    assert_eq!(u.suspended_by, None);
    assert_eq!(u.suspend_reason, None);
    assert_eq!(u.level, 2);
    assert!(u.auto_op);
    assert_cache_in_sync(&s).await;

    // A bad level is refused and the cache keeps the old row.
    let bad = OperPatch {
        level: Some(0),
        ..OperPatch::default()
    };
    assert!(matches!(
        s.update_oper("alice", &bad, "root", T0).await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(s.oper_by_account("alice").unwrap().level, 2);
    assert!(matches!(
        s.update_oper("nobody", &clear, "root", T0).await,
        Err(StoreError::NotFound)
    ));

    // Rights: set, overwrite, clear; removing the oper drops them.
    let id = u.id;
    s.set_right(id, "gline", true).await.unwrap();
    s.set_right(id, "KILL", false).await.unwrap();
    s.set_right(id, "GLINE", false).await.unwrap();
    let rights: Vec<(String, bool)> = s
        .rights(id)
        .map(|r| (r.command.clone(), r.granted))
        .collect();
    assert_eq!(
        rights,
        [("GLINE".to_owned(), false), ("KILL".to_owned(), false)]
    );
    s.clear_right(id, "kill").await.unwrap();
    assert!(matches!(
        s.clear_right(id, "KILL").await,
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        s.set_right(id + 100, "GLINE", true).await,
        Err(StoreError::NotFound)
    ));
    assert_eq!(s.rights(id).count(), 1);
    assert_cache_in_sync(&s).await;

    s.remove_oper("Alice").await.unwrap();
    assert!(s.oper_by_account("alice").is_none());
    assert_eq!(s.rights(id).count(), 0);
    assert!(matches!(
        s.remove_oper("alice").await,
        Err(StoreError::NotFound)
    ));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ccontrol.oper_rights")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_cache_in_sync(&s).await;
}

#[tokio::test]
async fn clear_rights_drops_every_override_of_one_oper() {
    let Some(mut s) = store("clear_rights_drops_every_override_of_one_oper").await else {
        return;
    };
    let a = s.add_oper(&new_oper("alice", 2)).await.unwrap().id;
    let b = s.add_oper(&new_oper("bob", 2)).await.unwrap().id;
    s.set_right(a, "GLINE", true).await.unwrap();
    s.set_right(a, "KILL", false).await.unwrap();
    s.set_right(b, "GLINE", true).await.unwrap();
    assert_eq!(s.clear_rights(a).await.unwrap(), 2);
    assert_eq!(s.rights(a).count(), 0);
    assert_eq!(s.rights(b).count(), 1);
    assert_cache_in_sync(&s).await;
    // Nothing left to clear is not an error.
    assert_eq!(s.clear_rights(a).await.unwrap(), 0);
    assert_eq!(s.clear_rights(a + 100).await.unwrap(), 0);
    assert_cache_in_sync(&s).await;
}

#[tokio::test]
async fn command_settings_crud() {
    let Some(mut s) = store("command_settings_crud").await else {
        return;
    };
    assert_eq!(s.command_settings().count(), 0);
    let c = s
        .set_command_setting(
            "gline",
            &CommandPatch {
                alias: Some(Some("gl".to_owned())),
                disabled: Some(true),
                min_level: Some(Some(3)),
                ..CommandPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        c,
        CommandSetting {
            name: "GLINE".to_owned(),
            alias: Some("GL".to_owned()),
            disabled: true,
            need_op: None,
            no_log: None,
            min_level: Some(3),
        }
    );
    // A second patch keeps the fields it does not name.
    let c = s
        .set_command_setting(
            "GLINE",
            &CommandPatch {
                disabled: Some(false),
                need_op: Some(Some(false)),
                no_log: Some(Some(true)),
                ..CommandPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(c.alias.as_deref(), Some("GL"));
    assert!(!c.disabled);
    assert_eq!(
        (c.need_op, c.no_log, c.min_level),
        (Some(false), Some(true), Some(3))
    );
    assert_eq!(s.command_setting("gline"), Some(&c));

    // The alias is unique, min_level is checked.
    assert!(matches!(
        s.set_command_setting(
            "KILL",
            &CommandPatch {
                alias: Some(Some("GL".to_owned())),
                ..CommandPatch::default()
            }
        )
        .await,
        Err(StoreError::Exists(_))
    ));
    assert!(matches!(
        s.set_command_setting(
            "KILL",
            &CommandPatch {
                min_level: Some(Some(9)),
                ..CommandPatch::default()
            }
        )
        .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(s.command_setting("KILL").is_none());
    assert_cache_in_sync(&s).await;
}

fn gline(mask: &str, expires_at: Option<i64>) -> NewGline {
    NewGline {
        mask: mask.to_owned(),
        reason: "spam".to_owned(),
        set_by: "alice".to_owned(),
        set_at: T0,
        expires_at,
        tracking_id: "U1700000000-1".to_owned(),
        updated_at: T0,
    }
}

#[tokio::test]
async fn glines_crud_and_expiry() {
    let Some(s) = store("glines_crud_and_expiry").await else {
        return;
    };
    let g = s
        .upsert_gline(&gline("*@1.2.3.4", Some(T0 + 1000)))
        .await
        .unwrap();
    assert_eq!(g.mask, "*@1.2.3.4");
    assert_eq!(g.expires_at, Some(T0 + 1000));
    assert_eq!(s.gline("*@1.2.3.4").await.unwrap(), Some(g.clone()));

    // Upsert by mask replaces the row in place.
    let mut again = gline("*@1.2.3.4", Some(T0 + 5000));
    again.reason = "more spam".to_owned();
    again.updated_at = T0 + 10;
    let g2 = s.upsert_gline(&again).await.unwrap();
    assert_eq!(g2.id, g.id);
    assert_eq!(g2.reason, "more spam");
    assert_eq!(g2.expires_at, Some(T0 + 5000));
    assert_eq!(g2.updated_at, T0 + 10);

    s.upsert_gline(&gline("*@5.6.7.8", Some(T0 + 100)))
        .await
        .unwrap();
    s.upsert_gline(&gline("#badchan", None)).await.unwrap();
    assert_eq!(s.glines().await.unwrap().len(), 3);

    // Only the expired, non-permanent row goes.
    assert_eq!(s.expire_glines(T0 + 1000).await.unwrap(), 1);
    let masks: Vec<String> = s
        .glines()
        .await
        .unwrap()
        .into_iter()
        .map(|g| g.mask)
        .collect();
    assert_eq!(masks, ["#badchan", "*@1.2.3.4"]);
    assert_eq!(s.expire_glines(T0 + 1_000_000).await.unwrap(), 1);
    assert_eq!(s.gline("#badchan").await.unwrap().unwrap().expires_at, None);

    s.remove_gline("#badchan").await.unwrap();
    assert!(matches!(
        s.remove_gline("#badchan").await,
        Err(StoreError::NotFound)
    ));
    assert!(s.glines().await.unwrap().is_empty());
}

#[tokio::test]
async fn servers_crud() {
    let Some(s) = store("servers_crud").await else {
        return;
    };
    let srv = s.add_server("Hub.Example.Net", true, T0).await.unwrap();
    assert_eq!(
        srv,
        TrackedServer {
            name: "hub.example.net".to_owned(),
            report_missing: true,
            last_linked: None,
            last_split: None,
            added_at: T0,
        }
    );
    assert!(matches!(
        s.add_server("hub.example.net", false, T0).await,
        Err(StoreError::Exists(_))
    ));
    assert!(s.mark_linked("HUB.example.net", T0 + 1).await.unwrap());
    // A split returns the tracked row, under its stored spelling.
    let split = s
        .mark_split("HUB.Example.net", T0 + 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(split.name, "hub.example.net");
    assert_eq!(split.last_split, Some(T0 + 2));
    assert!(split.report_missing);
    assert_eq!(s.mark_split("leaf.example.net", T0).await.unwrap(), None);
    assert!(!s.mark_linked("leaf.example.net", T0).await.unwrap());
    s.set_report_missing("hub.example.net", false)
        .await
        .unwrap();
    assert!(matches!(
        s.set_report_missing("leaf.example.net", false).await,
        Err(StoreError::NotFound)
    ));
    let all = s.servers().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].last_linked, Some(T0 + 1));
    assert_eq!(all[0].last_split, Some(T0 + 2));
    assert!(!all[0].report_missing);
    s.remove_server("HUB.EXAMPLE.NET").await.unwrap();
    assert!(matches!(
        s.remove_server("hub.example.net").await,
        Err(StoreError::NotFound)
    ));
    assert!(s.servers().await.unwrap().is_empty());
}

#[tokio::test]
async fn limits_crud() {
    let Some(mut s) = store("limits_crud").await else {
        return;
    };
    let mut new = NewLimitGroup::new("isp", 10, 4);
    new.email = Some("abuse@isp.example".to_owned());
    new.added_by = Some("alice".to_owned());
    new.added_at = Some(T0);
    let g = s.add_limit_group(&new).await.unwrap();
    assert_eq!(g.name, "isp");
    assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), (32, 64));
    assert_eq!((g.max_clones, g.max_ident), (10, 4));
    assert!(g.active && !g.force_count && !g.no_gline && !g.is_group && !g.gline_unidented);
    assert_eq!(g.added_at, Some(T0));
    assert_eq!(s.limit_group_by_name("isp"), Some(&g));

    assert!(matches!(
        s.add_limit_group(&new).await,
        Err(StoreError::Exists(_))
    ));
    assert!(matches!(
        s.add_limit_group(&NewLimitGroup::new("zero", 0, 1)).await,
        Err(StoreError::Invalid(_))
    ));

    let mut changed = g.clone();
    changed.name = "isp2".to_owned();
    changed.email = None;
    changed.clone_cidr_v4 = 24;
    changed.clone_cidr_v6 = 48;
    changed.max_clones = 20;
    changed.max_ident = 5;
    changed.force_count = true;
    changed.gline_unidented = true;
    changed.active = false;
    changed.no_gline = true;
    changed.is_group = true;
    changed.modified_by = Some("bob".to_owned());
    changed.modified_at = Some(T0 + 5);
    let u = s.update_limit_group(&changed).await.unwrap();
    assert_eq!(u, changed);
    assert!(s.limit_group_by_name("isp").is_none());
    let mut bad = u.clone();
    bad.clone_cidr_v4 = 33;
    assert!(matches!(
        s.update_limit_group(&bad).await,
        Err(StoreError::Invalid(_))
    ));
    let mut gone = u.clone();
    gone.id = 9999;
    assert!(matches!(
        s.update_limit_group(&gone).await,
        Err(StoreError::NotFound)
    ));
    assert_cache_in_sync(&s).await;

    // Netblocks: longest prefix first; a block the group holds already and unknown groups refused, a block another
    // group holds shared.
    let nb = |c: &str, group_id: i32| Netblock {
        cidr: Cidr::parse(c).unwrap(),
        group_id,
        added_by: Some("alice".to_owned()),
        added_at: Some(T0),
    };
    s.add_netblock(&nb("10.0.0.0/8", u.id)).await.unwrap();
    s.add_netblock(&nb("10.1.2.0/24", u.id)).await.unwrap();
    s.add_netblock(&nb("2001:db8::/32", u.id)).await.unwrap();
    assert!(matches!(
        s.add_netblock(&nb("10.0.0.0/8", u.id)).await,
        Err(StoreError::Exists(_))
    ));
    assert!(matches!(
        s.add_netblock(&nb("192.168.0.0/16", 9999)).await,
        Err(StoreError::NotFound)
    ));
    let other = s
        .add_limit_group(&NewLimitGroup::new("other", 10, 4))
        .await
        .unwrap();
    s.add_netblock(&nb("10.0.0.0/8", other.id)).await.unwrap();
    let blocks: Vec<String> = s.netblocks().iter().map(|n| n.cidr.to_string()).collect();
    assert_eq!(
        blocks,
        [
            "2001:db8::/32",
            "10.1.2.0/24",
            "10.0.0.0/8",
            "10.0.0.0/8",
            "0.0.0.0/0",
            "0.0.0.0/0",
            "::/0",
            "::/0"
        ]
    );
    let from_db: Vec<u8> = s
        .load_all()
        .await
        .unwrap()
        .netblocks
        .iter()
        .map(|n| n.cidr.bits())
        .collect();
    assert_eq!(from_db, [32, 24, 8, 8, 0, 0, 0, 0]);
    assert_cache_in_sync(&s).await;

    // Removing a shared block from one group leaves it with the other.
    s.remove_netblock(&Cidr::parse("10.0.0.0/8").unwrap(), u.id)
        .await
        .unwrap();
    assert!(matches!(
        s.remove_netblock(&Cidr::parse("10.0.0.0/8").unwrap(), u.id)
            .await,
        Err(StoreError::NotFound)
    ));
    assert!(
        s.netblocks()
            .iter()
            .any(|n| n.cidr.to_string() == "10.0.0.0/8" && n.group_id == other.id)
    );
    s.remove_limit_group("other").await.unwrap();
    assert_cache_in_sync(&s).await;

    // Removing the group takes its netblocks along.
    s.remove_limit_group("isp2").await.unwrap();
    assert!(matches!(
        s.remove_limit_group("isp2").await,
        Err(StoreError::NotFound)
    ));
    assert_eq!(s.netblocks().len(), 4);
    assert_cache_in_sync(&s).await;
}

#[tokio::test]
async fn nomode_crud() {
    let Some(mut s) = store("nomode_crud").await else {
        return;
    };
    let c = s
        .add_nomode("#Chan[1]", "hands off", "alice", T0)
        .await
        .unwrap();
    assert_eq!(c.name, "#chan{1}");
    assert_eq!(c.added_at, Some(T0));
    assert_eq!(s.nomode("#CHAN{1}"), Some(&c));
    assert!(matches!(
        s.add_nomode("#chan{1}", "again", "bob", T0).await,
        Err(StoreError::Exists(_))
    ));
    assert_eq!(s.nomode_channels().count(), 1);
    assert_cache_in_sync(&s).await;
    s.remove_nomode("#CHAN[1]").await.unwrap();
    assert!(s.nomode("#chan{1}").is_none());
    assert!(matches!(
        s.remove_nomode("#chan{1}").await,
        Err(StoreError::NotFound)
    ));
    assert_cache_in_sync(&s).await;
}

#[tokio::test]
async fn settings_are_stored() {
    let Some(mut s) = store("settings_are_stored").await else {
        return;
    };
    s.set_setting("cclones_gline_time", "90m").await.unwrap();
    s.set_setting("sync_network_glines", "false").await.unwrap();
    assert_eq!(s.settings().cclones_gline_time, Duration::from_secs(5400));
    assert!(!s.settings().sync_network_glines);
    assert!(matches!(
        s.set_setting("gline_burst_count", "many").await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        s.set_setting("nope", "1").await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(s.settings().gline_burst_count, 5);
    let stored: String =
        sqlx::query_scalar("SELECT value FROM ccontrol.settings WHERE key = 'cclones_gline_time'")
            .fetch_one(&s.pool)
            .await
            .unwrap();
    assert_eq!(stored, "1h30m");
    assert_cache_in_sync(&s).await;

    // A bad value in the table is skipped with a warning: the setting keeps its default, the others load, and
    // opening the store still succeeds.
    s.set_setting("gline_burst_count", "7").await.unwrap();
    sqlx::query("UPDATE ccontrol.settings SET value = 'x' WHERE key = 'gline_burst_count'")
        .execute(&s.pool)
        .await
        .unwrap();
    let loaded = s.load_all().await.unwrap().settings;
    assert_eq!(loaded.gline_burst_count, 5);
    assert_eq!(loaded.cclones_gline_time, Duration::from_secs(5400));
    let reopened = Store::open(s.pool.clone()).await.unwrap();
    assert_eq!(reopened.settings(), &loaded);
}

#[tokio::test]
async fn max_users_only_increase() {
    let Some(s) = store("max_users_only_increase").await else {
        return;
    };
    assert!(s.record_max_users(100, T0).await.unwrap());
    assert_eq!(
        s.max_users().await.unwrap(),
        Some(MaxUsers { count: 100, at: T0 })
    );
    assert!(!s.record_max_users(100, T0 + 1).await.unwrap());
    assert!(!s.record_max_users(50, T0 + 2).await.unwrap());
    assert!(s.record_max_users(101, T0 + 3).await.unwrap());
    assert_eq!(
        s.max_users().await.unwrap(),
        Some(MaxUsers {
            count: 101,
            at: T0 + 3
        })
    );
}

/// A new oper starts without copies of the log lines; an oper from before that default keeps its setting (needs
/// `RUSTWORLD_TEST_PG`).
#[tokio::test]
async fn get_logs_defaults_to_off_and_existing_opers_keep_theirs() {
    let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!(
            "skipping get_logs_defaults_to_off_and_existing_opers_keep_theirs: RUSTWORLD_TEST_PG is not set"
        );
        return;
    };
    let db = crate::tests::create_test_database(&url).await;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    let before: &'static sqlx::migrate::Migrator = Box::leak(Box::new(sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(crate::MIGRATOR.migrations[..2].to_vec()),
        ..sqlx::migrate::Migrator::DEFAULT
    }));
    rustworld_db::migrate::run_embedded(&pool, before, crate::SCHEMA)
        .await
        .unwrap();
    sqlx::query("INSERT INTO ccontrol.opers (account, level) VALUES ('old', 2)")
        .execute(&pool)
        .await
        .unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    let mut s = Store::open(pool).await.unwrap();
    assert!(s.oper_by_account("old").unwrap().get_logs);
    assert!(!s.add_oper(&new_oper("new", 2)).await.unwrap().get_logs);
    drop(db);
}
