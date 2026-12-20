//! SPAM CHAN: LIST, SHOW, ADD, DEL and every field of SET, with GNUWorld's texts (`SC` = SPAMCommand.cc); the spy
//! verbs wait for phase 6.

use rustworld_mesh::Action;

use super::spam::{run, spam_fixture};
use crate::commands::now_ms;

/// The channels the pseudo-user was asked to join (burst joins), in order.
fn joins(sent: Vec<Action>) -> Vec<String> {
    sent.into_iter()
        .filter_map(|a| match a {
            Action::BurstJoin { channel, op, .. } => {
                assert!(op);
                Some(channel)
            }
            _ => None,
        })
        .collect()
}

/// SC 2031-2074: ADD in lower case; a joinasservice channel is joined by the pseudo-user at once, any other gets
/// GNUWorld's warning while there are no spy clients (phase 6).
#[tokio::test]
async fn chan_add_watches_the_channel() {
    let Some(mut f) = spam_fixture("chan_add_watches_the_channel").await else {
        return;
    };
    for (line, reply) in [
        (
            "SPAM CHAN ADD",
            vec!["Usage: SPAM CHAN ADD <#channel> [forcejoin 0|1] [joinasservice 0|1]"],
        ),
        (
            "SPAM CHAN ADD #Watch yes",
            vec![
                "Warning: no available spy client for #watch.",
                "Monitored channel '#watch' added with ID 1.",
            ],
        ),
        (
            "SPAM CHAN ADD #a 0 1",
            vec!["Monitored channel '#a' added with ID 2."],
        ),
        // Only 1 and yes are yes here (SC 2049-2050).
        (
            "SPAM C A #b true true",
            vec![
                "Warning: no available spy client for #b.",
                "Monitored channel '#b' added with ID 3.",
            ],
        ),
        (
            "SPAM CHAN ADD #WATCH",
            vec!["Channel '#watch' is already monitored."],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    assert_eq!(joins(f.sent()), ["#a"]);
    let m = f.store().spam().monitored.clone();
    assert_eq!(
        m.iter()
            .map(|c| (c.name.as_str(), c.forcejoin, c.joinasservice, c.enabled))
            .collect::<Vec<_>>(),
        [
            ("#watch", true, false, true),
            ("#a", false, true, true),
            ("#b", false, false, true)
        ]
    );
    assert!(f.module_mut().spam.graph.monitored("#WATCH").is_some());
}

/// SC 1965-2029: LIST in name order and SHOW, word for word; no spy before phase 6.
#[tokio::test]
async fn chan_list_and_show_are_gnuworlds() {
    let Some(mut f) = spam_fixture("chan_list_and_show_are_gnuworlds").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM CHAN ADD #watch 1",
            "SPAM CHAN ADD #a 0 1",
            "SPAM CHAN SET #watch enabled 0",
        ],
    )
    .await;
    let at = now_ms() - 3_600_000;
    f.module_mut()
        .store
        .as_mut()
        .unwrap()
        .last_triggered(1, at, "anti")
        .await
        .unwrap();
    assert_eq!(
        f.send(3, "SPAM CHAN LIST").await,
        [
            "=== Monitored Channels (2) ===",
            "ID   Channel                          ForceJoin JoinAsSvc   Enabled SpyClnts   Live           LastTrig",
            "2    #a                               no       yes         yes     any        -              never",
            "1    #watch                           yes      no          no      any        -              1h",
            "--- 2 channel(s) ---",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM CHAN SHOW #WATCH").await,
        [
            "ID          : 1",
            "Channel     : #watch",
            "ForceJoin   : yes",
            "JoinAsService: no",
            "Enabled     : no",
            "SpyClients  : any",
            "Live        : -",
            "LastTriggered: 1h ago (rule 'anti')",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM CHAN SHOW #a").await[7],
        "LastTriggered: never"
    );
    assert_eq!(
        f.send(3, "SPAM CHAN SHOW").await,
        ["Usage: SPAM CHAN SHOW <#channel>"]
    );
    assert_eq!(
        f.send(3, "SPAM CHAN SHOW #Nope").await,
        ["Channel '#Nope' is not monitored."]
    );
}

/// SC 2076-2109: DEL; the pseudo-user stays in a joinasservice channel, as GNUWorld's bot does.
#[tokio::test]
async fn chan_del_stops_watching() {
    let Some(mut f) = spam_fixture("chan_del_stops_watching").await else {
        return;
    };
    run(&mut f, &["SPAM CHAN ADD #a 0 1"]).await;
    f.sent();
    assert_eq!(
        f.send(1, "SPAM CHAN DEL").await,
        ["Usage: SPAM CHAN DEL <#channel>"]
    );
    assert_eq!(
        f.send(1, "SPAM CHAN DEL #B").await,
        ["Channel '#B' is not monitored."]
    );
    assert_eq!(
        f.send(1, "SPAM CHAN DEL #A").await,
        ["Monitored channel '#a' deleted."]
    );
    assert!(f.sent().is_empty());
    assert!(f.store().spam().monitored.is_empty());
    assert!(f.module_mut().spam.graph.monitored.is_empty());
}

/// SC 2160-2235: every field of SET, its refusals, and a channel enabled again watched again.
#[tokio::test]
async fn chan_set_changes_every_field() {
    let Some(mut f) = spam_fixture("chan_set_changes_every_field").await else {
        return;
    };
    run(&mut f, &["SPAM CHAN ADD #a", "SPAM CHAN ADD #s 0 1"]).await;
    f.sent();
    for (line, reply) in [
        (
            "SPAM CHAN SET #a forcejoin",
            vec!["Monitored channel '#a': forcejoin set to ''."],
        ),
        (
            "SPAM CHAN SET #a",
            vec!["Usage: SPAM CHAN SET <#channel> <field> <value>"],
        ),
        (
            "SPAM CHAN SET #x enabled 1",
            vec!["Channel '#x' is not monitored."],
        ),
        (
            "SPAM CHAN SET #a Name #b",
            vec![
                "Unknown field 'name'. Valid: forcejoin, joinasservice, enabled, secondspyintervalmin",
            ],
        ),
        (
            "SPAM CHAN SET #a secondspyintervalmin -2",
            vec![
                "secondspyintervalmin must be >= 0 (minutes), or 'default' to clear the per-channel override.",
            ],
        ),
        (
            "SPAM CHAN SET #A FORCEJOIN true",
            vec!["Monitored channel '#a': forcejoin set to 'true'."],
        ),
        (
            "SPAM CHAN SET #a joinasservice 1",
            vec!["Monitored channel '#a': joinasservice set to '1'."],
        ),
        (
            "SPAM CHAN SET #a secondspyintervalmin 15",
            vec!["Monitored channel '#a': secondspyintervalmin set to '15'."],
        ),
        (
            "SPAM CHAN SET #a enabled 0",
            vec!["Monitored channel '#a': enabled set to '0'."],
        ),
        (
            "SPAM CHAN SET #s enabled 0",
            vec!["Monitored channel '#s': enabled set to '0'."],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    let a = f.store().spam().monitored[0].clone();
    assert_eq!(
        (
            a.forcejoin,
            a.joinasservice,
            a.enabled,
            a.second_spy_join_interval_min
        ),
        (true, true, false, Some(15))
    );
    assert!(joins(f.sent()).is_empty());
    for (line, reply) in [
        (
            "SPAM CHAN SET #a secondspyintervalmin default",
            vec!["Monitored channel '#a': secondspyintervalmin set to 'default'."],
        ),
        (
            "SPAM CHAN SET #a enabled yes",
            vec!["Monitored channel '#a': enabled set to 'yes'."],
        ),
        // Enabled again, not joinasservice: GNUWorld's warning while there are no spy clients.
        (
            "SPAM CHAN SET #s joinasservice 0",
            vec!["Monitored channel '#s': joinasservice set to '0'."],
        ),
        (
            "SPAM CHAN SET #s enabled 1",
            vec![
                "Warning: no available spy client for #s.",
                "Monitored channel '#s': enabled set to '1'.",
            ],
        ),
        // Already enabled: nothing more.
        (
            "SPAM CHAN SET #a enabled 1",
            vec!["Monitored channel '#a': enabled set to '1'."],
        ),
        (
            "SPAM CHAN SET #a secondspyintervalmin x",
            vec!["Monitored channel '#a': secondspyintervalmin set to 'x'."],
        ),
    ] {
        assert_eq!(f.send(1, line).await, reply, "{line}");
    }
    assert_eq!(joins(f.sent()), ["#a"]);
    let a = f.store().spam().monitored[0].clone();
    assert_eq!((a.enabled, a.second_spy_join_interval_min), (true, Some(0)));
    assert_eq!(
        f.send(1, "SPAM CHAN SET #a secondspyintervalmin -1").await,
        ["Monitored channel '#a': secondspyintervalmin set to '-1'."]
    );
    assert_eq!(
        f.store().spam().monitored[0].second_spy_join_interval_min,
        None
    );
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
}

/// ENABLE, DISABLE, ADDSPY and REMSPY come with the spy clients (phase 6): until then GNUWorld's unknown-verb reply
/// (SC 2339-2345), for any level.
#[tokio::test]
async fn chan_spy_verbs_wait_for_phase_6() {
    let Some(mut f) = spam_fixture("chan_spy_verbs_wait_for_phase_6").await else {
        return;
    };
    run(&mut f, &["SPAM CHAN ADD #a"]).await;
    for verb in ["ENABLE", "E", "disable", "ADDSPY", "AS", "REMSPY", "RS"] {
        assert_eq!(
            f.send(3, &format!("SPAM CHAN {verb} #a x")).await,
            [format!(
                "Unknown verb '{verb}'. Use ADD(A), DEL, LIST(L), SHOW, SET, ENABLE(E), DISABLE, ADDSPY(AS), REMSPY(RS)."
            )],
            "{verb}"
        );
    }
}

/// A deviation (proposed, ledger P58): CHAN ADD and SET refuse a name that does not start with `#` or holds a space,
/// a comma or a control character, where GNUWorld takes any word (and a quoted one would reach the protocol).
#[tokio::test]
async fn chan_add_and_set_refuse_names_that_are_no_channel() {
    let Some(mut f) = spam_fixture("chan_add_and_set_refuse_names_that_are_no_channel").await
    else {
        return;
    };
    for name in [
        "watch",
        r##""#a b""##,
        "#a,#b",
        "\"#a\u{7}\"",
        "\"#a\u{7f}\"",
    ] {
        for line in [
            format!("SPAM CHAN ADD {name}"),
            format!("SPAM CHAN SET {name} enabled 1"),
        ] {
            assert_eq!(
                f.send(1, &line).await,
                ["Invalid channel name."],
                "{line:?}"
            );
        }
    }
    assert!(f.store().spam().monitored.is_empty());
    assert!(f.sent().is_empty());
    assert_eq!(
        f.send(1, "SPAM CHAN ADD #ok").await,
        [
            "Warning: no available spy client for #ok.",
            "Monitored channel '#ok' added with ID 1."
        ]
    );
}
