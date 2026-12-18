//! The importer's tests against a GNUWorld source and a RustWorld target, each a fresh database.

#![allow(clippy::unwrap_used)]

use sqlx::PgPool;

use super::rights::default_masks::*;
use super::*;

#[test]
fn clone_cidr_selects_the_family_by_size() {
    assert_eq!(clone_cidrs(32), Some((32, 64)));
    assert_eq!(clone_cidrs(24), Some((24, 64)));
    assert_eq!(clone_cidrs(0), Some((0, 64)));
    assert_eq!(clone_cidrs(33), Some((32, 33)));
    assert_eq!(clone_cidrs(48), Some((32, 48)));
    assert_eq!(clone_cidrs(128), Some((32, 128)));
    assert_eq!(clone_cidrs(129), None);
    assert_eq!(clone_cidrs(-1), None);
}

#[test]
fn gtime_and_cclonesgtime_both_set_the_automatic_gline_length() {
    // GNUWorld G-lines excess connections for CClonesGTime, which GTime stands in for when it is missing.
    let cclones = Some(("cclones_gline_time", "900".to_owned()));
    assert_eq!(misc_setting("CClonesGTime", 900), cclones);
    assert_eq!(misc_setting("GTime", 900), cclones);
    assert_eq!(misc_setting("gtime", 900), cclones);
}

