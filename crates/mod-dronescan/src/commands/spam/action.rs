//! SPAM ACTION: LIST, ADD, DEL and SET (`SPAMCommand.cc` 1399-1569, GNUWorld's `handleAction`). There is no SHOW;
//! `S` is SET.

use super::{
    READ, WRITE, denied, empty_name, find_action, log_failure, lower, relink, truthy, upper, yes_no,
};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};
use crate::store::spam::SpamAction;

/// GNUWorld's `isValidActionType` (`SPAMCommand.cc` 133).
fn valid_type(t: &str) -> bool {
    t == "GLINE" || t == "KILL"
}

/// The reply to an invalid type (`SPAMCommand.cc` 1448, 1530).
fn invalid_type() -> Reply {
    vec!["Invalid action type. Use: GLINE, KILL".to_owned()]
}

/// A duration as GNUWorld's sqlSpamAction writes it: a negative one is NULL (`sqlSpamAction.cc` 57).
fn stored(v: i32) -> Option<i32> {
    (v >= 0).then_some(v)
}

/// SPAM ACTION `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec!["Usage: SPAM ACTION <ADD(A)|DEL(D)|LIST(L)|SET(S)> ...".to_owned()];
    }
    match upper(&st[2]).as_str() {
        "LIST" | "L" => denied(cx, READ).unwrap_or_else(|| list(cx)),
        "ADD" | "A" => match denied(cx, WRITE) {
            Some(r) => r,
            None => add(cx, st).await,
        },
        "DEL" | "D" => match denied(cx, WRITE) {
            Some(r) => r,
            None => del(cx, st).await,
        },
        "SET" | "S" => match denied(cx, WRITE) {
            Some(r) => r,
            None => set(cx, st).await,
        },
        _ => vec![format!(
            "Unknown verb '{}'. Use ADD(A), DEL(D), LIST(L), SET(S).",
            st[2]
        )],
    }
}

/// LIST (`SPAMCommand.cc` 1408-1433).
fn list(cx: &CommandCtx<'_>) -> Reply {
    let actions = &cx.store.spam().actions;
    if actions.is_empty() {
        return vec!["No spam actions defined.".to_owned()];
    }
    let mut out = vec![format!("=== Spam Actions ({}) ===", actions.len())];
    for a in actions {
        let dur = a
            .duration
            .filter(|d| *d >= 0)
            .map_or_else(|| "N/A".to_owned(), |d| d.to_string());
        out.push(format!(
            "[{}] {:<20}  Type: {:<8}  Dur: {:<6}  Delay: {:<5}  Enabled: {:<3}  PrefixAuto: {}",
            a.id,
            a.name,
            a.action_type,
            dur,
            a.delay,
            yes_no(a.enabled),
            yes_no(a.prefix_auto)
        ));
        out.push(format!(
            "     Reason: {}",
            a.reason
                .as_deref()
                .filter(|r| !r.is_empty())
                .unwrap_or("(none)")
        ));
    }
    out.push(format!("--- {} action(s) ---", actions.len()));
    out
}

/// ADD `<name> <type> [duration] [reason] [delay] [prefix_auto]` (`SPAMCommand.cc` 1435-1478).
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec![
            "Usage: SPAM ACTION ADD <name> <type> [duration] [reason] [delay] [prefix_auto]"
                .to_owned(),
        ];
    }
    let action_type = upper(&st[4]);
    if !valid_type(&action_type) {
        return invalid_type();
    }
    let new = SpamAction {
        id: 0,
        name: st[3].clone(),
        action_type,
        duration: st.get(5).map_or(Some(3600), |w| stored(atoi_i32(w))),
        reason: st.get(6).cloned().filter(|r| !r.is_empty()),
        delay: st.get(7).map_or(0, |w| atoi_i32(w)),
        rand_min: None,
        rand_max: None,
        enabled: true,
        prefix_auto: st.get(8).is_none_or(|w| truthy(w)),
    };
    let by = cx.user.account.clone();
    match cx.store.insert_action(&new, &by).await {
        Ok(action) => {
            relink(cx);
            vec![format!(
                "Spam action '{}' added with ID {}.",
                action.name, action.id
            )]
        }
        Err(e) => {
            log_failure(cx, "ACTION ADD", &e);
            vec!["Failed to add spam action (duplicate name?).".to_owned()]
        }
    }
}

/// DEL `<name>` (`SPAMCommand.cc` 1480-1505).
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM ACTION DEL <name>".to_owned()];
    };
    let Some(action) = find_action(cx.store.spam(), name) else {
        return vec![format!("Action '{name}' not found.")];
    };
    if let Err(e) = cx.store.delete_action(action.id).await {
        log_failure(cx, "ACTION DEL", &e);
        return vec![format!("Failed to delete spam action '{}'.", action.name)];
    }
    relink(cx);
    vec![format!("Spam action '{}' deleted.", action.name)]
}

/// SET `<name> <field> <value>` (`SPAMCommand.cc` 1507-1566).
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM ACTION SET <name> <field> <value>".to_owned()];
    }
    let Some(mut a) = find_action(cx.store.spam(), &st[3]) else {
        return vec![format!("Action '{}' not found.", st[3])];
    };
    let id = a.id;
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    if let Some(refused) = empty_name(&field, &value) {
        return refused;
    }
    match field.as_str() {
        "name" => a.name.clone_from(&value),
        "action_type" => {
            let t = upper(&value);
            if !valid_type(&t) {
                return invalid_type();
            }
            a.action_type = t;
        }
        "duration" => a.duration = stored(atoi_i32(&value)),
        "reason" => a.reason = Some(value.clone()).filter(|r| !r.is_empty()),
        "delay" => a.delay = atoi_i32(&value),
        "rand_min" => a.rand_min = stored(atoi_i32(&value)),
        "rand_max" => a.rand_max = stored(atoi_i32(&value)),
        "enabled" => a.enabled = truthy(&value),
        "prefix_auto" => a.prefix_auto = truthy(&value),
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: name, action_type, duration, reason, delay, rand_min, rand_max, \
                 enabled, prefix_auto"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_action(&a, &by).await {
        log_failure(cx, "ACTION SET", &e);
        let dup = if field == "name" {
            " (duplicate name?)"
        } else {
            ""
        };
        return vec![format!("Failed to update action {id}{dup}.")];
    }
    relink(cx);
    vec![format!("Action {id}: {field} set to '{value}'.")]
}
