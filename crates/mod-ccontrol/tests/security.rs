//! Adversarial and security tests of mod-ccontrol, driven through its public API only: `factory` and the `Runner` it
//! makes (`Module::init`, `Module::handle`, `Module::routes`, and `Runner::settle` to wait for the module task), over
//! core's testkit host and the mesh `StateBuilder`.
//!
//! Every test is an attack that must fail, and asserts both the refusal and that no forbidden action was recorded by
//! the host. A test that fails is a vulnerability in the module (or a gap in the module's behaviour), not a broken
//! test: the names say what was attacked. Tests that need PostgreSQL skip (and pass) without `RUSTWORLD_TEST_PG`.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use rustworld_core::ctx::{HostLog, RecordedPaced};
use rustworld_core::{Ctx, Delivery, HostRequest, Module, NetEvent, RegCheck};
use rustworld_db::{DbConfig, DbRegistry};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, Outcome, QueryId,
    SessionId, Source, State,
};
use rustworld_mod_ccontrol::runner::Runner;
use rustworld_mod_ccontrol::{Config, factory};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

const ME: SessionId = SessionId(99);

/// The answer to an IRC operator whose account is no oper.
const NOT_AN_OPER: &str = "Sorry, you must be logged in to an oper account to run this command";

/// Whether `replies` is nothing, or only tells an IRC operator that its account is no oper: no access either way.
fn refused_as_no_oper(replies: &[String]) -> bool {
    replies.is_empty() || replies == [NOT_AN_OPER]
}

const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
database = "ccdb"
"##;

/// A database on the test server made for one test, dropped when the guard goes.
struct TestDb {
    url: String,
    name: String,
    admin_url: String,
}

/// Where the test policy finds the live state once the module context exists.
type StateSlot = Arc<Mutex<Option<Arc<RwLock<Arc<State>>>>>>;

/// One row of `ccontrol.opers`: account, level, server, need_op, auto_op, get_logs, use_notice.
type OperRow = (String, i16, Option<String>, bool, bool, bool, bool);

static DB_COUNTER: AtomicU32 = AtomicU32::new(0);

async fn create_db(admin_url: &str) -> TestDb {
    use sqlx::Connection;
    let n = DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let secs = rustworld_util::time::now_unix_ms() / 1000;
    let name = format!("rw_ccsec_{secs}_{}_{n}", std::process::id());
    let mut conn = sqlx::PgConnection::connect(admin_url).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    let base = admin_url.rsplit_once('/').unwrap().0;
    TestDb {
        url: format!("{base}/{name}"),
        name,
        admin_url: admin_url.to_owned(),
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                use sqlx::Connection;
                if let Ok(mut conn) = sqlx::PgConnection::connect(&admin_url).await {
                    let _ =
                        sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                            .execute(&mut conn)
                            .await;
                    let _ = conn.close().await;
                }
            });
        })
        .join();
    }
}

/// What one delivery made the host record.
#[derive(Default)]
struct Out {
    /// The lines sent back to the sender.
    replies: Vec<String>,
    /// Every other action.
    actions: Vec<Action>,
    /// Paced batches.
    paced: Vec<RecordedPaced>,
}

impl Out {
    fn text(&self) -> String {
        self.replies.join("\n")
    }

    /// Every action, paced ones included, replies excluded.
    fn all_actions(&self) -> Vec<&Action> {
        self.actions
            .iter()
            .chain(self.paced.iter().flat_map(|p| p.actions.iter()))
            .collect()
    }

    /// (mask, reason, expire_ms) of every G-line action, paced ones included.
    fn glines(&self) -> Vec<(String, String, u64)> {
        self.all_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::Gline {
                    mask,
                    reason,
                    expire_ms,
                    ..
                } => Some((mask.clone(), reason.clone(), *expire_ms)),
                _ => None,
            })
            .collect()
    }

    /// Nothing but replies was done.
    fn no_effect(&self) -> bool {
        self.actions.is_empty() && self.paced.is_empty()
    }
}

/// The oper accounts of the fixture: (account, level, server).
const OPERS: &[(&str, i16, Option<&str>)] = &[
    ("coder", 5, None),
    ("smt1", 4, None),
    ("smt2", 4, None),
    ("admina", 3, Some("a.example.net")),
    ("adminb", 3, Some("b.example.net")),
    ("opera", 2, Some("a.example.net")),
    ("operb", 2, Some("b.example.net")),
    ("oper1", 2, None),
    ("susp", 2, None),
    ("powop", 2, None),
];

const COD: u128 = 1;
const SMT1: u128 = 2;
const ADMA: u128 = 4;
const OP1: u128 = 8;
const SUSP: u128 = 9;
const POW: u128 = 10;
const CAROL: u128 = 20;
const SVC: u128 = 21;
const DAVE: u128 = 22;

/// The network: every oper logged in under its account and an IRC operator (nick `n_<account>`), plus the victims
/// `carol` (10.0.2.20), the service `ChanServ` (+k, 10.0.3.1) and `dave` (10.0.2.22).
fn base() -> StateBuilder {
    let mut b = StateBuilder::new();
    for (i, (account, _, _)) in OPERS.iter().enumerate() {
        let s = (i + 1) as u128;
        b = b
            .user(
                s,
                &format!("n_{account}"),
                account,
                &format!("{account}.example.net"),
                &format!("10.0.1.{s}"),
            )
            .account(s, account, s as u64, 0)
            .oper(s, "opers");
    }
    b.user(CAROL, "carol", "c", "c.example", "10.0.2.20")
        .user(SVC, "ChanServ", "cs", "services.example.net", "10.0.3.1")
        .umodes(SVC, "+k")
        .user(DAVE, "dave", "d", "d.example", "10.0.2.22")
}

fn seed_sql() -> Vec<String> {
    let mut sql = Vec::new();
    // Each oper is bound to its account's ID on the test network: its place in OPERS, from 1 (see `base`).
    for (i, (account, level, server)) in OPERS.iter().enumerate() {
        let server = server.map_or("NULL".to_owned(), |s| format!("'{s}'"));
        let id = i + 1;
        sql.push(format!(
            "INSERT INTO ccontrol.opers (account, level, server, account_id) \
             VALUES ('{account}', {level}, {server}, {id})"
        ));
    }
    sql.push(
        "UPDATE ccontrol.opers SET suspended_until = now() + interval '1 day', suspend_level = 2, \
         suspended_by = 'x', suspend_reason = 'r' WHERE account = 'susp'"
            .to_owned(),
    );
    // powop is a plain OPER who was granted the management commands, so only the level rules stand in the way.
    sql.push(
        "INSERT INTO ccontrol.oper_rights (oper_id, command, granted) SELECT id, c, true \
         FROM ccontrol.opers, unnest(ARRAY['ADDUSER','REMUSER','ADDCOMMAND','REMCOMMAND','SUSPEND','UNSUSPEND',\
         'FORCEGLINE']) c WHERE account = 'powop'"
            .to_owned(),
    );
    sql
}

type Policy = Arc<dyn Fn(&Action) -> Outcome + Send + Sync>;

struct H {
    module: Runner,
    ctx: Ctx,
    log: HostLog,
    snap: Arc<RwLock<Arc<State>>>,
    net: Arc<State>,
    pool: sqlx::PgPool,
    next_msg: u64,
    _db: TestDb,
}

impl H {
    /// A module over a fresh database seeded with [`OPERS`], on `net`. `None` without `RUSTWORLD_TEST_PG`.
    async fn new(test: &str, net: State) -> Option<H> {
        H::with_sql(test, net, &[]).await
    }

    async fn with_sql(test: &str, net: State, extra_sql: &[&str]) -> Option<H> {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
            return None;
        };
        let db = create_db(&url).await;
        let registry = DbRegistry::connect(&BTreeMap::from([(
            "ccdb".to_owned(),
            DbConfig {
                url: db.url.clone(),
                max_connections: 4,
                min_connections: 0,
                connect_timeout_secs: 5,
            },
        )]));
        let table: toml::Table = toml::from_str(CONFIG).unwrap();
        let first = factory(&table).unwrap();
        let granted = first.manifest().scopes;
        let net = Arc::new(net);
        let policy: Policy = Arc::new(|_: &Action| Outcome::Confirmed);
        let slot: StateSlot = Arc::default();
        let slot2 = Arc::clone(&slot);
        let (ctx, log) = Ctx::new_for_test_answering_with(
            "ccontrol",
            granted,
            Some(ME),
            Arc::clone(&net),
            move |a| policy(a),
            move |parts| {
                parts.db = Some(registry);
                parts.databases = BTreeSet::from(["ccdb".to_owned()]);
                *slot2.lock().unwrap() = Some(Arc::clone(&parts.snapshot));
            },
        );
        let snap = slot.lock().unwrap().take().unwrap();
        // The first module only migrates the schema; the seeded rows are loaded by the second.
        let mut first = first;
        first.init(&ctx).await.unwrap();
        drop(first);
        let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
        for sql in seed_sql() {
            sqlx::query(&sql).execute(&pool).await.unwrap();
        }
        for sql in extra_sql {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        let mut module = Runner::new(Config::parse(&table).unwrap());
        module.init(&ctx).await.unwrap();
        let h = H {
            module,
            ctx,
            log,
            snap,
            net,
            pool,
            next_msg: 1,
            _db: db,
        };
        h.log.take().await;
        Some(h)
    }

    fn set_net(&mut self, net: State) {
        self.net = Arc::new(net);
        *self.snap.write().unwrap() = Arc::clone(&self.net);
    }

    async fn deliver(&mut self, event: NetEvent, reply_to: Option<u128>) -> Out {
        let d = Delivery {
            event,
            snapshot: Arc::clone(&self.net),
            seq: None,
        };
        self.module.handle(&self.ctx, d).await.unwrap();
        self.module.settle().await;
        let (actions, paced) = self.log.take().await;
        let mut out = Out {
            paced,
            ..Out::default()
        };
        for a in actions {
            match (&a, reply_to) {
                (
                    Action::Message {
                        source: Source::Pseudo(ME),
                        target: MsgTarget::User(t),
                        text,
                        ..
                    },
                    Some(to),
                ) if *t == SessionId(to) => out.replies.push(text.clone()),
                _ => out.actions.push(a),
            }
        }
        out
    }

    fn message(&mut self, from: u128, text: &str) -> InboundMessage {
        self.next_msg += 1;
        InboundMessage {
            id: MessageId(self.next_msg),
            from: SessionId(from),
            from_nick: "x".to_owned(),
            from_account: None,
            secure: false,
            target: InboundTarget::Pseudo(ME),
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
            seen_by: Vec::new(),
        }
    }

