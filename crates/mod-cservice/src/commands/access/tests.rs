//! ACCESS (ACCESSCommand.cc 61-360) against the seeded database: #cs-a has alice 500 (AutoOp), bob 200 (AutoOp),
//! carol 100 (AutoVoice) and Admin 75; Admin has `*` 1000.

use super::*;
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ADMIN_IPR, ALICE, ASK_NOW, BOB, CAROL, answer, module_started, user_id};

/// Every user last seen a day ago and last changed an hour ago by `seed`, Admin allowed through IPR.
fn setup(extra: &str) -> String {
    format!(
        "{ADMIN_IPR} UPDATE users_lastseen SET last_seen = {}; \
         UPDATE levels SET last_modif = {}, last_modif_by = 'seed', suspend_expires = 0, suspend_reason = NULL; {extra}",
        ASK_NOW - 86_400,
        ASK_NOW - 3_600
    )
}

/// The lines of one user (ACCESSCommand.cc 309-342).
fn entry(user: &str, access: i32, flags: &str, automode: &str) -> [String; 3] {
    [
        format!("USER: {user} ACCESS: {access} {flags}"),
        format!("CHANNEL: #cs-a -- AUTOMODE: {automode}"),
        "LAST SEEN: 1 day, 00:00:00 ago.".to_owned(),
    ]
}

/// The four users of #cs-a, alice logged in (S2: `L`).
fn all_four() -> Vec<String> {
    [
        entry("alice", 500, "L", "OP"),
        entry("bob", 200, "", "OP"),
        entry("carol", 100, "", "VOICE"),
        entry("Admin", 75, "", "None"),
    ]
    .concat()
}

/// The usage (fewer than three words, 68-71, `ACCESS #chan` alone included, S12); not logged in; the whole list in
/// GNUWorld's order with its end line (354); `L` for a user logged in now (S2); a pattern (`b*`), `=nick` (260-273),
/// a pattern starting with `-` is `*` (252-254); no match (356).
#[tokio::test]
async fn access_lists_and_patterns() {
    let Some((mut m, ctx, log, net, _db)) = module_started("access_list", "", &setup("")).await
    else {
        return;
    };
    let usage =
        "SYNTAX: ACCESS [channel] [username] [-min n] [-max n] [-op] [-voice] [-none] [-modif]";
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a").await,
        [usage]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a *").await,
        [NOT_LOGGED_IN]
    );
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    let mut all = all_four();
    all.push("End of access list".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "access #CS-A *").await,
        all
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a -x").await,
        all
    );
    let mut bob = entry("bob", 200, "", "OP").to_vec();
    bob.push("End of access list".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a B*").await,
        bob
    );
    assert!(m.cache.bind(CAROL, user_id(&m, "bob"), 1));
    let mut bob_l = entry("bob", 200, "L", "OP").to_vec();
    bob_l.push("End of access list".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a =carol").await,
        bob_l
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a =nobody").await,
        ["No Match!"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #nope *").await,
        ["The channel #nope doesn't appear to be registered"]
    );
}

