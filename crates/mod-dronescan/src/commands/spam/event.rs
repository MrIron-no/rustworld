//! SPAM EVENT: LIST, SHOW, ADD, DEL and SET (`SPAMCommand.cc` 397-750, GNUWorld's `handleEvent`).

use super::{
    READ, Touched, WRITE, denied, empty_name, find_event, find_rule, invalid_target, log_failure,
    lower, parse_target, pattern_error, relink, relink_touching, target_string, truthy, upper,
    yes_no,
};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};
use crate::store::spam::SpamEvent;

/// GNUWorld's `isValidEventType` (`SPAMCommand.cc` 123-131).
const EVENT_TYPES: [&str; 8] = [
    "TEXT",
    "TEXT_REPEAT",
    "ENTROPY_TEXT",
    "ENTROPY_NICK",
    "JOIN_CHANNEL",
    "USERMODE",
    "KICK_MSG",
    "KICK_COUNT",
];

/// `unlimited` for no limit, as LIST and SHOW print `max_occurrence`.
fn max_occ(e: &SpamEvent) -> String {
    e.max_occurrence
        .filter(|m| *m >= 0)
        .map_or_else(|| "unlimited".to_owned(), |m| m.to_string())
}

/// The id `requires_event_id` names, 0 for none (GNUWorld's sentinel).
fn requires(e: &SpamEvent) -> i32 {
    e.requires_event_id.filter(|id| *id > 0).unwrap_or(0)
}

/// A text column, `(none)` when empty.
fn or_none(s: Option<&str>) -> &str {
    s.filter(|s| !s.is_empty()).unwrap_or("(none)")
}

/// SPAM EVENT `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec!["Usage: SPAM EVENT <ADD(A)|DEL(D)|LIST(L)|SHOW|SET> ...".to_owned()];
    }
    match upper(&st[2]).as_str() {
        "LIST" | "L" => denied(cx, READ).unwrap_or_else(|| list(cx)),
        "SHOW" => denied(cx, READ).unwrap_or_else(|| show(cx, st)),
        "ADD" | "A" => match denied(cx, WRITE) {
            Some(r) => r,
            None => add(cx, st).await,
        },
        "DEL" | "D" => match denied(cx, WRITE) {
            Some(r) => r,
            None => del(cx, st).await,
        },
        "SET" => match denied(cx, WRITE) {
            Some(r) => r,
            None => set(cx, st).await,
        },
        _ => vec![format!(
            "Unknown verb '{}'. Use ADD(A), DEL(D), LIST(L), SHOW, SET.",
            st[2]
        )],
    }
}

/// LIST (`SPAMCommand.cc` 406-446).
fn list(cx: &CommandCtx<'_>) -> Reply {
    let events = &cx.store.spam().events;
    if events.is_empty() {
        return vec!["No spam events defined.".to_owned()];
    }
    let mut out = vec![format!("=== Spam Events ({}) ===", events.len())];
    for e in events {
        out.push(format!(
            "[{}] {:<22}  Type: {:<14}  Target: {:<14}  Enabled: {}",
            e.id,
            e.name,
            e.event_type,
            target_string(e.target),
            yes_no(e.enabled)
        ));
        let req = requires(e);
        out.push(format!(
            "     Pts: {:<5}  Expiry: {:<5}s  MaxOcc: {:<10}  ReqEvent: {}",
            e.points,
            e.point_expiry,
            max_occ(e),
            if req > 0 {
                req.to_string()
            } else {
                "none".to_owned()
            }
        ));
        if e.event_type == "TEXT_REPEAT" {
            out.push(format!(
                "     Param: {:<32}  CaseSens: {}",
                or_none(e.param.as_deref()),
                yes_no(e.case_sensitive)
            ));
            out.push(format!(
                "     CrossUser: {:<3}  MinCount: {:<3}  ExclRegex: {}",
                yes_no(e.repeat_crossuser),
                e.repeat_min_count,
                or_none(e.repeat_exclusion_regex.as_deref())
            ));
        } else {
            out.push(format!("     Param: {}", or_none(e.param.as_deref())));
        }
    }
    out.push(format!("--- {} event(s) ---", events.len()));
    out
}

