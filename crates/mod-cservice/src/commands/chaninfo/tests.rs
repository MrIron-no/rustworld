//! CHANINFO and INFO (CHANINFOCommand.cc 66-776) against the seeded database, on a network where alice is logged in
//! as `alice` (no `+x`), bob is an IRC operator and carol is `+x` as `carolacct`.

use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, State};

use super::*;
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, ASK_NOW, BOB, CAROL, answer, module_started_on, user_id};

/// The network of the tests.
fn network() -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .account(1, "alice", 2, 0)
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .oper(2, "admin")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .account(3, "carolacct", 33, 0)
            .umodes(3, "+x")
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// Last seen a day ago with a mask and IP, Admin allowed through IPR, `extra` after.
fn setup(extra: &str) -> String {
    format!(
        "{} UPDATE users_lastseen SET last_seen = {}, last_hostmask = 'last!mask@example', last_ip = '198.51.100.7'; \
         {extra}",
        crate::testkit::ADMIN_IPR,
        ASK_NOW - 86_400
    )
}

/// The module on [`network`] after `setup(extra)`.
async fn started(
    test: &str,
    extra: &str,
) -> Option<(
    Cservice,
    Ctx,
    rustworld_core::ctx::HostLog,
    Arc<State>,
    crate::store::testdb::TestDb,
)> {
    module_started_on(test, "", &setup(extra), network(), |_: &Action| {
        Outcome::Confirmed
    })
    .await
}

/// INFO as the user itself (CHANINFOCommand.cc 89-461): the usage, a login needed, an unknown user (73, succeeds),
/// the view: its sessions, its flags with the private ones (TOTP and its disabled methods, LANG, AUTOHIDE, MAXLOGINS,
/// INVITE from a live auto-invite level), the last seen time, the last mask (no IP below admin), its channels (the
/// auto-invite one in bold).
#[tokio::test]
async fn info_as_self() {
    let extra = "UPDATE users SET flags = 1024 | 16384 | 32768, maxlogins = 3 WHERE user_name = 'alice'; \
                 UPDATE levels SET flags = 32 WHERE user_id = (SELECT id FROM users WHERE user_name = 'alice') \
                 AND channel_id = (SELECT id FROM channels WHERE name = '#cs-b');";
    let Some((mut m, ctx, log, net, _db)) = started("info_self", extra).await else {
        return;
    };
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "INFO").await,
        ["SYNTAX: INFO <username>"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "INFO alice").await,
        [NOT_LOGGED_IN]
    );
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "INFO nobody").await,
        ["I don't know who nobody is."]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "INFO ALICE").await,
        [
            format!("Information about: alice ({alice})"),
            "Currently logged on via:".into(),
            "  alice!~al@host.example".into(),
            "Flags set: TOTP (DISABLE=WEB) LANG=EN AUTOHIDE MAXLOGINS=3 INVITE ".into(),
            "LAST SEEN: 1 day, 00:00:00 ago.".into(),
            "Last Hostmask: last!mask@example".into(),
            "Channels: #cs-a (500), \u{2}#cs-b\u{2} (100)".into(),
        ]
    );
}

/// INFO as another user, as an IRC operator, and of an invisible user (CHANINFOCommand.cc 212-243): no private flags
/// and no details for another user; the owned channels (500) to an operator; the short view of an invisible user,
/// which fails, with its owned channels to an operator; `OFFLINE` without a session.
#[tokio::test]
async fn info_as_others_and_invisible() {
    let Some((mut m, ctx, log, net, _db)) = started("info_others", "").await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "carol"), 1));
    assert!(m.cache.bind(BOB, user_id(&m, "bob"), 1));
    let view = vec![
        format!("Information about: alice ({alice})"),
        "Currently logged on via:".to_owned(),
        "  alice!~al@host.example".to_owned(),
        "Flags set: LANG=EN ".to_owned(),
        "LAST SEEN: 1 day, 00:00:00 ago.".to_owned(),
    ];
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await,
        view
    );
    let mut oper = view.clone();
    oper.push("Channels: #cs-a (500)".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "INFO alice").await,
        oper
    );
    m.cache.unbind(ALICE);
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await;
    assert_eq!(lines[1..3], ["Currently logged on via:", "  OFFLINE"]);
    m.cache.user_mut(alice).unwrap().record.flags = user_flags::F_INVIS;
    let short = vec![
        "Information about: alice (0) - Unable to view user details (Invisible)".to_owned(),
        "Flags set: INVISIBLE LANG=EN ".to_owned(),
    ];
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await,
        short
    );
    let mut short_oper = short.clone();
    short_oper.push("Channels: #cs-a (500)".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "INFO alice").await,
        short_oper
    );
}