/// The options (116-212): `-min` and `-max` filter in the query, values over 1000 (or negative: unsigned) refused
/// (24, 25); `-op`, `-voice`, `-none` and their mixes (293-307); `-modif` adds the last change (338-341); the words
/// after `-modif` or `-op` are ignored, and the scan covers every word.
#[tokio::test]
async fn access_options() {
    let Some((mut m, ctx, log, net, _db)) = module_started("access_options", "", &setup("")).await
    else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    let end = || vec!["End of access list".to_owned()];
    let of = |names: &[&str]| {
        let mut v: Vec<String> = Vec::new();
        for n in names {
            v.extend(match *n {
                "alice" => entry("alice", 500, "L", "OP"),
                "bob" => entry("bob", 200, "", "OP"),
                "carol" => entry("carol", 100, "", "VOICE"),
                _ => entry("Admin", 75, "", "None"),
            });
        }
        v.extend(end());
        v
    };
    for (line, names) in [
        ("ACCESS #cs-a * -min 100 -max 200", &["bob", "carol"][..]),
        ("ACCESS #cs-a * -max 100", &["carol", "Admin"][..]),
        ("ACCESS #cs-a * -op", &["alice", "bob"][..]),
        ("ACCESS #cs-a * -voice", &["carol"][..]),
        ("ACCESS #cs-a * -op -voice", &["alice", "bob", "carol"][..]),
        ("ACCESS #cs-a * -none", &["Admin"][..]),
        ("ACCESS #cs-a * -none -op", &["alice", "bob", "Admin"][..]),
        ("ACCESS #cs-a -op", &["alice", "bob"][..]),
        ("ACCESS #cs-a * -op 300", &["alice", "bob"][..]),
        ("ACCESS #cs-a * -op -min 300", &["alice"][..]),
        (
            "ACCESS #cs-a * -min x",
            &["alice", "bob", "carol", "Admin"][..],
        ),
        (
            "ACCESS #cs-a * -all",
            &["alice", "bob", "carol", "Admin"][..],
        ),
    ] {
        assert_eq!(
            answer(&mut m, &ctx, &log, &net, ALICE, line).await,
            of(names),
            "{line}"
        );
    }
    for (line, text) in [
        ("ACCESS #cs-a * -min 1001", "Invalid minimum level."),
        ("ACCESS #cs-a * -max -1", "Invalid maximum level."),
    ] {
        assert_eq!(answer(&mut m, &ctx, &log, &net, ALICE, line).await, [text]);
    }
    let mut modif = entry("carol", 100, "", "VOICE").to_vec();
    modif.push("LAST MODIFIED: seed (0 days, 01:00:00 ago)".into());
    modif.extend(end());
    assert_eq!(
        answer(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "ACCESS #cs-a carol -modif 1001"
        )
        .await,
        modif
    );
}

/// The suspended line with the time left computed exactly (S10(a)) and the reason (321-328), the unsuspended line
/// of a reason with no expiry (329-334), and a user without a `users_lastseen` row shown, last seen `Never` as a time
/// of 0 (S10(c): GNUWorld's inner join leaves the user out), told `Never.` (S12 fixed, the user's decision of
/// 2026-12-26: GNUWorld's `Never ago.`).
#[tokio::test]
async fn access_suspensions_and_missing_lastseen() {
    let extra = format!(
        "UPDATE levels SET suspend_expires = {}, suspend_level = 100, suspend_reason = 'bad' \
         WHERE user_id = (SELECT id FROM users WHERE user_name = 'carol'); \
         UPDATE levels SET suspend_reason = 'was bad' WHERE user_id = (SELECT id FROM users WHERE user_name = 'bob'); \
         DELETE FROM users_lastseen WHERE user_id = 1;",
        ASK_NOW + 3_605
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("access_susp", "", &setup(&extra)).await
    else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #cs-a *").await;
    let [b0, b1, b2] = entry("bob", 200, "", "OP");
    let [c0, c1, c2] = entry("carol", 100, "", "VOICE");
    assert_eq!(
        lines[3..],
        [
            b0,
            b1,
            "UNSUSPENDED - was bad".into(),
            b2,
            c0,
            c1,
            "** SUSPENDED ** - Expires in 0 days, 01:00:05 (Level 100)".into(),
            "Reason: bad".into(),
            c2,
            "USER: Admin ACCESS: 75 ".into(),
            "CHANNEL: #cs-a -- AUTOMODE: None".into(),
            "LAST SEEN: Never.".into(),
            "End of access list".into(),
        ]
    );
}

/// The cut at 15 (344-353): at 16 GNUWorld's two lines; at exactly 15 and at 14 the end line (S12 fixed, the user's
/// decision of 2026-12-26: GNUWorld tells "more than 15" at exactly 15); `-all` lifts it for an admin only.
#[tokio::test]
async fn access_stops_at_fifteen() {
    let extra = "INSERT INTO users (user_name, password, language_id, last_updated) \
                 SELECT 'many' || n, '', 1, 0 FROM generate_series(1, 16) n; \
                 INSERT INTO channels (name, registered_ts, channel_ts, last_updated) VALUES ('#many', 1, 1, 0); \
                 INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
                 SELECT c.id, u.id, 100, 0, 0, 0 FROM channels c, users u \
                 WHERE c.name = '#many' AND u.user_name LIKE 'many%';";
    let Some((mut m, ctx, log, net, db)) = module_started("access_cut", "", &setup(extra)).await
    else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(BOB, 1, 1));
    let more = [
        "There are more than 15 matching entries.".to_owned(),
        "Please restrict your query.".to_owned(),
    ];
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #many *").await;
    assert_eq!((lines.len(), &lines[45..]), (47, &more[..]));
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #many * -all").await;
    assert_eq!(lines.len(), 47);
    let lines = answer(&mut m, &ctx, &log, &net, BOB, "ACCESS #many * -all").await;
    assert_eq!(
        (lines.len(), lines[48].as_str()),
        (49, "End of access list")
    );
    sqlx::query(
        "DELETE FROM levels WHERE user_id = (SELECT id FROM users WHERE user_name = 'many16')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #many *").await;
    assert_eq!(
        (lines.len(), lines[45].as_str()),
        (46, "End of access list")
    );
    sqlx::query(
        "DELETE FROM levels WHERE user_id = (SELECT id FROM users WHERE user_name = 'many15')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #many *").await;
    assert_eq!(
        (lines.len(), lines[42].as_str()),
        (43, "End of access list")
    );
}

