//! STATUS (STATUSCommand.cc 39-370) and `STATUS *` (cservice.cc 6712-6893) against the seeded database, on a network
//! where #cs-a holds alice (op) and carol, keyed.

use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, SessionId, State};

use super::*;
use crate::testkit::{ADMIN_IPR, ALICE, ASK_NOW, BOB, CAROL, answer, module_started_on, user_id};

/// The network: alice (op) and carol in #cs-a with `+ntk sesame`, bob (an IRC operator) outside it, and `extra`
/// more clients `nNN` (sessions 100 on) outside it.
fn network(extra: u128) -> Arc<State> {
    let mut b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .user(2, "bob", "bob", "oper.example", "192.0.2.1")
        .oper(2, "admin")
        .user(3, "carol", "ca", "real.example", "192.0.2.9")
        .account(3, "carolacct", 33, 0)
        .umodes(3, "+x")
        .member("#coder-com", 2, false, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-a", 3, false, false);
    for i in 0..extra {
        b = b.user(
            100 + i,
            &format!("client_nick{i:02}"),
            "c",
            "c.example",
            "10.1.0.1",
        );
    }
    let mut s = b.build();
    let modes = &mut s.channels.get_mut("#cs-a").unwrap().modes;
    modes.no_external = true;
    modes.topic_ops = true;
    modes.key = Some("sesame".into());
    Arc::new(s)
}

/// #cs-a's flags and settings for the flag lines.
const FLAGS: &str = "UPDATE channels SET flags = 1 | 4194304 | 65536 | 2097152 | 134217728 | 16777216 | 33554432 \
                     | 512 | 2048, no_take = 2, mass_deop_pro = 4, flood_pro = 1319685, limit_offset = 3, \
                     limit_period = 20, limit_grace = 1, limit_max = 0, limit_joinmax = 5, limit_joinsecs = 2, \
                     limit_joinperiod = 60, limit_joinmode = '+rm', userflags = 1 WHERE name = '#cs-a';";

/// The module on `network(extra)` after `setup`.
async fn started(
    test: &str,
    setup: &str,
    extra: u128,
) -> Option<(
    Cservice,
    Ctx,
    rustworld_core::ctx::HostLog,
    Arc<State>,
    crate::store::testdb::TestDb,
)> {
    let setup = format!("{ADMIN_IPR} {setup}");
    module_started_on(test, "", &setup, network(extra), |_: &Action| {
        Outcome::Confirmed
    })
    .await
}

/// The refusals (STATUSCommand.cc 40-96): the usage, a login, a channel not registered, no level, no admin level
/// and no IRC operator; an operator with no level is let in.
#[tokio::test]
async fn status_refusals() {
    let extra = "INSERT INTO users (user_name, password, language_id, last_updated) VALUES ('none', '', 1, 0);";
    let Some((mut m, ctx, log, net, _db)) = started("status_refusals", extra, 0).await else {
        return;
    };
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS").await,
        ["SYNTAX: STATUS <#channel>"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS #cs-a").await,
        [crate::commands::common::NOT_LOGGED_IN]
    );
    let none = user_id(&m, "none");
    assert!(m.cache.bind(ALICE, none, 1));
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS #nope").await,
        ["The channel #nope doesn't appear to be registered"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS #cs-a").await,
        ["Sorry, you have insufficient access to perform that command"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS *").await,
        ["The channel * doesn't appear to be registered"]
    );
    assert!(m.cache.bind(BOB, none, 1));
    let lines = answer(&mut m, &ctx, &log, &net, BOB, "STATUS #cs-a").await;
    assert_eq!(lines[0], "Channel #cs-a has 2 users (1 operators)");
}

/// STATUS of #cs-a (STATUSCommand.cc 98-359) as its manager (500), as carol (100) and as an admin with level 75: the
/// member and operator counts, the modes from 200 (or for an admin), X not in it, MassDeopPro, the flags by viewer
/// (admins' first; OPLOG and NOTAKE from 500), FLOODPRO from 450, FLOATLIM, JOINLIM, the active join mode,
/// USERFLAGS, the logged-in users (nicks shown when in the channel, all to an admin) and the forced levels to admins.
#[tokio::test]
async fn status_lines_by_viewer() {
    let Some((mut m, ctx, log, net, _db)) = started("status_lines", FLAGS, 0).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "carol"), 1));
    assert!(m.cache.bind(BOB, 1, 1));
    let cs_a = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    {
        let rt = &mut m.cache.channel_mut(cs_a).unwrap().rt;
        rt.limit_joinactive = true;
        rt.limit_joinmodeset = "rm".into();
        rt.limit_jointimerexpire = ASK_NOW + 30;
        rt.force.insert(1, (1000, "Admin".into()));
    }
    let b = |s: &str| s.replace('|', "\u{2}");
    let floodpro = b(" FLOODPRO |(KICK)| -- (|MSG:|5, |NOTICE:|3, |CTCP:|2, |REP:|1, |PERIOD:|4)");
    let tail = |auth: &str| {
        vec![
            b(" FLOATLIM (|MGN:|3, |PRD:|20, |GRC:|1, |MAX:|0) "),
            b(" JOINLIM (|MAX:|5, |SECS:|2, |PRD:|60, |MODE:| +rm)"),
            "Active JOINMODE modes (+rm) will expire in 30 seconds".to_owned(),
            " USERFLAGS=OP ".to_owned(),
            b(auth),
        ]
    };
    let head = vec![
        "Channel #cs-a has 2 users (1 operators)".to_owned(),
        "Mode is: +tnk sesame ".to_owned(),
        b("I'm |not| in this channel."),
        "MassDeopPro: 4".to_owned(),
    ];
    let manager = [
        head.clone(),
        vec![
            b("Flags set: ALWAYSOP AUTOJOIN OPLOG NOTAKE (|REV:|BAN)"),
            floodpro.clone(),
        ],
        tail("Auth: alice/|alice |[500] carol/|carol |[100] Admin/||[75] "),
    ]
    .concat();
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "STATUS #cs-a").await,
        manager
    );
    let carol = [
        vec![head[0].clone()],
        head[2..].to_vec(),
        vec![b("Flags set: ALWAYSOP AUTOJOIN ")],
        tail("Auth: alice/|alice |[500] carol/|carol |[100] Admin/||[75] "),
    ]
    .concat();
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "STATUS #cs-a").await,
        carol
    );
    let mut admin = [
        head.clone(),
        vec![
            b("Flags set: NOPURGE NOFORCE ALWAYSOP AUTOJOIN OPLOG NOTAKE (|REV:|BAN)"),
            floodpro,
        ],
        tail("Auth: alice/|alice |[500] carol/|carol |[1000] "),
    ]
    .concat();
    // Admin's level is forced to 1000 on #cs-a, but the list is the database's levels.
    let last = admin.len() - 1;
    admin[last] = b("Auth: alice/|alice |[500] carol/|carol |[100] Admin/|bob |[75] ");
    admin.push("Force: Admin (1000)".into());
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "STATUS #cs-a").await,
        admin
    );
}

