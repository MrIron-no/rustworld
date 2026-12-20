//! SPAM RULE's links: ADDEVENT, REMEVENT, ADDACTION, REMACTION, ADDCHAN and REMCHAN (`SPAMCommand.cc` 1046-1216,
//! 1294-1385), and the binding shared with RULE ADD's `-action` (GNUWorld's `linkActionToRule`, 212-251).

use super::{find_action, find_event, find_rule, log_failure, lower, relink};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};
use crate::store::NewBinding;
use crate::store::spam::{RuleAction, SpamAction, SpamRule};

/// What binding an action to a rule did.
pub(super) enum Linked {
    /// Bound.
    Done(RuleAction),
    /// The rule binds the action already.
    Already,
    /// The database refused.
    Failed,
}

/// GNUWorld's `linkActionToRule` (`SPAMCommand.cc` 266-305): binds `action` to `rule` with the overrides (a negative
/// duration or delay and an empty reason are none), unless the rule binds it already. The caller relinks.
pub(super) async fn link_action(
    cx: &mut CommandCtx<'_>,
    rule: &SpamRule,
    action: &SpamAction,
    duration: Option<i32>,
    reason: Option<String>,
    delay: Option<i32>,
) -> Linked {
    let bound = cx
        .store
        .spam()
        .rule_actions
        .iter()
        .any(|l| l.rule_id == rule.id && l.action_id == action.id);
    if bound {
        return Linked::Already;
    }
    let new = NewBinding {
        rule_id: rule.id,
        action_id: action.id,
        action_type: action.action_type.clone(),
        duration_override: duration.filter(|d| *d >= 0),
        reason_override: reason.filter(|r| !r.is_empty()),
        delay_override: delay.filter(|d| *d >= 0),
    };
    match cx.store.link_action(&new).await {
        Ok(binding) => Linked::Done(binding),
        Err(e) => {
            log_failure(cx, "RULE ADDACTION", &e);
            Linked::Failed
        }
    }
}

/// The rule `st[3]` and the second word of a link verb, or the reply refusing them: `usage` with fewer than five
/// words, "not found" for an unknown rule.
fn rule_and_word(cx: &CommandCtx<'_>, st: &[String], usage: &str) -> Result<SpamRule, Reply> {
    if st.len() < 5 {
        return Err(vec![usage.to_owned()]);
    }
    find_rule(cx.store.spam(), &st[3]).ok_or_else(|| vec![format!("Rule '{}' not found.", st[3])])
}

