//! SPAM EXCLUSION: LIST, ADD, DEL and SET (`SPAMCommand.cc` 1574-1720, GNUWorld's `handleExclusion`), by id.

use super::{READ, WRITE, denied, log_failure, lower, relink, upper};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};

/// GNUWorld's `isValidExclusionType` (`SPAMCommand.cc` 135-137).
fn valid_type(t: &str) -> bool {
    matches!(t, "CHAN" | "NICK" | "IP" | "OPER" | "GATEWAYIP")
}

/// The reply to an invalid type (`SPAMCommand.cc` 1615, 1697).
fn invalid_type() -> Reply {
    vec!["Invalid exclusion type. Use: CHAN, NICK, IP, OPER, GATEWAYIP".to_owned()]
}

/// SPAM EXCLUSION `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec!["Usage: SPAM EXCLUSION <ADD(A)|DEL(D)|LIST(L)|SET(S)> ...".to_owned()];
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

/// LIST (`SPAMCommand.cc` 1583-1601).
fn list(cx: &CommandCtx<'_>) -> Reply {
    let exclusions = &cx.store.spam().exclusions;
    if exclusions.is_empty() {
        return vec!["No spam exclusions defined.".to_owned()];
    }
    let mut out = vec![
        format!("=== Spam Exclusions ({}) ===", exclusions.len()),
        format!("{:<4} {:<9} {}", "ID", "Type", "Value"),
    ];
    for ex in exclusions {
        out.push(format!(
            "{:<4} {:<9} {}",
            ex.id, ex.exclusion_type, ex.value
        ));
    }
    out.push(format!("--- {} exclusion(s) ---", exclusions.len()));
    out
}

/// ADD `<CHAN|NICK|IP|OPER|GATEWAYIP> <value>` (`SPAMCommand.cc` 1603-1634).
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM EXCLUSION ADD <CHAN|NICK|IP|OPER|GATEWAYIP> <value>".to_owned()];
    }
    let exclusion_type = upper(&st[3]);
    if !valid_type(&exclusion_type) {
        return invalid_type();
    }
    let by = cx.user.account.clone();
    match cx
        .store
        .insert_exclusion(&exclusion_type, &st[4], &by)
        .await
    {
        Ok(ex) => {
            relink(cx);
            vec![format!(
                "Exclusion added: {exclusion_type} {} (id: {}).",
                st[4], ex.id
            )]
        }
        Err(e) => {
            log_failure(cx, "EXCLUSION ADD", &e);
            vec!["Failed to add exclusion (duplicate?).".to_owned()]
        }
    }
}

/// DEL `<id>` (`SPAMCommand.cc` 1636-1666).
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(word) = st.get(3) else {
        return vec!["Usage: SPAM EXCLUSION DEL <id>".to_owned()];
    };
    let id = atoi_i32(word);
    if !cx.store.spam().exclusions.iter().any(|e| e.id == id) {
        return vec![format!("Exclusion {id} not found.")];
    }
    if let Err(e) = cx.store.delete_exclusion(id).await {
        log_failure(cx, "EXCLUSION DEL", &e);
        return vec![format!("Failed to delete exclusion {id}.")];
    }
    relink(cx);
    vec![format!("Exclusion {id} deleted.")]
}

/// SET `<id> <field> <value>` (`SPAMCommand.cc` 1668-1717).
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM EXCLUSION SET <id> <field> <value>".to_owned()];
    }
    let id = atoi_i32(&st[3]);
    let Some(mut ex) = cx
        .store
        .spam()
        .exclusions
        .iter()
        .find(|e| e.id == id)
        .cloned()
    else {
        return vec![format!("Exclusion {id} not found.")];
    };
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    match field.as_str() {
        "exclusion_type" => {
            let t = upper(&value);
            if !valid_type(&t) {
                return invalid_type();
            }
            ex.exclusion_type = t;
        }
        "value" => ex.value.clone_from(&value),
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: exclusion_type, value"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_exclusion(&ex, &by).await {
        log_failure(cx, "EXCLUSION SET", &e);
        return vec![format!("Failed to update exclusion {id}.")];
    }
    relink(cx);
    vec![format!("Exclusion {id}: {field} set to '{value}'.")]
}