/// The FLOODPRO line's variants (STATUSCommand.cc 203-228): FLOODPROGLINE, and the level NONE.
#[test]
fn floodpro_variants() {
    let mut chan = Channel {
        flags: channel_flags::F_FLOODPROGLINE,
        flood: crate::cache::records::FloodPeriods::unpack(1_319_685),
        ..Channel::default()
    };
    let mut rt = ChannelRuntime {
        floodpro_level: FloodProLevel::Ban,
        ..ChannelRuntime::default()
    };
    let tail = " -- (\u{2}MSG:\u{2}5, \u{2}NOTICE:\u{2}3, \u{2}CTCP:\u{2}2, \u{2}REP:\u{2}1, \u{2}PERIOD:\u{2}4)";
    assert_eq!(
        floodpro_line(&chan, &rt),
        format!(" FLOODPRO \u{2}(BAN)\u{2} FLOODPROGLINE{tail}")
    );
    rt.floodpro_level = FloodProLevel::None;
    chan.flags = 0;
    assert_eq!(floodpro_line(&chan, &rt), format!(" FLOODPRO{tail}"));
    chan.flags = channel_flags::F_NOTAKE;
    chan.no_take = 0;
    // S12 fixed (the user's decision of 2026-12-26): closed for a revenge outside 1-3 (GNUWorld leaves it open).
    assert_eq!(status_flags(&chan, 500, false), "NOTAKE (\u{2}REV:\u{2})");
    assert_eq!(percent(1, 3), "33.33");
    assert_eq!(percent(1, 0), "0.00");
}

/// The `Auth:` list is sent before a line would pass 400 bytes (STATUSCommand.cc 333-336).
#[tokio::test]
async fn the_auth_list_is_flushed_at_400() {
    let Some((mut m, ctx, log, net, _db)) = started("status_auth", "", 36).await else {
        return;
    };
    let (alice, bob) = (user_id(&m, "alice"), user_id(&m, "bob"));
    for i in 0..18 {
        assert!(m.cache.bind(SessionId(100 + i), alice, 1));
        assert!(m.cache.bind(SessionId(118 + i), bob, 1));
    }
    assert!(m.cache.bind(CAROL, 1, 1));
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "STATUS #cs-a").await;
    let auth: Vec<&String> = lines.iter().filter(|l| l.starts_with("Auth: ")).collect();
    assert_eq!(auth.len(), 2);
    assert!(auth[0].starts_with("Auth: alice/\u{2}client_nick00 "));
    assert!(auth[1].starts_with("Auth: bob/\u{2}client_nick18 "));
    assert!(auth.iter().all(|l| l.len() <= 400 + "Auth: ".len()));
}