/// ADDEVENT `<rule_name> <event_name> [points_override]` (`SPAMCommand.cc` 1046-1078).
pub(super) async fn add_event(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let usage = "Usage: SPAM RULE ADDEVENT <rule_name> <event_name> [points_override]";
    let rule = match rule_and_word(cx, st, usage) {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let Some(event) = find_event(cx.store.spam(), &st[4]) else {
        return vec![format!("Event '{}' not found.", st[4])];
    };
    let po = st.get(5).map_or(-1, |w| atoi_i32(w));
    let stored = (po >= 0).then_some(po);
    if let Err(e) = cx.store.link_event(rule.id, event.id, stored).await {
        log_failure(cx, "RULE ADDEVENT", &e);
        return vec![format!(
            "Failed to link event {} to rule {}.",
            event.id, rule.id
        )];
    }
    relink(cx);
    let suffix = if po >= 0 {
        format!(" (points override: {po})")
    } else {
        String::new()
    };
    vec![format!(
        "Event '{}' linked to rule '{}'{suffix}.",
        event.name, rule.name
    )]
}

/// REMEVENT `<rule_name> <event_name>` (`SPAMCommand.cc` 1080-1125): unlinked whether linked or not, as GNUWorld.
pub(super) async fn rem_event(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let usage = "Usage: SPAM RULE REMEVENT <rule_name> <event_name>";
    let rule = match rule_and_word(cx, st, usage) {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let Some(event) = find_event(cx.store.spam(), &st[4]) else {
        return vec![format!("Event '{}' not found.", st[4])];
    };
    if let Err(e) = cx.store.unlink_event(rule.id, event.id).await {
        log_failure(cx, "RULE REMEVENT", &e);
        return vec![format!(
            "Failed to unlink event {} from rule {}.",
            event.id, rule.id
        )];
    }
    relink(cx);
    vec![format!(
        "Event '{}' unlinked from rule '{}'.",
        event.name, rule.name
    )]
}

/// ADDACTION `<rule_name> <action_name> [dur_override] [reason_override] [delay_override]` (`SPAMCommand.cc`
/// 1110-1151).
pub(super) async fn add_action(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let usage = "Usage: SPAM RULE ADDACTION <rule_name> <action_name> [dur_override] [reason_override] \
                 [delay_override]";
    let rule = match rule_and_word(cx, st, usage) {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let Some(action) = find_action(cx.store.spam(), &st[4]) else {
        return vec![format!("Action '{}' not found.", st[4])];
    };
    let duration = st.get(5).map(|w| atoi_i32(w));
    let reason = st.get(6).cloned();
    let delay = st.get(7).map(|w| atoi_i32(w));
    match link_action(cx, &rule, &action, duration, reason, delay).await {
        Linked::Done(binding) => {
            relink(cx);
            vec![format!(
                "Action '{}' linked to rule '{}' (sra id: {}).",
                action.name, rule.name, binding.id
            )]
        }
        Linked::Already => vec![format!(
            "Action '{}' is already linked to rule '{}'.",
            action.name, rule.name
        )],
        Linked::Failed => vec![format!(
            "Failed to link action {} to rule {}.",
            action.id, rule.id
        )],
    }
}

/// REMACTION `<rule_name> <action_name>` (`SPAMCommand.cc` 1173-1216).
pub(super) async fn rem_action(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let usage = "Usage: SPAM RULE REMACTION <rule_name> <action_name>";
    let rule = match rule_and_word(cx, st, usage) {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let Some(action) = find_action(cx.store.spam(), &st[4]) else {
        return vec![format!("Action '{}' not found.", st[4])];
    };
    let binding = cx
        .store
        .spam()
        .rule_actions
        .iter()
        .find(|l| l.rule_id == rule.id && l.action_id == action.id)
        .map(|l| l.id);
    let Some(binding) = binding else {
        return vec![format!(
            "Action '{}' is not linked to rule '{}'.",
            action.name, rule.name
        )];
    };
    if let Err(e) = cx.store.unlink_action(binding).await {
        log_failure(cx, "RULE REMACTION", &e);
        return vec!["Failed to remove rule-action binding.".to_owned()];
    }
    relink(cx);
    vec![format!(
        "Action '{}' unlinked from rule '{}'.",
        action.name, rule.name
    )]
}

/// ADDCHAN `<rule_name> <#channel>` (`SPAMCommand.cc` 1296-1338): the channel in lower case.
pub(super) async fn add_chan(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let rule = match rule_and_word(cx, st, "Usage: SPAM RULE ADDCHAN <rule_name> <#channel>") {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let chan = lower(&st[4]);
    let listed = cx
        .store
        .spam()
        .rule_channels
        .iter()
        .any(|l| l.rule_id == rule.id && l.channel_name == chan);
    if listed {
        return vec![format!(
            "Channel '{chan}' is already listed for rule '{}'.",
            rule.name
        )];
    }
    if let Err(e) = cx.store.add_rule_channel(rule.id, &chan).await {
        log_failure(cx, "RULE ADDCHAN", &e);
        return vec![format!(
            "Failed to add channel '{chan}' to rule '{}' (duplicate?).",
            rule.name
        )];
    }
    relink(cx);
    vec![format!("Channel '{chan}' added to rule '{}'.", rule.name)]
}

/// REMCHAN `<rule_name> <#channel>` (`SPAMCommand.cc` 1340-1388).
pub(super) async fn rem_chan(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let rule = match rule_and_word(cx, st, "Usage: SPAM RULE REMCHAN <rule_name> <#channel>") {
        Ok(rule) => rule,
        Err(reply) => return reply,
    };
    let chan = lower(&st[4]);
    match cx.store.remove_rule_channel(rule.id, &chan).await {
        Ok(true) => {
            relink(cx);
            vec![format!(
                "Channel '{chan}' removed from rule '{}'.",
                rule.name
            )]
        }
        Ok(false) => vec![format!(
            "Channel '{chan}' was not found in rule '{}'s list.",
            rule.name
        )],
        Err(e) => {
            log_failure(cx, "RULE REMCHAN", &e);
            vec![format!(
                "Failed to remove channel '{chan}' from rule '{}'.",
                rule.name
            )]
        }
    }
}