/// The history search (81-94, 274-275): an admin may list a channel that is not registered, read from the database
/// with its levels; anyone else is told it is not registered. `*` is for admins only (96-108).
#[tokio::test]
async fn access_history_search_and_star() {
    let extra = "INSERT INTO channels (id, name, registered_ts, channel_ts, last_updated) \
                 VALUES (950, '#Purged', 0, 1, 0); \
                 INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
                 SELECT 950, id, 300, 0, 0, 0 FROM users WHERE user_name = 'carol';";
    let Some((mut m, ctx, log, net, _db)) =
        module_started("access_history", "", &setup(extra)).await
    else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(BOB, 1, 1));
    let not_reg = |c: &str| vec![format!("The channel {c} doesn't appear to be registered")];
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS #purged *").await,
        not_reg("#purged")
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "ACCESS #purged *").await,
        [
            HISTORY_HEADER.to_owned(),
            "USER: carol ACCESS: 300 ".into(),
            "CHANNEL: #Purged -- AUTOMODE: None".into(),
            "LAST SEEN: 1 day, 00:00:00 ago.".into(),
            "End of access list".into(),
        ]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "ACCESS #gone *").await,
        not_reg("#gone")
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ACCESS * *").await,
        not_reg("*")
    );
    let star = answer(&mut m, &ctx, &log, &net, BOB, "ACCESS * *").await;
    assert_eq!(star[0], "USER: Admin ACCESS: 1000 L");
}

/// The option scan alone (116-212).
#[test]
fn the_option_scan() {
    let o = options(
        &["ACCESS", "#c", "*", "-MIN", "5", "-max", "7", "-all"],
        false,
    )
    .unwrap();
    assert_eq!((o.min, o.max, o.show_all), (5, 7, false));
    assert!(options(&["-all"], true).unwrap().show_all);
    assert_eq!(
        options(&["-min", "-3"], false),
        Err(BadLevel(INVAL_MIN_LVL))
    );
    let o = options(&["-modif", "-min", "9"], false).unwrap();
    assert_eq!((o.modif, o.min), (true, 9));
    let o = options(&["-voice", "9"], false).unwrap();
    assert_eq!((o.voice, o.min), (true, 0));
}
