//! mod.ccontrol end to end on the fake mesh, through the wiring `rustworld run` uses: the module registry, the core
//! (actor + host), the database registry, the audit log and writer, the logger with its IRC sinks (pumped into
//! `CoreHandle::post_log_line` exactly as `run` does) and the `FakeMesh`.
//!
//! The tests need PostgreSQL: they read `RUSTWORLD_TEST_PG` (for example `postgres://rw:rw@127.0.0.1:55432/rw`) and
//! are skipped with a printed notice when it is unset. Each runs in its own freshly created database, dropped at the
//! end (also when the test fails).
//!
//! The logger is installed with `set_default` (thread-local), so every test runs on the current-thread runtime of
//! `#[tokio::test]`, where the core, the modules and the sink pumps all run on the test's own thread.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MEMBER, inbound, unique, until_secs};
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::audit::{AuditLog, AuditWriter};
use rustworld_core::config;
use rustworld_core::{ModuleState, Registry};
use rustworld_db::{DbConfig, DbRegistry, NotifyHub};
use rustworld_log::LogHandle;
use rustworld_log::config::LogConfig;
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};
use rustworld_mesh::{
    Action, InboundQuery, InboundTarget, MsgKind, MsgTarget, QueryId, QueryKind, ServerId,
    SessionId, Source, Stamp, State,
};
use sqlx::{Connection, PgPool, Row};
use tracing::Dispatch;
use tracing::dispatcher::DefaultGuard;

const PG_ENV: &str = "RUSTWORLD_TEST_PG";
const INSTANCE: &str = "ccontrol";
const MSGCHAN: &str = "#opers";
const LIMITSCHAN: &str = "#ccontrol-limits";
/// The shared pool of the audit log (on the test database); the module has a pool of its own on it too.
const AUDIT_POOL: &str = "audit";

// ---------------------------------------------------------------------------------------------------------------------
// A fresh database per test.
// ---------------------------------------------------------------------------------------------------------------------

fn pg_url(test: &str) -> Option<String> {
    match std::env::var(PG_ENV) {
        Ok(url) if !url.is_empty() => Some(url),
        _ => {
            eprintln!("skipping {test}: {PG_ENV} is not set");
            None
        }
    }
}

/// Drops the test database when it goes out of scope, also when the test panics. `WITH (FORCE)` ends the connections
/// of pools that are still alive at that point.
struct TempDb {
    admin_url: String,
    name: String,
    url: String,
}

impl TempDb {
    async fn create(admin_url: &str) -> TempDb {
        let name = unique("rw_ccit").replace('-', "_");
        let mut conn = sqlx::PgConnection::connect(admin_url).await.unwrap();
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&mut conn)
            .await
            .unwrap();
        let base = admin_url.rsplit_once('/').unwrap().0;
        TempDb {
            admin_url: admin_url.to_owned(),
            url: format!("{base}/{name}"),
            name,
        }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let (admin, name) = (self.admin_url.clone(), self.name.clone());
        // A fresh thread with its own runtime: `drop` may run while the test's runtime is shutting down.
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(mut conn) = sqlx::PgConnection::connect(&admin).await {
                    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                        .execute(&mut conn)
                        .await;
                }
            });
        })
        .join();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The wiring.
// ---------------------------------------------------------------------------------------------------------------------

/// What differs between the tests' configs.
#[derive(Clone)]
struct Opts {
    bootstrap_coder: Option<&'static str>,
    maintenance_interval: &'static str,
    /// Give the instance its database (`[core.database]` in its file).
    grant_pool: bool,
    /// The `[oper_classes]` table of the module config, as TOML lines.
    oper_classes: &'static str,
    /// Bind the bootstrap oper to alice's account ID before the test (her first command does it), so the binding
    /// notice is not part of the test's first reply.
    bind_coder: bool,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            bootstrap_coder: Some("alice"),
            maintenance_interval: "60s",
            grant_pool: true,
            oper_classes: "",
            bind_coder: true,
        }
    }
}