/// SHOW `<name>` (`SPAMCommand.cc` 448-487).
fn show(cx: &CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM EVENT SHOW <name>".to_owned()];
    };
    let Some(e) = find_event(cx.store.spam(), name) else {
        return vec![format!("Event '{name}' not found.")];
    };
    let repeat = e.event_type == "TEXT_REPEAT";
    let mut out = vec![
        format!("ID      : {}", e.id),
        format!("Name    : {}", e.name),
        format!("Type    : {}", e.event_type),
        format!("Param   : {}", e.param.as_deref().unwrap_or("")),
        format!("Target  : {} (mask={})", target_string(e.target), e.target),
    ];
    if repeat {
        out.push(format!("CaseSens: {}", yes_no(e.case_sensitive)));
    }
    let req = requires(&e);
    out.extend([
        format!("Points  : {}  Expiry: {}s", e.points, e.point_expiry),
        format!("MaxOcc  : {}", max_occ(&e)),
        format!(
            "Requires: event {req}{}",
            if req > 0 { "" } else { " (none)" }
        ),
        format!("Enabled : {}", yes_no(e.enabled)),
    ]);
    if repeat {
        out.extend([
            format!("Repeat cross-user   : {}", yes_no(e.repeat_crossuser)),
            format!("Repeat min count    : {}", e.repeat_min_count),
            format!(
                "Repeat excl regex   : {}",
                or_none(e.repeat_exclusion_regex.as_deref())
            ),
        ]);
    }
    out
}

/// ADD `<name> <type> <target> <param> <points> <expiry> [max_occ] [-rule <rule_name>] [-repeat_count <n>]`
/// (`SPAMCommand.cc` 489-621).
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 9 {
        return vec![
            "Usage: SPAM EVENT ADD <name> <type> <target> <param> <points> <expiry> [max_occ] [-rule <rule_name>] \
             [-repeat_count <n>]"
                .to_owned(),
        ];
    }
    let event_type = upper(&st[4]);
    if !EVENT_TYPES.contains(&event_type.as_str()) {
        return vec![format!("Invalid event type: {event_type}")];
    }
    let Some(target) = parse_target(&st[5]) else {
        return invalid_target(&st[5]);
    };
    // [max_occ] is there when the next word does not start with '-'.
    let mut pos = 9;
    let mut max_occurrence = None;
    if st.get(pos).is_some_and(|w| !w.starts_with('-')) {
        max_occurrence = Some(atoi_i32(&st[pos]));
        pos += 1;
    }
    let mut rule_names = Vec::new();
    let mut repeat_count = None;
    while pos < st.len() {
        match lower(&st[pos]).as_str() {
            "-rule" => {
                let Some(name) = st.get(pos + 1) else {
                    return vec!["-rule requires a rule name.".to_owned()];
                };
                rule_names.push(name.clone());
            }
            "-repeat_count" => {
                let Some(n) = st.get(pos + 1) else {
                    return vec!["-repeat_count requires a value.".to_owned()];
                };
                repeat_count = Some(atoi_i32(n));
            }
            _ => {
                return vec![format!(
                    "Unknown option '{}'. Valid options: -rule <rule_name>, -repeat_count <n>.",
                    st[pos]
                )];
            }
        }
        pos += 2;
    }
    let repeat = event_type == "TEXT_REPEAT";
    if repeat && repeat_count.is_none() {
        return vec!["TEXT_REPEAT events require -repeat_count <n>.".to_owned()];
    }
    if !repeat && repeat_count.is_some() {
        return vec!["-repeat_count is only valid for TEXT_REPEAT events.".to_owned()];
    }
    let mut rules = Vec::new();
    for name in &rule_names {
        let Some(rule) = find_rule(cx.store.spam(), name) else {
            return vec![format!("Rule '{name}' not found.")];
        };
        rules.push(rule);
    }
    let param = st[6].clone();
    if event_type == "TEXT"
        && let Some(refused) = pattern_error(&param, false, "Regex")
    {
        return refused;
    }
    let new = SpamEvent {
        id: 0,
        name: st[3].clone(),
        description: None,
        event_type,
        param: Some(param),
        target,
        case_sensitive: true,
        points: atoi_i32(&st[7]),
        point_expiry: atoi_i32(&st[8]),
        // A negative limit is GNUWorld's "unlimited", written as NULL (sqlSpamEvent.cc 105).
        max_occurrence: max_occurrence.filter(|m| *m >= 0),
        requires_event_id: None,
        enabled: true,
        repeat_crossuser: false,
        repeat_min_count: repeat_count.unwrap_or(2),
        repeat_exclusion_regex: None,
    };
    let by = cx.user.account.clone();
    let event = match cx.store.insert_event(&new, &by).await {
        Ok(event) => event,
        Err(e) => {
            log_failure(cx, "EVENT ADD", &e);
            return vec!["Failed to add spam event (duplicate name?).".to_owned()];
        }
    };
    let mut out = Vec::new();
    let mut linked = Vec::new();
    for rule in &rules {
        match cx.store.link_event(rule.id, event.id, None).await {
            Ok(()) => linked.push(rule.name.clone()),
            Err(e) => {
                log_failure(cx, "EVENT ADD -rule", &e);
                out.push(format!(
                    "Warning: failed to link event to rule '{}'.",
                    rule.name
                ));
            }
        }
    }
    relink_touching(cx, Touched::Event(event.id));
    out.push(format!(
        "Spam event '{}' added with ID {} (target: {}).",
        event.name,
        event.id,
        target_string(event.target)
    ));
    if !linked.is_empty() {
        out.push(format!("Linked to rule(s): {}.", linked.join(", ")));
    }
    out
}

