//! SPAM ACTION: LIST, ADD, DEL and every field of SET, with GNUWorld's texts (`SC` = SPAMCommand.cc).

use super::spam::{run, spam_fixture};

/// SC 1408-1478: ADD with GNUWorld's defaults and its optional words, and LIST word for word.
#[tokio::test]
async fn action_add_and_list_are_gnuworlds() {
    let Some(mut f) = spam_fixture("action_add_and_list_are_gnuworlds").await else {
        return;
    };
    for (line, reply) in [
        (
            "SPAM ACTION ADD g",
            "Usage: SPAM ACTION ADD <name> <type> [duration] [reason] [delay] [prefix_auto]",
        ),
        (
            "SPAM ACTION ADD g BAN",
            "Invalid action type. Use: GLINE, KILL",
        ),
        (
            r#"SPAM ACTION ADD gline_1h gline 3600 "Spam detected" 0"#,
            "Spam action 'gline_1h' added with ID 1.",
        ),
        // GNUWorld's own HELP example: a KILL of duration 0 (HELPCommand.cc 221).
        (
            r#"SPAM ACTION ADD kill_now KILL 0 "Spam" -3 no"#,
            "Spam action 'kill_now' added with ID 2.",
        ),
        // A negative duration is none (sqlSpamAction.cc 82).
        (
            "SPAM ACTION ADD nodur GLINE -1",
            "Spam action 'nodur' added with ID 3.",
        ),
        (
            "SPAM ACTION ADD GLINE_1H KILL",
            "Failed to add spam action (duplicate name?).",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    run(&mut f, &["SPAM ACTION SET kill_now enabled 0"]).await;
    let a = f.store().spam().actions.clone();
    assert_eq!(
        (
            a[0].duration,
            a[0].reason.as_deref(),
            a[0].delay,
            a[0].prefix_auto
        ),
        (Some(3600), Some("Spam detected"), 0, true)
    );
    assert_eq!(
        (
            a[1].duration,
            a[1].reason.as_deref(),
            a[1].delay,
            a[1].prefix_auto
        ),
        (Some(0), Some("Spam"), -3, false)
    );
    assert_eq!((a[2].duration, a[2].reason.as_deref()), (None, None));
    assert_eq!(
        f.send(3, "SPAM ACTION LIST").await,
        [
            "=== Spam Actions (3) ===",
            "[1] gline_1h              Type: GLINE     Dur: 3600    Delay: 0      Enabled: yes  PrefixAuto: yes",
            "     Reason: Spam detected",
            "[2] kill_now              Type: KILL      Dur: 0       Delay: -3     Enabled: no   PrefixAuto: no",
            "     Reason: Spam",
            "[3] nodur                 Type: GLINE     Dur: N/A     Delay: 0      Enabled: yes  PrefixAuto: yes",
            "     Reason: (none)",
            "--- 3 action(s) ---",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM ACTION bogus").await,
        ["Unknown verb 'bogus'. Use ADD(A), DEL(D), LIST(L), SET(S)."]
    );
}

/// SC 1480-1505: DEL takes its bindings along.
#[tokio::test]
async fn action_del_removes_it_and_its_bindings() {
    let Some(mut f) = spam_fixture("action_del_removes_it_and_its_bindings").await else {
        return;
    };
    run(
        &mut f,
        &["SPAM ACTION ADD g GLINE", "SPAM RULE ADD r 5 -action g"],
    )
    .await;
    assert_eq!(
        f.send(1, "SPAM ACTION DEL").await,
        ["Usage: SPAM ACTION DEL <name>"]
    );
    assert_eq!(
        f.send(1, "SPAM ACTION DEL x").await,
        ["Action 'x' not found."]
    );
    assert_eq!(
        f.send(1, "SPAM ACTION D G").await,
        ["Spam action 'g' deleted."]
    );
    assert!(f.store().spam().actions.is_empty() && f.store().spam().rule_actions.is_empty());
    assert!(f.module_mut().spam.graph.rules[&1].actions.is_empty());
}

/// SC 1507-1566: every field of SET and its refusals.
#[tokio::test]
async fn action_set_changes_every_field() {
    let Some(mut f) = spam_fixture("action_set_changes_every_field").await else {
        return;
    };
    run(
        &mut f,
        &["SPAM ACTION ADD g GLINE", "SPAM ACTION ADD k KILL"],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM ACTION SET g",
            "Usage: SPAM ACTION SET <name> <field> <value>",
        ),
        ("SPAM ACTION SET x name y", "Action 'x' not found."),
        (
            "SPAM ACTION SET g Bogus 1",
            "Unknown field 'bogus'. Valid: name, action_type, duration, reason, delay, rand_min, rand_max, enabled, \
             prefix_auto",
        ),
        (
            "SPAM ACTION SET g action_type BAN",
            "Invalid action type. Use: GLINE, KILL",
        ),
        (
            "SPAM ACTION SET g name K",
            "Failed to update action 1 (duplicate name?).",
        ),
        ("SPAM ACTION SET g NAME gl", "Action 1: name set to 'gl'."),
        (
            "SPAM ACTION SET gl action_type kill",
            "Action 1: action_type set to 'kill'.",
        ),
        (
            "SPAM ACTION SET gl duration 0",
            "Action 1: duration set to '0'.",
        ),
        (
            r#"SPAM ACTION SET gl reason "go away""#,
            "Action 1: reason set to 'go away'.",
        ),
        (
            "SPAM ACTION SET gl delay -4",
            "Action 1: delay set to '-4'.",
        ),
        (
            "SPAM ACTION SET gl rand_min 5",
            "Action 1: rand_min set to '5'.",
        ),
        (
            "SPAM ACTION SET gl rand_max 2",
            "Action 1: rand_max set to '2'.",
        ),
        (
            "SPAM ACTION SET gl enabled false",
            "Action 1: enabled set to 'false'.",
        ),
        (
            "SPAM ACTION SET gl prefix_auto 0",
            "Action 1: prefix_auto set to '0'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let a = f.store().spam().actions[0].clone();
    assert_eq!((a.name.as_str(), a.action_type.as_str()), ("gl", "KILL"));
    assert_eq!(
        (a.duration, a.reason.as_deref(), a.delay),
        (Some(0), Some("go away"), -4)
    );
    assert_eq!(
        (a.rand_min, a.rand_max, a.enabled, a.prefix_auto),
        (Some(5), Some(2), false, false)
    );
    for (line, reply) in [
        (
            "SPAM ACTION SET gl duration -1",
            "Action 1: duration set to '-1'.",
        ),
        ("SPAM ACTION SET gl reason", "Action 1: reason set to ''."),
        (
            "SPAM ACTION SET gl rand_min -1",
            "Action 1: rand_min set to '-1'.",
        ),
        (
            "SPAM ACTION SET gl rand_max x",
            "Action 1: rand_max set to 'x'.",
        ),
        (
            "SPAM ACTION SET gl enabled 1",
            "Action 1: enabled set to '1'.",
        ),
        (
            "SPAM ACTION SET gl prefix_auto yes",
            "Action 1: prefix_auto set to 'yes'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let a = f.store().spam().actions[0].clone();
    // Negative values are none (sqlSpamAction.cc 57-61); `x` is atoi's 0.
    assert_eq!(
        (a.duration, a.reason, a.rand_min, a.rand_max),
        (None, None, None, Some(0))
    );
    assert!(a.enabled && a.prefix_auto);
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
}
