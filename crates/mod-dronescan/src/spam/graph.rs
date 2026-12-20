//! The spam graph (GNUWorld's `refreshSpamCaches` and `relinkSpamGraph`, `dronescan.cc` 2351-2483): the store's spam
//! tables linked into events, rules and their actions, with the patterns compiled, the exclusions and the monitored
//! channels.
//!
//! The graph is rebuilt whole from the tables, as GNUWorld's: a link whose event, rule or action is gone is skipped.
//! Links are made whatever is enabled; `enabled` is read where the graph is used. Every pattern is compiled at build;
//! one that does not compile is reported (decision 1: GNUWorld only logs it to its error log) and its event matches
//! nothing, as in GNUWorld.

use std::collections::BTreeMap;

use crate::store::SpamTables;
use crate::store::spam::{
    MonitoredChannel, RuleAction, SpamAction, SpamEvent, SpamExclusion, SpamRule,
};

use super::pattern::Pattern;

/// GNUWorld's `string_lower`: ASCII lower case, the key of monitored channels and of the channel part of scores and
/// repeats (`dronescan.cc` 2746, 2884, 3046).
pub fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// An event, its patterns and the rules it is linked to.
#[derive(Debug, Clone)]
pub struct EventNode {
    /// The row.
    pub event: SpamEvent,
    /// A `TEXT` event's pattern (GNUWorld's `spamRegexCache`): compiled as is, `(?i)` in it for no case.
    pub pattern: Option<Pattern>,
    /// A `TEXT_REPEAT` event's exclusion pattern (GNUWorld's `spamRepeatExclusionCache`): without case unless
    /// `case_sensitive`.
    pub repeat_exclusion: Option<Pattern>,
    /// The ids of the rules it is linked to, in rule id order.
    pub rules: Vec<i32>,
}

/// One of a rule's actions: the binding and its action.
#[derive(Debug, Clone)]
pub struct Binding {
    /// The `spam_rule_actions` row.
    pub binding: RuleAction,
    /// The action it binds.
    pub action: SpamAction,
}

/// A rule, its events, actions and channels.
#[derive(Debug, Clone)]
pub struct RuleNode {
    /// The row.
    pub rule: SpamRule,
    /// Its events by id, with the points override (`-1`: none, GNUWorld's), in event id order.
    pub events: Vec<(i32, i32)>,
    /// Its actions, in binding id order.
    pub actions: Vec<Binding>,
    /// Its channels (`spam_rule_channels`), as added.
    pub channels: Vec<String>,
}

/// The linked graph.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// Every event, by id (GNUWorld's `spamEventsList`, `spamEventsMap`).
    pub events: BTreeMap<i32, EventNode>,
    /// Every rule, by id (GNUWorld's `spamRulesMap`).
    pub rules: BTreeMap<i32, RuleNode>,
    /// The exclusions, in id order.
    pub exclusions: Vec<SpamExclusion>,
    /// The monitored channels, by [`lower`] name (GNUWorld's `monitoredChannelsMap`). Two rows whose names differ only
    /// in case keep the later one, as GNUWorld's map assignment does.
    pub monitored: BTreeMap<String, MonitoredChannel>,
}

/// A pattern that did not compile: the event's name, which pattern and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadPattern {
    /// The event.
    pub event: String,
    /// `param` or `repeat_exclusion_regex`.
    pub field: &'static str,
    /// The compiler's error.
    pub error: String,
}

/// Compiles `source` when `wanted` and it is not empty; an error goes to `bad`.
fn compile(
    event: &SpamEvent,
    wanted: bool,
    source: Option<&str>,
    caseless: bool,
    field: &'static str,
    bad: &mut Vec<BadPattern>,
) -> Option<Pattern> {
    let source = source.filter(|s| wanted && !s.is_empty())?;
    match Pattern::compile(source, caseless) {
        Ok(p) => Some(p),
        Err(error) => {
            bad.push(BadPattern {
                event: event.name.clone(),
                field,
                error,
            });
            None
        }
    }
}

impl Graph {
    /// The graph of `tables`, and the patterns that did not compile.
    pub fn build(tables: &SpamTables) -> (Graph, Vec<BadPattern>) {
        let mut bad = Vec::new();
        let mut events: BTreeMap<i32, EventNode> = tables
            .events
            .iter()
            .map(|e| {
                // dronescan.cc 2485-2531: TEXT compiles `param` without flags, TEXT_REPEAT its exclusion pattern.
                let pattern = compile(
                    e,
                    e.event_type == "TEXT",
                    e.param.as_deref(),
                    false,
                    "param",
                    &mut bad,
                );
                let repeat_exclusion = compile(
                    e,
                    e.event_type == "TEXT_REPEAT",
                    e.repeat_exclusion_regex.as_deref(),
                    !e.case_sensitive,
                    "repeat_exclusion_regex",
                    &mut bad,
                );
                let node = EventNode {
                    event: e.clone(),
                    pattern,
                    repeat_exclusion,
                    rules: Vec::new(),
                };
                (e.id, node)
            })
            .collect();
        let mut rules: BTreeMap<i32, RuleNode> = tables
            .rules
            .iter()
            .map(|r| {
                let node = RuleNode {
                    rule: r.clone(),
                    events: Vec::new(),
                    actions: Vec::new(),
                    channels: Vec::new(),
                };
                (r.id, node)
            })
            .collect();
        for link in &tables.rule_events {
            let (Some(rule), Some(event)) =
                (rules.get_mut(&link.rule_id), events.get_mut(&link.event_id))
            else {
                continue;
            };
            rule.events
                .push((link.event_id, link.points_override.unwrap_or(-1)));
            event.rules.push(link.rule_id);
        }
        let actions: BTreeMap<i32, &SpamAction> =
            tables.actions.iter().map(|a| (a.id, a)).collect();
        for binding in &tables.rule_actions {
            let (Some(rule), Some(action)) = (
                rules.get_mut(&binding.rule_id),
                actions.get(&binding.action_id),
            ) else {
                continue;
            };
            rule.actions.push(Binding {
                binding: binding.clone(),
                action: (*action).clone(),
            });
        }
        for channel in &tables.rule_channels {
            if let Some(rule) = rules.get_mut(&channel.rule_id) {
                rule.channels.push(channel.channel_name.clone());
            }
        }
        // In rule id order, as GNUWorld's map by rule id links them, whatever order the rows came in.
        for event in events.values_mut() {
            event.rules.sort_unstable();
        }
        let monitored = tables
            .monitored
            .iter()
            .map(|c| (lower(&c.name), c.clone()))
            .collect();
        let graph = Graph {
            events,
            rules,
            exclusions: tables.exclusions.clone(),
            monitored,
        };
        (graph, bad)
    }

    /// The monitored channel `name` (any ASCII case).
    pub fn monitored(&self, name: &str) -> Option<&MonitoredChannel> {
        self.monitored.get(&lower(name))
    }
}