/// DEL `<name>` (`SPAMCommand.cc` 623-649).
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM EVENT DEL <name>".to_owned()];
    };
    let Some(event) = find_event(cx.store.spam(), name) else {
        return vec![format!("Event '{name}' not found.")];
    };
    if let Err(e) = cx.store.delete_event(event.id).await {
        log_failure(cx, "EVENT DEL", &e);
        return vec![format!("Failed to delete spam event '{}'.", event.name)];
    }
    relink(cx);
    vec![format!("Spam event '{}' deleted.", event.name)]
}

/// SET `<name> <field> <value>` (`SPAMCommand.cc` 651-745).
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM EVENT SET <name> <field> <value>".to_owned()];
    }
    let Some(mut ev) = find_event(cx.store.spam(), &st[3]) else {
        return vec![format!("Event '{}' not found.", st[3])];
    };
    let id = ev.id;
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    if let Some(refused) = empty_name(&field, &value) {
        return refused;
    }
    match field.as_str() {
        "name" => ev.name.clone_from(&value),
        "description" => ev.description = Some(value.clone()),
        "param" => {
            if ev.event_type == "TEXT"
                && !value.is_empty()
                && let Some(refused) = pattern_error(&value, false, "Regex")
            {
                return refused;
            }
            ev.param = Some(value.clone());
        }
        "target" => match parse_target(&value) {
            Some(mask) => ev.target = mask,
            None => return invalid_target(&value),
        },
        "case_sensitive" => {
            if ev.event_type != "TEXT_REPEAT" {
                return vec![
                    "case_sensitive only affects TEXT_REPEAT dedup matching. For TEXT event regex matching, prefix \
                     your pattern with '(?i)' instead to make it case-insensitive."
                        .to_owned(),
                ];
            }
            ev.case_sensitive = truthy(&value);
        }
        "points" => ev.points = atoi_i32(&value),
        "point_expiry" => ev.point_expiry = atoi_i32(&value),
        // A negative limit is written as NULL, GNUWorld's "unlimited" (sqlSpamEvent.cc 71).
        "max_occurrence" => ev.max_occurrence = Some(atoi_i32(&value)).filter(|m| *m >= 0),
        "requires_event_id" => {
            if value.is_empty() || lower(&value) == "none" {
                ev.requires_event_id = None;
            } else {
                let Some(required) = find_event(cx.store.spam(), &value) else {
                    return vec![format!("Event '{value}' not found.")];
                };
                ev.requires_event_id = Some(required.id);
            }
        }
        "enabled" => ev.enabled = truthy(&value),
        "repeat_crossuser" => ev.repeat_crossuser = truthy(&value),
        "repeat_min_count" => ev.repeat_min_count = atoi_i32(&value),
        "repeat_exclusion_regex" => {
            if ev.event_type == "TEXT_REPEAT"
                && !value.is_empty()
                && let Some(refused) = pattern_error(&value, !ev.case_sensitive, "Exclusion regex")
            {
                return refused;
            }
            ev.repeat_exclusion_regex = Some(value.clone()).filter(|v| !v.is_empty());
        }
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: name, description, param, target, case_sensitive, points, \
                 point_expiry, max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, \
                 repeat_exclusion_regex"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_event(&ev, &by).await {
        log_failure(cx, "EVENT SET", &e);
        let dup = if field == "name" {
            " (duplicate name?)"
        } else {
            ""
        };
        return vec![format!("Failed to update event {id}{dup}.")];
    }
    relink_touching(cx, Touched::Event(id));
    vec![format!("Event {id}: {field} set to '{value}'.")]
}
