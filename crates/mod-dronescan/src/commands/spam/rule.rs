//! SPAM RULE: LIST, SHOW, ADD, DEL and SET (`SPAMCommand.cc` 754-1395, GNUWorld's `handleRule`); the links (ADDEVENT,
//! REMEVENT, ADDACTION, REMACTION, ADDCHAN, REMCHAN) are in [`super::rule_links`].

use super::rule_links::{self, Linked};
use super::{
    READ, Touched, WRITE, action_name, denied, empty_name, event_name, find_action, find_rule,
    log_failure, lower, relink, relink_touching, truthy, upper, yes_no,
};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};
use crate::store::SpamTables;
use crate::store::spam::{RuleAction, SpamRule};

/// SPAM RULE `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec![
            "Usage: SPAM RULE <ADD(A)|DEL(D)|LIST(L)|SHOW|SET|ADDEVENT(AE)|REMEVENT(RE)|ADDACTION(AA)|REMACTION(RA)|\
             ADDCHAN(AC)|REMCHAN(RC)> ..."
                .to_owned(),
        ];
    }
    let verb = upper(&st[2]);
    let level = match verb.as_str() {
        "LIST" | "L" | "SHOW" => READ,
        _ => WRITE,
    };
    let known = matches!(
        verb.as_str(),
        "LIST"
            | "L"
            | "SHOW"
            | "ADD"
            | "A"
            | "DEL"
            | "D"
            | "SET"
            | "ADDEVENT"
            | "AE"
            | "REMEVENT"
            | "RE"
            | "ADDACTION"
            | "AA"
            | "REMACTION"
            | "RA"
            | "ADDCHAN"
            | "AC"
            | "REMCHAN"
            | "RC"
    );
    if !known {
        return vec![format!(
            "Unknown verb '{}'. Use ADD(A), DEL(D), LIST(L), SHOW, SET, ADDEVENT(AE), REMEVENT(RE), ADDACTION(AA), \
             REMACTION(RA), ADDCHAN(AC), REMCHAN(RC).",
            st[2]
        )];
    }
    if let Some(refused) = denied(cx, level) {
        return refused;
    }
    match verb.as_str() {
        "LIST" | "L" => list(cx),
        "SHOW" => show(cx, st),
        "ADD" | "A" => add(cx, st).await,
        "DEL" | "D" => del(cx, st).await,
        "SET" => set(cx, st).await,
        "ADDEVENT" | "AE" => rule_links::add_event(cx, st).await,
        "REMEVENT" | "RE" => rule_links::rem_event(cx, st).await,
        "ADDACTION" | "AA" => rule_links::add_action(cx, st).await,
        "REMACTION" | "RA" => rule_links::rem_action(cx, st).await,
        "ADDCHAN" | "AC" => rule_links::add_chan(cx, st).await,
        _ => rule_links::rem_chan(cx, st).await,
    }
}

/// The id `wait_on_rule_id` names, 0 for none (GNUWorld's sentinel).
fn wait_on(r: &SpamRule) -> i32 {
    r.wait_on_rule_id.filter(|id| *id > 0).unwrap_or(0)
}

/// An override, or `default` (`def` in LIST).
fn or_default(v: Option<i32>, default: &str) -> String {
    v.filter(|v| *v >= 0)
        .map_or_else(|| default.to_owned(), |v| v.to_string())
}

/// The events linked to `rule`, with the points override (`-1`: none), in link order.
fn events_of(t: &SpamTables, rule: i32) -> Vec<(i32, i32)> {
    t.rule_events
        .iter()
        .filter(|l| l.rule_id == rule)
        .map(|l| {
            (
                l.event_id,
                l.points_override.filter(|p| *p >= 0).unwrap_or(-1),
            )
        })
        .collect()
}

/// The bindings of `rule`, in binding order.
fn actions_of(t: &SpamTables, rule: i32) -> Vec<&RuleAction> {
    t.rule_actions
        .iter()
        .filter(|l| l.rule_id == rule)
        .collect()
}

/// The channels of `rule`, as listed.
fn channels_of(t: &SpamTables, rule: i32) -> Vec<&str> {
    t.rule_channels
        .iter()
        .filter(|l| l.rule_id == rule)
        .map(|l| l.channel_name.as_str())
        .collect()
}

