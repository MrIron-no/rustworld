//! Test databases on the server `RUSTWORLD_TEST_PG` names, one per test, and the crate-level tests.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rustworld_core::{Module, ModuleError, Presence, Scope};

use super::*;

/// The prefix of test database names.
const PREFIX: &str = "rw_dronescan_";

/// How old a test database may get before a later run drops it as left behind, in seconds.
const STALE_DB_SECS: u64 = 3600;

/// A database made for one test, dropped (`WITH (FORCE)`) when the guard goes. Its name is
/// `rw_dronescan_<unix seconds>_<pid>_<n>`, so one left behind by a killed process can be told apart by age.
pub(crate) struct TestDb {
    /// The database's URL.
    pub(crate) url: String,
    /// The database's name.
    pub(crate) name: String,
    /// The URL of the server's database, used to create and drop this one.
    admin_url: String,
}

impl Drop for TestDb {
    fn drop(&mut self) {
        // The test's runtime may be single-threaded and still running: drop on a thread with a runtime of its own.
        let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
        let done = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(drop_database(&admin_url, &name));
        })
        .join();
        if done.is_err() {
            eprintln!("dropping the test database {} failed", self.name);
        }
    }
}

/// When the test database `name` was made (unix seconds), if `name` is one.
fn created_secs(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(PREFIX)?;
    let parts: Vec<&str> = rest.split('_').collect();
    let [secs, pid, n] = parts.as_slice() else {
        return None;
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !(digits(secs) && digits(pid) && digits(n)) {
        return None;
    }
    secs.parse().ok()
}

/// Drops the test database `name` on the server at `admin_url`; a failure is reported and otherwise ignored.
async fn drop_database(admin_url: &str, name: &str) {
    use sqlx::Connection;
    if created_secs(name).is_none() {
        return;
    }
    let result = async {
        let mut conn = sqlx::PgConnection::connect(admin_url).await?;
        // An identifier cannot be bound; the name was checked to be the prefix and digits.
        sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
            .execute(&mut conn)
            .await?;
        conn.close().await
    }
    .await;
    if let Err(e) = result {
        eprintln!("dropping the test database {name} failed: {e}");
    }
}

/// Drops the test databases older than [`STALE_DB_SECS`] at `now_secs`.
async fn drop_stale_databases(admin_url: &str, now_secs: u64) {
    let admin = sqlx::PgPool::connect(admin_url).await.unwrap();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT datname FROM pg_database WHERE datname LIKE 'rw\\_dronescan\\_%'",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    admin.close().await;
    for name in names {
        if created_secs(&name).is_some_and(|at| at.saturating_add(STALE_DB_SECS) < now_secs) {
            drop_database(admin_url, &name).await;
        }
    }
}

/// An empty database for `test` on the `RUSTWORLD_TEST_PG` server, or `None` (with a note) when it is not set. The
/// first call in a process also drops the test databases left behind by earlier runs.
pub(crate) async fn test_database(test: &str) -> Option<TestDb> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    static SWEPT: AtomicBool = AtomicBool::new(false);
    let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
        return None;
    };
    let now_secs = rustworld_util::time::now_unix_ms() / 1000;
    if !SWEPT.swap(true, Ordering::Relaxed) {
        drop_stale_databases(&url, now_secs).await;
    }
    let name = format!(
        "{PREFIX}{now_secs}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let base = url.rsplit_once('/').unwrap().0;
    Some(TestDb {
        url: format!("{base}/{name}"),
        name,
        admin_url: url,
    })
}

#[test]
fn test_database_names_carry_their_creation_time() {
    assert_eq!(
        created_secs("rw_dronescan_1700000000_12_3"),
        Some(1_700_000_000)
    );
    for other in [
        "rw_dronescan_1_2",
        "rw_dronescan_1x_2_3",
        "rw_ccontrol_1700000000_12_3",
    ] {
        assert_eq!(created_secs(other), None, "{other}");
    }
}

fn table(s: &str) -> toml::Table {
    toml::from_str(s).unwrap()
}

#[test]
fn kind_and_schema_are_dronescan() {
    assert_eq!((KIND, SCHEMA), ("dronescan", "dronescan"));
}

#[test]
fn factory_rejects_bad_config() {
    assert!(matches!(
        factory(&table("nick = \"1x\"")),
        Err(ModuleError::Config(_))
    ));
}