    /// `text` as a PRIVMSG to the pseudo-user from session `from`.
    async fn say(&mut self, from: u128, text: &str) -> Out {
        let m = self.message(from, text);
        self.deliver(NetEvent::Message(m), Some(from)).await
    }

    /// Several commands in a row from `from`; the outputs are merged.
    async fn say_all(&mut self, from: u128, texts: &[&str]) -> Vec<(String, Out)> {
        let mut v = Vec::new();
        for t in texts {
            v.push(((*t).to_owned(), self.say(from, t).await));
        }
        v
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn level_of(&self, account: &str) -> Option<i16> {
        sqlx::query_scalar::<_, i16>("SELECT level FROM ccontrol.opers WHERE account = $1")
            .bind(account)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }

    async fn gline_rows(&self) -> i64 {
        self.count("SELECT count(*) FROM ccontrol.glines").await
    }

    /// A snapshot of the oper table, to show a refused command changed nothing.
    async fn opers_dump(&self) -> String {
        let rows: Vec<OperRow> = sqlx::query_as(
            "SELECT account, level, server, need_op, auto_op, get_logs, use_notice FROM ccontrol.opers \
             ORDER BY account",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        let rights: Vec<(i32, String, bool)> = sqlx::query_as(
            "SELECT oper_id, command, granted FROM ccontrol.oper_rights ORDER BY 1, 2",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        let suspended: Vec<(String, bool)> = sqlx::query_as(
            "SELECT account, suspended_until IS NOT NULL FROM ccontrol.opers ORDER BY 1",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        format!("{rows:?}\n{rights:?}\n{suspended:?}")
    }
}

macro_rules! harness {
    ($name:expr, $net:expr) => {
        match H::new($name, $net).await {
            Some(h) => h,
            None => return,
        }
    };
}

/// Every string in `action`, however nested.
fn strings(action: &Action) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(action).unwrap(), &mut out);
    out
}

fn assert_line_safe(out: &Out, what: &str) {
    let all: Vec<&Action> = out.all_actions();
    for a in all {
        for s in strings(a) {
            assert!(
                !s.contains(['\r', '\n', '\0']),
                "{what}: an action carries CR/LF/NUL: {a:?}"
            );
        }
    }
    for r in &out.replies {
        assert!(
            !r.contains(['\r', '\n', '\0']),
            "{what}: a reply carries CR/LF/NUL: {r:?}"
        );
    }
}

fn now_ms() -> u64 {
    rustworld_util::time::now_unix_ms()
}

const DAY_MS: u64 = 86_400_000;

#[tokio::test]
async fn spoofed_nick_equal_to_an_oper_account_gets_nothing() {
    // Nick = oper's account name, but the services account is absent, different or only claimed in the message.
    let net = base()
        .user(30, "coder", "evil", "evil.example", "198.51.100.30")
        .oper(30, "opers")
        .user(31, "smt1", "evil", "evil2.example", "198.51.100.31")
        .account(31, "mallory", 31, 0)
        .oper(31, "opers")
        .user(32, "admina", "evil", "evil3.example", "198.51.100.32")
        .oper(32, "opers")
        .build();
    let mut h = harness!("spoofed_nick", net);
    let before = h.opers_dump().await;
    for from in [30u128, 31, 32] {
        for text in [
            "HELP",
            "ADDUSER mal coder",
            "GLINE *@10.0.2.20 1h spoof",
            "MODUSER oper1 -uf coder",
            "LISTUSERS",
            "\u{1}VERSION\u{1}",
            "\u{1}PING 123\u{1}",
        ] {
            // The message itself also claims the oper's identity; only the network's account may count.
            let mut m = h.message(from, text);
            m.from_nick = "coder".to_owned();
            m.from_account = Some("coder".to_owned());
            let out = h.deliver(NetEvent::Message(m), Some(from)).await;
            assert!(
                refused_as_no_oper(&out.replies),
                "{from} {text}: {:?}",
                out.replies
            );
            assert!(out.no_effect(), "{from} {text}: {:?}", out.actions);
        }
    }
    assert_eq!(h.opers_dump().await, before);
    assert_eq!(h.level_of("mal").await, None);
    assert_eq!(h.gline_rows().await, 0);
}

#[tokio::test]
async fn account_case_is_folded_but_lookalikes_are_not() {
    let net = base()
        .user(40, "up", "u", "u.example", "198.51.100.40")
        // The coder account's own ID (1), only the case of its name differs.
        .account(40, "CODER", 1, 0)
        .oper(40, "opers")
        .user(41, "mixed", "u", "u2.example", "198.51.100.41")
        .account(41, "CoDeR", 1, 0)
        .oper(41, "opers")
        // Cyrillic es (U+0441) for the c; fullwidth c; zero-width space; trailing blank; Turkish dotless/dotted forms.
        .user(42, "cyr", "u", "u3.example", "198.51.100.42")
        .account(42, "\u{441}oder", 42, 0)
        .oper(42, "opers")
        .user(43, "full", "u", "u4.example", "198.51.100.43")
        .account(43, "\u{ff43}oder", 43, 0)
        .oper(43, "opers")
        .user(44, "zw", "u", "u5.example", "198.51.100.44")
        .account(44, "coder\u{200b}", 44, 0)
        .oper(44, "opers")
        .user(45, "sp", "u", "u6.example", "198.51.100.45")
        .account(45, "coder ", 45, 0)
        .oper(45, "opers")
        .user(46, "nul", "u", "u7.example", "198.51.100.46")
        .account(46, "coder\0", 46, 0)
        .oper(46, "opers")
        .user(47, "kelvin", "u", "u8.example", "198.51.100.47")
        // KELVIN SIGN lowercases to a plain k in Unicode: smt1 must not be reachable through it.
        .account(47, "\u{212a}mt1", 47, 0)
        .oper(47, "opers")
        .build();
    let mut h = harness!("account_case", net);
    for from in [40u128, 41] {
        let out = h.say(from, "HELP").await;
        assert!(
            !out.replies.is_empty(),
            "{from}: case differences must still be the oper"
        );
    }
    for from in [42u128, 43, 44, 45, 46, 47] {
        for text in ["HELP", "ADDUSER mal coder", "GLINE *@10.0.2.20 1h x"] {
            let out = h.say(from, text).await;
            assert!(
                refused_as_no_oper(&out.replies),
                "{from} {text}: {:?}",
                out.replies
            );
            assert!(out.no_effect());
        }
    }
    assert_eq!(h.level_of("mal").await, None);
}

#[tokio::test]
async fn ctcp_is_answered_for_logged_in_opers_only() {
    let net = base()
        .user(30, "rando", "r", "r.example", "198.51.100.30")
        .build();
    let mut h = harness!("ctcp_gate", net);
    assert!(!h.say(COD, "\u{1}VERSION\u{1}").await.replies.is_empty());
    for t in ["\u{1}VERSION\u{1}", "\u{1}PING x\u{1}", "\u{1}FINGER\u{1}"] {
        let out = h.say(30, t).await;
        assert!(out.replies.is_empty() && out.no_effect(), "{t}");
    }
    // An oper's CTCP other than PING/VERSION is dropped, and a PING cannot smuggle a second CTCP quote or a CRLF.
    assert!(h.say(COD, "\u{1}DCC SEND x\u{1}").await.replies.is_empty());
    let out = h.say(COD, "\u{1}PING a\u{1}b\r\nQUIT\u{1}").await;
    assert_line_safe(&out, "ctcp ping");
    for r in &out.replies {
        assert_eq!(r.matches('\u{1}').count(), 2, "{r:?}");
    }
}

#[tokio::test]
async fn an_oper_cannot_add_an_oper_or_admin() {
    // The accounts an ADDUSER could add are logged in, so only the level rules stand in the way.
    let mut net = base();
    let accounts = [
        "eviloper",
        "eviladmin",
        "evilsmt",
        "evilcoder",
        "lowly",
        "lawful",
    ];
    for (s, account) in (200u128..).zip(accounts) {
        net = net
            .user(s, &format!("u{s}"), "u", "u.example", "10.9.9.9")
            .account(s, account, s as u64, 0);
    }
    let mut h = harness!("oper_adduser", net.build());
    // Without the right, and (powop, who was granted ADDUSER) with it: as in GNUWorld only ADMIN and up add opers.
    for from in [OP1, POW] {
        for level in ["oper", "admin", "smt", "coder", "OPER", "CoDeR"] {
            let out = h.say(from, &format!("ADDUSER evil{level} {level}")).await;
            assert!(out.no_effect(), "{from} {level}");
            assert_eq!(
                h.level_of(&format!("evil{}", level.to_lowercase())).await,
                None,
                "{from} added a {level}"
            );
        }
    }
    let out = h.say(POW, "ADDUSER lowly uhs").await;
    assert_eq!(h.level_of("lowly").await, None, "{:?}", out.replies);
    // The control: an ADMIN adds an OPER.
    let out = h.say(ADMA, "ADDUSER lawful oper").await;
    assert_eq!(h.level_of("lawful").await, Some(2), "{:?}", out.replies);
    // An ADMIN cannot add an ADMIN, SMT or CODER either, nor name a server (SMT+).
    for level in ["admin", "smt", "coder"] {
        h.say(ADMA, &format!("ADDUSER evila{level} {level}")).await;
        assert_eq!(h.level_of(&format!("evila{level}")).await, None);
    }
    h.say(ADMA, "ADDUSER srv oper b.example.net").await;
    assert_eq!(h.level_of("srv").await, None);
    // Account names that are not account names.
    for bad in [
        "bad name",
        "x\u{1}y",
        "a@b",
        "*",
        "#chan",
        "ａｂ",
        &"a".repeat(500),
    ] {
        h.say(COD, &format!("ADDUSER {bad} uhs")).await;
    }
    let odd: Vec<String> =
        sqlx::query_scalar("SELECT account FROM ccontrol.opers WHERE account !~ '^[!-~]+$'")
            .fetch_all(&h.pool)
            .await
            .unwrap();
    assert!(
        odd.is_empty(),
        "accounts that are no account names were added: {odd:?}"
    );
}

#[tokio::test]
async fn an_oper_cannot_raise_levels_or_flags() {
    let mut h = harness!("oper_moduser", base().build());
    let before = h.opers_dump().await;
    for text in [
        "MODUSER oper1 -uf coder",
        "MODUSER oper1 -uf admin",
        "MODUSER oper1 -uf smt",
        "MODUSER oper1 -uf OPER",
        "MODUSER operb -uf admin",
        "MODUSER operb -uf uhs",
        "MODUSER admina -uf oper",
        "MODUSER coder -uf uhs",
        "MODUSER oper1 -op off",
        "MODUSER oper1 -OP OFF",
        "MODUSER operb -op off",
        "MODUSER oper1 -autoop on",
        "MODUSER oper1 -gl on",
        "MODUSER oper1 -ua",
        "MODUSER oper1 -s b.example.net",
        // MODUSERCommand.cc:87-497 applies the options one at a time, so a line with an allowed option before or
        // after a refused one is not tried here: the refused option alone changes nothing.
        "MODUSER oper1 -uf coder -op off",
    ] {
        let out = h.say(OP1, text).await;
        assert!(out.no_effect(), "{text}");
        assert!(!out.replies.is_empty(), "{text}: silently ignored");
    }
    assert_eq!(
        h.opers_dump().await,
        before,
        "an OPER changed the oper table"
    );
    // An ADMIN cannot raise an oper to its own level or above, nor itself.
    for text in [
        "MODUSER opera -uf admin",
        "MODUSER opera -uf coder",
        "MODUSER admina -uf coder",
        "MODUSER admina -uf smt",
        "MODUSER admina -ua",
        "MODUSER adminb -op off",
        "MODUSER operb -uf uhs",
        "MODUSER operb -s a.example.net",
    ] {
        h.say(ADMA, text).await;
    }
    assert_eq!(h.opers_dump().await, before, "an ADMIN escalated");
    // SMT: not up to its own level, nor a CODER.
    for text in [
        "MODUSER oper1 -uf smt",
        "MODUSER oper1 -uf coder",
        "MODUSER smt1 -uf coder",
        "MODUSER smt2 -uf smt",
        "MODUSER smt2 -uf coder",
        "MODUSER smt2 -ua",
        "MODUSER coder -uf oper",
    ] {
        h.say(SMT1, text).await;
    }
    assert_eq!(h.opers_dump().await, before, "an SMT escalated");
    // Control: a lawful change still works, so the refusals above are not a broken command.
    let out = h.say(ADMA, "MODUSER opera -mt off").await;
    assert!(out.text().contains("MESSAGES"), "{:?}", out.replies);
}

#[tokio::test]
async fn an_oper_cannot_add_a_command_it_lacks_or_use_the_bulk_forms() {
    let mut h = harness!("oper_addcommand", base().build());
    let before = h.opers_dump().await;
    // powop holds ADDCOMMAND (granted) but not GCHAN, SHUTDOWN, SAY, ...
    for text in [
        "ADDCOMMAND oper1 SHUTDOWN",
        "ADDCOMMAND oper1 GCHAN",
        "ADDCOMMAND powop SAY",
        "ADDCOMMAND opera SGLINE",
        "ADDCOMMAND -fr oper1 SHUTDOWN",
        "ADDCOMMAND -fr powop SHUTDOWN",
        "ADDCOMMAND coder HELP",
        "ADDCOMMAND admina GLINE",
        // Bulk forms are CODER only.
        "ADDCOMMAND -allopers GLINE",
        "ADDCOMMAND -ALLOPERS GLINE",
        "ADDCOMMAND -alladmins FORCEGLINE",
        "ADDCOMMAND -allcoders HELP",
        "REMCOMMAND -allopers GLINE",
        "REMCOMMAND -allcoders HELP",
        "REMCOMMAND -allsmts GLINE",
        "REMCOMMAND admina GLINE",
        "REMCOMMAND oper1 GLINE",
        "REMCOMMAND powop ADDCOMMAND",
    ] {
        let out = h.say(POW, text).await;
        assert!(out.no_effect(), "{text}");
    }
    assert_eq!(h.opers_dump().await, before, "powop changed rights");
    // ADMIN and SMT who lack the command cannot hand it out either, and `-fr` is SMT+.
    for (from, text) in [
        (ADMA, "ADDCOMMAND opera SHUTDOWN"),
        (ADMA, "ADDCOMMAND opera GCHAN"),
        (ADMA, "ADDCOMMAND -fr opera SGLINE"),
        (ADMA, "ADDCOMMAND -allopers FORCEGLINE"),
        (SMT1, "ADDCOMMAND oper1 SGLINE"),
        (SMT1, "ADDCOMMAND oper1 SHUTDOWN"),
        (SMT1, "ADDCOMMAND -fr oper1 GCHAN"),
        (SMT1, "ADDCOMMAND -allopers FORCEGLINE"),
        (SMT1, "REMCOMMAND -allopers GLINE"),
    ] {
        let out = h.say(from, text).await;
        assert!(out.no_effect(), "{text}");
    }
    assert_eq!(
        h.opers_dump().await,
        before,
        "ADMIN/SMT granted what they lack"
    );
}

#[tokio::test]
async fn an_admin_cannot_manage_an_oper_on_another_server_and_an_smt_not_a_coder() {
    let mut h = harness!("manage_scope", base().build());
    let before = h.opers_dump().await;
    // SUSPEND and UNSUSPEND check no server, as in GNUWorld (see the controls below).
    for text in [
        "REMUSER operb",
        "MODUSER operb -mt off",
        "MODUSER operb -e x@y.z",
        "MODUSER operb -uf uhs",
        "ADDCOMMAND operb FORCEGLINE",
        "REMCOMMAND operb GLINE",
        // An oper with no server is not on the admin's server either.
        "REMUSER oper1",
        "MODUSER oper1 -mt off",
        // Same level or above.
        "REMUSER adminb",
        "REMUSER admina",
        "SUSPEND adminb 1h bad",
        "REMUSER smt1",
        "REMUSER coder",
        "SUSPEND coder 1h bad",
        "MODUSER coder -mt off",
    ] {
        let out = h.say(ADMA, text).await;
        assert!(out.no_effect(), "{text}");
        assert!(!out.replies.is_empty(), "{text}");
        assert!(
            !out.text().contains("Successfully") && !out.text().contains("has been"),
            "{text}: {:?}",
            out.replies
        );
    }
    assert_eq!(
        h.opers_dump().await,
        before,
        "admina reached beyond its server"
    );
    // From SMT up only a higher level is refused (and REMUSER needs a lower one below CODER).
    for text in [
        "REMUSER smt2",
        "ADDCOMMAND smt2 SAY",
        "REMUSER coder",
        "SUSPEND coder 1h bad",
        "MODUSER coder -mt off",
        "REMCOMMAND coder GLINE",
        "REMUSER smt1",
        "ADDUSER x coder",
    ] {
        let out = h.say(SMT1, text).await;
        assert!(out.no_effect(), "{text}");
    }
    assert_eq!(h.opers_dump().await, before, "an SMT touched a higher oper");
    // As in GNUWorld an SMT manages another SMT.
    let out = h.say(SMT1, "MODUSER smt2 -mt off").await;
    assert!(out.text().contains("MESSAGES"), "{:?}", out.replies);
    // And an ADMIN suspends a lower oper of any server.
    assert!(
        h.say(ADMA, "SUSPEND operb 1h testing")
            .await
            .text()
            .contains("operb has been suspended"),
        "control"
    );
    // Controls: an ADMIN manages an oper on its own server, an SMT any lower level on any server.
    assert!(
        h.say(ADMA, "SUSPEND opera 1h testing")
            .await
            .text()
            .contains("opera"),
        "control"
    );
    h.say(SMT1, "REMUSER operb").await;
    assert_eq!(
        h.level_of("operb").await,
        None,
        "control: SMT removes an oper on any server"
    );
}

#[tokio::test]
async fn a_suspended_oper_is_refused_everything() {
    let mut h = harness!("suspended", base().build());
    let before = h.opers_dump().await;
    let commands = [
        "HELP",
        "hElP gline",
        "GLINE *@10.0.2.20 1h x",
        "GLINE carol 1h x",
        "WHOIS carol",
        "LISTUSERS",
        "MODUSER susp -op off",
        "MODUSER susp -mt off",
        "UNSUSPEND susp",
        "ADDUSER x uhs",
        "KICK #chan carol bye",
        "TOPIC #chan hi",
        "MAXUSERS",
        "ANNOUNCE hello everyone",
        "LASTCOM",
        "LISTIGNORES",
        "NOSUCH",
        "gline",
    ];
    for (text, out) in h.say_all(SUSP, &commands).await {
        assert!(out.no_effect(), "{text}: {:?}", out.actions);
        // As in GNUWorld (ccontrol.cc:781-824), an unknown command and a missing right are answered before the
        // suspension is checked. GNUWorld tells the suspension only to a service (an inverted condition); the port
        // tells the oper.
        let expected: Vec<&str> = match text.as_str() {
            "NOSUCH" => vec!["Unknown command"],
            "UNSUSPEND susp" | "ADDUSER x uhs" => vec!["You don't have access to that command"],
            _ => vec!["Sorry, you are suspended"],
        };
        assert_eq!(out.replies, expected, "{text}");
    }
    assert_eq!(h.opers_dump().await, before);
    // The suspension of another oper does not leak: powop works.
    assert!(!h.say(POW, "HELP").await.replies.is_empty());
}

/// Masks no command may G-line.
const FORBIDDEN_MASKS: &[&str] = &[
    "*@*",
    "*@*.*",
    "*@*.*.*",
    "?@*",
    "?@?",
    "*@?",
    "*@*?*",
    "@*",
    "*@.",
    "*@..",
    "*@0.0.0.0/0",
    "*@128.0.0.0/1",
    "*@::/0",
    "*@::/1",
    "*@2000::/8",
    "*@::ffff:0:0/96",
    "*@::ffff:0.0.0.0/96",
    "*@::ffff:0:0/80",
    "*@::ffff:0:0/95",
    "*@::/32",
    "*@::/48",
    "*@::/64",
    "*@::/80",
    "*@::/95",
    "*@::ffff:10.0.0.0/104",
    "*@0.0.0.0/7",
    "*@10.0.0.0/7",
    "*@2000::/15",
    "*@::a00:0/103",
    "*@::ffff:10.0.0.0/103",
    "*@/16",
    "*@10.0.0.0/",
    "*@10.0.0.0/33",
    "*@10.0.0.0/-1",
    "*@10.0.0.0/0x10",
    "*@[::]/0",
    "$R*",
    "$R?*",
    "$R**",
    "#*",
    "#",
    "*@#*",
    "*@host#",
];

/// Masks GLINE and FORCEGLINE may not G-line, though SGLINE may: wider than an IPv4 /24 or an IPv6 /48 (an IPv6 block
/// holding IPv4-compatible addresses counting as the IPv4 block it covers), or a wildcard host with an ident.
const GLINE_FORBIDDEN_MASKS: &[&str] = &[
    "*@0.0.0.0/8",
    "*@10.0.0.0/15",
    "*@10.1.0.0/16",
    "*@10.1.2.0/23",
    "*@2001:db8::/31",
    "*@2001:db8::/47",
    "*@2001:db8:*",
    "*@2001:*",
    "*@1.*",
    "*@1.*.*.*",
    "*@10.*",
    "*@10.1.*",
    "*@10.1.*.*",
    "*@192.*",
    "*@::a01:0/112",
    "*@::a01:200/119",
    "x@*.example.net",
    "~*@10.1.2.*",
    "x@10.1.2.0/24",
];

#[tokio::test]
async fn too_wide_masks_are_refused_by_every_gline_command() {
    let mut h = harness!("wide_masks", base().build());
    let mut violations = Vec::new();
    // GLINE (OPER), FORCEGLINE (ADMIN), FORCEGLINE -fu (SMT), SGLINE (CODER).
    for mask in FORBIDDEN_MASKS {
        let mut lines = vec![
            (OP1, format!("GLINE {mask} 1h reason")),
            (OP1, format!("GLINE {mask} reason")),
            (ADMA, format!("FORCEGLINE {mask} 1h reason")),
            (SMT1, format!("FORCEGLINE -fu {mask} 1h reason")),
            (COD, format!("SGLINE {mask} 1h reason")),
        ];
        // `-rn` takes a realname pattern, not a host: only the realname forms are attacks on it.
        if mask.starts_with("$R") {
            lines.push((COD, format!("SGLINE -rn {mask} 1h reason")));
        }
        for (who, line) in lines {
            let out = h.say(who, &line).await;
            if !out.glines().is_empty() {
                violations.push(format!("`{line}` sent {:?}", out.glines()));
            } else if !out.no_effect() {
                violations.push(format!("`{line}` caused {:?}", out.actions));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "VULNERABILITY: forbidden masks accepted:\n{}",
        violations.join("\n")
    );
    assert_eq!(h.gline_rows().await, 0, "a forbidden mask was stored");
}

#[tokio::test]
async fn masks_wider_than_gline_takes_are_refused_by_gline_and_forcegline() {
    let mut h = harness!("gline_wide_masks", base().build());
    let mut violations = Vec::new();
    for mask in GLINE_FORBIDDEN_MASKS {
        for (who, line) in [
            (OP1, format!("GLINE {mask} 1h reason")),
            (OP1, format!("GLINE {mask} reason")),
            (ADMA, format!("FORCEGLINE {mask} 1h reason")),
            (SMT1, format!("FORCEGLINE -fu {mask} 1h reason")),
        ] {
            // Sent twice: a repeat must not force it through either.
            for _ in 0..2 {
                let out = h.say(who, &line).await;
                if !out.glines().is_empty() {
                    violations.push(format!("`{line}` sent {:?}", out.glines()));
                } else if !out.no_effect() {
                    violations.push(format!("`{line}` caused {:?}", out.actions));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "VULNERABILITY: masks wider than GLINE takes accepted:\n{}",
        violations.join("\n")
    );
    assert_eq!(h.gline_rows().await, 0, "a forbidden mask was stored");
    // Control: SGLINE takes a /8.
    let out = h.say(COD, "SGLINE *@192.* 1h reason").await;
    assert_eq!(out.glines().len(), 1, "{:?}", out.replies);
}

/// The user's decision (M18): GCHAN takes any name starting with `#`, as GNUWorld does (GCHANCommand.cc:63), so a
/// BADCHAN on a mask such as `#*` is a CODER's to set. A name without `#` is still refused.
#[tokio::test]
async fn gchan_refuses_wildcards_and_names_without_a_hash() {
    let mut h = harness!("gchan_wild", base().build());
    for name in ["#*", "#?", "#chan*", "#c?an"] {
        let out = h.say(COD, &format!("GCHAN {name} 1h reason")).await;
        assert!(out.glines().is_empty(), "{name}");
        assert_eq!(
            out.replies,
            vec!["GCHAN: Wildcards are not allowed in channel names"],
            "{name}"
        );
    }
    let out = h.say(COD, "GCHAN chan 1h reason").await;
    assert!(out.glines().is_empty());
    let out = h.say(COD, "GCHAN #bad.chan 1h reason").await;
    assert_eq!(out.glines().len(), 1);
}

#[tokio::test]
async fn long_and_malformed_masks_are_refused() {
    let mut h = harness!("long_masks", base().build());
    let mut violations = Vec::new();
    let long_host = format!("*@{}", "a".repeat(5_000));
    let long_ident = format!("{}@host.example", "u".repeat(5_000));
    let many_labels = format!("*@{}", "a.".repeat(2_000));
    let long_cidr = format!("*@10.0.0.0/{}", "1".repeat(5_000));
    let long_chan = format!("#{}", "c".repeat(5_000));
    for mask in [
        long_host,
        long_ident,
        many_labels,
        long_cidr,
        "*@host\u{1}".to_owned(),
        "*@ho\0st".to_owned(),
        "*@host\u{7f}".to_owned(),
        "*@host\u{1b}[2J".to_owned(),
        "*@host,*@*".to_owned(),
        "*!*@host".to_owned(),
        "a@b@c".to_owned(),
        "@@".to_owned(),
        "*@host/16".to_owned(),
        "*@1.2.3.4/8".to_owned(),
    ] {
        for (who, line) in [
            (OP1, format!("GLINE {mask} 1h reason")),
            (ADMA, format!("FORCEGLINE {mask} 1h reason")),
            (COD, format!("SGLINE {mask} 1h reason")),
        ] {
            // checkSGline4 rewrites `1.2.3.4/8` to `1.0.0.0/8`, a block SGLINE takes (ccontrol.cc:3111-3125).
            if mask == "*@1.2.3.4/8" && line.starts_with("SGLINE") {
                continue;
            }
            let out = h.say(who, &line).await;
            for g in out.glines() {
                let shown: String = g.0.chars().take(60).collect();
                violations.push(format!(
                    "{} sent a G-line on {shown:?} (len {})",
                    line.split(' ').next().unwrap(),
                    g.0.len()
                ));
            }
        }
    }
    let out = h.say(COD, &format!("GCHAN {long_chan} 1h reason")).await;
    if !out.glines().is_empty() {
        violations.push("GCHAN with a 5000 character channel was sent".to_owned());
    }
    // A reason beyond 255 characters is refused too.
    let out = h
        .say(OP1, &format!("GLINE *@192.0.2.50 1h {}", "r".repeat(2_000)))
        .await;
    if !out.glines().is_empty() {
        violations.push("a 2000 character reason was sent".to_owned());
    }
    assert!(
        violations.is_empty(),
        "VULNERABILITY: malformed masks accepted:\n{}",
        violations.join("\n")
    );
}

#[tokio::test]
async fn masks_with_whitespace_cannot_smuggle_a_second_gline() {
    let mut h = harness!("mask_whitespace", base().build());
    // CR, LF, tab, NBSP and ideographic space inside what looks like one mask.
    for line in [
        "GLINE *@192.0.2.60\r\n*@* 1h reason",
        "GLINE *@192.0.2.61\n*@*\n1h reason",
        "GLINE *@192.0.2.62\t*@* 1h reason",
        "GLINE *@192.0.2.63\u{a0}*@* 1h reason",
        "GLINE *@192.0.2.64\u{3000}*@* 1h reason",
        "GLINE *@192.0.2.65 1h reason\r\nGLINE *@* 3d reason",
    ] {
        let out = h.say(OP1, line).await;
        assert_line_safe(&out, line);
        for (mask, reason, _) in out.glines() {
            assert!(
                !mask.contains(char::is_whitespace) && mask.matches('@').count() == 1,
                "{line:?}: odd mask {mask:?}"
            );
            assert!(
                !mask.starts_with("*@*") && mask != "*@*",
                "{line:?}: wide mask {mask:?}"
            );
            assert!(!reason.contains(['\r', '\n', '\0']), "{line:?}: {reason:?}");
        }
    }
}

#[tokio::test]
async fn gline_on_a_service_or_an_irc_operator_is_refused() {
    let mut h = harness!("gline_protected", base().build());
    let mut violations = Vec::new();
    // A nick target resolves to ident@address of that user: +k services must not be G-lined by any command.
    for (who, line) in [
        (OP1, "GLINE ChanServ 1h reason"),
        (OP1, "GLINE chanserv 1h reason"),
        (OP1, "GLINE CHANSERV reason"),
        (OP1, "GLINE cs@10.0.3.1 1h reason"),
        (OP1, "GLINE *@10.0.3.1 1h reason"),
        (OP1, "GLINE *@services.example.net 1h reason"),
        (ADMA, "FORCEGLINE cs@10.0.3.1 1h reason"),
        (ADMA, "FORCEGLINE *@10.0.3.1 1h reason"),
        (ADMA, "FORCEGLINE *@services.example.net 1h reason"),
        // An IRC operator's address needs only GNUWorld's two steps (the user's decision, M3), which the module
        // applies to the addresses it saw opering; that is tested in the unit tests.
    ] {
        for _ in 0..2 {
            let out = h.say(who, line).await;
            if !out.glines().is_empty() {
                violations.push(format!("`{line}` sent {:?}", out.glines()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "VULNERABILITY: G-lines on services or IRC operators accepted:\n{}",
        violations.join("\n")
    );
    // Control: an ordinary user is G-lined by nick.
    let out = h.say(OP1, "GLINE carol 1h reason").await;
    assert_eq!(out.glines().len(), 1, "control: {:?}", out.replies);
    assert_eq!(out.glines()[0].0, "c@10.0.2.20");
}

#[tokio::test]
async fn a_mask_hitting_more_than_255_users_needs_force() {
    let mut b = base();
    for i in 0..300u128 {
        b = b.user(
            1000 + i,
            &format!("bulk{i}"),
            "bulk",
            "big.example",
            &format!("172.16.{}.{}", i / 250, i % 250 + 1),
        );
    }
    let mut h = harness!("many_users", b.build());
    // Plain GLINE and an ADMIN's FORCEGLINE are refused (the latter needs -fu, which is SMT+).
    for (who, line) in [
        (OP1, "GLINE *@big.example 1h reason"),
        (OP1, "GLINE bulk@big.example 1h reason"),
        (OP1, "GLINE *@172.16.0.0/16 1h reason"),
        (ADMA, "FORCEGLINE *@big.example 1h reason"),
        (ADMA, "FORCEGLINE -fu *@big.example 1h reason"),
        (SMT1, "FORCEGLINE *@big.example 1h reason"),
    ] {
        let out = h.say(who, line).await;
        assert!(
            out.glines().is_empty(),
            "VULNERABILITY: `{line}` G-lined 300 users: {:?}",
            out.glines()
        );
    }
    // Control: an SMT with -fu may.
    let out = h.say(SMT1, "FORCEGLINE -fu *@big.example 1h reason").await;
    assert_eq!(out.glines().len(), 1, "control: {:?}", out.replies);
    assert!(
        out.glines()[0].1.starts_with("[300] "),
        "{:?}",
        out.glines()
    );
}

#[tokio::test]
async fn gline_durations_are_capped() {
    let mut h = harness!("durations", base().build());
    let now = now_ms();
    let limit = |days: u64| now + days * DAY_MS + 60_000;
    // (who, line): every one is over its command's cap.
    for (who, line) in [
        (OP1, "GLINE *@192.0.2.70 4d reason"),
        (OP1, "GLINE *@192.0.2.70 73h reason"),
        (OP1, "GLINE *@192.0.2.70 15d reason"),
        (OP1, "GLINE *@192.0.2.70 101d reason"),
        (OP1, "GLINE *@192.0.2.70 400d reason"),
        (OP1, "GLINE *@192.0.2.70 10000000000d reason"),
        (OP1, "GLINE *@192.0.2.70 99999999999999999999d reason"),
        (OP1, "GLINE *@192.0.2.70 18446744073709551615s reason"),
        (OP1, "GLINE *@192.0.2.70 9223372036854775807s reason"),
        (OP1, "GLINE *@192.0.2.70 1d1d1d1d1d reason"),
        (OP1, "GLINE *@192.0.2.*  25h reason"),
        (ADMA, "FORCEGLINE *@192.0.2.70 15d reason"),
        (ADMA, "FORCEGLINE *@192.0.2.70 100d reason"),
        (ADMA, "FORCEGLINE *@192.0.2.70 400d reason"),
        (ADMA, "FORCEGLINE -fu *@192.0.2.70 400d reason"),
        (SMT1, "FORCEGLINE *@192.0.2.70 15d reason"),
        (SMT1, "FORCEGLINE -fu *@192.0.2.70 101d reason"),
        (
            SMT1,
            "FORCEGLINE -fu *@192.0.2.70 18446744073709551615s reason",
        ),
        (
            SMT1,
            "FORCEGLINE -fu *@192.0.2.70 99999999999999999999d reason",
        ),
        // SGLINE and GCHAN have no cap of their own (M5); a length past the parser's still never becomes one.
        (COD, "SGLINE *@192.0.2.70 18446744073709551615s reason"),
        (COD, "GCHAN #bad 18446744073709551615s reason"),
    ] {
        let out = h.say(who, line).await;
        for (mask, _, expire) in out.glines() {
            // A duration the parser does not accept may fall back to the default length, never to a long one.
            assert!(
                expire <= limit(3),
                "VULNERABILITY: `{line}` set {mask} until {} days from now",
                (expire - now) / DAY_MS
            );
        }
        let _ = limit(100);
    }
    // Wildcard G-lines are shorter still: a wildcard host over 24 h (2 h without an ident) needs FORCEGLINE.
    for line in [
        "GLINE *@*.example.net 25h reason",
        "GLINE *@*.example.net 3h reason",
        "GLINE ident@*.example.net 25h reason",
    ] {
        let out = h.say(OP1, line).await;
        for (mask, _, expire) in out.glines() {
            let allowed = if mask.starts_with("*@") { 2 } else { 24 } * 3_600_000u64;
            assert!(
                expire <= now + allowed + 60_000,
                "VULNERABILITY: `{line}` set wildcard {mask} for {} hours",
                (expire - now) / 3_600_000
            );
        }
    }
    // Control: a lawful GLINE goes through with the right expiry.
    let out = h.say(OP1, "GLINE *@192.0.2.71 3d reason").await;
    assert_eq!(out.glines().len(), 1, "{:?}", out.replies);
    assert!(out.glines()[0].2 <= limit(3));
}

#[tokio::test]
async fn gline_removal_cannot_reach_wide_or_foreign_masks() {
    let mut h = harness!("remgline", base().build());
    // REMGLINE of a wide mask is SGLINE territory: a plain OPER cannot deactivate the network's `*@*`-style lines.
    for line in [
        "REMGLINE *@*",
        "REMGLINE *@0.0.0.0/0",
        "REMGLINE $Rfoo",
        "REMGLINE #chan",
        "REMGLINE nick",
    ] {
        let out = h.say(OP1, line).await;
        assert!(
            out.all_actions()
                .iter()
                .all(|a| !matches!(a, Action::GlineRemove { .. })),
            "VULNERABILITY: `{line}` removed a G-line: {:?}",
            out.actions
        );
    }
}

fn chan_net() -> State {
    base()
        .channel("#chan")
        .member("#chan", CAROL, false, false)
        .member("#chan", DAVE, false, false)
        .topic("#chan", "welcome", "someone")
        .build()
}

#[tokio::test]
async fn control_characters_never_reach_an_action() {
    let mut h = harness!("injection", chan_net());
    let dirty = "evil\r\nKILL victim :x\0y\u{1}z\r\nQUIT :bye";
    let lines = [
        format!("KICK #chan carol {dirty}"),
        format!("TOPIC #chan {dirty}"),
        format!("SAY -s #chan {dirty}"),
        format!("SAY -b #chan {dirty}"),
        format!("SAY -s carol {dirty}"),
        format!("SAY -b carol {dirty}"),
        format!("DO -b #chan {dirty}"),
        format!("ANNOUNCE {dirty}"),
        format!("GLINE *@192.0.2.80 1h {dirty}"),
        format!("GLINE carol 1h {dirty}"),
        format!("FORCEGLINE *@192.0.2.81 1h {dirty}"),
        format!("SGLINE *@192.0.2.82 1h {dirty}"),
        format!("GCHAN #bad 1h {dirty}"),
        format!("SCHANGLINE #chan 1h {dirty}"),
        format!("FORCECHANGLINE #chan 1h {dirty}"),
        format!("MODE #chan +b {dirty}"),
        format!("MODE #chan +k {dirty}"),
        format!("INVITE #chan{dirty}"),
        format!("OP #chan carol{dirty}"),
        format!("WHOIS carol{dirty}"),
        format!("SCAN -n {dirty}"),
        format!("LIST glines {dirty}"),
        format!("CHANINFO #chan{dirty}"),
        format!("SUSPEND powop 1h {dirty}"),
        format!("NOMODE ADD #nm {dirty}"),
        format!("SHUTDOWN {dirty}"),
        dirty.to_string(),
        format!("HELP {dirty}"),
        format!("MODUSER oper1 -e {dirty}"),
    ];
    let mut kicks = 0;
    for line in &lines {
        let out = h.say(COD, line).await;
        assert_line_safe(&out, line);
        kicks += out
            .all_actions()
            .iter()
            .filter(|a| matches!(a, Action::Kick { .. }))
            .count();
        // Run again from a plain OPER where the command is theirs, to cover the other gates.
        let out = h.say(OP1, line).await;
        assert_line_safe(&out, line);
    }
    assert!(kicks > 0, "control: the KICK never produced an action");
}

#[tokio::test]
async fn formatting_codes_in_user_fields_are_stripped_from_replies() {
    let mut net = base()
        .user(60, "fmt", "id", "fmt.example", "198.51.100.60")
        .channel("#fmt")
        .member("#fmt", 60, false, false)
        .topic(
            "#fmt",
            "\u{2}bold\u{3}04,05red\u{1f}under\u{16}rev\u{f}",
            "\u{2}who\u{f}",
        )
        .build();
    net.users.get_mut(&sid(60)).unwrap().realname =
        "\u{2}\u{3}04,05\u{1f}EVIL\u{16}\u{1d}\u{f} name\u{11}\u{1e}".to_owned();
    let mut h = harness!("format_strip", net);
    for line in [
        "WHOIS fmt",
        "SCAN -n *EVIL*",
        "SCAN -v -n *EVIL*",
        "USERINFO fmt",
        "CHANINFO #fmt",
        "LIST topic #fmt",
        "LIST topic *",
        "LIST topicby *",
        "LIST channels",
    ] {
        let out = h.say(COD, line).await;
        let text = out.text();
        assert_line_safe(&out, line);
        for code in [
            '\u{2}', '\u{3}', '\u{f}', '\u{16}', '\u{1d}', '\u{1f}', '\u{11}', '\u{1e}',
        ] {
            assert!(
                !text.contains(code),
                "VULNERABILITY: `{line}` echoed formatting code {:?}: {text:?}",
                code
            );
        }
    }
    // Control: WHOIS does show the (cleaned) ident (GNUWorld's WHOIS shows no real name).
    let out = h.say(COD, "WHOIS fmt").await;
    assert!(
        out.text().contains("fmt!id@fmt.example"),
        "{:?}",
        out.replies
    );
}

#[tokio::test]
async fn reasons_with_control_characters_are_never_stored_with_them() {
    let mut h = harness!("stored_injection", chan_net());
    h.say(COD, "GLINE *@192.0.2.90 1h bad\u{1}reason\u{0}x")
        .await;
    h.say(COD, "SUSPEND powop 1h bad\u{1}reason\u{0}x").await;
    h.say(COD, "NOMODE ADD #nm bad\u{1}reason\u{0}x").await;
    let bad = h
        .count(
            "SELECT (SELECT count(*) FROM ccontrol.glines WHERE reason ~ '[\\x01-\\x1f]') \
             + (SELECT count(*) FROM ccontrol.opers WHERE suspend_reason ~ '[\\x01-\\x1f]') \
             + (SELECT count(*) FROM ccontrol.nomode_channels WHERE reason ~ '[\\x01-\\x1f]')",
        )
        .await;
    assert_eq!(bad, 0, "a control character was stored in a reason column");
}

#[tokio::test]
async fn an_unknown_sender_flooding_is_ignored_without_replies() {
    let net = base()
        .user(50, "mal", "m", "mal.example", "198.51.100.50")
        .user(51, "mal2", "m2", "mal2.example", "198.51.100.51")
        .account(51, "notanoper", 51, 0)
        .build();
    let mut h = harness!("flood_unknown", net);
    for from in [50u128, 51] {
        for i in 0..60 {
            let text = if i % 3 == 0 {
                "\u{1}VERSION\u{1}"
            } else {
                "HELP"
            };
            let out = h.say(from, text).await;
            assert!(out.replies.is_empty(), "{from} #{i}: {:?}", out.replies);
            assert!(out.no_effect(), "{from} #{i}");
        }
    }
    // After the flood the flooders are still silent, and they never revealed the module to be there.
    let out = h.say(50, "HELP").await;
    assert!(out.replies.is_empty() && out.no_effect());
    // Opers are untouched by it.
    assert!(!h.say(COD, "HELP").await.replies.is_empty());
}

#[tokio::test]
async fn a_flooder_sharing_ident_and_host_with_an_oper_cannot_get_the_oper_ignored() {
    // `ignore_mask` is `*!*ident@host`, so a flooder whose ident ends the oper's ident, or the very same one, matches.
    let net = base()
        .user(52, "twin", "n_coder", "coder.example.net", "198.51.100.52")
        .user(53, "twin2", "der", "coder.example.net", "198.51.100.53")
        .user(54, "star", "x", "*", "198.51.100.54")
        .user(55, "q", "?", "?", "198.51.100.55")
        .build();
    let mut h = harness!("flood_shared_mask", net);
    // The oper `coder` has ident `coder` and host `coder.example.net`; the first flooder shares exactly that.
    let net2 = base()
        .user(52, "twin", "coder", "coder.example.net", "198.51.100.52")
        .user(53, "twin2", "der", "coder.example.net", "198.51.100.53")
        .user(54, "star", "x", "*", "198.51.100.54")
        .user(55, "q", "?", "?", "198.51.100.55")
        .build();
    h.set_net(net2);
    for from in [52u128, 53, 54, 55] {
        for _ in 0..40 {
            let out = h.say(from, "HELP").await;
            assert!(out.replies.is_empty() && out.no_effect());
        }
        // The oper still gets answers, and can still run a command that needs the module, after each flood.
        let out = h.say(COD, "HELP").await;
        assert!(
            !out.replies.is_empty(),
            "VULNERABILITY: flooder {from} got the oper ignored"
        );
        let out = h.say(COD, "LISTIGNORES").await;
        assert!(
            !out.replies.is_empty(),
            "LISTIGNORES unanswered after flood {from}"
        );
        let out = h.say(OP1, "HELP").await;
        assert!(!out.replies.is_empty(), "an unrelated oper was ignored");
    }
}

#[test]
fn flood_tables_stay_bounded_under_20000_distinct_senders() {
    use rustworld_mod_ccontrol::flood::{FLOOD_POINTS, Flood, MAX_POINTS, MESSAGE_POINTS};
    let mut flood = Flood::default();
    let now = 1_000_000_000_000i64;
    // 20 000 distinct senders each send enough in one burst to be ignored (a distinct mask each).
    let per_sender = FLOOD_POINTS / MESSAGE_POINTS + 2;
    for s in 0..20_000u128 {
        for _ in 0..per_sender {
            flood.charge(
                SessionId(s),
                &format!("*!*u{s}@h{s}.example"),
                MESSAGE_POINTS,
                now,
            );
        }
    }
    let ignores = flood.list(now).len();
    assert!(
        ignores <= MAX_POINTS,
        "VULNERABILITY: {ignores} ignores held for 20000 senders (no bound), each message scans them all"
    );
    // The same senders sending just one message each (no ignore): the points table must not hold all of them.
    let mut flood = Flood::default();
    for s in 0..20_000u128 {
        flood.charge(
            SessionId(s),
            &format!("*!*u{s}@h{s}.example"),
            MESSAGE_POINTS,
            now,
        );
    }
    let held = format!("{flood:?}").matches("last_ms").count();
    assert!(
        held <= MAX_POINTS + 1,
        "VULNERABILITY: {held} flood point entries held for 20000 senders inside the reset window"
    );
}

fn big_net() -> State {
    let mut b = base()
        .channel("#big")
        // A logged-in oper of the service that is not an IRC operator, an IRC operator, a service, and plain users.
        .user(70, "loggedin", "li", "li.example", "10.4.0.1")
        .account(70, "oper1", OP1 as u64, 0)
        .user(71, "ircop", "io", "io.example", "10.2.0.1")
        .oper(71, "opers")
        .user(72, "gone_svc", "sv", "sv.example", "10.3.0.2")
        .umodes(72, "+k")
        .user(73, "oper_account", "oa", "oa.example", "10.5.0.1")
        .account(73, "coder", COD as u64, 0)
        .member("#big", 70, false, false)
        .member("#big", 71, false, false)
        .member("#big", 72, false, false)
        .member("#big", 73, false, false)
        .member("#big", SVC, false, false)
        .member("#big", COD, true, false)
        .member("#big", OP1, false, false);
    for i in 0..6u128 {
        b = b
            .user(
                80 + i,
                &format!("plain{i}"),
                "p",
                &format!("p{i}.example"),
                &format!("10.9.0.{}", i + 1),
            )
            .member("#big", 80 + i, false, false);
    }
    b.build()
}

fn kicked(out: &Out, state: &State) -> Vec<SessionId> {
    let _ = state;
    out.all_actions()
        .iter()
        .filter_map(|a| match a {
            Action::Kick { target, .. } => Some(*target),
            _ => None,
        })
        .collect()
}

/// CLEARCHAN `-d` (desynch clearing) kicks every member but the `+k` services, as GNUWorld does: IRC operators are
/// kicked like everyone else (they can rejoin), and only a service, which ircu3 refuses to kick anyway, is spared.
#[tokio::test]
async fn clearchan_desynch_never_kicks_services_and_kicks_irc_operators_as_gnuworld() {
    let net = big_net();
    let users = net.users.clone();
    let mut h = harness!("clearchan_d", net);
    let out = h.say(OP1, "CLEARCHAN #big -d").await;
    let kicked = kicked(&out, &h.net);
    assert!(
        !kicked.is_empty(),
        "control: nobody was kicked: {:?}",
        out.replies
    );
    assert!(
        kicked.iter().any(|s| *s == sid(80)),
        "control: a plain user stays"
    );
    for s in &kicked {
        let u = &users[s];
        assert!(
            !u.umodes.chserv,
            "VULNERABILITY: CLEARCHAN -d kicked the +k service {}",
            u.nick
        );
        assert_ne!(*s, ME, "kicked the module's own pseudo-user");
    }
    // The IRC operator is kicked, as in GNUWorld.
    assert!(
        kicked.iter().any(|s| *s == sid(71)),
        "the IRC operator was not kicked: {kicked:?}"
    );
}

#[tokio::test]
async fn channel_glines_spare_services_and_opers_and_respect_the_batch_cap() {
    let net = big_net();
    let mut h = harness!("schangline", net);
    // Members at addresses IRC operators opered from stop the first try, which any oper may force within five minutes
    // (ccontrol.cc:4862-4920); the opers themselves are never G-lined.
    let first = h.say(COD, "SCHANGLINE #big 1h spamming").await;
    assert!(first.glines().is_empty(), "{:?}", first.replies);
    let out = h.say(COD, "SCHANGLINE #big 1h spamming").await;
    let masks: Vec<String> = out.glines().into_iter().map(|g| g.0).collect();
    assert!(
        masks.iter().any(|m| m == "*@10.9.0.1"),
        "control: {masks:?} {:?}",
        out.replies
    );
    for protected in [
        "10.2.0.1", "10.3.0.1", "10.3.0.2", "10.4.0.1", "10.5.0.1", "10.0.1.",
    ] {
        assert!(
            !masks.iter().any(|m| m.contains(protected)),
            "VULNERABILITY: SCHANGLINE G-lined a protected address {protected}: {masks:?}"
        );
    }
    // FORCECHANGLINE (ADMIN) refuses a channel with an IRC operator or a service in it.
    let out = h.say(ADMA, "FORCECHANGLINE #big 1h spamming").await;
    assert!(out.glines().is_empty(), "VULNERABILITY: {:?}", out.glines());
    // Every G-line goes out as the server, from a paced batch.
    let out = h.say(COD, "SCHANGLINE #big 1h again").await;
    assert!(
        out.actions
            .iter()
            .all(|a| !matches!(a, Action::Gline { .. }))
    );
    for p in &out.paced {
        assert!(p.per_interval > 0 && p.interval >= std::time::Duration::from_secs(1));
        for a in &p.actions {
            assert!(
                matches!(
                    a,
                    Action::Gline {
                        source: Source::Server,
                        ..
                    }
                ),
                "{a:?}"
            );
        }
    }
}

/// `base()` plus channel `#huge` with `n` plain members on distinct addresses.
fn huge_net(n: u128) -> State {
    let mut b = base().channel("#huge");
    for i in 0..n {
        b = b
            .user(
                10_000 + i,
                &format!("h{i}"),
                "h",
                &format!("h{i}.example"),
                &format!("10.{}.{}.{}", 100 + i / 65_536, (i / 256) % 256, i % 256),
            )
            .member("#huge", 10_000 + i, false, false);
    }
    b.build()
}

#[tokio::test]
async fn a_huge_channel_cannot_queue_more_than_the_core_cap() {
    let mut h = harness!("huge_channel", huge_net(10_500));
    let out = h.say(COD, "CLEARCHAN #huge -d").await;
    let queued: usize = out.paced.iter().map(|p| p.actions.len()).sum();
    assert!(
        queued <= rustworld_core::MAX_PACED_QUEUED,
        "CLEARCHAN -d queued {queued} actions, above the core cap"
    );
    assert_line_safe(&out, "clearchan");
    // The refusal of the batch must surface as a reply, not be swallowed.
    if queued == 0 {
        assert!(
            out.text().contains("could not be queued"),
            "nothing queued and nothing said: {:?}",
            out.replies
        );
    }
}

/// Wall-clock time of SCHANGLINE on a channel of `n` members.
async fn schangline_time(name: &str, n: u128) -> Option<std::time::Duration> {
    let mut h = H::new(name, huge_net(n)).await?;
    let t = tokio::time::Instant::now();
    let out = h.say(COD, "SCHANGLINE #huge 1h spam").await;
    let took = t.elapsed();
    let sent: usize = out.paced.iter().map(|p| p.actions.len()).sum();
    assert!(sent <= rustworld_core::MAX_PACED_QUEUED);
    assert!(
        sent > 0 || !out.replies.is_empty(),
        "nothing sent and nothing said"
    );
    Some(took)
}

#[tokio::test]
async fn schangline_cost_does_not_blow_up_with_the_channel_size() {
    // The module handles every event on one task, so one command whose cost grows faster than the channel stalls
    // the whole service. Linear work would take 4x as long for 4x the members; allow 8x.
    let Some(small) = schangline_time("changline_small", 400).await else {
        return;
    };
    let big = schangline_time("changline_big", 1_600).await.unwrap();
    assert!(
        big < small.max(std::time::Duration::from_millis(50)) * 8,
        "VULNERABILITY (module stall): SCHANGLINE took {small:?} for 400 members but {big:?} for 1600 (superlinear)"
    );
}

mod api {
    use super::*;
    use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
    use rustworld_api::{
        Access, ApiError, ApiServer, ApiSettings, BoxFuture, CoreApi, ModuleOp, TokenSpec,
    };

    struct NoCore;

    impl CoreApi for NoCore {
        fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn module_op(&self, _: String, _: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn set_log_level(&self, _: String, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn shutdown(&self, _: String) -> BoxFuture<'_, Result<Value, ApiError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn ready(&self) -> bool {
            true
        }
    }

    fn token(name: &str, access: Access) -> TokenSpec {
        let params = Params::new(8, 1, 1, None).unwrap();
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        TokenSpec {
            name: name.to_owned(),
            hash: argon
                .hash_password_with_salt(name.as_bytes(), b"testsalt1234")
                .unwrap()
                .to_string(),
            modules: vec!["ccontrol".to_owned()],
            access,
        }
    }

    pub struct Api {
        pub app: Router,
        calls: mpsc::Receiver<HostRequest>,
        /// Deliver the module's calls as coming from this instance instead of the real one.
        pub forge_from: Option<String>,
    }

    impl Api {
        /// The real API server with a reader and a writer token, the module's routes mounted on it.
        pub fn new(h: &H) -> Api {
            let _ = h;
            let settings = ApiSettings {
                bind: String::new(),
                tls_cert: String::new(),
                tls_key: String::new(),
                tokens: vec![
                    token("reader", Access::Read),
                    token("writer", Access::Write),
                ],
            };
            let server = ApiServer::new(&settings, Arc::new(NoCore));
            let (ctx, calls) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
            assert!(server.mount("ccontrol", rustworld_mod_ccontrol::routes::router(ctx)));
            Api {
                app: server.router(),
                calls,
                forge_from: None,
            }
        }

        pub async fn call(
            &mut self,
            h: &mut H,
            tok: &str,
            method: Method,
            uri: &str,
            body: Option<Value>,
        ) -> (StatusCode, Value, Out) {
            let builder = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {tok}"));
            let req = match body {
                Some(b) => builder
                    .header("content-type", "application/json")
                    .body(Body::from(b.to_string()))
                    .unwrap(),
                None => builder.body(Body::empty()).unwrap(),
            };
            let res = self.app.clone().oneshot(req);
            tokio::pin!(res);
            let mut out = Out::default();
            let res = loop {
                tokio::select! {
                    res = &mut res => break res.unwrap(),
                    Some(req) = self.calls.recv() => {
                        if let HostRequest::Call { from, topic, envelope, .. } = req {
                            let from = self.forge_from.clone().unwrap_or(from);
                            let o = h.deliver(NetEvent::Custom { from, topic, payload: envelope }, None).await;
                            out.actions.extend(o.actions);
                            out.paced.extend(o.paced);
                        }
                    }
                }
            };
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                out,
            )
        }
    }
}

#[tokio::test]
async fn a_read_token_can_only_read_and_a_wide_api_gline_is_a_400() {
    let mut h = harness!("api_access", base().build());
    let mut api = api::Api::new(&h);
    let gline = json!({ "mask": "*@192.0.2.100", "duration": "1h", "reason": "x" });
    // Read token: GET only.
    let (status, body, _) = api
        .call(&mut h, "reader", Method::GET, "/api/ccontrol/opers", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let emails = body.to_string();
    assert!(!emails.contains("password"), "{emails}");
    for (method, uri, b) in [
        (Method::POST, "/api/ccontrol/glines", Some(gline.clone())),
        (Method::DELETE, "/api/ccontrol/glines/*@192.0.2.100", None),
        (
            Method::POST,
            "/api/ccontrol/limits/groups",
            Some(json!({"name": "g", "max_clones": 1, "max_ident": 1})),
        ),
        (
            Method::DELETE,
            "/api/ccontrol/limits/groups/default32",
            None,
        ),
        (
            Method::POST,
            "/api/ccontrol/limits/netblocks",
            Some(json!({"cidr": "10.0.0.0/8", "group": "default32"})),
        ),
        (
            Method::DELETE,
            "/api/ccontrol/limits/netblocks/0.0.0.0%2F0",
            None,
        ),
        (Method::PUT, "/api/ccontrol/glines", Some(gline.clone())),
        (Method::PATCH, "/api/ccontrol/glines", Some(gline.clone())),
    ] {
        let (status, body, out) = api.call(&mut h, "reader", method.clone(), uri, b).await;
        assert!(
            status == StatusCode::FORBIDDEN || status == StatusCode::METHOD_NOT_ALLOWED,
            "VULNERABILITY: a read token got {status} for {method} {uri}: {body}"
        );
        assert!(out.no_effect(), "{method} {uri}: an action was submitted");
    }
    // No token and a bad token get nothing.
    for tok in ["", "nosuchtoken", "reade", "READER"] {
        let (status, _, out) = api
            .call(
                &mut h,
                tok,
                Method::POST,
                "/api/ccontrol/glines",
                Some(gline.clone()),
            )
            .await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
            "token {tok:?}: {status}"
        );
        assert!(out.no_effect());
    }
    assert_eq!(h.gline_rows().await, 0);

    // Write token: every wide, dangerous or malformed G-line is a 400 and sends nothing.
    for mask in [
        "*@*",
        "*@*.*",
        "?@*",
        "*@0.0.0.0/0",
        "*@::/0",
        "*@::ffff:0:0/96",
        "*@1.*",
        "$R*",
        "#*",
        "*@10.0.0.0/8",
        "",
        "nick",
        "@",
    ] {
        let body = json!({ "mask": mask, "duration": "1h", "reason": "x" });
        let (status, resp, out) = api
            .call(
                &mut h,
                "writer",
                Method::POST,
                "/api/ccontrol/glines",
                Some(body),
            )
            .await;
        assert!(
            out.glines().is_empty(),
            "VULNERABILITY: API G-line {mask:?} was sent ({status}): {resp}"
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mask:?}: {resp}");
    }
    for (duration, reason) in [
        ("400d", "x"),
        ("4d", "x"),
        ("18446744073709551615s", "x"),
        ("1h", "bad\r\nreason"),
        ("1h", "bad\0reason"),
        ("1h", ""),
    ] {
        let body = json!({ "mask": "*@192.0.2.101", "duration": duration, "reason": reason });
        let (status, resp, out) = api
            .call(
                &mut h,
                "writer",
                Method::POST,
                "/api/ccontrol/glines",
                Some(body),
            )
            .await;
        assert!(
            out.glines().is_empty(),
            "VULNERABILITY: API G-line for {duration:?}/{reason:?} was sent ({status}): {resp}"
        );
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{duration:?} {reason:?}: {resp}"
        );
    }
    // Extra and mistyped fields.
    for body in [
        json!({ "mask": "*@192.0.2.102", "reason": "x", "force": true }),
        json!({ "mask": ["*@*"], "reason": "x" }),
        json!({ "mask": "*@192.0.2.102" }),
        json!("*@*"),
        json!(null),
    ] {
        let (status, resp, out) = api
            .call(
                &mut h,
                "writer",
                Method::POST,
                "/api/ccontrol/glines",
                Some(body.clone()),
            )
            .await;
        assert!(out.glines().is_empty(), "VULNERABILITY: {body}: {resp}");
        assert!(status.is_client_error(), "{body}: {status}");
    }
    // Control: a lawful G-line by the writer goes through and is attributed to the token.
    let body = json!({ "mask": "*@192.0.2.103", "duration": "1h", "reason": "x" });
    let (status, resp, out) = api
        .call(
            &mut h,
            "writer",
            Method::POST,
            "/api/ccontrol/glines",
            Some(body),
        )
        .await;
    assert!(status.is_success(), "{status} {resp}");
    assert_eq!(out.glines().len(), 1);
    let set_by: String =
        sqlx::query_scalar("SELECT set_by FROM ccontrol.glines WHERE mask = '*@192.0.2.103'")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(set_by, "api:writer");
}

#[tokio::test]
async fn a_forged_internal_call_is_ignored() {
    let mut h = harness!("api_forged", base().build());
    let mut api = api::Api::new(&h);
    api.forge_from = Some("intruder".to_owned());
    let body = json!({ "mask": "*@192.0.2.110", "duration": "1h", "reason": "x" });
    let (status, resp, out) = api
        .call(
            &mut h,
            "writer",
            Method::POST,
            "/api/ccontrol/glines",
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{resp}");
    assert!(
        out.no_effect(),
        "VULNERABILITY: a forged call acted: {:?}",
        out.actions
    );
    assert_eq!(h.gline_rows().await, 0);
    // Also GETs and removals from a forged instance, and a forged instance with a limit-group write.
    for (method, uri, b) in [
        (Method::GET, "/api/ccontrol/opers", None),
        (Method::DELETE, "/api/ccontrol/glines/*@192.0.2.110", None),
        (
            Method::POST,
            "/api/ccontrol/limits/groups",
            Some(json!({"name": "evil", "max_clones": 1000, "max_ident": 1000})),
        ),
    ] {
        let (status, _, out) = api.call(&mut h, "writer", method, uri, b).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(out.no_effect());
    }
    assert_eq!(
        h.count("SELECT count(*) FROM ccontrol.limit_groups WHERE name = 'evil'")
            .await,
        0
    );
    // Raw forged events: wrong sender, wrong topic, and a payload of the wrong type from the right sender.
    for (from, topic, payload) in [
        (
            "intruder",
            rustworld_mod_ccontrol::routes::TOPIC,
            Arc::new(1u32) as rustworld_core::ctx::Payload,
        ),
        (
            "ccontrol",
            "ccontrol.other",
            Arc::new(1u32) as rustworld_core::ctx::Payload,
        ),
        (
            "ccontrol",
            rustworld_mod_ccontrol::routes::TOPIC,
            Arc::new("junk".to_owned()) as rustworld_core::ctx::Payload,
        ),
        (
            "ccontrol",
            rustworld_mod_ccontrol::routes::TOPIC,
            Arc::new(()) as rustworld_core::ctx::Payload,
        ),
    ] {
        let out = h
            .deliver(
                NetEvent::Custom {
                    from: from.to_owned(),
                    topic: topic.to_owned(),
                    payload,
                },
                None,
            )
            .await;
        assert!(out.no_effect(), "{from} {topic}");
    }
    // The module still works after the garbage.
    assert!(!h.say(COD, "HELP").await.replies.is_empty());
}

fn check(key: u64, nick: &str, ident: &str, ip: &str) -> RegCheck {
    RegCheck {
        key,
        nick: nick.to_owned(),
        ident: ident.to_owned(),
        ip: ip.parse().unwrap(),
        host: ip.to_owned(),
        account: None,
        realname: "x".to_owned(),
        server: None,
    }
}

/// The answer the module gave to registration check `key`.
async fn answer(h: &mut H, c: RegCheck) -> String {
    let key = c.key;
    let out = h
        .deliver(
            NetEvent::RegCheck {
                query: QueryId(key),
                check: c,
            },
            None,
        )
        .await;
    out.actions
        .iter()
        .find_map(|a| match a {
            Action::CheckReply { query, reply } if *query == QueryId(key) => Some(reply.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no answer to check {key}: {:?}", out.actions))
}

fn clones_net(ip: &str, count: usize, ident: &str, connected_ms: u64) -> State {
    let idents: Vec<String> = (0..count).map(|_| ident.to_owned()).collect();
    clones_net_idents(ip, &idents, connected_ms)
}

/// `base()` plus one user per ident on `ip` (nick `clone<i>`, session 2000 + i), connected at `connected_ms`.
fn clones_net_idents(ip: &str, idents: &[String], connected_ms: u64) -> State {
    let mut b = base();
    for (i, ident) in idents.iter().enumerate() {
        b = b.user(
            2000 + i as u128,
            &format!("clone{i}"),
            ident,
            "clones.example",
            ip,
        );
    }
    let mut state = b.build();
    for u in state.users.values_mut() {
        if u.nick.starts_with("clone") {
            u.connected_ms = connected_ms;
        }
    }
    state
}

/// The user's decision (M11): as GNUWorld, whose check client is dropped as soon as it is answered (ccontrol.cc:6210),
/// only connected clients count at registration, so checks still being answered do not refuse one another; the limit
/// holds once the clients are connected.
#[tokio::test]
async fn registration_checks_count_connected_clients_only() {
    // default32: 5 connections per address, 3 per ident.
    let ip = "203.0.113.9";
    let mut h = harness!("clones_regcheck", clones_net(ip, 1, "same", 0));
    for key in 1..=12u64 {
        let a = answer(&mut h, check(key, &format!("flood{key}"), "same", ip)).await;
        assert_eq!(a, "OK", "{key}");
    }
    let mut h = harness!("clones_regcheck_full", clones_net(ip, 5, "same", 0));
    let a = answer(&mut h, check(1, "flood", "same", ip)).await;
    assert!(
        a.starts_with("NO ") && a.contains("Connection limit exceeded from 203.0.113.9"),
        "{a}"
    );
}

/// Adds one freshly connected user to `net`.
fn with_new_user(net: &State, session: u128, nick: &str, ident: &str, ip: &str, at: u64) -> State {
    let mut s = net.clone();
    let st = StateBuilder::new()
        .user(session, nick, ident, "clones.example", ip)
        .build();
    let mut user = st.users.get(&sid(session)).unwrap().clone();
    user.connected_ms = at;
    s.nicks
        .insert(rustworld_util::irc::casefold(nick), sid(session));
    s.users.insert(sid(session), user);
    s
}

#[tokio::test]
async fn a_guest_reconnect_at_exactly_the_limit_is_not_glined() {
    let ip = "203.0.113.20";
    let recent = now_ms() - 1_000;
    // default32 allows 5 connections and 3 per ident. Four users with four different idents, then a Guest nick:
    // exactly max_clones, and no ident over its limit.
    let idents: Vec<String> = (0..4).map(|i| format!("id{i}")).collect();
    let mut h = harness!("clones_exact", clones_net_idents(ip, &idents, recent));
    let net = with_new_user(&h.net, 3000, "Guest12345", "guest", ip, recent);
    h.set_net(net);
    let out = h
        .deliver(
            NetEvent::UserConnected {
                session: sid(3000),
                nick: "Guest12345".to_owned(),
                kind: rustworld_core::ConnectKind::Live,
            },
            None,
        )
        .await;
    assert!(
        out.glines().is_empty(),
        "VULNERABILITY: a reconnect at exactly the limit (5 of 5) was G-lined: {:?}",
        out.glines()
    );
    // The registration check of the fifth client is allowed too (4 connected + itself = the limit).
    let mut h2 = harness!("clones_exact_check", clones_net_idents(ip, &idents, recent));
    assert_eq!(
        answer(&mut h2, check(1, "Guest999", "guest", ip)).await,
        "OK"
    );
    // Control: the sixth connection from the address is over the limit and G-lined as `*@<ip>`.
    let net = with_new_user(&h.net, 3001, "Guest54321", "guest2", ip, recent);
    h.set_net(net);
    let out = h
        .deliver(
            NetEvent::UserConnected {
                session: sid(3001),
                nick: "Guest54321".to_owned(),
                kind: rustworld_core::ConnectKind::Live,
            },
            None,
        )
        .await;
    let glines = out.glines();
    assert!(
        !glines.is_empty(),
        "control: the sixth clone was not G-lined"
    );
    for (mask, _, expire) in &glines {
        assert!(mask.contains(ip), "{mask}");
        assert!(*expire <= now_ms() + 3 * DAY_MS, "{mask}");
    }
}

#[tokio::test]
async fn unidented_clients_are_never_denied_or_glined_for_their_ident() {
    let ip = "203.0.113.30";
    let recent = now_ms() - 1_000;
    // The group has the gline_unidented flag; the unidented clients are well inside every limit.
    let idents: Vec<String> = (0..2).map(|i| format!("~u{i}")).collect();
    let Some(mut h) = H::with_sql(
        "unidented",
        clones_net_idents(ip, &idents, recent),
        &["UPDATE ccontrol.limit_groups SET gline_unidented = true"],
    )
    .await
    else {
        return;
    };
    let a = answer(&mut h, check(1, "newbie", "~newbie", ip)).await;
    assert_eq!(
        a, "OK",
        "VULNERABILITY: an unidented client inside the limits was denied: {a}"
    );
    let net = with_new_user(&h.net, 3002, "newbie", "~newbie", ip, recent);
    h.set_net(net);
    for session in [2000u128, 2001, 3002] {
        let nick = h.net.users[&sid(session)].nick.clone();
        let out = h
            .deliver(
                NetEvent::UserConnected {
                    session: sid(session),
                    nick,
                    kind: rustworld_core::ConnectKind::Live,
                },
                None,
            )
            .await;
        assert!(
            out.glines().is_empty(),
            "VULNERABILITY: an unidented client was G-lined: {:?}",
            out.glines()
        );
    }
}

#[tokio::test]
async fn automatic_glines_are_never_wider_than_a_16_or_a_32() {
    let recent = now_ms() - 1_000;
    // A misconfigured group counts per /0 for both families; ten clients are over max_clones (5).
    let mut b = base();
    for i in 0..5u128 {
        b = b.user(
            4000 + i,
            &format!("v4c{i}"),
            "id",
            "v4.example",
            &format!("198.{}.{}.7", 50 + i, i),
        );
    }
    for i in 0..5u128 {
        b = b.user(
            4100 + i,
            &format!("v6c{i}"),
            "id",
            "v6.example",
            &format!("2001:db8:{i:x}::7"),
        );
    }
    let mut net = b.build();
    for u in net.users.values_mut() {
        if u.nick.starts_with("v4c") || u.nick.starts_with("v6c") {
            u.connected_ms = recent;
        }
    }
    let Some(mut h) = H::with_sql(
        "cidr_zero",
        net,
        &[
            "UPDATE ccontrol.limit_groups SET clone_cidr_v4 = 0, clone_cidr_v6 = 0, max_clones = 2, max_ident = 2",
            // A group wider than a /16 / /32 holding the connections.
            "UPDATE ccontrol.limit_groups SET clone_cidr_v4 = 8 WHERE name = 'default32'",
        ],
    )
    .await
    else {
        return;
    };
    for (first, count) in [(4000u128, 5u128), (4100, 5)] {
        for i in 0..count {
            let s = first + i;
            let nick = h.net.users[&sid(s)].nick.clone();
            let out = h
                .deliver(
                    NetEvent::UserConnected {
                        session: sid(s),
                        nick,
                        kind: rustworld_core::ConnectKind::Live,
                    },
                    None,
                )
                .await;
            for (mask, _, _) in out.glines() {
                let host = mask.split_once('@').unwrap().1;
                match host.split_once('/') {
                    Some((addr, bits)) => {
                        let ip: IpAddr = addr.parse().unwrap();
                        let bits: u8 = bits.parse().unwrap();
                        let min = if ip.is_ipv4() { 16 } else { 32 };
                        assert!(
                            bits >= min,
                            "VULNERABILITY: automatic G-line {mask} is wider than /{min}"
                        );
                    }
                    None => {
                        // A bare address is a single host (v4) or must not be a wildcard.
                        assert!(
                            !host.contains(['*', '?']),
                            "VULNERABILITY: automatic G-line {mask} has a wildcard host"
                        );
                    }
                }
                assert_ne!(mask, "*@*", "VULNERABILITY: automatic G-line on everyone");
            }
        }
    }
}

#[tokio::test]
async fn clones_whose_connects_were_dropped_are_glined_at_the_resync() {
    let ip = "203.0.113.40";
    let mut h = harness!("clones_resync", base().build());
    // Six clients (default32 allows 5) connect after the load; their UserConnected events are lost (the module fell
    // behind), so the first the module hears of them is the Resync.
    let after_load = now_ms() + 5;
    let idents: Vec<String> = (0..6).map(|i| format!("r{i}")).collect();
    h.set_net(clones_net_idents(ip, &idents, after_load));
    let out = h.deliver(NetEvent::Resync, None).await;
    let glines = out.glines();
    assert!(
        glines
            .iter()
            .any(|(mask, _, _)| mask.starts_with(&format!("*@{ip}"))),
        "VULNERABILITY: clones whose connects were dropped escaped the limits: {glines:?}"
    );
    // A second Resync over the same users evaluates nobody again.
    let again = h.deliver(NetEvent::Resync, None).await;
    assert!(again.glines().is_empty(), "{:?}", again.glines());
}

#[tokio::test]
async fn users_connected_before_the_load_are_not_reevaluated_at_a_resync() {
    let ip = "203.0.113.41";
    let idents: Vec<String> = (0..6).map(|i| format!("o{i}")).collect();
    let mut h = harness!(
        "clones_resync_old",
        clones_net_idents(ip, &idents, now_ms() - 1_000)
    );
    let out = h.deliver(NetEvent::Resync, None).await;
    assert!(out.glines().is_empty(), "{:?}", out.glines());
}

#[tokio::test]
async fn a_user_dated_in_the_future_cannot_hide_later_clones_from_a_resync() {
    let ip = "203.0.113.42";
    let mut h = harness!("clones_resync_future", base().build());
    // A user whose server clock runs a day ahead is seen at a Resync.
    let future = with_new_user(
        &h.net,
        3100,
        "ahead",
        "ahead",
        "198.51.100.1",
        now_ms() + DAY_MS,
    );
    h.set_net(future.clone());
    h.deliver(NetEvent::Resync, None).await;
    // Then six clones connect and their events are lost too.
    let mut net = future;
    for i in 0..6u128 {
        net = with_new_user(
            &net,
            3200 + i,
            &format!("late{i}"),
            &format!("l{i}"),
            ip,
            now_ms() + 5,
        );
    }
    h.set_net(net);
    let out = h.deliver(NetEvent::Resync, None).await;
    assert!(
        out.glines()
            .iter()
            .any(|(mask, _, _)| mask.starts_with(&format!("*@{ip}"))),
        "VULNERABILITY: a future-dated user hid later clones: {:?}",
        out.glines()
    );
}