/// LIST (`SPAMCommand.cc` 765-848).
fn list(cx: &CommandCtx<'_>) -> Reply {
    let t = cx.store.spam();
    if t.rules.is_empty() {
        return vec!["No spam rules defined.".to_owned()];
    }
    let mut out = vec![format!("=== Spam Rules ({}) ===", t.rules.len())];
    for r in &t.rules {
        let wait = wait_on(r);
        out.push(format!(
            "[{}] {:<25}  Threshold: {:<5}  AllChans: {:<3}  WaitOnRule: {:<4}  PointsPer: {:<8}  Global: {:<3}  \
             Enabled: {:<3}  Silent: {}",
            r.id,
            r.name,
            r.threshold,
            yes_no(r.allchans),
            if wait > 0 { wait.to_string() } else { "none".to_owned() },
            r.points_per,
            yes_no(r.score_globally),
            yes_no(r.enabled),
            yes_no(r.silent)
        ));
        let events = events_of(t, r.id);
        if events.is_empty() {
            out.push("     Events: (none)".to_owned());
        } else {
            let mut line = "     Events:".to_owned();
            for (id, po) in events {
                line.push_str(&format!(" [{id}]{}", event_name(t, id)));
                if po >= 0 {
                    line.push_str(&format!("(pts_ovr:{po})"));
                }
            }
            out.push(line);
        }
        let actions = actions_of(t, r.id);
        if actions.is_empty() {
            out.push("     Actions: (none)".to_owned());
        } else {
            let mut line = "     Actions:".to_owned();
            for ra in actions {
                line.push_str(&format!(
                    " [sra:{}]{}({} dur:{} delay:{})",
                    ra.id,
                    action_name(t, ra.action_id),
                    ra.action_type,
                    or_default(ra.action_duration_override, "def"),
                    or_default(ra.delay_override, "def")
                ));
            }
            out.push(line);
        }
        let channels = channels_of(t, r.id);
        if !channels.is_empty() {
            let label = if r.allchans {
                "     Excl-Chans:"
            } else {
                "     Incl-Chans:"
            };
            let mut line = label.to_owned();
            for c in channels {
                line.push(' ');
                line.push_str(c);
            }
            out.push(line);
        }
    }
    out.push(format!("--- {} rule(s) ---", t.rules.len()));
    out
}

/// SHOW `<name>` (`SPAMCommand.cc` 850-930).
fn show(cx: &CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM RULE SHOW <name>".to_owned()];
    };
    let t = cx.store.spam();
    let Some(r) = find_rule(t, name) else {
        return vec![format!("Rule '{name}' not found.")];
    };
    let wait = wait_on(&r);
    let mut out = vec![
        format!("ID          : {}", r.id),
        format!("Name        : {}", r.name),
        format!("Threshold   : {}", r.threshold),
        format!(
            "WaitOnRule  : {wait}{}",
            if wait > 0 { "" } else { " (none)" }
        ),
        format!("AllChans    : {}", yes_no(r.allchans)),
        format!("PointsPer   : {}", r.points_per),
        format!("Global      : {}", yes_no(r.score_globally)),
        format!("Enabled     : {}", yes_no(r.enabled)),
        format!("Silent      : {}", yes_no(r.silent)),
        format!("ReportSource: {}", r.report_source),
    ];
    let channels = channels_of(t, r.id);
    if !channels.is_empty() {
        out.push(
            if r.allchans {
                "Chan exclusions:"
            } else {
                "Chan inclusions:"
            }
            .to_owned(),
        );
        out.extend(channels.iter().map(|c| format!("  {c}")));
    }
    let events = events_of(t, r.id);
    if events.is_empty() {
        out.push("Events    : (none)".to_owned());
    } else {
        out.push("Events:".to_owned());
        for (id, po) in events {
            let name = event_name(t, id);
            out.push(if po >= 0 {
                format!("  [{id}] {name} (points override: {po})")
            } else {
                format!("  [{id}] {name}")
            });
        }
    }
    let actions = actions_of(t, r.id);
    if actions.is_empty() {
        out.push("Actions   : (none)".to_owned());
    } else {
        out.push("Actions:".to_owned());
        for ra in actions {
            out.push(format!(
                "  [sra:{}] action:{} ({}) type:{} dur:{} reason:{} delay:{}",
                ra.id,
                ra.action_id,
                action_name(t, ra.action_id),
                ra.action_type,
                or_default(ra.action_duration_override, "default"),
                ra.action_reason_override
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .unwrap_or("default"),
                or_default(ra.delay_override, "default")
            ));
        }
    }
    out
}