#[test]
fn the_manifest_declares_presence_events_scopes_and_notes() {
    let m = factory(&table("")).unwrap().manifest();
    assert!(matches!(
        &m.presence,
        Presence::Pseudo { nick, channels, .. } if nick == "E" && channels == &["#ds.console".to_owned()]
    ));
    assert_eq!(
        m.scopes,
        [
            Scope::Pseudo,
            Scope::ServerNotice,
            Scope::ChannelMode,
            Scope::ChannelTopic,
            Scope::ChannelInvite,
            Scope::Gline,
            Scope::UserKill,
            Scope::ChannelBurst,
            Scope::ChannelJoin,
            Scope::AccountSet,
            Scope::AccountLookup,
            Scope::QueryXquery
        ]
        .into_iter()
        .collect()
    );
    for scope in &m.scopes {
        assert!(m.network.scope_notes.contains_key(scope), "{scope}");
    }
    assert_eq!(m.network.scope_notes.len(), m.scopes.len());
    for kind in [
        EventKind::Message,
        EventKind::Join,
        EventKind::Part,
        EventKind::Kick,
        EventKind::OperChange,
        EventKind::UserConnected,
        EventKind::UserQuit,
        EventKind::UserKilled,
        EventKind::NickChange,
        EventKind::ServerLinked,
        EventKind::ServerSplit,
        EventKind::Timer,
        EventKind::PoolLanded,
        EventKind::PoolRefused,
        EventKind::PoolGone,
    ] {
        assert!(m.subscription.kinds.contains(&kind), "{kind:?}");
    }
    // The spy clients: max_spy_clients and one more, any nick (theirs come from the table, with GNUWorld's 1-99
    // suffix on a collision), GNUWorld's default modes.
    assert_eq!(m.network.extra_pseudo_users, 11);
    assert_eq!(m.network.extra_nicks, ["*"]);
    assert_eq!(m.network.extra_umodes, "+i");
    assert_eq!(m.network.extra_note, "spy clients");
    let few = factory(&table("max_spy_clients = 0")).unwrap().manifest();
    assert_eq!(few.network.extra_pseudo_users, 1);
    assert!(!m.control);
    assert!(m.temp_nicks.is_empty());
    // The console channel is the log channel: every record but the sub-targets GNUWorld keeps out of its console.
    assert_eq!(
        m.log_channels,
        [rustworld_core::LogChannel {
            channel: "#ds.console".to_owned(),
            targets: vec![],
            exclude: vec![
                "event".into(),
                "action".into(),
                "command".into(),
                "log".into()
            ],
        }]
    );
}

#[test]
fn reload_accepts_only_an_unchanged_file() {
    let current = Config::parse(&table("")).unwrap();
    assert!(reload_config(&current, &table("nick = \"E\"")).is_ok());
    assert!(matches!(
        reload_config(&current, &table("nick = \"F\"")),
        Err(ModuleError::Config(_))
    ));
}

/// Without a database `init` fails the instance.
#[tokio::test]
async fn init_needs_a_database() {
    let mut m = Dronescan::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = rustworld_core::Ctx::new_for_test("dronescan", Default::default(), None);
    assert!(matches!(m.init(&ctx).await, Err(ModuleError::Other(_))));
}

/// Adds drone channels to `net`: `#drones`, ten clients `qqqqq0` … `qqqqq9` (sessions 101 to 110, real name `bot`,
/// unopped, only there), and `#fine` and `#lobby`, ten clients `fine0` … `fine9` (sessions 111 to 120, distinct real
/// names, `fine0` opped in both). Calibrated with the default settings, `#drones` fails five tests (50) and is
/// reported; `#fine` and `#lobby` fail at most ABNORMALS and RANGE (the scores differ only by a digit) and are not.
pub(crate) fn with_drones(mut net: rustworld_mesh::State) -> rustworld_mesh::State {
    use rustworld_mesh::SessionId;
    use rustworld_mesh::testkit::StateBuilder;
    let mut b = StateBuilder::new();
    for i in 0..10u128 {
        b = b
            .user(101 + i, &format!("qqqqq{i}"), "d", "d.example", "10.1.0.1")
            .member("#drones", 101 + i, false, false);
        b = b
            .user(111 + i, &format!("fine{i}"), "f", "f.example", "10.2.0.1")
            .member("#fine", 111 + i, i == 0, false)
            .member("#lobby", 111 + i, i == 0, false);
    }
    let mut extra = b.build();
    for i in 0..10u128 {
        extra.users.get_mut(&SessionId(101 + i)).unwrap().realname = "bot".to_owned();
        extra.users.get_mut(&SessionId(111 + i)).unwrap().realname = format!("Fine {i}");
    }
    net.users.append(&mut extra.users);
    net.nicks.append(&mut extra.nicks);
    net.channels.append(&mut extra.channels);
    net
}
