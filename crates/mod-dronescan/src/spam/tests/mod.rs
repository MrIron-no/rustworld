//! The spam engine's tests: the graph and patterns ([`graph`]), scoring and rules ([`engine`]), repeats
//! ([`repeat`]), the fire and its `[S]` line ([`report`]), the golden scenario transcribed from GNUWorld
//! ([`golden`]), the wiring through `handle` ([`wire`]), and the database ([`store`]).
//!
//! Tables are built by hand here with GNUWorld's column defaults (`doc/dronescan.sql`); the database tests seed them
//! with SQL.

mod engine;
mod golden;
mod graph;
mod observe;
mod repeat;
mod report;
mod store;
mod wire;

use rustworld_mesh::SessionId;

use super::score::Actor;
use super::*;
use crate::store::spam::{
    MonitoredChannel, RuleAction, RuleChannel, RuleEvent, SpamAction, SpamEvent, SpamExclusion,
    SpamRule,
};

/// A `TEXT` event `name` with id `id` on `pattern`, for `target`, worth `points` for `expiry` seconds.
pub(super) fn text_event(
    id: i32,
    name: &str,
    pattern: &str,
    target: i32,
    points: i32,
    expiry: i32,
) -> SpamEvent {
    SpamEvent {
        id,
        name: name.to_owned(),
        description: None,
        event_type: "TEXT".to_owned(),
        param: Some(pattern.to_owned()),
        target,
        case_sensitive: true,
        points,
        point_expiry: expiry,
        max_occurrence: None,
        requires_event_id: None,
        enabled: true,
        repeat_crossuser: false,
        repeat_min_count: 2,
        repeat_exclusion_regex: None,
    }
}

/// A `TEXT_REPEAT` event `name` with id `id` for `target`, firing at `min` repeats in `expiry` seconds, worth
/// `points`.
pub(super) fn repeat_event(
    id: i32,
    name: &str,
    target: i32,
    min: i32,
    points: i32,
    expiry: i32,
) -> SpamEvent {
    SpamEvent {
        event_type: "TEXT_REPEAT".to_owned(),
        param: None,
        repeat_min_count: min,
        ..text_event(id, name, "", target, points, expiry)
    }
}

/// A rule `name` with id `id` and `threshold`, GNUWorld's defaults otherwise.
pub(super) fn rule(id: i32, name: &str, threshold: i32) -> SpamRule {
    SpamRule {
        id,
        name: name.to_owned(),
        description: None,
        threshold,
        wait_on_rule_id: None,
        allchans: true,
        points_per: "CLIENT".to_owned(),
        score_globally: false,
        enabled: true,
        silent: false,
        report_source: "BOT".to_owned(),
    }
}

/// An action `name` with id `id` of `kind` (`GLINE` or `KILL`), GNUWorld's defaults otherwise.
pub(super) fn action(id: i32, name: &str, kind: &str) -> SpamAction {
    SpamAction {
        id,
        name: name.to_owned(),
        action_type: kind.to_owned(),
        duration: Some(3600),
        reason: None,
        delay: 0,
        rand_min: None,
        rand_max: None,
        enabled: true,
        prefix_auto: true,
    }
}

/// Binding `id` of action `action` (of `kind`) to rule `rule`, without overrides.
pub(super) fn bind(id: i32, rule: i32, action: i32, kind: &str) -> RuleAction {
    RuleAction {
        id,
        rule_id: rule,
        action_id: action,
        action_type: kind.to_owned(),
        action_duration_override: None,
        action_reason_override: None,
        delay_override: None,
    }
}

/// Event `event` linked to rule `rule`, without an override.
pub(super) fn link(rule: i32, event: i32) -> RuleEvent {
    RuleEvent {
        rule_id: rule,
        event_id: event,
        points_override: None,
    }
}

/// The exclusion `id` of `kind` on `value`.
pub(super) fn exclusion(id: i32, kind: &str, value: &str) -> SpamExclusion {
    SpamExclusion {
        id,
        exclusion_type: kind.to_owned(),
        value: value.to_owned(),
    }
}

/// The monitored channel `id` named `name`, watched by the pseudo-user.
pub(super) fn monitored(id: i32, name: &str) -> MonitoredChannel {
    MonitoredChannel {
        id,
        name: name.to_owned(),
        forcejoin: false,
        joinasservice: true,
        enabled: true,
        last_triggered_at: None,
        last_triggered_rule: None,
        second_spy_join_interval_min: None,
    }
}

/// Rule `rule`'s channel `name`.
pub(super) fn rule_channel(rule: i32, name: &str) -> RuleChannel {
    RuleChannel {
        rule_id: rule,
        channel_name: name.to_owned(),
    }
}

/// The tables of one rule `r1` (id 1, `threshold`) over one `TEXT` event `e1` (id 1) on `pattern` for channel
/// PRIVMSGs, worth `points` for 60 seconds, with `#spam` monitored.
pub(super) fn one_rule(pattern: &str, points: i32, threshold: i32) -> SpamTables {
    SpamTables {
        events: vec![text_event(1, "e1", pattern, target::CHAN_PRIV, points, 60)],
        rules: vec![rule(1, "r1", threshold)],
        rule_events: vec![link(1, 1)],
        monitored: vec![monitored(1, "#spam")],
        ..SpamTables::default()
    }
}

/// An engine loaded with `tables` (every pattern compiles), its jitter seeded with 7.
pub(super) fn engine(tables: &SpamTables) -> Spam {
    let mut spam = Spam::new(7);
    let bad = spam.load(tables);
    assert!(bad.is_empty(), "{bad:?}");
    spam
}

/// The actor `nick` on session `session` at `ip` (ident `id`, host `h.example`).
pub(super) fn actor(session: u128, nick: &str, ip: &str) -> Actor {
    Actor {
        session: SessionId(session),
        nick: nick.to_owned(),
        user: "id".to_owned(),
        host: "h.example".to_owned(),
        ip: ip.parse().ok(),
        ip_text: ip.to_owned(),
    }
}

/// `text` from `who` in `channel` (or privately) for `target`, not an operator.
pub(super) fn input<'a>(
    who: &Actor,
    text: &'a str,
    target: i32,
    channel: Option<&'a str>,
) -> Input<'a> {
    Input {
        actor: who.clone(),
        oper: false,
        text,
        target,
        channel,
        display_channels: channel.unwrap_or_default().to_owned(),
    }
}

/// `text` from `who` as a channel PRIVMSG in `channel` at `now`: the rules that fired, by name.
pub(super) fn say(
    spam: &mut Spam,
    who: &Actor,
    channel: &str,
    text: &str,
    now: i64,
) -> Vec<String> {
    spam.process_text(&input(who, text, target::CHAN_PRIV, Some(channel)), now)
        .fires
        .into_iter()
        .map(|f| f.rule)
        .collect()
}
