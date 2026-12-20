//! SPAM CHAN: LIST, SHOW, ADD, DEL and SET (`SPAMCommand.cc` 1955-2346, GNUWorld's `handleChan`), keyed by the
//! channel's name in lower case.
//!
//! Spy clients come with phase 6. Until then a channel has no spy: LIST and SHOW show `any` and `-` for its spies,
//! a channel that is not `joinasservice` gets GNUWorld's "no available spy client" warning when it is added or
//! enabled, and ENABLE, DISABLE, ADDSPY and REMSPY are answered as an unknown verb. A `joinasservice` channel added
//! or enabled is joined by the pseudo-user at once, as GNUWorld's bot joins it.

use std::collections::BTreeMap;

use super::{READ, WRITE, denied, log_failure, lower, relink, truthy, upper, yes_no};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply, now_ms};
use crate::drone::report::duration_string;
use crate::store::spam::MonitoredChannel;

/// SPAM CHAN `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec![
            "Usage: SPAM CHAN <ADD(A)|DEL|LIST(L)|SHOW|SET|ENABLE(E)|DISABLE|ADDSPY(AS)|REMSPY(RS)> ...".to_owned(),
        ];
    }
    match upper(&st[2]).as_str() {
        "LIST" | "L" => denied(cx, READ).unwrap_or_else(|| list(cx)),
        "SHOW" => denied(cx, READ).unwrap_or_else(|| show(cx, st)),
        "ADD" | "A" => match denied(cx, WRITE) {
            Some(r) => r,
            None => add(cx, st).await,
        },
        "DEL" => match denied(cx, WRITE) {
            Some(r) => r,
            None => del(cx, st).await,
        },
        "SET" => match denied(cx, WRITE) {
            Some(r) => r,
            None => set(cx, st).await,
        },
        // ENABLE (E), DISABLE, ADDSPY (AS) and REMSPY (RS): phase 6, answered as an unknown verb until then.
        _ => vec![format!(
            "Unknown verb '{}'. Use ADD(A), DEL, LIST(L), SHOW, SET, ENABLE(E), DISABLE, ADDSPY(AS), REMSPY(RS).",
            st[2]
        )],
    }
}

/// Whether `name` can be a channel's: `#` first, and no space, comma or control character (a deviation, proposed:
/// GNUWorld takes any word, and a quoted one with a space or comma would reach the protocol).
fn channel_name(name: &str) -> bool {
    name.starts_with('#') && !name.chars().any(|c| c == ' ' || c == ',' || c.is_control())
}

/// The reply refusing a name that is no channel's.
fn invalid_name() -> Reply {
    vec!["Invalid channel name.".to_owned()]
}

/// The monitored channels by lower-case name (GNUWorld's `monitoredChannelsMap`), a later row replacing an earlier
/// one of the same name.
fn monitored(cx: &CommandCtx<'_>) -> BTreeMap<String, MonitoredChannel> {
    cx.store
        .spam()
        .monitored
        .iter()
        .map(|c| (lower(&c.name), c.clone()))
        .collect()
}

/// The monitored channel `name` (any ASCII case).
fn find(cx: &CommandCtx<'_>, name: &str) -> Option<MonitoredChannel> {
    monitored(cx).remove(&lower(name))
}

/// GNUWorld's `Ago` (`dronescan.cc` 4503-4510) of a last fire at `at_ms`.
fn ago(at_ms: i64) -> String {
    duration_string(now_ms().div_euclid(1000) - at_ms.div_euclid(1000))
}

/// When a channel last fired, if it has (GNUWorld's `last_triggered_ts > 0`).
fn last_fired(c: &MonitoredChannel) -> Option<i64> {
    c.last_triggered_at.filter(|at| *at >= 1000)
}

/// LIST (`SPAMCommand.cc` 1965-1996).
fn list(cx: &CommandCtx<'_>) -> Reply {
    let channels = monitored(cx);
    if channels.is_empty() {
        return vec!["No monitored channels defined.".to_owned()];
    }
    let mut out = vec![
        format!("=== Monitored Channels ({}) ===", channels.len()),
        format!(
            "{:<4} {:<32} {:<8} {:<11} {:<7} {:<10} {:<14} {}",
            "ID", "Channel", "ForceJoin", "JoinAsSvc", "Enabled", "SpyClnts", "Live", "LastTrig"
        ),
    ];
    for c in channels.values() {
        let last = last_fired(c).map_or_else(|| "never".to_owned(), ago);
        // No spy clients before phase 6: any spy may cover it, and none is in it.
        out.push(format!(
            "{:<4} {:<32} {:<8} {:<11} {:<7} {:<10} {:<14} {}",
            c.id,
            c.name,
            yes_no(c.forcejoin),
            yes_no(c.joinasservice),
            yes_no(c.enabled),
            "any",
            "-",
            last
        ));
    }
    out.push(format!("--- {} channel(s) ---", channels.len()));
    out
}

