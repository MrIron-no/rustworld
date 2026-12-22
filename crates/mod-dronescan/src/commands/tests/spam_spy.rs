//! SPAM SPYCLIENT, SPAM CHAN ENABLE/DISABLE/ADDSPY/REMSPY and the spy columns of CHAN LIST/SHOW, with GNUWorld's
//! texts (`SC` = SPAMCommand.cc); the expected list lines were printed by C-style `%` formatting.

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, SessionId};

use super::spam::{run, spam_fixture};
use super::{Fixture, net};
use crate::spy::Live;

/// Spy `id` is on the network as session `1000 + id` with `nick` (the bookkeeping only).
fn land(f: &mut Fixture, id: i32, nick: &str) {
    f.module_mut().spies.live.insert(
        id,
        Live {
            session: SessionId(1000 + u128::try_from(id).unwrap()),
            nick: nick.to_owned(),
        },
    );
}

/// SC 1725-1950: every verb of SPYCLIENT, its refusals and replies.
#[tokio::test]
async fn spyclient_verbs_are_gnuworlds() {
    let Some(mut f) = spam_fixture("spyclient_verbs_are_gnuworlds").await else {
        return;
    };
    for (line, reply) in [
        ("SPAM SPYCLIENT LIST", vec!["No spy clients defined."]),
        (
            "SPAM S A spyone spy spy.example 10.9.0.1",
            vec![
                "Usage: SPAM SPYCLIENT ADD <nick> <user> <host> <ip> <realname> [account] [modes]",
            ],
        ),
        (
            r#"SPAM S A spyone spy spy.example 10.9.0.1 "A spy""#,
            vec!["Spy client 'spyone' added with ID 1."],
        ),
        (
            r#"SPAM SPYCLIENT ADD SpyTwo s2 h2.example ::1 "Two words" acct +iw"#,
            vec!["Spy client 'SpyTwo' added with ID 2."],
        ),
        // The nick is unique in any case (the table's index; GNUWorld's UNIQUE (nickname)).
        (
            "SPAM S ADD SPYONE a b 1.2.3.4 x",
            vec!["Failed to add spy client."],
        ),
        (
            "SPAM S DISABLE spytwo",
            vec!["Spy client 'SpyTwo' disabled."],
        ),
        (
            "SPAM S LIST",
            vec![
                "=== Spy Clients (2) ===",
                "[1] spyone        User: spy         Host: spy.example               IP: 10.9.0.1          Enabled: yes",
                "     Realname: A spy                     Account: (none)            Modes: +i",
                "[2] SpyTwo        User: s2          Host: h2.example                IP: ::1               Enabled: no",
                "     Realname: Two words                 Account: acct              Modes: +iw",
                "--- 2 spy client(s) ---",
            ],
        ),
        ("SPAM S SHOW", vec!["Usage: SPAM SPYCLIENT SHOW <id|nick>"]),
        ("SPAM S SHOW 3", vec!["Spy client '3' not found."]),
        ("SPAM S SHOW nobody", vec!["Spy client 'nobody' not found."]),
        (
            "SPAM S SHOW 2",
            vec![
                "ID       : 2",
                "Nick     : SpyTwo",
                "User     : s2",
                "Host     : h2.example",
                "IP       : ::1",
                "Realname : Two words",
                "Account  : acct",
                "Modes    : +iw",
                "Enabled  : no",
            ],
        ),
        ("SPAM S E", vec!["Usage: SPAM SPYCLIENT E <id|nick>"]),
        (
            "SPAM S disable",
            vec!["Usage: SPAM SPYCLIENT DISABLE <id|nick>"],
        ),
        ("SPAM S ENABLE x", vec!["Spy client 'x' not found."]),
        ("SPAM S e 2", vec!["Spy client 'SpyTwo' enabled."]),
        (
            "SPAM S SET 1",
            vec!["Usage: SPAM SPYCLIENT SET <id|nick> <field> <value>"],
        ),
        ("SPAM S SET x nick y", vec!["Spy client 'x' not found."]),
        (
            "SPAM S SET 1 Bogus y",
            vec![
                "Unknown field 'bogus'. Valid: nick, user, host, ip, realname, account, modes, enabled",
            ],
        ),
        (
            "SPAM S SET spyone NICK spy1",
            vec!["Spy client 1: nick set to 'spy1'."],
        ),
        (
            "SPAM S SET 1 user u",
            vec!["Spy client 1: user set to 'u'."],
        ),
        (
            "SPAM S SET 1 host h.example",
            vec!["Spy client 1: host set to 'h.example'."],
        ),
        (
            "SPAM S SET 1 ip 10.0.0.9",
            vec!["Spy client 1: ip set to '10.0.0.9'."],
        ),
        (
            r#"SPAM S SET 1 realname "Real Name""#,
            vec!["Spy client 1: realname set to 'Real Name'."],
        ),
        (
            "SPAM S SET 1 account acc",
            vec!["Spy client 1: account set to 'acc'."],
        ),
        (
            "SPAM S SET 1 modes +iw",
            vec!["Spy client 1: modes set to '+iw'."],
        ),
        (
            "SPAM S SET 1 enabled no",
            vec!["Spy client 1: enabled set to 'no'."],
        ),
        (
            "SPAM S SET 2 account",
            vec!["Spy client 2: account set to ''."],
        ),
        (
            "SPAM S SET 2 nick SPY1",
            vec!["Failed to update spy client 2."],
        ),
        ("SPAM S DEL", vec!["Usage: SPAM SPYCLIENT DEL <id|nick>"]),
        ("SPAM S DEL x", vec!["Spy client 'x' not found."]),
        ("SPAM S DEL spytwo", vec!["Spy client 'SpyTwo' deleted."]),
        (
            "SPAM S BOGUS",
            vec!["Unknown verb 'BOGUS'. Use ADD(A), DEL, LIST(L), SHOW, SET, ENABLE(E), DISABLE."],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    let spies = f.store().spam().spy_clients.clone();
    assert_eq!(spies.len(), 1);
    let one = &spies[0];
    assert_eq!(
        (
            one.nick.as_str(),
            one.ident.as_str(),
            one.host.as_str(),
            one.ip.as_str(),
            one.realname.as_str(),
            one.account.as_deref(),
            one.modes.as_str(),
            one.enabled
        ),
        (
            "spy1",
            "u",
            "h.example",
            "10.0.0.9",
            "Real Name",
            Some("acc"),
            "+iw",
            false
        )
    );
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
    // The test host has no link: each introduce was asked and refused by the core, and logged.
    let (_, log) = f.take_logs();
    assert!(
        log.iter()
            .any(|l| l.starts_with("spy client 1 (spyone) not introduced: ")),
        "{log:?}"
    );
}

/// SC 2237-2340: ADDSPY and REMSPY, their refusals (the channel's name in lower case) and replies; the list in
/// CHAN SHOW (SC 2014, 2020) and its count in CHAN LIST (SC 1980-1985); a deleted spy leaves the lists, as the
/// database cascades.
#[tokio::test]
async fn chan_addspy_and_remspy() {
    let Some(mut f) = spam_fixture("chan_addspy_and_remspy").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM CHAN ADD #a",
            "SPAM CHAN ADD #b",
            "SPAM S A spyone spy spy.example 10.9.0.1 x",
            "SPAM S A SpyTwo spy spy.example 10.9.0.2 x",
        ],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM CHAN AS #a",
            vec!["Usage: SPAM CHAN ADDSPY <#channel> <nick>"],
        ),
        (
            "SPAM CHAN ADDSPY #X spyone",
            vec!["Channel '#x' is not monitored."],
        ),
        (
            "SPAM CHAN ADDSPY #a 1",
            vec!["Spy client '1' not found. Use SPAM SPYCLIENT LIST to see valid nicks."],
        ),
        (
            "SPAM CHAN ADDSPY #A SPYONE",
            vec!["Spy client 'spyone' added to '#a'."],
        ),
        (
            "SPAM C AS #a spytwo",
            vec!["Spy client 'SpyTwo' added to '#a'."],
        ),
        (
            "SPAM CHAN ADDSPY #a spyone",
            vec!["Spy client 'spyone' is already allowed on '#a'."],
        ),
        (
            "SPAM CHAN RS #a",
            vec!["Usage: SPAM CHAN REMSPY <#channel> <nick>"],
        ),
        (
            "SPAM CHAN REMSPY #Y spyone",
            vec!["Channel '#y' is not monitored."],
        ),
        (
            "SPAM CHAN REMSPY #a nobody",
            vec!["Spy client 'nobody' not found."],
        ),
        (
            "SPAM CHAN REMSPY #b spyone",
            vec!["Spy client 'spyone' was not in the allowed list for '#b'."],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    land(&mut f, 1, "spyone");
    land(&mut f, 2, "SpyTwo");
    f.module_mut().spies.active.insert("#a".to_owned(), 1);
    f.module_mut().spies.second.insert("#a".to_owned(), 2);
    assert_eq!(
        f.send(3, "SPAM CHAN LIST").await[2..4],
        [
            "1    #a                               no       no          yes     2          spyone+SpyTwo  never",
            "2    #b                               no       no          yes     any        -              never",
        ]
    );
    let show = f.send(3, "SPAM CHAN SHOW #A").await;
    assert_eq!(
        show[5..7],
        [
            "SpyClients  : spyone, SpyTwo",
            "Live        : spyone+SpyTwo"
        ]
    );
    assert_eq!(
        f.send(1, "SPAM CHAN REMSPY #a SPYONE").await,
        ["Spy client 'spyone' removed from '#a'."]
    );
    assert_eq!(
        f.send(3, "SPAM CHAN SHOW #a").await[5],
        "SpyClients  : SpyTwo"
    );
    run(&mut f, &["SPAM S DEL SpyTwo"]).await;
    assert!(f.store().spam().channel_spies.is_empty());
    // A channel deleted takes its list along (the database cascades; GNUWorld's memory keeps it, P63).
    run(&mut f, &["SPAM CHAN AS #b spyone", "SPAM CHAN DEL #b"]).await;
    assert!(f.store().spam().channel_spies.is_empty());
    assert_eq!(f.send(3, "SPAM CHAN SHOW #a").await[5], "SpyClients  : any");
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
}

/// SC 2111-2158: ENABLE and DISABLE; enabled, the channel gets a spy within five minutes (or GNUWorld's warning),
/// a joinasservice one the pseudo-user; disabled, its spy parts and its pending joins are cancelled.
#[tokio::test]
async fn chan_enable_and_disable_act_at_once() {
    let mut net = net();
    let extra = StateBuilder::new()
        .user(1001, "spyone", "spy", "spy.example", "10.9.0.1")
        .member("#a", 1001, false, false)
        .build();
    net.users.extend(extra.users);
    net.channels.extend(extra.channels);
    let Some(mut f) = Fixture::new_on("chan_enable_and_disable_act_at_once", "", net).await else {
        return;
    };
    f.deliver(rustworld_core::NetEvent::Ready).await;
    f.console().await;
    f.sent();
    run(
        &mut f,
        &[
            "SPAM CHAN ADD #a",
            "SPAM CHAN ADD #s 0 1",
            "SPAM S A spyone spy spy.example 10.9.0.1 x",
        ],
    )
    .await;
    f.sent();
    for (line, reply) in [
        ("SPAM CHAN E", vec!["Usage: SPAM CHAN E <#channel>"]),
        (
            "SPAM CHAN disable",
            vec!["Usage: SPAM CHAN DISABLE <#channel>"],
        ),
        (
            "SPAM CHAN ENABLE #Nope",
            vec!["Channel '#Nope' is not monitored."],
        ),
        (
            "SPAM CHAN ENABLE #A",
            vec![
                "Warning: no available spy client for #a.",
                "Monitored channel '#a' enabled.",
            ],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    land(&mut f, 1, "spyone");
    assert_eq!(
        f.send(1, "SPAM C E #a").await,
        ["Monitored channel '#a' enabled."]
    );
    assert_eq!(f.module_mut().spies.joins.len(), 1);
    f.module_mut().spies.active.insert("#a".to_owned(), 1);
    f.module_mut()
        .spies
        .covers
        .entry(1)
        .or_default()
        .insert("#a".to_owned());
    assert_eq!(
        f.send(1, "SPAM CHAN DISABLE #a").await,
        ["Monitored channel '#a' disabled."]
    );
    assert!(!f.store().spam().monitored[0].enabled);
    assert!(f.module_mut().spies.joins.is_empty() && f.module_mut().spies.active.is_empty());
    let parts: Vec<Action> = f
        .sent()
        .into_iter()
        .filter(|a| matches!(a, Action::Part { .. }))
        .collect();
    assert_eq!(
        parts,
        [Action::Part {
            session: SessionId(1001),
            channel: "#a".to_owned(),
            reason: String::new()
        }]
    );
    // A joinasservice channel enabled: the pseudo-user joins.
    assert_eq!(
        f.send(1, "SPAM CHAN E #s").await,
        ["Monitored channel '#s' enabled."]
    );
    assert!(
        f.sent()
            .iter()
            .any(|a| matches!(a, Action::BurstJoin { channel, .. } if channel == "#s"))
    );
}

/// dc:2351-2387 (REHASHCommand.cc 52): REHASH resyncs the spies: one disabled in the database is detached, with
/// GNUWorld's line.
#[tokio::test]
async fn rehash_resyncs_the_spies() {
    let Some(mut f) = spam_fixture("rehash_resyncs_the_spies").await else {
        return;
    };
    run(&mut f, &["SPAM S A spyone spy spy.example 10.9.0.1 x"]).await;
    land(&mut f, 1, "spyone");
    sqlx::query("UPDATE dronescan.spy_clients SET enabled = false")
        .execute(&f.pool)
        .await
        .unwrap();
    f.console().await;
    run(&mut f, &["REHASH"]).await;
    // The test's spy was never the core's pool user: its quit is refused, a WARN in the console too.
    assert_eq!(
        f.console().await,
        [
            "[W] spy quit failed: user pool: not allowed: session 000000000000000000000000000003e9 is not a pool user of dronescan",
            "[W] [SpyClient] Detached spy client id 1 (removed or disabled in DB).",
        ]
    );
    assert!(f.module_mut().spies.live.is_empty());
}

/// SC 2092-2100, 2213-2219: DEL and SET enabled 0 part the channel's spy and cancel its pending joins.
#[tokio::test]
async fn chan_del_and_set_disabled_part_the_spy() {
    let Some(mut f) = spam_fixture("chan_del_and_set_disabled_part_the_spy").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM CHAN ADD #a",
            "SPAM CHAN ADD #b",
            "SPAM S A spyone spy spy.example 10.9.0.1 x",
        ],
    )
    .await;
    land(&mut f, 1, "spyone");
    run(
        &mut f,
        &["SPAM CHAN SET #a enabled 0", "SPAM CHAN SET #a enabled 1"],
    )
    .await;
    assert_eq!(f.module_mut().spies.joins.len(), 1);
    run(&mut f, &["SPAM CHAN SET #a enabled 0"]).await;
    assert!(f.module_mut().spies.joins.is_empty());
    run(&mut f, &["SPAM CHAN E #b"]).await;
    f.module_mut().spies.active.insert("#b".to_owned(), 1);
    run(&mut f, &["SPAM CHAN DEL #b"]).await;
    assert!(f.module_mut().spies.joins.is_empty() && f.module_mut().spies.active.is_empty());
}