/// GNUWorld's tables the import reads, as GNUWorld creates them, with its default limit groups.
const GNUWORLD_SCHEMA: &str = r"
CREATE TABLE opers (
user_id SERIAL, user_name TEXT NOT NULL UNIQUE, password VARCHAR (40) NOT NULL,
access INT4 NOT NULL DEFAULT '0', saccess INT4 NOT NULL DEFAULT '0',
server VARCHAR (128) NOT NULL DEFAULT 'undernet.org', flags INT4 NOT NULL DEFAULT '0',
isSuspended BOOLEAN NOT NULL DEFAULT 'n', suspend_expires INT4, suspend_level INT4,
suspended_by VARCHAR(128), suspend_Reason VARCHAR(256),
isUHS BOOLEAN NOT NULL DEFAULT 'n', isOPER BOOLEAN NOT NULL DEFAULT 'n', isADMIN BOOLEAN NOT NULL DEFAULT 'n',
isSMT BOOLEAN NOT NULL DEFAULT 'n', isCODER BOOLEAN NOT NULL DEFAULT 'n', getLOGS BOOLEAN NOT NULL DEFAULT 'n',
GetLAG BOOLEAN NOT NULL DEFAULT 'n', needOP BOOLEAN NOT NULL DEFAULT 'n', autoop BOOLEAN NOT NULL DEFAULT 'n',
sso BOOLEAN NOT NULL DEFAULT 't', ssooo BOOLEAN NOT NULL DEFAULT 't', email VARCHAR(128), account VARCHAR(128),
accountts INT4 NOT NULL DEFAULT '0', last_updated_by VARCHAR (128), last_updated INT4 NOT NULL,
LastPassChangeTS INT4 NOT NULL DEFAULT '0', notice BOOLEAN NOT NULL DEFAULT 't',
is_deleted BOOLEAN NOT NULL DEFAULT 'n', PRIMARY KEY( user_id ));
CREATE TABLE glines (
Id SERIAL, Host VARCHAR(128) UNIQUE NOT NULL, AddedBy VARCHAR(128) NOT NULL, AddedOn INT4 NOT NULL,
ExpiresAt INT4 NOT NULL, LastUpdated INT4 NOT NULL DEFAULT date_part('epoch', CURRENT_TIMESTAMP)::int,
Reason VARCHAR(255), TrackingId VARCHAR(32));
CREATE TABLE servers (
Name VARCHAR(100) NOT NULL, LastUplink VARCHAR(100), LastConnected INT4 NOT NULL DEFAULT '0',
SplitedOn INT4 NOT NULL DEFAULT '0', LastNumeric VARCHAR(4), SplitReason VARCHAR(512), Version VARCHAR(256),
AddedOn INT4 NOT NULL, LastUpdated INT4 NOT NULL, ReportMissing BOOLEAN NOT NULL DEFAULT 't');
CREATE TABLE commands (
RealName VARCHAR(128) NOT NULL UNIQUE, Name VARCHAR(128) NOT NULL UNIQUE, Flags INT4 NOT NULL,
IsDisabled BOOLEAN NOT NULL DEFAULT 'n', NeedOp BOOLEAN NOT NULL DEFAULT 'n', NoLog BOOLEAN NOT NULL DEFAULT 'n',
MinLevel INT4 NOT NULL DEFAULT '1', SAccess BOOLEAN NOT NULL DEFAULT 'n');
CREATE TABLE Misc (
VarName VARCHAR(30) NOT NULL, Value1 INT4, Value2 INT4, Value3 INT4, Value4 VARCHAR(40), Value5 VARCHAR(128));
CREATE TABLE BadChannels (Name VARCHAR(400) NOT NULL, Reason VARCHAR(512) NOT NULL, AddedBy VARCHAR(200) NOT NULL);
CREATE TABLE ipLISPs (
id SERIAL, name VARCHAR(200) UNIQUE NOT NULL, email VARCHAR(200) NOT NULL, clonecidr int4 NOT NULL DEFAULT 0,
maxlimit int4 NOT NULL DEFAULT 0, maxidentlimit int4 NOT NULL DEFAULT 0, forcecount int4 NOT NULL DEFAULT 0,
glunidented int4 NOT NULL DEFAULT 0, active int4 NOT NULL DEFAULT 1, nogline int4 NOT NULL DEFAULT 0,
isgroup int4 NOT NULL DEFAULT 0, addedby VARCHAR(200) NOT NULL, addedon int4 NOT NULL,
lastmodby VARCHAR(200) NOT NULL, lastmodon int4 NOT NULL);
CREATE TABLE ipLNetblocks (
ispid int4 NOT NULL, cidr VARCHAR(50) NOT NULL, addedby VARCHAR(200) NOT NULL, addedon int4 NOT NULL);
INSERT INTO public.iplisps (id, name, email, clonecidr, maxlimit, forcecount, active, isgroup, addedby, addedon, lastmodby, lastmodon, maxidentlimit, glunidented, nogline) VALUES (1, 'default32', 'email@not.available', 32, 5, 1, 1, 0, 'euworld!euworld@undernet.org', 0, 'euworld!euworld@undernet.org', 0, 5, 0, 0);
INSERT INTO public.iplisps (id, name, email, clonecidr, maxlimit, forcecount, active, isgroup, addedby, addedon, lastmodby, lastmodon, maxidentlimit, glunidented, nogline) VALUES (2, 'default24', 'email@not.available', 24, 50, 0, 1, 0, 'euworld!euworld@undernet.org', 0, 'euworld!euworld@undernet.org', 0, 5, 0, 0);
INSERT INTO public.iplisps (id, name, email, clonecidr, maxlimit, forcecount, active, isgroup, addedby, addedon, lastmodby, lastmodon, maxidentlimit, glunidented, nogline) VALUES (3, 'default48', 'email@not.available', 48, 25, 0, 1, 0, 'euworld!euworld@undernet.org', 0, 'euworld!euworld@undernet.org', 0, 5, 0, 0);
INSERT INTO public.iplisps (id, name, email, clonecidr, maxlimit, forcecount, active, isgroup, addedby, addedon, lastmodby, lastmodon, maxidentlimit, glunidented, nogline) VALUES (4, 'default64', 'email@not.available', 64, 4, 0, 1, 0, 'euworld!euworld@undernet.org', 0, 'euworld!euworld@undernet.org', 0, 5, 0, 0);
SELECT setval('iplisps_id_seq', 4);
INSERT INTO public.iplnetblocks (ispid, cidr, addedby, addedon) VALUES (1, '0.0.0.0/0', 'euworld!euworld@undernet.org', 0);
INSERT INTO public.iplnetblocks (ispid, cidr, addedby, addedon) VALUES (2, '0.0.0.0/0', 'euworld!euworld@undernet.org', 0);
INSERT INTO public.iplnetblocks (ispid, cidr, addedby, addedon) VALUES (3, '0::/0', 'euworld!euworld@undernet.org', 0);
INSERT INTO public.iplnetblocks (ispid, cidr, addedby, addedon) VALUES (4, '0::/0', 'euworld!euworld@undernet.org', 0);
";

