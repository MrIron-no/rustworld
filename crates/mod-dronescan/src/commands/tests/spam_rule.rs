//! SPAM RULE: LIST, SHOW, ADD, DEL, every field of SET, and the links (ADDEVENT, REMEVENT, ADDACTION, REMACTION,
//! ADDCHAN, REMCHAN), with GNUWorld's texts (`SC` = SPAMCommand.cc).

use super::spam::{run, spam_fixture};

/// A rule with two events, two actions and two channels, and a second rule.
const GRAPH: &[&str] = &[
    "SPAM EVENT ADD pill TEXT chan x 1 60",
    "SPAM EVENT ADD rep TEXT_REPEAT chan . 1 60 -repeat_count 2",
    "SPAM ACTION ADD g GLINE",
    r#"SPAM ACTION ADD k KILL 0 "Spam" 0"#,
    "SPAM RULE ADD anti 50 -action g",
    "SPAM RULE ADDEVENT anti pill",
    "SPAM RULE ADDEVENT anti rep 20",
    "SPAM RULE ADDACTION anti k 0 x 5",
    "SPAM RULE ADDCHAN anti #Watch",
    "SPAM RULE ADDCHAN anti #b",
    "SPAM RULE ADD two -5",
    "SPAM RULE SET two allchans 0",
    "SPAM RULE SET two wait_on_rule_id ANTI",
    "SPAM RULE SET two points_per ip",
    "SPAM RULE SET two score_globally yes",
    "SPAM RULE SET two enabled 0",
    "SPAM RULE SET two silent true",
    "SPAM RULE SET two report_source spyclient",
    "SPAM RULE ADDCHAN two #x",
];