/// INFO by an admin below 800 (CHANINFOCommand.cc 267-403): the admin flags, the masks of staff with the hidden host,
/// the last 3 comments newest first, the fraud line, the suspension reason with `[Web]: ` rewritten and its time,
/// the e-mail, `Not Available` for a staff member's last mask, the channels; no linked users.
#[tokio::test]
async fn info_by_an_admin_below_800() {
    let extra = format!(
        "UPDATE users SET flags = 1 | 8 | 32 WHERE user_name = 'alice'; \
         INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
         SELECT c.id, u.id, 10, 0, 0, 0 FROM channels c, users u WHERE c.name = '*' AND u.user_name = 'alice'; \
         INSERT INTO userlog (ts, user_id, event, message, last_updated) \
         SELECT t, id, 5, 'note ' || t, 0 FROM users, generate_series({a}, {a} + 3) t WHERE user_name = 'alice'; \
         INSERT INTO userlog (ts, user_id, event, message, last_updated) \
         SELECT {b}, id, 1, '[Web]: someadmin  bad   things', 0 FROM users WHERE user_name = 'alice';",
        a = ASK_NOW - 100,
        b = ASK_NOW - 3_600
    );
    let Some((mut m, ctx, log, net, _db)) = started("info_admin", &extra).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(CAROL, 1, 1));
    m.cache.level_mut(1, 1).unwrap().record.access = 700;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await,
        [
            format!("Information about: alice ({alice})"),
            "Currently logged on via:".into(),
            "  alice!~al@alice.users.undernet.org".into(),
            "Flags set: SUSPEND FRAUD NOPURGE LANG=EN ".into(),
            "LAST SEEN: 1 day, 00:00:00 ago.".into(),
            "\u{2}Admin Comment\u{2}: 0 days, 00:01:37 ago (note 1699999903)".into(),
            "\u{2}Admin Comment\u{2}: 0 days, 00:01:38 ago (note 1699999902)".into(),
            "\u{2}Admin Comment\u{2}: 0 days, 00:01:39 ago (note 1699999901)".into(),
            "\u{2}** This account has been tagged as being used in a fraudulent channel application **\u{2}"
                .into(),
            "Account suspended 0 days, 01:00:00 ago, Reason: [Web]: bad things".into(),
            "EMail: alice@example.test".into(),
            "Last Hostmask: Not Available".into(),
            "Channels: #cs-a (500), #cs-b (100), * (10)".into(),
        ]
    );
}