/// The config files in the shape of docs/mod/ccontrol.md: `[[module]]` names the instance only; ccontrol.toml holds
/// its database (its own pool, `[core.database]`) and its log channels (`msgchan` and `limitschan`, posted with a
/// rate that never holds a test up). The audit log has a shared pool on the same database.
fn write_config(db_url: &str, o: &Opts) -> PathBuf {
    let dir = std::env::temp_dir().join(unique("rw-ccit"));
    std::fs::create_dir_all(&dir).unwrap();
    let bootstrap = o
        .bootstrap_coder
        .map(|a| format!("bootstrap_coder = \"{a}\"\n"))
        .unwrap_or_default();
    let database = if o.grant_pool {
        format!("[core.database]\nurl = \"{db_url}\"\nmax_connections = 6\nmin_connections = 0\n")
    } else {
        String::new()
    };
    std::fs::write(
        dir.join("ccontrol.toml"),
        format!(
            "nick = \"UWorld\"\nident = \"uworld\"\nhost = \"uworld.example.net\"\nrealname = \"Oper services\"\n\
             channels = [\"{MSGCHAN}\", \"{LIMITSCHAN}\"]\nmsgchan = \"{MSGCHAN}\"\nlimitschan = \"{LIMITSCHAN}\"\n\
             maintenance_interval = \"{}\"\n{bootstrap}\n[oper_classes]\n{}\n\
             [core.log]\nrate = {{ lines = 1000, per_secs = 1, burst = 1000 }}\n{database}",
            o.maintenance_interval, o.oper_classes
        ),
    )
    .unwrap();
    let text = format!(
        "[member]\nname = \"{MEMBER}\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n\
         [database.{AUDIT_POOL}]\nurl = \"{db_url}\"\nmax_connections = 2\nmin_connections = 0\n\
         [audit]\ndatabase = \"{AUDIT_POOL}\"\n\
         [logging]\ndefault = \"info\"\n\
         [[module]]\ninstance = \"{INSTANCE}\"\nkind = \"ccontrol\"\nconfig = \"ccontrol.toml\"\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// The registry of the binary (`run::registry`), restricted to the module under test.
fn registry() -> Registry {
    let mut r = Registry::new();
    r.register(
        rustworld_mod_ccontrol::KIND,
        rustworld_mod_ccontrol::factory,
    );
    r
}

/// Everything one test needs.
struct Env {
    core: CoreHandle,
    fake: FakeControl,
    /// A pool for the test's own queries.
    pool: PgPool,
    audit: AuditLog,
    writer: Option<AuditWriter>,
    log: Option<LogHandle>,
    /// The database registry the core adds the module's own pool to.
    db: DbRegistry,
    /// The process metrics the core records into.
    metrics: rustworld_metrics::Metrics,
    // Dropped last: the dispatcher guard first (it is the first field to be created), then the database.
    _dispatch: DefaultGuard,
    _db: TempDb,
}

impl Env {
    /// Starts the wiring of `run` on a fresh database and the network `initial`; waits until the module is running
    /// and its pseudo-user is on the network. `None` (skipped) without `RUSTWORLD_TEST_PG`.
    async fn start(test: &str, o: Opts, initial: State) -> Option<Env> {
        let admin_url = pg_url(test)?;
        let db = TempDb::create(&admin_url).await;
        let path = write_config(&db.url, &o);
        let loaded = config::load(&path).unwrap();

        // Logging, as `run` builds it, installed for this thread only.
        let log_cfg: LogConfig = toml::Value::Table(loaded.core.logging.clone())
            .try_into()
            .unwrap();
        let (subscriber, log) = rustworld_log::build(&log_cfg).unwrap();
        let dispatch = tracing::dispatcher::set_default(&Dispatch::new(subscriber));
        // No configured irc sink: the module's log channels are its own.
        let pumps = log.irc_pumps();
        assert!(pumps.is_empty());

        // Databases and the audit log, as `run` starts them.
        let configs = loaded
            .core
            .database
            .iter()
            .map(|(name, d)| {
                (
                    name.clone(),
                    DbConfig {
                        url: d.url.clone(),
                        max_connections: d.max_connections,
                        min_connections: d.min_connections,
                        connect_timeout_secs: d.connect_timeout_secs,
                    },
                )
            })
            .collect();
        let registry_db = DbRegistry::connect(&configs);
        let notify = NotifyHub::new(registry_db.clone());
        let pool = registry_db.get(AUDIT_POOL).unwrap();
        let (audit, writer) = AuditLog::start(pool.clone());

        let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
        let metrics = rustworld_metrics::Metrics::default();
        let services = Services {
            log: Some(log.clone()),
            db: Some(registry_db.clone()),
            notify: Some(notify),
            audit: Some(audit.clone()),
            config_path: Some(path.clone()),
            metrics: metrics.clone(),
            ..Services::default()
        };
        let core = Core::start(loaded, mesh, registry(), services);

        for mut pump in pumps {
            let core = core.clone();
            tokio::spawn(async move {
                while let Some(line) = pump.next_line().await {
                    if core
                        .post_log_line(&line.via, &line.channel, &line.text)
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }

        let env = Env {
            core,
            fake,
            pool,
            audit,
            writer: Some(writer),
            log: Some(log),
            db: registry_db,
            metrics,
            _dispatch: dispatch,
            _db: db,
        };
        env.fake.link();
        env.fake.push_live(initial, vec![]);
        if o.grant_pool {
            env.wait_running().await;
            // `Running` and the pseudo-user come before `init` has finished (migration, bootstrap): wait for the
            // tables and, with a bootstrap key, for its oper.
            let want = i64::from(o.bootstrap_coder.is_some());
            for _ in 0..10_000 {
                let opers: Result<i64, _> =
                    sqlx::query_scalar("SELECT count(*) FROM ccontrol.opers")
                        .fetch_one(&env.pool)
                        .await;
                if opers.is_ok_and(|n| n >= want) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            if o.bind_coder && o.bootstrap_coder == Some("alice") {
                let first = env.alice("HELP").await;
                assert!(
                    first
                        .iter()
                        .any(|l| l.starts_with("Your account ID (1) is now stored")),
                    "alice was not bound: {first:?}"
                );
            }
        }
        Some(env)
    }

    async fn wait_running(&self) {
        for _ in 0..10_000 {
            if let Ok(s) = self.core.status().await
                && s.ready
                && s.modules
                    .iter()
                    .any(|m| m.instance == INSTANCE && m.state == ModuleState::Running)
                && !self.fake.pseudo_users().is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        panic!("the module is not running with a pseudo-user after 30 s");
    }

    /// The module's pseudo-user.
    fn pseudo(&self) -> SessionId {
        *self.fake.pseudo_users().first().expect("a pseudo-user")
    }

    /// Stops the core, flushes the audit writer and closes the logger. (The database goes with the `TempDb`.)
    async fn finish(mut self) {
        let _ = self.core.shutdown("test over").await;
        if let Some(w) = self.writer.take() {
            w.shutdown(Duration::from_secs(5)).await;
        }
        drop(self.log.take());
        self.pool.close().await;
    }

    // --- observing the fake mesh ---------------------------------------------------------------------------------

    fn actions(&self) -> Vec<Action> {
        self.fake.submitted().into_iter().map(|(_, a)| a).collect()
    }

    /// The texts of the messages the module's pseudo-user put on `channel` (log lines), in order.
    fn channel_lines(&self, channel: &str) -> Vec<String> {
        self.actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::Message {
                    source: Source::Pseudo(_),
                    target: MsgTarget::Channel(c),
                    kind: MsgKind::Privmsg,
                    text,
                } if c.eq_ignore_ascii_case(channel) => Some(text),
                _ => None,
            })
            .collect()
    }

    async fn wait_channel_line(&self, channel: &str, what: &str, f: impl Fn(&str) -> bool) {
        until_secs(20, what, || {
            self.channel_lines(channel).iter().any(|l| f(l))
        })
        .await;
    }

    /// Sends `text` to the module's pseudo-user as `from` and returns the lines the module answered `from` with.
    ///
    /// The module handles messages one at a time in order, so a CTCP PING from the oper `alice` (session 1) queued
    /// behind the command is a barrier: when its answer is out, everything the command did is out too.
    async fn say(&self, from: u128, nick: &str, account: Option<&str>, text: &str) -> Vec<String> {
        let start = self.fake.submitted().len();
        let me = self.pseudo();
        self.fake.deliver(inbound(
            from,
            nick,
            account,
            false,
            InboundTarget::Pseudo(me),
            MsgKind::Privmsg,
            text,
        ));
        let token = unique("sync");
        let ping = format!("\u{1}PING {token}\u{1}");
        self.fake.deliver(inbound(
            1,
            "alice",
            Some("alice"),
            false,
            InboundTarget::Pseudo(me),
            MsgKind::Privmsg,
            &ping,
        ));
        until_secs(30, &format!("the answer to {text:?}"), || {
            self.fake.submitted()[start..]
                .iter()
                .any(|(_, a)| matches!(a, Action::Message { text, .. } if *text == ping))
        })
        .await;
        let mut out = Vec::new();
        for (_, a) in &self.fake.submitted()[start..] {
            if let Action::Message {
                target: MsgTarget::User(s),
                text: t,
                ..
            } = a
                && *s == sid(from)
                && *t != ping
            {
                out.push(t.clone());
            }
        }
        out
    }

    /// `say` as the oper `alice`.
    async fn alice(&self, text: &str) -> Vec<String> {
        self.say(1, "alice", Some("alice"), text).await
    }

    /// The reply to the registration check `query` (waits for it).
    async fn check_reply(&self, query: u64) -> String {
        until_secs(20, &format!("the reply to check {query}"), || {
            self.reply_of(query).is_some()
        })
        .await;
        self.reply_of(query).unwrap()
    }

    fn reply_of(&self, query: u64) -> Option<String> {
        self.actions().into_iter().find_map(|a| match a {
            Action::CheckReply { query: q, reply } if q == QueryId(query) => Some(reply),
            _ => None,
        })
    }

    /// Asks a registration check for client `key`.
    fn check(&self, id: u64, key: u64, nick: &str, ip: &str) {
        self.fake.query(InboundQuery {
            id: QueryId(id),
            from: DEFAULT_OWNER,
            kind: QueryKind::Check {
                key,
                query: format!("CHECK {nick} id{key} {ip} host{key}.example * :Real Name"),
            },
        });
    }

    // --- the database -------------------------------------------------------------------------------------------

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Networks.
// ---------------------------------------------------------------------------------------------------------------------

/// `alice` (session 1): services account `alice`, IRC operator.
fn with_alice(b: StateBuilder) -> StateBuilder {
    b.user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
}

fn base() -> StateBuilder {
    with_alice(StateBuilder::new())
}

fn net_member(id: u32, name: &str, role: NetRole) -> NetMember {
    NetMember {
        id: ircu3_core::ids::ServerId(id),
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }
}

/// Hub 1, leaf 2 and RustWorld's own member (`rw.test`, 7).
fn netconfig() -> NetConfig {
    NetConfig {
        version: 1,
        name: "testnet".into(),
        admin_key: [0; 32],
        members: vec![
            net_member(1, "hub.example.net", NetRole::Hub),
            net_member(2, "leaf.example.net", NetRole::Leaf),
            net_member(7, MEMBER, NetRole::Service),
        ],
        links: vec![],
        features: Default::default(),
        limits: Default::default(),
        quorum: Default::default(),
        settings: Default::default(),
        nick_jupes: Vec::new(),
        oper_classes: ircu3_core::oper::default_oper_classes(),
        p10: None,
        registration_checks: Vec::new(),
        sline: None,
        services: Vec::new(),
    }
}

fn is_notice_text(lines: &[String], f: impl Fn(&str) -> bool) -> bool {
    lines.iter().any(|l| f(l))
}

// ---------------------------------------------------------------------------------------------------------------------
// 1. Bootstrap.
// ---------------------------------------------------------------------------------------------------------------------

/// An empty database and `bootstrap_coder = "alice"`: alice is created as the CODER, gets the command list from HELP,
/// and users without an oper account (none, or an account that is not an oper) are ignored.
#[tokio::test]
async fn bootstrap_coder_is_created_and_only_opers_are_answered() {
    let initial = base()
        .user(2, "eve", "e", "e.example", "10.0.0.2")
        .user(3, "mallory", "m", "m.example", "10.0.0.3")
        .account(3, "mallory", 3, 0)
        // A re-registered "alice" (another account ID) and one whose account carries no ID, both IRC operators.
        .user(4, "imposter", "i", "i.example", "10.0.0.4")
        .account(4, "alice", 9, 0)
        .oper(4, "opers")
        .user(5, "noid", "n", "n.example", "10.0.0.5")
        .account(5, "alice", 0, 0)
        .oper(5, "opers")
        .build();
    let opts = Opts {
        bind_coder: false,
        ..Opts::default()
    };
    let Some(env) = Env::start("bootstrap", opts, initial).await else {
        return;
    };

    let row = sqlx::query("SELECT account, level, updated_by FROM ccontrol.opers")
        .fetch_all(&env.pool)
        .await
        .unwrap();
    assert_eq!(row.len(), 1, "exactly the bootstrap oper");
    assert_eq!(row[0].get::<String, _>("account"), "alice");
    assert_eq!(row[0].get::<i16, _>("level"), 5, "CODER");
    assert_eq!(
        row[0].get::<Option<String>, _>("updated_by").as_deref(),
        Some("bootstrap")
    );

    let row = sqlx::query("SELECT account_id FROM ccontrol.opers")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(
        row.get::<Option<i64>, _>("account_id"),
        None,
        "not bound yet"
    );

    // Her first command binds the oper to her account's ID, and she is told so in GNUWorld's words; the second does
    // not tell her again.
    let help = env.alice("HELP").await;
    assert_eq!(
        help[..2],
        [
            "Your account ID (1) is now stored in my database along with your account.",
            "This ensures that if your username expires and gets re-registered, I will see the difference. \
             You should never see this message again"
        ]
    );
    let row = sqlx::query("SELECT account_id FROM ccontrol.opers")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<Option<i64>, _>("account_id"), Some(1));
    let help = env.alice("HELP").await;
    assert!(
        !help.iter().any(|l| l.starts_with("Your account ID")),
        "{help:?}"
    );
    // The oper's account name is not enough: with another ID, or none, an IRC operator is told they are no oper.
    for (session, nick) in [(4, "imposter"), (5, "noid")] {
        let reply = env.say(session, nick, Some("alice"), "HELP").await;
        assert_eq!(
            reply,
            ["Sorry, you must be logged in to an oper account to run this command"],
            "{nick} was taken for the oper"
        );
    }
    assert!(!help.is_empty(), "HELP answered nothing");
    let joined = help.join(" ");
    for command in ["HELP", "GLINE", "ADDUSER", "LIMITS", "ANNOUNCE", "LASTCOM"] {
        assert!(joined.contains(command), "{command} missing from {help:?}");
    }

    // No account, and an account that is no oper: nothing at all (not even "Unknown command").
    assert!(env.say(2, "eve", None, "HELP").await.is_empty());
    assert!(
        env.say(3, "mallory", Some("mallory"), "HELP")
            .await
            .is_empty()
    );
    assert!(
        env.say(2, "eve", None, "GLINE *@x.example spam")
            .await
            .is_empty()
    );
    assert!(
        !env.actions()
            .iter()
            .any(|a| matches!(a, Action::Gline { .. })),
        "an unprivileged user's GLINE reached the network"
    );
    env.finish().await;
}

/// The account in `bootstrap_coder` is matched case-insensitively against the services account.
#[tokio::test]
async fn bootstrap_coder_account_matches_without_regard_to_case() {
    let initial = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "ALICE", 1, 0)
        .oper(1, "opers")
        .build();
    let opts = Opts {
        bootstrap_coder: Some("Alice"),
        ..Opts::default()
    };
    let Some(env) = Env::start("bootstrap_case", opts, initial).await else {
        return;
    };
    let help = env.say(1, "alice", Some("ALICE"), "HELP").await;
    assert!(!help.is_empty(), "the oper was not recognised");
    env.finish().await;
}

/// An oper who is not an IRC operator (no `+o`) gets nothing for a command that needs one (as in GNUWorld, silently,
/// with flood points), is told so for any other command (its own need-op flag), and the command does not run.
#[tokio::test]
async fn an_oper_without_irc_operator_status_is_refused_gline() {
    let initial = base()
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .account(2, "alice", 1, 0)
        .build();
    let Some(env) = Env::start("needs_op", Opts::default(), initial).await else {
        return;
    };
    let reply = env
        .say(2, "bob", Some("alice"), "GLINE *@x.example spam")
        .await;
    assert!(reply.is_empty(), "{reply:?}");
    let reply = env.say(2, "bob", Some("alice"), "HELP").await;
    assert_eq!(reply, ["You must be oper'd to use this command"]);
    assert!(
        !env.actions()
            .iter()
            .any(|a| matches!(a, Action::Gline { .. }))
    );
    env.finish().await;
}

/// The module's database comes from its own file: the core opens it as a pool named after the instance, next to the
/// shared audit pool, and the tables live there.
#[tokio::test]
async fn the_module_database_is_its_own_pool() {
    let Some(env) = Env::start("own_pool", Opts::default(), base().build()).await else {
        return;
    };
    let names: Vec<String> = env.db.status().into_iter().map(|s| s.name).collect();
    assert_eq!(names, [AUDIT_POOL, INSTANCE]);
    let own = env.db.get(INSTANCE).unwrap();
    let opers: i64 = sqlx::query_scalar("SELECT count(*) FROM ccontrol.opers")
        .fetch_one(&own)
        .await
        .unwrap();
    assert_eq!(opers, 1);
    env.finish().await;
}

/// Without a database in its file the instance fails to load; the core and the rest keep running.
#[tokio::test]
async fn an_instance_without_its_pool_fails_to_load_without_taking_the_core_down() {
    let Some(url) = pg_url("no_pool") else {
        return;
    };
    let db = TempDb::create(&url).await;
    let o = Opts {
        grant_pool: false,
        ..Opts::default()
    };
    let path = write_config(&db.url, &o);
    let loaded = config::load(&path).unwrap();
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
    let core = Core::start(
        loaded,
        mesh,
        registry(),
        Services {
            config_path: Some(path),
            ..Services::default()
        },
    );
    fake.link();
    for _ in 0..2_000 {
        let s = core.status().await.unwrap();
        if s.ready
            && s.modules
                .iter()
                .any(|m| m.instance == INSTANCE && m.state == ModuleState::Failed)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    let s = core.status().await.unwrap();
    assert!(s.ready, "the core must come up");
    let m = s.modules.iter().find(|m| m.instance == INSTANCE);
    assert!(
        m.is_none_or(|m| m.state != ModuleState::Running),
        "the module must not run without its pool: {m:?}"
    );
    assert!(fake.pseudo_users().is_empty());
    let _ = core.shutdown("done").await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 2. GLINE.
// ---------------------------------------------------------------------------------------------------------------------

/// A GLINE by an oper: sent from the member with the `[n] reason` text and the right expiry, in the network's final
/// state, stored, audited, shown by LASTCOM and logged to the msgchan through the core's `post_log_line`.
#[tokio::test]
async fn gline_by_an_oper_goes_everywhere() {
    let initial = base()
        .user(2, "spammer", "sp", "bad.example", "203.0.113.5")
        .build();
    let Some(env) = Env::start("gline", Opts::default(), initial).await else {
        return;
    };
    let before = now_ms();
    let reply = env.alice("GLINE *@bad.example 1h spam bot").await;
    let after = now_ms();
    assert!(
        is_notice_text(&reply, |l| l.starts_with("G-line on *@bad.example set")
            && l.contains("1 users affected")),
        "{reply:?}"
    );

    // The act the member sent.
    let glines: Vec<Action> = env
        .actions()
        .into_iter()
        .filter(|a| matches!(a, Action::Gline { .. }))
        .collect();
    assert_eq!(glines.len(), 1, "{glines:?}");
    let Action::Gline {
        source,
        mask,
        reason,
        expire_ms,
        lifetime_ms,
        active,
    } = &glines[0]
    else {
        unreachable!()
    };
    assert_eq!(*source, Source::Server, "G-lines go out from the member");
    assert_eq!(mask, "*@bad.example");
    let (text, id) = reason.rsplit_once(" - ID: ").unwrap();
    assert_eq!(text, "[1] spam bot");
    assert!(id.starts_with('U'), "{id}");
    assert!(
        (before + 3_600_000..=after + 3_600_000).contains(expire_ms),
        "expiry {expire_ms} not within [{}, {}]",
        before + 3_600_000,
        after + 3_600_000
    );
    assert_eq!(*lifetime_ms, None);
    assert_eq!(*active, Some(true));

    // The network's live state has it.
    let state = env.fake.state();
    assert!(
        state
            .glines
            .values()
            .any(|g| g.active && g.reason == *reason && g.host.as_deref() == Some("bad.example")),
        "no active G-line in the final state: {:?}",
        state.glines
    );

    // The table.
    let row = sqlx::query(
        "SELECT mask, reason, set_by, (extract(epoch FROM expires_at) * 1000)::int8 AS expires_ms FROM ccontrol.glines",
    )
        .fetch_all(&env.pool)
        .await
        .unwrap();
    assert_eq!(row.len(), 1);
    assert_eq!(row[0].get::<String, _>("mask"), "*@bad.example");
    assert_eq!(row[0].get::<String, _>("reason"), *reason);
    assert!(row[0].get::<String, _>("set_by").contains("alice"));
    let stored_expiry = u64::try_from(row[0].get::<i64, _>("expires_ms")).unwrap();
    assert!(
        (before + 3_600_000 - 1_000..=after + 3_600_000 + 1_000).contains(&stored_expiry),
        "stored expiry {stored_expiry}"
    );

    // The audit log (written in batches: wait for it).
    let audit = env.audit.clone();
    let mut found = None;
    for _ in 0..4_000 {
        let rows = audit.recent(INSTANCE, 50).await.unwrap_or_default();
        found = rows.into_iter().find(|r| r.command == "GLINE");
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let entry = found.expect("no audit row for GLINE");
    assert_eq!(entry.actor_account.as_deref(), Some("alice"));
    assert_eq!(entry.args, "*@bad.example 1h spam bot");
    assert!(
        entry.actor.starts_with("alice!a@a.example"),
        "{}",
        entry.actor
    );
    assert_eq!(
        env.count("SELECT count(*) FROM rustworld_audit.audit WHERE instance = 'ccontrol' AND command = 'GLINE'")
            .await,
        1
    );

    // LASTCOM shows it, oldest first, then the end marker.
    let last = env.alice("LASTCOM 10").await;
    assert!(
        last.iter()
            .any(|l| l.contains("GLINE *@bad.example 1h spam bot")),
        "{last:?}"
    );
    assert_eq!(last.last().map(String::as_str), Some("End of command log"));

    // The msgchan sink: the log line reached the channel as the module's pseudo-user.
    env.wait_channel_line(MSGCHAN, "the GLINE log line", |l| {
        l.contains("alice (alice) GLINE *@bad.example 1h spam bot")
    })
    .await;
    let me = env.pseudo();
    assert!(env.actions().iter().any(|a| matches!(
        a,
        Action::Message { source: Source::Pseudo(s), target: MsgTarget::Channel(c), text, .. }
            if *s == me && c == MSGCHAN && text.contains("GLINE *@bad.example")
    )));
    // ... and nothing leaked to the limits channel.
    assert!(env.channel_lines(LIMITSCHAN).is_empty());

    // The module's metrics: the commands (GLINE, LASTCOM), the G-line stored, their audit records and the opers.
    let text = env.metrics.render(rustworld_metrics::ScrapeView::default());
    for want in [
        r#"rustworld_module_ccontrol_commands_total{instance="ccontrol",command="gline",outcome="ok"} 1"#,
        r#"rustworld_module_ccontrol_glines_set_total{instance="ccontrol",kind="gline"} 1"#,
        r#"rustworld_module_ccontrol_audit_records_total{instance="ccontrol"} 2"#,
        r#"rustworld_module_ccontrol_opers{instance="ccontrol",level="coder"} 1"#,
        r#"rustworld_actions_submitted_total{kind="gline"} 1"#,
        r#"rustworld_action_outcomes_total{kind="gline",outcome="confirmed"} 1"#,
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    env.finish().await;
}

/// Adversarial GLINE inputs are refused before anything reaches the network or the table.
#[tokio::test]
async fn gline_refusals_send_nothing() {
    let initial = base().build();
    let Some(env) = Env::start("gline_refusals", Opts::default(), initial).await else {
        return;
    };
    for line in [
        "GLINE *@* 1h spam",             // everyone
        "GLINE *@*.* 1h spam",           // too wide
        "GLINE *@10.0.0.1 1h spam",      // an address an oper opered from
        "GLINE x@y.example",             // no reason
        "GLINE nosuchnick 1h spam",      // not online
        "GLINE *@bad.example 200d spam", // too long
    ] {
        let reply = env.alice(line).await;
        assert!(!reply.is_empty(), "no answer to {line:?}");
        assert!(
            !reply.iter().any(|l| l.starts_with("G-line on")),
            "{line:?} was set: {reply:?}"
        );
    }
    assert!(
        !env.actions()
            .iter()
            .any(|a| matches!(a, Action::Gline { .. })),
        "a refused GLINE reached the network"
    );
    assert_eq!(env.count("SELECT count(*) FROM ccontrol.glines").await, 0);
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 3. Connection limits.
// ---------------------------------------------------------------------------------------------------------------------

/// A limit group of 2 per address: a third registration from the same address is answered `NO Connection limit
/// exceeded...`, the limits channel gets the report (and the msgchan does not), other addresses are not affected and a
/// finished check no longer counts.
#[tokio::test]
async fn connection_limit_refuses_the_third_client_and_reports_to_the_limits_channel() {
    let initial = base()
        .user(10, "c1", "i1", "h1.example", "192.0.2.7")
        .user(11, "c2", "i2", "h2.example", "192.0.2.7")
        .build();
    let Some(env) = Env::start("limits", Opts::default(), initial).await else {
        return;
    };
    let r = env.alice("LIMITS addisp isp 2 32").await;
    assert!(
        !r.is_empty() && !r.iter().any(|l| l.starts_with("Usage:")),
        "{r:?}"
    );
    let r = env.alice("LIMITS addnetblock isp 192.0.2.0/24").await;
    assert!(
        !r.is_empty() && !r.iter().any(|l| l.starts_with("Usage:")),
        "{r:?}"
    );

    // Two are connected from 192.0.2.7: the third is refused.
    env.check(1, 100, "newbie", "192.0.2.7");
    let reply = env.check_reply(1).await;
    assert!(
        reply.starts_with("NO Connection limit exceeded from 192.0.2.7"),
        "{reply}"
    );

    // Another address of the same netblock, and an address outside it, are fine.
    env.check(2, 101, "other", "192.0.2.8");
    assert_eq!(env.check_reply(2).await, "OK");
    env.check(3, 102, "outside", "198.51.100.9");
    assert_eq!(env.check_reply(3).await, "OK");

    // The limits channel got the report; the msgchan (which excludes the limits target) did not.
    env.wait_channel_line(LIMITSCHAN, "the limits report", |l| l.contains("192.0.2.7"))
        .await;
    assert!(
        !env.channel_lines(MSGCHAN)
            .iter()
            .any(|l| l.contains("192.0.2.7") && !l.contains("alice (alice)")),
        "a limits report leaked to the msgchan: {:?}",
        env.channel_lines(MSGCHAN)
    );

    // Allowed-but-unfinished checks count as pending: two from .50 pass, the third is refused, and when one of the
    // pending checks ends, a new one passes again.
    env.check(10, 200, "p1", "192.0.2.50");
    assert_eq!(env.check_reply(10).await, "OK");
    env.check(11, 201, "p2", "192.0.2.50");
    assert_eq!(env.check_reply(11).await, "OK");
    env.check(12, 202, "p3", "192.0.2.50");
    assert!(
        env.check_reply(12)
            .await
            .starts_with("NO Connection limit exceeded")
    );
    env.fake.query(InboundQuery {
        id: QueryId(13),
        from: DEFAULT_OWNER,
        kind: QueryKind::CheckDone {
            key: 200,
            disconnect: false,
        },
    });
    env.check(14, 203, "p4", "192.0.2.50");
    assert_eq!(env.check_reply(14).await, "OK");
    let text = env.metrics.render(rustworld_metrics::ScrapeView::default());
    for want in [
        r#"rustworld_module_ccontrol_registration_checks_total{instance="ccontrol",answer="deny"} 2"#,
        r#"rustworld_module_ccontrol_registration_checks_total{instance="ccontrol",answer="allow"} 5"#,
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 4. ANNOUNCE.
// ---------------------------------------------------------------------------------------------------------------------

/// ANNOUNCE speaks from the temporary user `A`: the mesh sees it introduced, the broadcast notice from it, and its quit.
#[tokio::test]
async fn announce_is_sent_from_the_temporary_nick() {
    let Some(env) = Env::start("announce", Opts::default(), base().build()).await else {
        return;
    };
    let me = env.pseudo();
    let reply = env.alice("ANNOUNCE maintenance at noon").await;
    assert!(reply.is_empty(), "{reply:?}");
    until_secs(20, "the temporary user's quit", || {
        env.actions()
            .iter()
            .any(|a| matches!(a, Action::Quit { session, .. } if *session != me))
    })
    .await;

    let actions = env.actions();
    let spec = actions
        .iter()
        .find_map(|a| match a {
            Action::Introduce(s) if s.nick == "A" => Some(s.clone()),
            _ => None,
        })
        .expect("the temporary user was never introduced");
    assert_eq!(
        (spec.ident.as_str(), spec.host.as_str()),
        ("uworld", "uworld.example.net")
    );
    assert_ne!(spec.session, me);
    let at = |f: &dyn Fn(&Action) -> bool| actions.iter().position(f).unwrap();
    let intro = at(&|a| matches!(a, Action::Introduce(s) if s.nick == "A"));
    let notice = at(&|a| {
        matches!(a, Action::Message { source: Source::Pseudo(s), target: MsgTarget::Broadcast, kind: MsgKind::Notice, text }
            if *s == spec.session && text == "maintenance at noon")
    });
    let quit = at(&|a| matches!(a, Action::Quit { session, .. } if *session == spec.session));
    assert!(intro < notice && notice < quit, "{intro} {notice} {quit}");
    // The module's own pseudo-user did not broadcast.
    assert!(!actions.iter().any(|a| matches!(
        a,
        Action::Message { source: Source::Pseudo(s), target: MsgTarget::Broadcast, .. } if *s == me
    )));
    env.finish().await;
}

/// With `A` taken on the network, the notice comes from the module's own nick and the oper is told why.
#[tokio::test]
async fn announce_falls_back_to_the_module_nick_when_the_temp_nick_is_taken() {
    let initial = base().user(5, "A", "x", "x.example", "10.0.0.5").build();
    let Some(env) = Env::start("announce_fallback", Opts::default(), initial).await else {
        return;
    };
    let me = env.pseudo();
    let reply = env.alice("ANNOUNCE hello all").await;
    assert_eq!(
        reply,
        ["Nick A is not available for ANNOUNCE (it is in use); sending it as UWorld"]
    );
    let actions = env.actions();
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::Message { source: Source::Pseudo(s), target: MsgTarget::Broadcast, kind: MsgKind::Notice, text }
            if *s == me && text == "hello all"
    )));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Introduce(s) if s.nick.eq_ignore_ascii_case("A"))),
        "a second `A` was introduced"
    );
    env.finish().await;
}

/// When the core refuses the temporary nick (here: it is in use) the module's own pseudo-user speaks.
#[tokio::test]
async fn announce_with_the_nick_in_use_falls_back() {
    let state = base().user(9, "A", "a", "h", "10.0.0.9").build();
    let Some(env) = Env::start("announce_no_temp", Opts::default(), state).await else {
        return;
    };
    let me = env.pseudo();
    let reply = env.alice("ANNOUNCE hi").await;
    assert_eq!(reply.len(), 1, "{reply:?}");
    assert!(reply[0].starts_with("Nick A is not available for ANNOUNCE ("));
    assert!(env.actions().iter().any(|a| matches!(
        a,
        Action::Message { source: Source::Pseudo(s), target: MsgTarget::Broadcast, text, .. }
            if *s == me && text == "hi"
    )));
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 5. Server tracking.
// ---------------------------------------------------------------------------------------------------------------------

/// ADDSERVER tracks a configured member; when the member splits the msgchan says so and CHECKNET lists it; when it
/// links again CHECKNET is clean.
#[tokio::test]
async fn a_tracked_member_that_splits_is_reported_and_listed_by_checknet() {
    let linked = base().netconfig(netconfig()).build();
    let Some(env) = Env::start("servers", Opts::default(), linked).await else {
        return;
    };
    assert_eq!(
        env.alice("ADDSERVER leaf.example.net").await,
        ["Server 'leaf.example.net' has been added successfully"]
    );
    assert_eq!(
        env.alice("ADDSERVER leaf.example.net").await,
        ["Server 'leaf.example.net' is already in my database!"]
    );
    assert_eq!(
        env.alice("ADDSERVER nowhere.example.net").await,
        ["Server 'nowhere.example.net' is not a member of the network"]
    );
    let net = env.alice("CHECKNET").await;
    assert!(
        net[0].starts_with("Checking network status as at "),
        "{net:?}"
    );
    assert_eq!(
        net[1..],
        [
            "Finished checking the status of the network.",
            "Found a total of 0 missing servers"
        ]
    );

    // The leaf splits: the live state moves to the side of hub and RustWorld.
    let mut split = base().netconfig(netconfig()).build();
    split.side = Some(BTreeSet::from([
        ircu3_core::ids::ServerId(1),
        ircu3_core::ids::ServerId(7),
    ]));
    split.absent_since.insert(
        ircu3_core::ids::ServerId(2),
        Stamp {
            wall_ms: now_ms() - 5 * 60 * 1000,
            ..Stamp::ZERO
        },
    );
    env.fake.push_live(split, vec![]);
    env.wait_channel_line(MSGCHAN, "the split report", |l| {
        l.ends_with("leaf.example.net split from the network")
    })
    .await;

    let net = env.alice("CHECKNET").await;
    assert_eq!(net.len(), 4, "{net:?}");
    assert!(
        net[1].contains("leaf.example.net")
            && net[1].contains("is missing")
            && net[1].contains("last split 5m"),
        "{net:?}"
    );
    assert_eq!(net[3], "Found a total of 1 missing servers");
    assert_eq!(
        env.count("SELECT count(*) FROM ccontrol.servers WHERE last_split IS NOT NULL")
            .await,
        1
    );

    // It links again.
    env.fake
        .push_live(base().netconfig(netconfig()).build(), vec![]);
    until_secs(20, "last_linked", || true).await;
    for _ in 0..4_000 {
        if env
            .count("SELECT count(*) FROM ccontrol.servers WHERE last_linked IS NOT NULL")
            .await
            == 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let net = env.alice("CHECKNET").await;
    assert!(
        net[0].starts_with("Checking network status as at "),
        "{net:?}"
    );
    assert_eq!(
        net[1..],
        [
            "Finished checking the status of the network.",
            "Found a total of 0 missing servers"
        ]
    );
    env.finish().await;
}

/// JUPE and UNJUPE go out from the member, change the network's jupe list, are audited and logged to the msgchan; a
/// member of the network is never juped.
#[tokio::test]
async fn jupe_and_unjupe_change_the_networks_jupes() {
    let initial = base().netconfig(netconfig()).build();
    let Some(env) = Env::start("jupe", Opts::default(), initial).await else {
        return;
    };
    assert_eq!(
        env.alice("JUPE hub.example.net no").await,
        ["hub.example.net is a member of the network, the network does not jupe its members"]
    );
    assert_eq!(
        env.alice(&format!("JUPE {MEMBER} no")).await,
        ["What are you trying to do? kill me?"]
    );
    assert!(
        !env.actions()
            .iter()
            .any(|a| matches!(a, Action::Jupe { .. }))
    );

    let before = now_ms();
    assert!(
        env.alice("JUPE Evil.Example.Net rogue server")
            .await
            .is_empty()
    );
    let after = now_ms();
    let jupes: Vec<Action> = env
        .actions()
        .into_iter()
        .filter(|a| matches!(a, Action::Jupe { .. }))
        .collect();
    assert_eq!(jupes.len(), 1, "{jupes:?}");
    let Action::Jupe {
        source,
        server,
        reason,
        expire_ms,
    } = &jupes[0]
    else {
        unreachable!()
    };
    assert_eq!(*source, Source::Server);
    assert_eq!(
        (server.as_str(), reason.as_str()),
        ("Evil.Example.Net", "rogue server")
    );
    const WEEK_MS: u64 = 7 * 24 * 3_600_000;
    assert!((before + WEEK_MS..=after + WEEK_MS).contains(expire_ms));
    let jupe = env.fake.state().jupes["evil.example.net"].clone();
    assert!(jupe.active && jupe.reason == "rogue server", "{jupe:?}");
    env.wait_channel_line(MSGCHAN, "the JUPE log line", |l| {
        l.contains("alice is asking me to jupe Evil.Example.Net because: rogue server")
    })
    .await;
    assert_eq!(
        env.alice("JUPE evil.example.net again").await,
        ["evil.example.net is already juped"]
    );

    assert!(env.alice("UNJUPE EVIL.example.net").await.is_empty());
    assert!(env.actions().contains(&Action::Unjupe {
        source: Source::Server,
        server: "EVIL.example.net".to_owned(),
    }));
    assert!(!env.fake.state().jupes["evil.example.net"].active);
    assert_eq!(
        env.alice("UNJUPE evil.example.net").await,
        ["Sorry, but the server is not juped!"]
    );
    assert_eq!(
        env.alice("UNJUPE nowhere.example.net").await,
        ["Sorry, but i can't find that server!"]
    );

    // Both commands are audited.
    let audit = env.audit.clone();
    let mut commands = Vec::new();
    for _ in 0..4_000 {
        commands = audit
            .recent(INSTANCE, 50)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.command, r.args))
            .filter(|(c, _)| c.ends_with("JUPE"))
            .collect();
        if commands.len() == 7 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        commands.contains(&(
            "JUPE".to_owned(),
            "Evil.Example.Net rogue server".to_owned()
        )) && commands.contains(&("UNJUPE".to_owned(), "EVIL.example.net".to_owned())),
        "{commands:?}"
    );
    env.finish().await;
}

/// A server tracked with `-nr` does not appear in the msgchan when it splits, but CHECKNET lists it with reporting off.
#[tokio::test]
async fn a_server_tracked_without_reports_splits_silently() {
    let linked = base().netconfig(netconfig()).build();
    let Some(env) = Env::start("servers_nr", Opts::default(), linked).await else {
        return;
    };
    env.alice("ADDSERVER hub.example.net -nr").await;
    let mut split = base().netconfig(netconfig()).build();
    split.side = Some(BTreeSet::from([
        ircu3_core::ids::ServerId(2),
        ircu3_core::ids::ServerId(7),
    ]));
    split.absent_since.insert(
        ircu3_core::ids::ServerId(1),
        Stamp {
            wall_ms: now_ms() - 60_000,
            ..Stamp::ZERO
        },
    );
    env.fake.push_live(split, vec![]);
    // Its missing reports are off: CHECKNET leaves it out too.
    let net = env.alice("CHECKNET").await;
    assert!(
        !net.iter().any(|l| l.contains("hub.example.net")),
        "{net:?}"
    );
    assert_eq!(net.last().unwrap(), "Found a total of 0 missing servers");
    assert!(
        !env.channel_lines(MSGCHAN)
            .iter()
            .any(|l| l.contains("split from the network")),
        "{:?}",
        env.channel_lines(MSGCHAN)
    );
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 6. Live-state reorder.
// ---------------------------------------------------------------------------------------------------------------------

/// A user that connected and is then removed by a silent rewind (no hints) is gone for the module's WHOIS (which reads
/// the live snapshot), a user a rewind adds silently is found, and the module did nothing about either.
#[tokio::test]
async fn a_user_removed_by_a_rewind_is_unknown_to_whois_and_nothing_else_happens() {
    let Some(env) = Env::start("rewind", Opts::default(), base().build()).await else {
        return;
    };
    let with_ghost = base()
        .user(5, "ghost", "g", "g.example", "10.0.0.5")
        .build();
    env.fake.push_live(with_ghost, vec![]);
    let who = env.alice("WHOIS ghost").await;
    assert!(who[0].starts_with("ghost is ghost!g@g.example"), "{who:?}");

    let actions_before = env.actions().len();
    let lines_before = env.channel_lines(MSGCHAN).len();

    // The corrected history never had ghost; it has phantom instead.
    let corrected = base()
        .user(6, "phantom", "p", "p.example", "10.0.0.6")
        .build();
    env.fake.push_rewind(corrected, vec![]);
    assert_eq!(
        env.alice("WHOIS ghost").await,
        ["Unable to find nick: ghost"]
    );
    let found = env.alice("WHOIS phantom").await;
    assert!(
        found[0].starts_with("phantom is phantom!p@p.example"),
        "{found:?}"
    );

    // Everything the module did meanwhile is the answers to those two commands (and their sync pings): no kill,
    // G-line, quit, introduction or any other act, and its log lines are the two audited commands only.
    let new: Vec<Action> = env.actions().split_off(actions_before);
    assert!(
        new.iter().all(|a| matches!(
            a,
            Action::Message { target: MsgTarget::User(s), .. } if *s == sid(1)
        ) || matches!(
            a,
            Action::Message {
                target: MsgTarget::Channel(_),
                ..
            }
        )),
        "spurious actions: {new:?}"
    );
    env.wait_channel_line(MSGCHAN, "the WHOIS log lines", |l| {
        l.contains("WHOIS phantom")
    })
    .await;
    let new_lines: Vec<String> = env.channel_lines(MSGCHAN).split_off(lines_before);
    assert!(
        new_lines.iter().all(|l| l.contains("alice (alice) WHOIS")),
        "spurious log lines: {new_lines:?}"
    );
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// 7. Hot reload.
// ---------------------------------------------------------------------------------------------------------------------

/// Unload and load of the instance keeps the database state (the oper, a G-line row) and arms the maintenance timer
/// once: a stale timer of the first load must not make the maintenance run on two schedules.
#[tokio::test]
async fn reloading_the_instance_keeps_its_state_and_arms_the_maintenance_timer_once() {
    let opts = Opts {
        maintenance_interval: "1s",
        ..Opts::default()
    };
    let initial = base()
        .user(2, "spammer", "sp", "bad.example", "203.0.113.5")
        .build();
    let Some(env) = Env::start("reload", opts, initial).await else {
        return;
    };
    let reply = env.alice("GLINE *@bad.example 1h spam").await;
    assert!(
        reply[0].starts_with("G-line on *@bad.example set"),
        "{reply:?}"
    );
    let first_pseudo = env.pseudo();

    // Unload, then load again.
    env.core.unload(INSTANCE).await.unwrap();
    until_secs(20, "the pseudo-user to quit", || {
        env.fake.pseudo_users().is_empty()
    })
    .await;
    env.core.load(INSTANCE).await.unwrap();
    env.wait_running().await;
    assert_eq!(env.fake.pseudo_users().len(), 1);
    let _ = first_pseudo;

    // The database state survived: one oper (the bootstrap key did nothing a second time), the G-line row, and alice
    // is still served.
    assert_eq!(env.count("SELECT count(*) FROM ccontrol.opers").await, 1);
    assert_eq!(env.count("SELECT count(*) FROM ccontrol.glines").await, 1);
    let help = env.alice("HELP").await;
    assert!(!help.is_empty());

    // Maintenance: feed expired G-line rows continuously and count the ticks that deleted them, seen as the number of
    // expired rows falling (the deletion logs no line). One timer chain ticks once a second; a leftover timer of the
    // first load would add a second chain.
    let feeding = Arc::new(Mutex::new(true));
    let feeder = {
        let pool = env.pool.clone();
        let feeding = feeding.clone();
        tokio::spawn(async move {
            let mut n = 0u64;
            while *feeding.lock().unwrap() {
                n += 1;
                let _ = sqlx::query(
                    "INSERT INTO ccontrol.glines (mask, reason, set_by, set_at, expires_at, tracking_id, updated_at) \
                     VALUES ($1, 'old', 'test', now() - interval '2 hours', now() - interval '1 hour', 'x', now())",
                )
                .bind(format!("*@expired{n}.example"))
                .execute(&pool)
                .await;
                tokio::time::sleep(Duration::from_millis(7)).await;
            }
        })
    };
    let watcher = {
        let pool = env.pool.clone();
        let feeding = feeding.clone();
        tokio::spawn(async move {
            let (mut ticks, mut last) = (0u32, 0i64);
            while *feeding.lock().unwrap() {
                let expired: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM ccontrol.glines WHERE expires_at < now() - interval '30 minutes'",
                )
                .fetch_one(&pool)
                .await
                .unwrap_or(last);
                // A tick deletes every expired row; the feeder adds a few between two looks.
                if expired + 5 < last {
                    ticks += 1;
                }
                last = expired;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            ticks
        })
    };
    tokio::time::sleep(Duration::from_millis(4_500)).await;
    *feeding.lock().unwrap() = false;
    let _ = feeder.await;
    let n = watcher.await.unwrap();
    eprintln!("maintenance ticks that deleted rows: {n}");
    assert!(
        (2..=5).contains(&n),
        "{n} maintenance ticks that deleted rows in 4.5 s with a 1 s interval; expected about 4 (twice that means two timers)"
    );
    // The row of the real G-line is still there: it expires in an hour.
    assert_eq!(
        env.count("SELECT count(*) FROM ccontrol.glines WHERE mask = '*@bad.example'")
            .await,
        1
    );
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// auto_op.
// ---------------------------------------------------------------------------------------------------------------------

/// The network config of [`netconfig`] with a grant for RustWorld's member: `user.opmode` with the classes `oper`
/// and `admin`.
fn opmode_netconfig() -> NetConfig {
    use ircu3_core::service::{Scope, ServiceGrant};
    NetConfig {
        services: vec![ServiceGrant {
            oper_classes: vec!["oper".into(), "admin".into()],
            ..ServiceGrant::new(MEMBER, &[Scope::Pseudo, Scope::UserOpmode])
        }],
        ..netconfig()
    }
}

/// The fake's current state with user `session` (`nick`, logged in as `account`) added, pushed as the live state.
fn connect(env: &Env, session: u128, nick: &str, account: &str) {
    let mut state = (*env.fake.state()).clone();
    let extra = StateBuilder::new()
        .user(session, nick, "u", "u.example", "10.0.0.50")
        // Each account has its own ID, as on a network: alice's is 1, as `with_alice` has it.
        .account(session, account, if account == "alice" { 1 } else { 2 }, 0)
        .build();
    state.users.extend(extra.users);
    state.nicks.extend(extra.nicks);
    env.fake.push_live(state, vec![]);
}

/// The operator grant of `session` in the fake's state.
fn grant_of(env: &Env, session: u128) -> Option<ircu3_core::oper::OperGrant> {
    env.fake
        .state()
        .users
        .get(&sid(session))
        .and_then(|u| u.oper.clone())
}

/// auto_op end to end on the fake mesh: a client of an oper with auto_op is opered on login with the class of its
/// level, an oper's class the grant does not list is refused (logged once), the IRC operator alice (opered
/// elsewhere) is never touched, and switching auto_op off deopers the client it opered.
#[tokio::test]
async fn auto_op_opers_on_login_with_the_class_of_the_level_and_deopers_when_switched_off() {
    use ircu3_core::oper::OperGrant;
    use rustworld_mesh::UserOpMode;
    let opts = Opts {
        oper_classes: "coder = \"admin\"\noper = \"netadmin\"",
        ..Opts::default()
    };
    let initial = base().netconfig(opmode_netconfig()).build();
    let Some(env) = Env::start("auto_op", opts, initial).await else {
        return;
    };
    assert_eq!(
        env.alice("MODUSER alice -autoop on").await,
        ["AutoOp has been turned on for alice"]
    );
    // bob is online when added, so ADDUSER binds him to his account's ID at once (auto_op needs a bound oper).
    connect(&env, 3, "bob", "bob");
    assert_eq!(
        env.alice("ADDUSER bob oper").await,
        ["Oper successfully added."]
    );
    assert_eq!(
        env.alice("MODUSER bob -autoop on").await,
        ["AutoOp has been turned on for bob"]
    );

    // A second client of alice's account connects: opered as a CODER, class admin.
    connect(&env, 2, "alice2", "alice");
    until_secs(20, "alice2 opered", || {
        grant_of(&env, 2).is_some_and(|g| g.class() == "admin")
    })
    .await;
    assert!(matches!(
        grant_of(&env, 2),
        Some(OperGrant::ServiceMember { by, .. }) if by == ircu3_core::ids::ServerId(7)
    ));
    env.wait_channel_line(MSGCHAN, "the REMOTE OPER line", |l| {
        l.contains("(alice) - alice2!u@u.example - REMOTE OPER (+o admin)")
    })
    .await;

    // bob's level maps to a class the grant does not list: never asked for, and a WARN names it once.
    connect(&env, 4, "bob2", "bob");
    env.wait_channel_line(MSGCHAN, "the warning", |l| {
        l.contains("auto_op: the network grant's oper_classes do not list netadmin")
    })
    .await;
    // The module handles events in order: once a later command is answered, both connects were handled.
    env.alice("HELP").await;
    assert_eq!(
        env.channel_lines(MSGCHAN)
            .iter()
            .filter(|l| l.contains("do not list netadmin"))
            .count(),
        1
    );
    assert!(
        !env.actions().iter().any(|a| {
            matches!(a, Action::UserOpMode { target, .. } if *target == sid(3) || *target == sid(4))
        }),
        "a class the grant lacks was asked for"
    );
    assert_eq!(grant_of(&env, 3), None);

    // auto_op off: alice2 is deopered; alice (an operator of her own) is not touched.
    assert_eq!(
        env.alice("MODUSER alice -autoop off").await,
        ["AutoOp has been turned off for alice"]
    );
    until_secs(20, "alice2 deopered", || grant_of(&env, 2).is_none()).await;
    env.wait_channel_line(MSGCHAN, "the REMOTE DEOPER line", |l| {
        l.contains("alice2!u@u.example - REMOTE DEOPER (-o): auto_op off")
    })
    .await;
    assert!(grant_of(&env, 1).is_some());
    let deopers: Vec<SessionId> = env
        .fake
        .user_opmodes()
        .into_iter()
        .filter(|o| o.mode == UserOpMode::Deoper)
        .map(|o| o.target)
        .collect();
    assert_eq!(deopers, [sid(2)]);
    env.finish().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------------------------------------------------

/// The wall clock in unix ms, as the module reads it.
fn now_ms() -> u64 {
    rustworld_util::time::now_unix_ms()
}
