//! The SPAM writes limited as GNUWorld's tables limit them (ledger P54, user decision 2026-12-20): a value longer
//! than its `doc/dronescan.sql` column (`varchar(n)`, counted in characters as PostgreSQL counts them) is refused with
//! the reply of GNUWorld's failed write of that object, and nothing changes. Each object's ADD and SET at the limit
//! and one over.

use super::Fixture;
use super::spam::{run, spam_fixture};

/// `n` characters, starting with `head`.
fn chars(head: &str, n: usize) -> String {
    let mut s = head.to_owned();
    while s.chars().count() < n {
        s.push('a');
    }
    s
}

/// The store's spam tables of `f`.
fn tables(f: &Fixture) -> &crate::store::SpamTables {
    f.store().spam()
}

/// doc/dronescan.sql `spam_events.name varchar(100)`; SC 489-621 (ADD), 651-745 (SET name, "(duplicate name?)").
#[tokio::test]
async fn event_names_are_limited_to_100() {
    let Some(mut f) = spam_fixture("event_names_are_limited_to_100").await else {
        return;
    };
    let at = chars("e", 100);
    let over = chars("f", 101);
    assert_eq!(
        f.send(1, &format!("SPAM EVENT ADD {at} TEXT chan x 1 60"))
            .await,
        ["Spam event '".to_owned() + &at + "' added with ID 1 (target: chan_priv,chan_not)."]
    );
    assert_eq!(
        f.send(1, &format!("SPAM EVENT ADD {over} TEXT chan x 1 60"))
            .await,
        ["Failed to add spam event (duplicate name?)."]
    );
    assert_eq!(tables(&f).events.len(), 1);
    // Characters, not bytes: 100 two-byte characters fit.
    let wide = "é".repeat(100);
    run(
        &mut f,
        &[&format!("SPAM EVENT ADD {wide} TEXT chan x 1 60")],
    )
    .await;
    assert_eq!(
        f.send(1, &format!("SPAM EVENT SET {at} name {over}")).await,
        ["Failed to update event 1 (duplicate name?)."]
    );
    assert_eq!(tables(&f).events[0].name, at);
    let renamed = chars("g", 100);
    run(&mut f, &[&format!("SPAM EVENT SET {at} name {renamed}")]).await;
    assert_eq!(tables(&f).events[0].name, renamed);
}

/// doc/dronescan.sql `spam_rules.name varchar(100)`; SC 1190-1290.
#[tokio::test]
async fn rule_names_are_limited_to_100() {
    let Some(mut f) = spam_fixture("rule_names_are_limited_to_100").await else {
        return;
    };
    let at = chars("r", 100);
    let over = chars("s", 101);
    run(&mut f, &[&format!("SPAM RULE ADD {at} 5")]).await;
    assert_eq!(
        f.send(1, &format!("SPAM RULE ADD {over} 5")).await,
        ["Failed to add spam rule (duplicate name?)."]
    );
    assert_eq!(tables(&f).rules.len(), 1);
    assert_eq!(
        f.send(1, &format!("SPAM RULE SET {at} name {over}")).await,
        ["Failed to update rule 1 (duplicate name?)."]
    );
    assert_eq!(tables(&f).rules[0].name, at);
    let renamed = chars("t", 100);
    run(&mut f, &[&format!("SPAM RULE SET {at} name {renamed}")]).await;
    assert_eq!(tables(&f).rules[0].name, renamed);
}

/// doc/dronescan.sql `spam_actions.name varchar(100)` (its `reason` is `text`, not limited); SC 1435-1566.
#[tokio::test]
async fn action_names_are_limited_to_100() {
    let Some(mut f) = spam_fixture("action_names_are_limited_to_100").await else {
        return;
    };
    let at = chars("k", 100);
    let over = chars("l", 101);
    let long_reason = chars("r", 1000);
    run(
        &mut f,
        &[&format!("SPAM ACTION ADD {at} KILL 0 {long_reason} 0")],
    )
    .await;
    assert_eq!(
        f.send(1, &format!("SPAM ACTION ADD {over} KILL")).await,
        ["Failed to add spam action (duplicate name?)."]
    );
    assert_eq!(tables(&f).actions.len(), 1);
    assert_eq!(
        f.send(1, &format!("SPAM ACTION SET {at} name {over}"))
            .await,
        ["Failed to update action 1 (duplicate name?)."]
    );
    assert_eq!(tables(&f).actions[0].name, at);
    let renamed = chars("m", 100);
    run(&mut f, &[&format!("SPAM ACTION SET {at} name {renamed}")]).await;
    assert_eq!(tables(&f).actions[0].name, renamed);
}