/// SC 765-848 and 850-930: LIST and SHOW word for word; channels in the order added (GNUWorld's push_back).
#[tokio::test]
async fn rule_list_and_show_are_gnuworlds() {
    let Some(mut f) = spam_fixture("rule_list_and_show_are_gnuworlds").await else {
        return;
    };
    run(&mut f, GRAPH).await;
    assert_eq!(
        f.send(3, "SPAM RULE LIST").await,
        [
            "=== Spam Rules (2) ===",
            "[1] anti                       Threshold: 50     AllChans: yes  WaitOnRule: none  PointsPer: CLIENT    \
             Global: no   Enabled: yes  Silent: no",
            "     Events: [1]pill [2]rep(pts_ovr:20)",
            "     Actions: [sra:1]g(GLINE dur:def delay:def) [sra:2]k(KILL dur:0 delay:5)",
            "     Excl-Chans: #watch #b",
            "[2] two                        Threshold: -5     AllChans: no   WaitOnRule: 1     PointsPer: IP        \
             Global: yes  Enabled: no   Silent: yes",
            "     Events: (none)",
            "     Actions: (none)",
            "     Incl-Chans: #x",
            "--- 2 rule(s) ---",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM RULE SHOW Anti").await,
        [
            "ID          : 1",
            "Name        : anti",
            "Threshold   : 50",
            "WaitOnRule  : 0 (none)",
            "AllChans    : yes",
            "PointsPer   : CLIENT",
            "Global      : no",
            "Enabled     : yes",
            "Silent      : no",
            "ReportSource: BOT",
            "Chan exclusions:",
            "  #watch",
            "  #b",
            "Events:",
            "  [1] pill",
            "  [2] rep (points override: 20)",
            "Actions:",
            "  [sra:1] action:1 (g) type:GLINE dur:default reason:default delay:default",
            "  [sra:2] action:2 (k) type:KILL dur:0 reason:x delay:5",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM RULE SHOW two").await,
        [
            "ID          : 2",
            "Name        : two",
            "Threshold   : -5",
            "WaitOnRule  : 1",
            "AllChans    : no",
            "PointsPer   : IP",
            "Global      : yes",
            "Enabled     : no",
            "Silent      : yes",
            "ReportSource: SPYCLIENT",
            "Chan inclusions:",
            "  #x",
            "Events    : (none)",
            "Actions   : (none)",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM RULE SHOW").await,
        ["Usage: SPAM RULE SHOW <name>"]
    );
    assert_eq!(f.send(3, "SPAM RULE SHOW x").await, ["Rule 'x' not found."]);
    assert_eq!(
        f.send(3, "SPAM RULE bogus").await,
        [
            "Unknown verb 'bogus'. Use ADD(A), DEL(D), LIST(L), SHOW, SET, ADDEVENT(AE), REMEVENT(RE), \
          ADDACTION(AA), REMACTION(RA), ADDCHAN(AC), REMCHAN(RC)."
        ]
    );
}

/// SC 932-1009: ADD's refusals, its `-action` links and its warnings.
#[tokio::test]
async fn rule_add_links_its_actions() {
    let Some(mut f) = spam_fixture("rule_add_links_its_actions").await else {
        return;
    };
    run(
        &mut f,
        &["SPAM ACTION ADD g GLINE", "SPAM ACTION ADD k KILL"],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM RULE ADD r",
            "Usage: SPAM RULE ADD <name> <threshold> [-action <action_name>]",
        ),
        (
            "SPAM RULE ADD r 5 g",
            "Unknown option 'g'. Valid options: -action <action_name>.",
        ),
        (
            "SPAM RULE ADD r 5 -action",
            "-action requires an action name.",
        ),
        (
            "SPAM RULE ADD r 5 -action g -action nope",
            "Action 'nope' not found.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert!(f.store().spam().rules.is_empty());
    assert_eq!(
        f.send(1, "SPAM RULE ADD r 7x -ACTION G -action k -action g")
            .await,
        [
            "Warning: failed to link action 'g' (already linked).",
            "Spam rule 'r' added with ID 1.",
            "Linked to action(s): g, k.",
        ]
    );
    let r = f.store().spam().rules[0].clone();
    assert_eq!(
        (
            r.threshold,
            r.allchans,
            r.points_per.as_str(),
            r.enabled,
            r.silent,
            r.report_source.as_str()
        ),
        (7, true, "CLIENT", true, false, "BOT")
    );
    assert_eq!(f.store().spam().rule_actions.len(), 2);
    assert_eq!(f.module_mut().spam.graph.rules[&1].actions.len(), 2);
    assert_eq!(
        f.send(1, "SPAM RULE ADD R 1").await,
        ["Failed to add spam rule (duplicate name?)."]
    );
}

/// SC 1011-1044: DEL takes its links and the references to it along.
#[tokio::test]
async fn rule_del_removes_it_and_its_links() {
    let Some(mut f) = spam_fixture("rule_del_removes_it_and_its_links").await else {
        return;
    };
    run(&mut f, GRAPH).await;
    assert_eq!(
        f.send(1, "SPAM RULE DEL").await,
        ["Usage: SPAM RULE DEL <name>"]
    );
    assert_eq!(f.send(1, "SPAM RULE DEL x").await, ["Rule 'x' not found."]);
    assert_eq!(
        f.send(1, "SPAM RULE DEL ANTI").await,
        ["Spam rule 'anti' deleted."]
    );
    let t = f.store().spam();
    assert_eq!(t.rules.len(), 1);
    assert_eq!(t.rules[0].wait_on_rule_id, None);
    assert!(t.rule_events.is_empty() && t.rule_actions.is_empty());
    assert_eq!(t.rule_channels.len(), 1);
    assert!(f.module_mut().spam.graph.events[&1].rules.is_empty());
}

/// SC 1218-1294: SET's refusals.
#[tokio::test]
async fn rule_set_refuses_as_gnuworld() {
    let Some(mut f) = spam_fixture("rule_set_refuses_as_gnuworld").await else {
        return;
    };
    run(&mut f, &["SPAM RULE ADD r 5", "SPAM RULE ADD s 5"]).await;
    for (line, reply) in [
        (
            "SPAM RULE SET r",
            "Usage: SPAM RULE SET <name> <field> <value>",
        ),
        ("SPAM RULE SET x name y", "Rule 'x' not found."),
        (
            "SPAM RULE SET r Bogus 1",
            "Unknown field 'bogus'. Valid: name, description, threshold, wait_on_rule_id, enabled, points_per, \
             score_globally, allchans, silent, report_source",
        ),
        (
            "SPAM RULE SET r wait_on_rule_id nope",
            "Rule 'nope' not found.",
        ),
        (
            "SPAM RULE SET r report_source Spy",
            "Invalid report_source 'Spy'. Valid: BOT, SPYCLIENT",
        ),
        (
            "SPAM RULE SET r name S",
            "Failed to update rule 1 (duplicate name?).",
        ),
        // The schema takes CLIENT and IP only, where GNUWorld's takes any word (a proposed deviation).
        (
            "SPAM RULE SET r points_per nick",
            "Failed to update rule 1.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert_eq!(f.store().spam().rules[0].points_per, "CLIENT");
}

/// SC 1236-1281: every field of SET; a threshold of 0 or below is taken, as GNUWorld takes it, and fires on any
/// text in scope (dronescan.cc 3165); allchans empties the channel list.
#[tokio::test]
async fn rule_set_changes_every_field() {
    let Some(mut f) = spam_fixture("rule_set_changes_every_field").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM RULE ADD r 5",
            "SPAM RULE ADD w 5",
            "SPAM RULE ADDCHAN r #a",
        ],
    )
    .await;
    for (line, reply) in [
        ("SPAM RULE SET r NAME rule", "Rule 1: name set to 'rule'."),
        (
            r#"SPAM RULE SET rule description "a rule""#,
            "Rule 1: description set to 'a rule'.",
        ),
        (
            "SPAM RULE SET rule threshold 0",
            "Rule 1: threshold set to '0'.",
        ),
        (
            "SPAM RULE SET rule wait_on_rule_id W",
            "Rule 1: wait_on_rule_id set to 'W'.",
        ),
        (
            "SPAM RULE SET rule enabled no",
            "Rule 1: enabled set to 'no'.",
        ),
        (
            "SPAM RULE SET rule points_per ip",
            "Rule 1: points_per set to 'ip'.",
        ),
        (
            "SPAM RULE SET rule score_globally 1",
            "Rule 1: score_globally set to '1'.",
        ),
        (
            "SPAM RULE SET rule allchans 1",
            "Rule 1: allchans set to '1'.",
        ),
        (
            "SPAM RULE SET rule silent yes",
            "Rule 1: silent set to 'yes'.",
        ),
        (
            "SPAM RULE SET rule report_source SpyClient",
            "Rule 1: report_source set to 'SpyClient'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let r = f.store().spam().rules[0].clone();
    assert_eq!(
        (r.name.as_str(), r.description.as_deref()),
        ("rule", Some("a rule"))
    );
    assert_eq!(
        (r.threshold, r.wait_on_rule_id, r.enabled),
        (0, Some(2), false)
    );
    assert_eq!(
        (r.points_per.as_str(), r.score_globally, r.allchans),
        ("IP", true, true)
    );
    assert_eq!((r.silent, r.report_source.as_str()), (true, "SPYCLIENT"));
    // allchans to the same value still empties the list (SC 1259-1266).
    assert!(f.store().spam().rule_channels.is_empty());
    for (line, reply) in [
        (
            "SPAM RULE SET rule threshold -5",
            "Rule 1: threshold set to '-5'.",
        ),
        (
            "SPAM RULE SET rule wait_on_rule_id",
            "Rule 1: wait_on_rule_id set to ''.",
        ),
        (
            "SPAM RULE SET rule enabled 1",
            "Rule 1: enabled set to '1'.",
        ),
        (
            "SPAM RULE SET rule points_per Client",
            "Rule 1: points_per set to 'Client'.",
        ),
        (
            "SPAM RULE SET rule allchans 0",
            "Rule 1: allchans set to '0'.",
        ),
        (
            "SPAM RULE SET rule report_source bot",
            "Rule 1: report_source set to 'bot'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let r = f.store().spam().rules[0].clone();
    assert_eq!(
        (r.threshold, r.wait_on_rule_id, r.enabled),
        (-5, None, true)
    );
    assert_eq!(
        (r.points_per.as_str(), r.allchans, r.report_source.as_str()),
        ("CLIENT", false, "BOT")
    );
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
}

/// SC 1046-1125: ADDEVENT with and without a points override, its refusals, and REMEVENT (unlinked whether linked
/// or not, SC 1100-1123).
#[tokio::test]
async fn rule_addevent_and_remevent() {
    let Some(mut f) = spam_fixture("rule_addevent_and_remevent").await else {
        return;
    };
    run(
        &mut f,
        &["SPAM RULE ADD r 5", "SPAM EVENT ADD e TEXT chan x 1 60"],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM RULE ADDEVENT r",
            "Usage: SPAM RULE ADDEVENT <rule_name> <event_name> [points_override]",
        ),
        ("SPAM RULE ADDEVENT x e", "Rule 'x' not found."),
        ("SPAM RULE ADDEVENT r x", "Event 'x' not found."),
        (
            "SPAM RULE ADDEVENT R E 4",
            "Event 'e' linked to rule 'r' (points override: 4).",
        ),
        (
            "SPAM RULE ADDEVENT r e",
            "Failed to link event 1 to rule 1.",
        ),
        (
            "SPAM RULE REMEVENT r",
            "Usage: SPAM RULE REMEVENT <rule_name> <event_name>",
        ),
        ("SPAM RULE REMEVENT x e", "Rule 'x' not found."),
        ("SPAM RULE REMEVENT r x", "Event 'x' not found."),
        (
            "SPAM RULE REMEVENT r e",
            "Event 'e' unlinked from rule 'r'.",
        ),
        (
            "SPAM RULE REMEVENT r e",
            "Event 'e' unlinked from rule 'r'.",
        ),
        // A negative override is none (SC 250).
        ("SPAM RULE ADDEVENT r e -2", "Event 'e' linked to rule 'r'."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert_eq!(f.store().spam().rule_events[0].points_override, None);
    assert_eq!(f.module_mut().spam.graph.rules[&1].events, [(1, -1)]);
}

/// SC 1127-1216: ADDACTION with its overrides, a second binding of the same action refused, and REMACTION.
#[tokio::test]
async fn rule_addaction_and_remaction() {
    let Some(mut f) = spam_fixture("rule_addaction_and_remaction").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM RULE ADD r 5",
            "SPAM ACTION ADD g GLINE",
            "SPAM ACTION ADD k KILL",
        ],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM RULE ADDACTION r",
            "Usage: SPAM RULE ADDACTION <rule_name> <action_name> [dur_override] [reason_override] [delay_override]",
        ),
        ("SPAM RULE ADDACTION x g", "Rule 'x' not found."),
        ("SPAM RULE ADDACTION r x", "Action 'x' not found."),
        (
            r#"SPAM RULE ADDACTION r G 60 "go away" 9"#,
            "Action 'g' linked to rule 'r' (sra id: 1).",
        ),
        (
            "SPAM RULE ADDACTION r g",
            "Action 'g' is already linked to rule 'r'.",
        ),
        (
            "SPAM RULE ADDACTION r k -1 \"\" -1",
            "Action 'k' linked to rule 'r' (sra id: 2).",
        ),
        (
            "SPAM RULE REMACTION r",
            "Usage: SPAM RULE REMACTION <rule_name> <action_name>",
        ),
        ("SPAM RULE REMACTION x g", "Rule 'x' not found."),
        ("SPAM RULE REMACTION r x", "Action 'x' not found."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let ra = f.store().spam().rule_actions.clone();
    assert_eq!(
        (
            ra[0].action_type.as_str(),
            ra[0].action_duration_override,
            ra[0].action_reason_override.as_deref(),
            ra[0].delay_override
        ),
        ("GLINE", Some(60), Some("go away"), Some(9))
    );
    assert_eq!(
        (
            ra[1].action_type.as_str(),
            ra[1].action_duration_override,
            ra[1].action_reason_override.as_deref(),
            ra[1].delay_override
        ),
        // `""` is no word (StringTokenizer drops empty ones), so `-1` is the reason; the negative duration is none.
        ("KILL", None, Some("-1"), None)
    );
    assert_eq!(
        f.send(1, "SPAM RULE REMACTION r g").await,
        ["Action 'g' unlinked from rule 'r'."]
    );
    assert_eq!(
        f.send(1, "SPAM RULE REMACTION r g").await,
        ["Action 'g' is not linked to rule 'r'."]
    );
    assert_eq!(f.module_mut().spam.graph.rules[&1].actions.len(), 1);
    // A binding keeps the type it copied when the action's changes (SC 289: action_type is the binding's).
    run(&mut f, &["SPAM ACTION SET k action_type gline"]).await;
    assert_eq!(f.store().spam().rule_actions[0].action_type, "KILL");
}

/// SC 1296-1388: ADDCHAN and REMCHAN, the channel in lower case.
#[tokio::test]
async fn rule_addchan_and_remchan() {
    let Some(mut f) = spam_fixture("rule_addchan_and_remchan").await else {
        return;
    };
    run(&mut f, &["SPAM RULE ADD r 5"]).await;
    for (line, reply) in [
        (
            "SPAM RULE ADDCHAN r",
            "Usage: SPAM RULE ADDCHAN <rule_name> <#channel>",
        ),
        ("SPAM RULE ADDCHAN x #a", "Rule 'x' not found."),
        (
            "SPAM RULE ADDCHAN r #Spam",
            "Channel '#spam' added to rule 'r'.",
        ),
        (
            "SPAM RULE ADDCHAN R #SPAM",
            "Channel '#spam' is already listed for rule 'r'.",
        ),
        (
            "SPAM RULE REMCHAN r",
            "Usage: SPAM RULE REMCHAN <rule_name> <#channel>",
        ),
        ("SPAM RULE REMCHAN x #a", "Rule 'x' not found."),
        (
            "SPAM RULE REMCHAN r #other",
            "Channel '#other' was not found in rule 'r's list.",
        ),
        (
            "SPAM RULE REMCHAN r #SPAM",
            "Channel '#spam' removed from rule 'r'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert!(f.store().spam().rule_channels.is_empty());
}