/// `STATUS *` (cservice.cc 6712-6893, S7) for an admin and for a coder with no admin level: the counts, the network
/// totals, the commands since the load, the uptime and the variables by name.
#[tokio::test]
async fn status_star() {
    let extra = "INSERT INTO users (user_name, password, language_id, flags, last_updated) \
                 VALUES ('coder', '', 1, 1024, 0); \
                 INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
                 SELECT c.id, u.id, 100, 0, 0, 0 FROM channels c, users u \
                 WHERE c.name = '#coder-com' AND u.user_name = 'coder';";
    let Some((mut m, ctx, log, net, _db)) = started("status_star", extra, 0).await else {
        return;
    };
    m.loaded_at = ASK_NOW - 100;
    assert!(m.cache.bind(BOB, 1, 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "coder"), 1));
    let users = m.cache.users().count();
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "STATUS *").await;
    assert_eq!(
        lines[..16],
        [
            "CMaster Channel Services internal status:".to_owned(),
            "--- Total clients : 4".into(),
            format!("--- Total users in DB: {users} (in cache: {users} (100.00% of total))"),
            format!(
                "--- Total users in DB with TOTP: 1 (in cache: 1 ({}% of total))",
                percent(1, users)
            ),
            format!(
                "--- Total users in DB with IPR: 1 (in cache: 1 ({}% of total))",
                percent(1, users)
            ),
            "--- Total users in DB with TOTP&IPR: 0 (in cache: 0 (0.00% of total))".into(),
            "--- Total users in DB with TLS: 0 (fingerprints in cache 0)".into(),
            "--- Total Auth'd  : 1 (25.00% of total)".into(),
            "--- Total umode +x: 1 (25.00% of total)".into(),
            "--- Total umode +w: 0 (0.00% of total)".into(),
            "--- Total umode +d: 0 (0.00% of total)".into(),
            "--- Total TOTP: 1 (100.00% of total)".into(),
            "--- Total IPR: 1 (100.00% of total)".into(),
            "--- Total TOTP&IPR: 0 (0.00% of total)".into(),
            "I am in 0 channels out of 2 on the network. (0.00%)".into(),
            "I've received 0 commands since I started (0.00 commands per second).".into(),
        ]
    );
    assert_eq!(lines[16], "\u{2}Uptime:\u{2} 0 days, 00:01:40");
    assert_eq!(
        lines[17..20],
        [
            "-------------------------",
            "Configuration Variables: ",
            "-------------------------"
        ]
    );
    let vars: Vec<&String> = lines[20..].iter().collect();
    assert!(!vars.is_empty());
    let mut sorted = vars.clone();
    sorted.sort();
    assert_eq!(vars, sorted);
    assert!(vars.iter().any(|v| v.starts_with("FAILED_LOGINS: ")));
    let lines = answer(&mut m, &ctx, &log, &net, BOB, "STATUS *").await;
    assert_eq!(
        lines[15],
        "I've received 1 commands since I started (0.01 commands per second)."
    );
}

/// With the network channel missing (#cs-b is not on the network), an admin still sees every logged-in user's nicks
/// (STATUSCommand.cc 300-307: `showNick = admLevel`), anyone else none.
#[tokio::test]
async fn auth_nicks_without_the_network_channel() {
    let Some((mut m, ctx, log, net, _db)) = started("status_no_chan", "", 0).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "bob"), 1));
    assert!(m.cache.bind(BOB, 1, 1));
    let b = |s: &str| s.replace('|', "\u{2}");
    let lines = answer(&mut m, &ctx, &log, &net, CAROL, "STATUS #cs-b").await;
    assert_eq!(lines[0], b("I'm |not| in this channel."));
    assert_eq!(
        lines.last().unwrap(),
        &b("Auth: bob/||[500] Admin/||[400] alice/||[100] ")
    );
    let lines = answer(&mut m, &ctx, &log, &net, BOB, "STATUS #cs-b").await;
    assert_eq!(
        lines.last().unwrap(),
        &b("Auth: bob/|carol |[500] Admin/|bob |[400] alice/|alice |[100] ")
    );
}