/// INFO by an admin at 800 and over (CHANINFOCommand.cc 272, 328, 377, 409-458): the real masks, the reason as
/// written, the last IP, the unsuspension line, the suspected other usernames (wrapped), and nothing for them when
/// `get_linked_users` fails; INFO of users 1 and 42 (their lines); a suspension with no userlog row is `Never` (S10(d)).
#[tokio::test]
async fn info_by_an_admin_at_800() {
    let extra = format!(
        "INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
         SELECT c.id, u.id, 10, 0, 0, 0 FROM channels c, users u WHERE c.name = '*' AND u.user_name = 'alice'; \
         INSERT INTO userlog (ts, user_id, event, message, last_updated) \
         SELECT {b}, id, 2, '[Web]: someadmin welcome back', 0 FROM users WHERE user_name = 'alice'; \
         INSERT INTO users (id, user_name, password, email, language_id, flags, last_updated) \
         VALUES (42, 'deep', '', 'd@example.test', 1, 1, 0); \
         CREATE OR REPLACE FUNCTION get_linked_users(user_id INTEGER) \
         RETURNS TABLE (total_usernames INTEGER, all_usernames TEXT[]) \
         AS $$ SELECT 2, ARRAY['bob', 'carol'] $$ LANGUAGE sql;",
        b = ASK_NOW - 60
    );
    let Some((mut m, ctx, log, net, db)) = started("info_admin800", &extra).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(CAROL, 1, 1));
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await;
    assert_eq!(lines[2], "  alice!~al@host.example");
    assert_eq!(
        lines[5..],
        [
            "Account was unsuspended 0 days, 00:01:00 ago [Web]: someadmin welcome back".to_owned(),
            "EMail: alice@example.test".into(),
            "Last Hostmask: last!mask@example".into(),
            "Last IP: 198.51.100.7".into(),
            "Channels: #cs-a (500), #cs-b (100), * (10)".into(),
            "Suspected other usernames (2): bob, carol".into(),
        ]
    );
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO deep").await;
    assert_eq!(
        lines[..2],
        [
            "Information about: deep (42)",
            " - What do you mean you want to demolish the Undernet to make way for a new hyperspace expressway?"
        ]
    );
    assert!(lines.contains(&"Account suspended Never ago, Reason: ".to_owned()));
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO Admin").await;
    assert_eq!(
        lines[1],
        " - The one that was, the one that is, the one that will be."
    );
    sqlx::raw_sql("DROP FUNCTION get_linked_users(integer)")
        .execute(&db.pool)
        .await
        .unwrap();
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await;
    assert_eq!(
        lines.last().unwrap(),
        "Channels: #cs-a (500), #cs-b (100), * (10)"
    );
}

/// CHANINFO of a registered channel (CHANINFOCommand.cc 677-775): the owners at 500, the description, the keywords
/// (172, the default text), the URL, the welcome (S9) and TEMP; a SPECIAL channel stops after the owners for a
/// non-admin; an admin sees the suspension (channellog event 19) and the comment; `#` anywhere is a channel.
#[tokio::test]
async fn chaninfo_of_registered_channels() {
    let extra = format!(
        "UPDATE channels SET keywords = 'kw', welcome = 'hello 100%', comment = 'note', flags = 32 \
         WHERE name = '#cs-a'; \
         INSERT INTO channellog (ts, channelid, event, message, last_updated) \
         SELECT {t}, id, 19, '[X]: a!b@c (Admin) SUSPEND #cs-a very bad   stuff', 0 FROM channels WHERE name = '#cs-a';",
        t = ASK_NOW - 3_600
    );
    let Some((mut m, ctx, log, net, _db)) = started("chaninfo_reg", &extra).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(CAROL, 1, 1));
    let head = vec![
        "#CS-A is registered by:".to_owned(),
        "alice - last seen: 1 day, 00:00:00 ago".to_owned(),
    ];
    let rest = vec![
        "Desc: Differential test channel A".to_owned(),
        "Keywords: kw".to_owned(),
        "URL: http://example.test/a".to_owned(),
        "WELCOME for #cs-a is: hello 100%".to_owned(),
        "\u{2}This channel has a temporary manager.\u{2}".to_owned(),
    ];
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "CHANINFO #CS-A").await,
        [head.clone(), rest.clone()].concat()
    );
    let cs_a = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(cs_a).unwrap().record.flags =
        channel_flags::F_SPECIAL | channel_flags::F_SUSPEND;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "CHANINFO #CS-A").await,
        head
    );
    let admin = answer(&mut m, &ctx, &log, &net, CAROL, "INFO #CS-A").await;
    assert_eq!(
        admin,
        [
            head.clone(),
            vec![
                rest[0].clone(),
                "Channel suspended 0 days, 01:00:00 ago by Admin, Reason: very bad stuff".into(),
                "Comments: note".into(),
            ],
            rest[1..4].to_vec(),
        ]
        .concat()
    );
}