/// SHOW `<#channel>` (`SPAMCommand.cc` 1998-2029).
fn show(cx: &CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM CHAN SHOW <#channel>".to_owned()];
    };
    let Some(c) = find(cx, name) else {
        return vec![format!("Channel '{name}' is not monitored.")];
    };
    let mut out = vec![
        format!("ID          : {}", c.id),
        format!("Channel     : {}", c.name),
        format!("ForceJoin   : {}", yes_no(c.forcejoin)),
        format!("JoinAsService: {}", yes_no(c.joinasservice)),
        format!("Enabled     : {}", yes_no(c.enabled)),
        "SpyClients  : any".to_owned(),
        "Live        : -".to_owned(),
    ];
    out.push(match last_fired(&c) {
        Some(at) => format!(
            "LastTriggered: {} ago (rule '{}')",
            ago(at),
            c.last_triggered_rule.as_deref().unwrap_or("")
        ),
        None => "LastTriggered: never".to_owned(),
    });
    out
}

/// What a channel just added or enabled starts with (`SPAMCommand.cc` 2062-2069): the pseudo-user joins a
/// `joinasservice` one; any other would get a spy client (phase 6), and with none GNUWorld's warning.
fn start_watching(cx: &CommandCtx<'_>, c: &MonitoredChannel, out: &mut Reply) {
    if c.joinasservice {
        crate::spam::wire::join_service_channel(cx.ctx, &c.name);
    } else {
        out.push(format!("Warning: no available spy client for {}.", c.name));
    }
}

/// ADD `<#channel> [forcejoin 0|1] [joinasservice 0|1]` (`SPAMCommand.cc` 2031-2074): the name in lower case.
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec![
            "Usage: SPAM CHAN ADD <#channel> [forcejoin 0|1] [joinasservice 0|1]".to_owned(),
        ];
    };
    if !channel_name(name) {
        return invalid_name();
    }
    let name = lower(name);
    if find(cx, &name).is_some() {
        return vec![format!("Channel '{name}' is already monitored.")];
    }
    // Only `1` and `yes` here (SPAMCommand.cc 2049-2050), where SET also takes `true`.
    let flag = |i: usize| st.get(i).is_some_and(|w| w == "1" || w == "yes");
    let new = MonitoredChannel {
        id: 0,
        name: name.clone(),
        forcejoin: flag(4),
        joinasservice: flag(5),
        enabled: true,
        last_triggered_at: None,
        last_triggered_rule: None,
        second_spy_join_interval_min: None,
    };
    let by = cx.user.account.clone();
    let c = match cx.store.insert_monitored(&new, &by).await {
        Ok(c) => c,
        Err(e) => {
            log_failure(cx, "CHAN ADD", &e);
            return vec!["Failed to add monitored channel.".to_owned()];
        }
    };
    relink(cx);
    let mut out = Vec::new();
    start_watching(cx, &c, &mut out);
    out.push(format!(
        "Monitored channel '{name}' added with ID {}.",
        c.id
    ));
    out
}

/// DEL `<#channel>` (`SPAMCommand.cc` 2076-2109). The pseudo-user stays in a `joinasservice` channel, as GNUWorld's
/// bot does; a spy in it would part (phase 6).
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(name) = st.get(3) else {
        return vec!["Usage: SPAM CHAN DEL <#channel>".to_owned()];
    };
    let Some(c) = find(cx, name) else {
        return vec![format!("Channel '{name}' is not monitored.")];
    };
    if let Err(e) = cx.store.delete_monitored(c.id).await {
        log_failure(cx, "CHAN DEL", &e);
        return vec![format!("Failed to delete monitored channel '{}'.", c.name)];
    }
    relink(cx);
    vec![format!("Monitored channel '{}' deleted.", c.name)]
}

/// SET `<#channel> <field> <value>` (`SPAMCommand.cc` 2160-2235).
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM CHAN SET <#channel> <field> <value>".to_owned()];
    }
    if !channel_name(&st[3]) {
        return invalid_name();
    }
    let Some(mut c) = find(cx, &st[3]) else {
        return vec![format!("Channel '{}' is not monitored.", st[3])];
    };
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    let was_enabled = c.enabled;
    match field.as_str() {
        "forcejoin" => c.forcejoin = truthy(&value),
        "joinasservice" => c.joinasservice = truthy(&value),
        "enabled" => c.enabled = truthy(&value),
        "secondspyintervalmin" => {
            if value.is_empty() || value == "default" || value == "-1" {
                c.second_spy_join_interval_min = None;
            } else {
                let v = atoi_i32(&value);
                if v < 0 {
                    return vec![
                        "secondspyintervalmin must be >= 0 (minutes), or 'default' to clear the per-channel override."
                            .to_owned(),
                    ];
                }
                c.second_spy_join_interval_min = Some(v);
            }
        }
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: forcejoin, joinasservice, enabled, secondspyintervalmin"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_monitored(&c, &by).await {
        log_failure(cx, "CHAN SET", &e);
        return vec![format!("Failed to update monitored channel '{}'.", c.name)];
    }
    relink(cx);
    let mut out = Vec::new();
    // Enabled again: watched again (a disabled channel's spy would part: phase 6).
    if field == "enabled" && !was_enabled && c.enabled {
        start_watching(cx, &c, &mut out);
    }
    out.push(format!(
        "Monitored channel '{}': {field} set to '{value}'.",
        c.name
    ));
    out
}