/// doc/dronescan.sql `spam_exclusions.value varchar(200)`; SC 1603-1634 (ADD), 1668-1717 (SET).
#[tokio::test]
async fn exclusion_values_are_limited_to_200() {
    let Some(mut f) = spam_fixture("exclusion_values_are_limited_to_200").await else {
        return;
    };
    let at = chars("n", 200);
    let over = chars("o", 201);
    run(&mut f, &[&format!("SPAM EXCLUSION ADD NICK {at}")]).await;
    assert_eq!(
        f.send(1, &format!("SPAM EXCLUSION ADD NICK {over}")).await,
        ["Failed to add exclusion (duplicate?)."]
    );
    assert_eq!(tables(&f).exclusions.len(), 1);
    assert_eq!(
        f.send(1, &format!("SPAM EXCLUSION SET 1 value {over}"))
            .await,
        ["Failed to update exclusion 1."]
    );
    assert_eq!(tables(&f).exclusions[0].value, at);
    let changed = chars("p", 200);
    run(&mut f, &[&format!("SPAM EXCLUSION SET 1 value {changed}")]).await;
    assert_eq!(tables(&f).exclusions[0].value, changed);
}

/// doc/dronescan.sql `monitored_channels.name varchar(200)` (CHAN SET changes no name) and
/// `spam_rule_channels.channel_name varchar(200)`; SC 2031-2074, 1296-1338.
#[tokio::test]
async fn channel_names_are_limited_to_200() {
    let Some(mut f) = spam_fixture("channel_names_are_limited_to_200").await else {
        return;
    };
    let at = chars("#c", 200);
    let over = chars("#d", 201);
    run(&mut f, &[&format!("SPAM CHAN ADD {at}")]).await;
    assert_eq!(
        f.send(1, &format!("SPAM CHAN ADD {over}")).await,
        ["Failed to add monitored channel."]
    );
    assert_eq!(tables(&f).monitored.len(), 1);
    run(&mut f, &[&format!("SPAM CHAN SET {at} enabled 0")]).await;
    assert!(!tables(&f).monitored[0].enabled);
    run(
        &mut f,
        &["SPAM RULE ADD r 5", &format!("SPAM RULE ADDCHAN r {at}")],
    )
    .await;
    assert_eq!(
        f.send(1, &format!("SPAM RULE ADDCHAN r {over}")).await,
        [format!(
            "Failed to add channel '{over}' to rule 'r' (duplicate?)."
        )]
    );
    assert_eq!(tables(&f).rule_channels.len(), 1);
}

/// doc/dronescan.sql `spyclients`: nickname 30, username 20, hostname 100, ip 45, realname 50, account 20, modes 20;
/// SC 1790-1827 (ADD, "Failed to add spy client."), 1889-1945 (SET, "Failed to update spy client <id>.").
#[tokio::test]
async fn spy_client_fields_are_limited_as_gnuworlds() {
    let Some(mut f) = spam_fixture("spy_client_fields_are_limited_as_gnuworlds").await else {
        return;
    };
    // (field for SET, its limit, its position in ADD's words)
    let fields = [
        ("nick", 30, 0),
        ("user", 20, 1),
        ("host", 100, 2),
        ("ip", 45, 3),
        ("realname", 50, 4),
        ("account", 20, 5),
        ("modes", 20, 6),
    ];
    let words = |at: Option<(usize, usize)>| {
        let mut w: Vec<String> = ["spy", "id", "h.example", "10.0.0.1", "Real", "acct", "+i"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        if let Some((pos, n)) = at {
            w[pos] = chars(if pos == 6 { "+" } else { "x" }, n);
        }
        w.join(" ")
    };
    for (field, limit, pos) in fields {
        assert_eq!(
            f.send(
                1,
                &format!("SPAM SPYCLIENT ADD {}", words(Some((pos, limit + 1))))
            )
            .await,
            ["Failed to add spy client."],
            "{field}"
        );
    }
    assert!(tables(&f).spy_clients.is_empty());
    for (field, limit, pos) in fields {
        let reply = f
            .send(
                1,
                &format!("SPAM SPYCLIENT ADD {}", words(Some((pos, limit)))),
            )
            .await;
        assert!(
            reply.iter().any(|l| l.contains("added with ID")),
            "{field}: {reply:?}"
        );
        let id = tables(&f).spy_clients.last().map(|s| s.id).unwrap();
        run(&mut f, &[&format!("SPAM SPYCLIENT DEL {id}")]).await;
    }
    run(&mut f, &[&format!("SPAM SPYCLIENT ADD {}", words(None))]).await;
    let id = tables(&f).spy_clients[0].id;
    let before = tables(&f).spy_clients[0].clone();
    for (field, limit, _) in fields {
        assert_eq!(
            f.send(
                1,
                &format!("SPAM SPYCLIENT SET {id} {field} {}", chars("y", limit + 1))
            )
            .await,
            [format!("Failed to update spy client {id}.")],
            "{field}"
        );
        assert_eq!(tables(&f).spy_clients[0], before, "{field}");
    }
    for (field, limit, _) in fields {
        let value = if field == "modes" {
            chars("+", limit)
        } else {
            chars("z", limit)
        };
        run(
            &mut f,
            &[&format!("SPAM SPYCLIENT SET {id} {field} {value}")],
        )
        .await;
    }
    let s = &tables(&f).spy_clients[0];
    assert_eq!(
        [
            s.nick.len(),
            s.ident.len(),
            s.host.len(),
            s.ip.len(),
            s.realname.len()
        ],
        [30, 20, 100, 45, 50]
    );
    assert_eq!(s.account().map(str::len), Some(20));
    assert_eq!(s.modes.len(), 20);
}