/// The import's clock: 2027-01-15, unix ms.
const NOW: i64 = 1_800_000_000_000;
const NOW_S: i32 = 1_800_000_000;

/// A GNUWorld source and a RustWorld target, each a fresh database, and the guards that drop them.
struct Dbs {
    source: PgPool,
    target: PgPool,
    _guards: [crate::tests::TestDb; 2],
}

async fn dbs(test: &str) -> Option<Dbs> {
    let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
        return None;
    };
    let src_db = crate::tests::create_test_database(&url).await;
    let dst_db = crate::tests::create_test_database(&url).await;
    let source = PgPool::connect(&src_db.url).await.unwrap();
    sqlx::raw_sql(GNUWORLD_SCHEMA)
        .execute(&source)
        .await
        .unwrap();
    let target = PgPool::connect(&dst_db.url).await.unwrap();
    Some(Dbs {
        source,
        target,
        _guards: [src_db, dst_db],
    })
}

/// Adds a GNUWorld oper: `flags` names the level column set (`isoper`, ...), `extra` more `column = value` pairs.
async fn src_oper(
    db: &PgPool,
    user: &str,
    account: Option<&str>,
    level: &str,
    access: u32,
    saccess: u32,
    extra: &[(&str, &str)],
) {
    let mut cols = vec![
        "user_name",
        "password",
        "account",
        "access",
        "saccess",
        "last_updated",
        level,
    ];
    let mut vals = vec![
        "$1".to_owned(),
        "'x'".to_owned(),
        "$2".to_owned(),
        "$3".to_owned(),
        "$4".to_owned(),
        "$5".to_owned(),
        "true".to_owned(),
    ];
    for (c, v) in extra {
        cols.push(c);
        vals.push((*v).to_owned());
    }
    // An account ID unless the row names one: 1000 + the row's place.
    if !extra.iter().any(|(c, _)| *c == "accountts") {
        cols.push("accountts");
        vals.push("(SELECT count(*) + 1000 FROM opers)".to_owned());
    }
    // Column names and literals here are fixed test values; the data goes in as binds.
    let sql = format!(
        "INSERT INTO opers ({}) VALUES ({})",
        cols.join(", "),
        vals.join(", ")
    );
    sqlx::query(&sql)
        .bind(user)
        .bind(account)
        .bind(access.cast_signed())
        .bind(saccess.cast_signed())
        .bind(NOW_S - 86_400)
        .execute(db)
        .await
        .unwrap();
}

async fn exec(db: &PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(db).await.unwrap();
}

fn skipped(report: &Report, table: &str, row_prefix: &str) -> Option<String> {
    report
        .skipped
        .iter()
        .find(|s| s.table == table && s.row.starts_with(row_prefix))
        .map(|s| s.reason.clone())
}