/// ADD `<name> <threshold> [-action <action_name>]` (`SPAMCommand.cc` 932-1009).
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM RULE ADD <name> <threshold> [-action <action_name>]".to_owned()];
    }
    let mut names = Vec::new();
    let mut pos = 5;
    while pos < st.len() {
        if lower(&st[pos]) != "-action" {
            return vec![format!(
                "Unknown option '{}'. Valid options: -action <action_name>.",
                st[pos]
            )];
        }
        let Some(name) = st.get(pos + 1) else {
            return vec!["-action requires an action name.".to_owned()];
        };
        names.push(name.clone());
        pos += 2;
    }
    let mut actions = Vec::new();
    for name in &names {
        let Some(action) = find_action(cx.store.spam(), name) else {
            return vec![format!("Action '{name}' not found.")];
        };
        actions.push(action);
    }
    let new = SpamRule {
        id: 0,
        name: st[3].clone(),
        description: None,
        threshold: atoi_i32(&st[4]),
        wait_on_rule_id: None,
        allchans: true,
        points_per: "CLIENT".to_owned(),
        score_globally: false,
        enabled: true,
        silent: false,
        report_source: "BOT".to_owned(),
    };
    let by = cx.user.account.clone();
    let rule = match cx.store.insert_rule(&new, &by).await {
        Ok(rule) => rule,
        Err(e) => {
            log_failure(cx, "RULE ADD", &e);
            return vec!["Failed to add spam rule (duplicate name?).".to_owned()];
        }
    };
    let mut out = Vec::new();
    let mut linked = Vec::new();
    for action in &actions {
        match rule_links::link_action(cx, &rule, action, None, None, None).await {
            Linked::Done(_) => linked.push(action.name.clone()),
            Linked::Already => out.push(format!(
                "Warning: failed to link action '{}' (already linked).",
                action.name
            )),
            Linked::Failed => {
                out.push(format!("Warning: failed to link action '{}'.", action.name))
            }
        }
    }
    relink_touching(cx, Touched::Rule(rule.id));
    out.push(format!(
        "Spam rule '{}' added with ID {}.",
        rule.name, rule.id
    ));
    if !linked.is_empty() {
        out.push(format!("Linked to action(s): {}.", linked.join(", ")));
    }
    out
}

/// DEL `<name>` (`SPAMCommand.cc` 1011-1044).
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM RULE DEL <name>".to_owned()];
    };
    let Some(rule) = find_rule(cx.store.spam(), name) else {
        return vec![format!("Rule '{name}' not found.")];
    };
    if let Err(e) = cx.store.delete_rule(rule.id).await {
        log_failure(cx, "RULE DEL", &e);
        return vec![format!("Failed to delete spam rule '{}'.", rule.name)];
    }
    relink(cx);
    vec![format!("Spam rule '{}' deleted.", rule.name)]
}

/// SET `<name> <field> <value>` (`SPAMCommand.cc` 1218-1294).
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM RULE SET <name> <field> <value>".to_owned()];
    }
    let Some(mut rule) = find_rule(cx.store.spam(), &st[3]) else {
        return vec![format!("Rule '{}' not found.", st[3])];
    };
    let id = rule.id;
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    if let Some(refused) = empty_name(&field, &value) {
        return refused;
    }
    let mut clear_channels = false;
    match field.as_str() {
        "name" => rule.name.clone_from(&value),
        "description" => rule.description = Some(value.clone()),
        // Any value, 0 and below too: such a rule fires on every text in scope (dronescan.cc 3165).
        "threshold" => rule.threshold = atoi_i32(&value),
        "wait_on_rule_id" => {
            if value.is_empty() || lower(&value) == "none" {
                rule.wait_on_rule_id = None;
            } else {
                let Some(wait) = find_rule(cx.store.spam(), &value) else {
                    return vec![format!("Rule '{value}' not found.")];
                };
                rule.wait_on_rule_id = Some(wait.id);
            }
        }
        "enabled" => rule.enabled = truthy(&value),
        "points_per" => rule.points_per = upper(&value),
        "score_globally" => rule.score_globally = truthy(&value),
        "allchans" => {
            // Changing allchans clears the channel list (SPAMCommand.cc 1259-1266), even to the same value.
            rule.allchans = truthy(&value);
            clear_channels = true;
        }
        "silent" => rule.silent = truthy(&value),
        "report_source" => {
            let rs = upper(&value);
            if rs != "BOT" && rs != "SPYCLIENT" {
                return vec![format!(
                    "Invalid report_source '{value}'. Valid: BOT, SPYCLIENT"
                )];
            }
            rule.report_source = rs;
        }
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: name, description, threshold, wait_on_rule_id, enabled, points_per, \
                 score_globally, allchans, silent, report_source"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_rule(&rule, &by, clear_channels).await {
        log_failure(cx, "RULE SET", &e);
        let dup = if field == "name" {
            " (duplicate name?)"
        } else {
            ""
        };
        return vec![format!("Failed to update rule {id}{dup}.")];
    }
    relink_touching(cx, Touched::Rule(id));
    vec![format!("Rule {id}: {field} set to '{value}'.")]
}