/// CHANINFO's owners include an owner without a `users_lastseen` row, last seen `Never` as a time of 0 (S10(c):
/// GNUWorld's inner join, CHANINFOCommand.cc 52-56, leaves the owner out); INFO tells it `LAST SEEN: Never.` (S12
/// fixed, the user's decision of 2026-12-26: GNUWorld's `Never ago`).
#[tokio::test]
async fn chaninfo_shows_an_owner_without_lastseen() {
    let extra = "DELETE FROM users_lastseen WHERE user_id = (SELECT id FROM users WHERE user_name = 'alice');";
    let Some((mut m, ctx, log, net, _db)) = started("chaninfo_nols", extra).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "CHANINFO #CS-A").await;
    assert_eq!(
        lines[..2],
        ["#CS-A is registered by:", "alice - last seen: Never"]
    );
    let lines = answer(&mut m, &ctx, &log, &net, ALICE, "INFO alice").await;
    assert!(lines.contains(&"LAST SEEN: Never.".to_owned()), "{lines:?}");
}

/// CHANINFO of a channel that is not registered (CHANINFOCommand.cc 655-674; the application view is S8's later):
/// 7, and for an admin the last purge (`getLastChannelEvent`, its `ctime` in UTC, S10(b); sent as written, S9).
#[tokio::test]
async fn chaninfo_of_an_unregistered_channel() {
    let extra = "INSERT INTO channels (id, name, registered_ts, channel_ts, last_updated) VALUES (960, '#gone', 0, 1, 0); \
                 INSERT INTO channellog (ts, channelid, event, message, last_updated) VALUES \
                 (1699999990, 960, 8, 'purged it 100%', 0), (1800000000, 960, 8, 'not yet', 0);";
    let Some((mut m, ctx, log, net, _db)) = started("chaninfo_unreg", extra).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(CAROL, 1, 1));
    let not_reg = "The channel #Gone doesn't appear to be registered".to_owned();
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "CHANINFO #Gone").await,
        std::slice::from_ref(&not_reg)
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "CHANINFO #Gone").await,
        [
            not_reg,
            "\u{2}   *** Last purge history result ***\u{2}".into(),
            "[Tue Nov 14 22:13:10 2023] purged it 100%".into(),
        ]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "CHANINFO #never").await,
        ["The channel #never doesn't appear to be registered"]
    );
}

/// The `[Web]: ` rewrite and the wrapping of the linked users.
#[test]
fn web_reasons_and_linked_lines() {
    assert_eq!(web_reason("[Web]: adm the reason"), "[Web]: the reason");
    assert_eq!(web_reason("[Web]: "), "[Web]: ");
    assert_eq!(web_reason("plain"), "plain");
    assert!(linked_lines(0, "{a}").is_empty());
    assert_eq!(linked_lines(1, "{a}"), ["Suspected other usernames (1): a"]);
    let names: Vec<String> = (0..60).map(|i| format!("user{i:04}")).collect();
    let lines = linked_lines(60, &format!("{{{}}}", names.join(",")));
    assert!(lines.len() > 1);
    assert!(lines.iter().all(|l| l.len() <= 400));
    assert!(lines[1].starts_with("    "));
}

/// The hidden-host rule's F_OPER branch (CHANINFOCommand.cc 272): a user flagged F_OPER (0x100) with no level on `*`
/// has its sessions shown with its hidden host to a viewer below admin level 800, even without `+x`.
#[tokio::test]
async fn info_hides_an_f_oper_users_host() {
    let extra = "UPDATE users SET flags = 256 WHERE user_name = 'alice';";
    let Some((mut m, ctx, log, net, _db)) = started("info_f_oper", extra).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "carol"), 1));
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "INFO alice").await;
    assert_eq!(
        lines[1..3],
        [
            "Currently logged on via:",
            "  alice!~al@alice.users.undernet.org"
        ]
    );
    assert!(m.cache.bind(BOB, 1, 1));
    let lines = answer(&mut m, &ctx, &log, &net, BOB, "INFO alice").await;
    assert_eq!(
        lines[2], "  alice!~al@host.example",
        "an admin at 800 and over sees the real host"
    );
}