/// A source with one row of every kind the import maps, and rows it must skip.
async fn fill_source(db: &PgPool) {
    // Alice: OPER without KICK, with CONFIG, suspended for another hour at level UHS.
    src_oper(
        db,
        "alice",
        Some("Alice"),
        "isoper",
        OPER & !0x80_0000,
        SOPER | 0x8_0000,
        &[
            ("server", "'irc.example.net'"),
            ("needop", "true"),
            ("autoop", "true"),
            ("getlogs", "false"),
            ("notice", "false"),
            ("email", "'alice@example.net'"),
            ("issuspended", "true"),
            ("suspend_expires", "1800003600"),
            ("suspend_level", "1"),
            ("suspended_by", "'bob'"),
            ("suspend_reason", "'holiday'"),
        ],
    )
    .await;
    // Bob: a CODER with the default masks (no overrides), and an expired suspension.
    src_oper(
        db,
        "bob",
        Some("bob"),
        "iscoder",
        CODER,
        SCODER,
        &[
            ("issuspended", "true"),
            ("suspend_expires", "1700000000"),
            ("suspend_level", "2"),
        ],
    )
    .await;
    src_oper(db, "noacct", None, "isoper", OPER, SOPER, &[]).await;
    src_oper(db, "blank", Some(" "), "isoper", OPER, SOPER, &[]).await;
    src_oper(db, "spaced", Some("a b"), "isoper", OPER, SOPER, &[]).await;
    src_oper(
        db,
        "gone",
        Some("gone"),
        "isoper",
        OPER,
        SOPER,
        &[("is_deleted", "true")],
    )
    .await;
    src_oper(db, "alice2", Some("ALICE"), "isadmin", ADMIN, SADMIN, &[]).await;
    // No level flag at all: `level` names a column that is false by default anyway.
    src_oper(db, "nolevel", Some("nolevel"), "getlag", 0, 0, &[]).await;
    // No account ID: RustWorld cannot tell the account from a re-registered one.
    src_oper(
        db,
        "noid",
        Some("noid"),
        "isoper",
        OPER,
        SOPER,
        &[("accountts", "0")],
    )
    .await;
    exec(
        db,
        "INSERT INTO glines (host, addedby, addedon, expiresat, lastupdated, reason, trackingid) VALUES \
         ('*@bad.example', 'alice', 1799990000, 1800003600, 1799995000, 'spam', 'T-1'), \
         ('*@old.example', 'alice', 1700000000, 1700003600, 1700000000, 'old', NULL), \
         ('#badchan', 'bob', 1799000000, 0, 1799000000, 'warez', NULL), \
         ('~*@nr.example', 'bob', 1799990000, 1800007200, 0, NULL, '');
         INSERT INTO servers (name, lastconnected, splitedon, addedon, lastupdated, reportmissing) VALUES \
         ('Hub.Example.NET', 1799999000, 0, 1600000000, 0, false), \
         ('LEAF.example.net', 0, 1799000000, 1600000000, 0, true), \
         ('leaf.example.net', 0, 0, 1600000000, 0, true);
         INSERT INTO commands (realname, name, flags, isdisabled, needop, nolog, minlevel) VALUES \
         ('KICK', 'BOOT', 0, false, true, true, 2), \
         ('GLINE', 'GLINE', 0, false, true, false, 2), \
         ('SAY', 'SAY', 0, true, true, false, 5), \
         ('LOGIN', 'LOGIN', 0, false, false, true, 1), \
         ('OP', 'KICK', 0, false, true, false, 3), \
         ('WHOIS', 'WHOIS', 0, false, false, false, 9);
         INSERT INTO badchannels (name, reason, addedby) VALUES ('#NoMode', 'busy', 'bob'), ('#nomode', 'dup', 'bob'), \
         ('bad', 'x', 'bob');
         INSERT INTO misc (varname, value1, value2) VALUES ('GlineBurstCount', 10, NULL), \
         ('GlineBurstInterval', 30, NULL), ('CClonesGTime', 7200, NULL), ('GTime', 0, NULL), ('SGline', 0, NULL), \
         ('MaxUsers', 1234, 1790000000), ('Version', 1, NULL);
         INSERT INTO iplisps (name, email, clonecidr, maxlimit, maxidentlimit, forcecount, glunidented, active, \
         nogline, isgroup, addedby, addedon, lastmodby, lastmodon) VALUES \
         ('isp6', 'abuse@isp6.example', 48, 10, 0, 1, 1, 0, 1, 1, 'alice', 1700000000, 'bob', 1710000000), \
         ('wide', '', 200, 10, 5, 0, 0, 1, 0, 0, 'alice', 0, 'alice', 0), \
         ('zero', '', 32, 0, 5, 0, 0, 1, 0, 0, 'alice', 0, 'alice', 0), \
         ('a-group-name-longer-than-32-chars', '', 32, 5, 5, 0, 0, 1, 0, 0, 'alice', 0, 'alice', 0);
         INSERT INTO iplnetblocks (ispid, cidr, addedby, addedon) VALUES \
         (5, '2001:db8::/32', 'alice', 1700000000), (5, '10.0.0.0/8', 'alice', 1700000000), \
         (5, 'nonsense', 'alice', 0), (6, '192.0.2.0/24', 'alice', 0), (99, '198.51.100.0/24', 'alice', 0);",
    )
    .await;
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct OperRow {
    id: i32,
    level: i16,
    server: Option<String>,
    need_op: bool,
    auto_op: bool,
    get_logs: bool,
    use_notice: bool,
    email: Option<String>,
    until: Option<i64>,
    suspend_level: Option<i16>,
    suspended_by: Option<String>,
    suspend_reason: Option<String>,
}

async fn oper(db: &PgPool, account: &str) -> Option<OperRow> {
    sqlx::query_as(
        "SELECT id, level, server, need_op, auto_op, get_logs, use_notice, email, \
         extract(epoch FROM suspended_until)::int8 AS until, suspend_level, suspended_by, suspend_reason \
         FROM ccontrol.opers WHERE account = $1",
    )
    .bind(account)
    .fetch_optional(db)
    .await
    .unwrap()
}

async fn count(db: &PgPool, table: &str) -> i64 {
    // `table` is a fixed test value.
    sqlx::query_scalar(&format!("SELECT count(*) FROM ccontrol.{table}"))
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn import_maps_opers_and_rights() {
    let Some(d) = dbs("import_maps_opers_and_rights").await else {
        return;
    };
    fill_source(&d.source).await;
    let report = run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap();
    assert!(!report.dry_run);
    assert_eq!(report.count("opers"), 2, "{report}");
    let alice = oper(&d.target, "alice").await.unwrap();
    assert_eq!(
        (
            alice.level,
            alice.server.as_deref(),
            alice.need_op,
            alice.auto_op,
            alice.get_logs,
            alice.use_notice
        ),
        (2, Some("irc.example.net"), true, true, false, false)
    );
    assert_eq!(alice.email.as_deref(), Some("alice@example.net"));
    assert_eq!(alice.until, Some(1_800_003_600));
    assert_eq!(alice.suspend_level, Some(1));
    assert_eq!(alice.suspended_by.as_deref(), Some("bob"));
    assert_eq!(alice.suspend_reason.as_deref(), Some("holiday"));
    let bob = oper(&d.target, "bob").await.unwrap();
    assert_eq!(bob.level, 5);
    assert_eq!(
        (bob.until, bob.suspend_level),
        (None, None),
        "an ended suspension is dropped"
    );
    // Only Alice's differences from the OPER defaults become rights.
    let rights: Vec<(i32, String, bool)> = sqlx::query_as(
        "SELECT oper_id, command, granted FROM ccontrol.oper_rights ORDER BY command",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    assert_eq!(
        rights,
        vec![
            (alice.id, "CONFIG".to_owned(), true),
            (alice.id, "KICK".to_owned(), false)
        ]
    );
    assert_eq!(report.count("oper_rights"), 2);
    for (row, reason) in [
        ("noacct", "no services account"),
        ("blank", "no services account"),
        ("spaced", "not a services account name"),
        ("gone", "marked deleted"),
        ("alice2", "account alice already imported"),
        ("nolevel", "no level flag set"),
        ("noid", "account noid has no account ID"),
    ] {
        let got =
            skipped(&report, "opers", row).unwrap_or_else(|| panic!("{row} not skipped: {report}"));
        assert!(got.starts_with(reason), "{row}: {got}");
    }
    // Everything skipped is in the printed summary too.
    let text = report.to_string();
    assert!(
        text.contains("opers noacct (user_id 3): no services account"),
        "{text}"
    );
    assert!(text.contains("passwords and host masks"), "{text}");
}

/// mask, reason, set_by, set_at, expires_at, tracking_id, updated_at (times in unix seconds).
type GlineRow = (String, String, String, i64, Option<i64>, String, i64);
/// name, alias, disabled, need_op, no_log, min_level.
type CommandRow = (
    String,
    Option<String>,
    bool,
    Option<bool>,
    Option<bool>,
    Option<i16>,
);

#[tokio::test]
async fn import_maps_glines_servers_and_commands() {
    let Some(d) = dbs("import_maps_glines_servers_and_commands").await else {
        return;
    };
    fill_source(&d.source).await;
    let report = run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap();

    let glines: Vec<GlineRow> = sqlx::query_as(
        "SELECT mask, reason, set_by, extract(epoch FROM set_at)::int8, extract(epoch FROM expires_at)::int8, \
         tracking_id, extract(epoch FROM updated_at)::int8 FROM ccontrol.glines ORDER BY mask",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    assert_eq!(glines.len(), 3, "{glines:?}");
    assert_eq!(
        glines[0],
        (
            "#badchan".into(),
            "warez".into(),
            "bob".into(),
            1_799_000_000,
            None,
            glines[0].5.clone(),
            1_799_000_000
        )
    );
    assert!(glines[0].5.starts_with("U1800000000-"), "{}", glines[0].5);
    assert_eq!(
        glines[1],
        (
            "*@bad.example".into(),
            "spam".into(),
            "alice".into(),
            1_799_990_000,
            Some(1_800_003_600),
            "T-1".into(),
            1_799_995_000
        )
    );
    // No reason, no tracking id and no update time: an empty reason, a new id and the set time.
    assert_eq!(glines[2].0, "~*@nr.example");
    assert_eq!(glines[2].1, "");
    assert!(glines[2].5.starts_with('U'));
    assert_eq!(glines[2].6, 1_799_990_000);
    assert_eq!(
        skipped(&report, "glines", "*@old.example").as_deref(),
        Some("expired")
    );
    assert_eq!(report.count("glines"), 3);

    let servers: Vec<(String, bool, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT name, report_missing, extract(epoch FROM last_linked)::int8, \
         extract(epoch FROM last_split)::int8 FROM ccontrol.servers ORDER BY name",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    assert_eq!(
        servers,
        vec![
            ("hub.example.net".into(), false, Some(1_799_999_000), None),
            ("leaf.example.net".into(), true, None, Some(1_799_000_000)),
        ]
    );
    // Rows are read in byte order, so the upper-case duplicate comes first and the later one is skipped.
    assert!(
        skipped(&report, "servers", "leaf.example.net").is_some(),
        "{report}"
    );

    let commands: Vec<CommandRow> =
        sqlx::query_as(
            "SELECT name, alias, disabled, need_op, no_log, min_level FROM ccontrol.commands ORDER BY name",
        )
        .fetch_all(&d.target)
        .await
        .unwrap();
    assert_eq!(
        commands,
        vec![
            // KICK answers to BOOT and is not logged; its need_op and min_level are the defaults.
            (
                "KICK".into(),
                Some("BOOT".into()),
                false,
                None,
                Some(true),
                None
            ),
            // OP's alias would shadow KICK, so only its min_level comes over.
            ("OP".into(), None, false, None, None, Some(3)),
            ("SAY".into(), None, true, None, None, None),
            // WHOIS: need_op off; its bad min_level is reported and the default kept.
            ("WHOIS".into(), None, false, Some(false), None, None),
        ]
    );
    assert_eq!(
        skipped(&report, "commands", "LOGIN").as_deref(),
        Some("no such command in RustWorld")
    );
    assert!(
        skipped(&report, "commands", "OP alias KICK").is_some(),
        "{report}"
    );
    assert!(
        skipped(&report, "commands", "WHOIS minlevel 9").is_some(),
        "{report}"
    );
}

#[tokio::test]
async fn import_maps_limits_nomode_and_misc() {
    let Some(d) = dbs("import_maps_limits_nomode_and_misc").await else {
        return;
    };
    fill_source(&d.source).await;
    let report = run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap();

    type Group = (
        String,
        Option<String>,
        i16,
        i16,
        i32,
        i32,
        bool,
        bool,
        bool,
        bool,
        bool,
    );
    let groups: Vec<Group> = sqlx::query_as(
        "SELECT name, email, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, force_count, gline_unidented, \
         active, no_gline, is_group FROM ccontrol.limit_groups ORDER BY name",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    let na = Some("email@not.available".to_owned());
    assert_eq!(
        groups,
        vec![
            // The CIDR family follows the size: up to 32 IPv4, above IPv6.
            (
                "default24".into(),
                na.clone(),
                24,
                64,
                50,
                5,
                false,
                false,
                true,
                false,
                false
            ),
            // GNUWorld's stock groups update the seeded groups of the same names.
            (
                "default32".into(),
                na.clone(),
                32,
                64,
                5,
                5,
                true,
                false,
                true,
                false,
                false
            ),
            (
                "default48".into(),
                na.clone(),
                32,
                48,
                25,
                5,
                false,
                false,
                true,
                false,
                false
            ),
            (
                "default64".into(),
                na,
                32,
                64,
                4,
                5,
                false,
                false,
                true,
                false,
                false
            ),
            // No ident limit (0) becomes the connection limit.
            (
                "isp6".into(),
                Some("abuse@isp6.example".into()),
                32,
                48,
                10,
                10,
                true,
                true,
                false,
                true,
                true
            ),
        ]
    );
    assert_eq!(report.count("limit_groups"), 5);
    assert!(
        skipped(&report, "ipLISPs", "wide")
            .unwrap()
            .contains("clone cidr 200")
    );
    assert!(
        skipped(&report, "ipLISPs", "a-group-name-longer")
            .unwrap()
            .starts_with("not a group name"),
        "{report}"
    );
    assert!(
        skipped(&report, "ipLISPs", "zero")
            .unwrap()
            .contains("connection limit 0")
    );

    let blocks: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.cidr::text, g.name FROM ccontrol.limit_netblocks n JOIN ccontrol.limit_groups g \
         ON g.id = n.group_id ORDER BY n.cidr, g.name",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    assert_eq!(
        blocks,
        vec![
            // Blocks shared by two groups each, as in GNUWorld.
            ("0.0.0.0/0".into(), "default24".into()),
            ("0.0.0.0/0".into(), "default32".into()),
            ("10.0.0.0/8".into(), "isp6".into()),
            ("::/0".into(), "default48".into()),
            ("::/0".into(), "default64".into()),
            ("2001:db8::/32".into(), "isp6".into()),
        ]
    );
    // The seeded blocks were already there; only isp6's two are new. A shared block is not skipped.
    assert_eq!(report.count("limit_netblocks"), 2);
    for row in ["0.0.0.0/0 (ispid 2)", "0::/0 (ispid 3)"] {
        assert_eq!(skipped(&report, "ipLNetblocks", row), None, "{report}");
    }
    assert!(
        skipped(&report, "ipLNetblocks", "nonsense")
            .unwrap()
            .starts_with("not a netblock")
    );
    for row in ["192.0.2.0/24 (ispid 6)", "198.51.100.0/24 (ispid 99)"] {
        assert_eq!(
            skipped(&report, "ipLNetblocks", row).as_deref(),
            Some("its group was not imported"),
            "{row}"
        );
    }

    let nomode: Vec<(String, String, String)> =
        sqlx::query_as("SELECT name, reason, added_by FROM ccontrol.nomode_channels")
            .fetch_all(&d.target)
            .await
            .unwrap();
    assert_eq!(
        nomode,
        vec![("#nomode".into(), "busy".into(), "bob".into())]
    );
    assert!(
        skipped(&report, "BadChannels", "#nomode").is_some(),
        "{report}"
    );
    assert_eq!(
        skipped(&report, "BadChannels", "bad").as_deref(),
        Some("not a channel name")
    );

    let settings: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM ccontrol.settings ORDER BY key")
            .fetch_all(&d.target)
            .await
            .unwrap();
    assert_eq!(
        settings,
        vec![
            ("cclones_gline_time".into(), "2h".into()),
            ("gline_burst_count".into(), "10".into()),
            ("gline_burst_interval".into(), "30s".into()),
            // GTime is left out: CClonesGTime is set.
            ("sync_network_glines".into(), "false".into()),
        ]
    );
    assert_eq!(report.count("settings"), 4);
    assert_eq!(
        skipped(&report, "Misc", "GTime = 0").as_deref(),
        Some(
            "CClonesGTime sets the automatic G-line length; GTime stands in for it only when it is missing"
        ),
        "{report}"
    );
    assert_eq!(
        skipped(&report, "Misc", "Version").as_deref(),
        Some("RustWorld has no such setting")
    );
    let max: (i32, i64) =
        sqlx::query_as("SELECT count, extract(epoch FROM at)::int8 FROM ccontrol.max_users")
            .fetch_one(&d.target)
            .await
            .unwrap();
    assert_eq!(max, (1234, 1_790_000_000));
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let Some(d) = dbs("dry_run_writes_nothing").await else {
        return;
    };
    fill_source(&d.source).await;
    let opts = Options {
        dry_run: true,
        force: false,
    };
    let report = run(&d.source, &d.target, opts, NOW).await.unwrap();
    assert!(report.dry_run);
    assert_eq!(report.count("opers"), 2);
    assert_eq!(report.count("glines"), 3);
    assert!(report.to_string().starts_with("Dry run"));
    for table in [
        "opers",
        "oper_rights",
        "commands",
        "glines",
        "servers",
        "nomode_channels",
        "max_users",
    ] {
        assert_eq!(count(&d.target, table).await, 0, "{table}");
    }
    // The migration's seed rows are untouched.
    assert_eq!(count(&d.target, "limit_groups").await, 4);
    assert_eq!(count(&d.target, "limit_netblocks").await, 4);
    let burst: String =
        sqlx::query_scalar("SELECT value FROM ccontrol.settings WHERE key = 'gline_burst_count'")
            .fetch_one(&d.target)
            .await
            .unwrap();
    assert_eq!(burst, "5");
}

#[tokio::test]
async fn a_second_run_needs_force_and_upserts() {
    let Some(d) = dbs("a_second_run_needs_force_and_upserts").await else {
        return;
    };
    fill_source(&d.source).await;
    run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap();
    let alice = oper(&d.target, "alice").await.unwrap();
    let err = run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap_err();
    assert!(matches!(err, ImportError::TargetHasOpers(2)), "{err}");
    assert!(err.to_string().contains("--force"), "{err}");

    // An oper added since, and a changed source row: forced, the import updates and keeps the rest.
    exec(
        &d.target,
        "INSERT INTO ccontrol.opers (account, level) VALUES ('carol', 3)",
    )
    .await;
    // Stale overrides: Bob's masks equal the CODER defaults, so his grant row is not what GNUWorld grants; Alice's
    // KICK deny was flipped and a SAY grant added. Carol's rights are not the import's to touch.
    let bob = oper(&d.target, "bob").await.unwrap();
    let carol: i32 = sqlx::query_scalar("SELECT id FROM ccontrol.opers WHERE account = 'carol'")
        .fetch_one(&d.target)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ccontrol.oper_rights (oper_id, command, granted) VALUES ($1, 'SHUTDOWN', true), \
         ($2, 'SAY', true), ($2, 'KICK', true), ($3, 'KICK', false) \
         ON CONFLICT (oper_id, command) DO UPDATE SET granted = EXCLUDED.granted",
    )
    .bind(bob.id)
    .bind(alice.id)
    .bind(carol)
    .execute(&d.target)
    .await
    .unwrap();
    exec(
        &d.source,
        "UPDATE opers SET email = 'new@example.net' WHERE user_name = 'alice'",
    )
    .await;
    let opts = Options {
        dry_run: false,
        force: true,
    };
    let report = run(&d.source, &d.target, opts, NOW).await.unwrap();
    assert_eq!(report.count("opers"), 2);
    assert_eq!(count(&d.target, "opers").await, 3);
    let again = oper(&d.target, "alice").await.unwrap();
    assert_eq!(again.id, alice.id);
    assert_eq!(again.email.as_deref(), Some("new@example.net"));
    // The imported opers' overrides are exactly what their masks grant again; Carol's stays.
    let rights: Vec<(i32, String, bool)> = sqlx::query_as(
        "SELECT oper_id, command, granted FROM ccontrol.oper_rights ORDER BY oper_id, command",
    )
    .fetch_all(&d.target)
    .await
    .unwrap();
    assert_eq!(
        rights,
        vec![
            (alice.id, "CONFIG".to_owned(), true),
            (alice.id, "KICK".to_owned(), false),
            (carol, "KICK".to_owned(), false),
        ]
    );
    assert_eq!(report.rights_removed, 2, "{report}");
    assert!(report.to_string().contains("removed: 2"), "{report}");
    // The user record was not beaten, so no row was written.
    assert_eq!(report.count("max_users"), 0, "{report}");
    assert_eq!(count(&d.target, "glines").await, 3);
    assert_eq!(count(&d.target, "limit_groups").await, 5);
    assert_eq!(count(&d.target, "limit_netblocks").await, 6);
}

#[tokio::test]
async fn a_failing_query_names_the_table() {
    let Some(d) = dbs("a_failing_query_names_the_table").await else {
        return;
    };
    exec(&d.source, "DROP TABLE misc").await;
    let err = run(&d.source, &d.target, Options::default(), NOW)
        .await
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("reading the source table misc"), "{text}");
    assert!(!text.contains("postgres://"), "{text}");
}

#[test]
fn the_summary_names_the_command_masks_as_not_imported() {
    assert!(NOT_IMPORTED.contains("Flags"), "{NOT_IMPORTED}");
    assert!(NOT_IMPORTED.contains("SAccess"), "{NOT_IMPORTED}");
}
