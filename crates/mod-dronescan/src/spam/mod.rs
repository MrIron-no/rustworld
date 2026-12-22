//! The spam engine (GNUWorld's `processSpamText` and what it calls, `dronescan.cc` 2807-3447; SPAM.md): events score
//! points to an actor, rules fire at their threshold, and a fire reports an `[S]` line and runs its GLINE and KILL
//! actions.
//!
//! - **The graph** ([`graph`]) is built from the store's spam tables at `init` and again by REHASH (GNUWorld's
//!   `refreshSpamCaches`), which also forgets the repeat tracking but keeps the scores.
//! - **[`Spam::process_text`]** takes one text from one actor, from one source ([`target`]), in a channel or not
//!   (GNUWorld's `processSpamText`, `dronescan.cc` 2975-3032):
//!   1. an exclusion (CHAN, NICK, IP, or OPER for an operator) skips it all;
//!   2. each enabled event watching the source, in id order: a `TEXT` event whose pattern matches scores; a
//!      `TEXT_REPEAT` event tracks the text and scores once it has been seen `repeat_min_count` times in its window
//!      (for a cross-user event, every participant in the window scores and is evaluated);
//!   3. each actor scored is evaluated: in a channel that is not monitored, nothing more; otherwise each enabled rule
//!      in scope (its channels excluded with `allchans`, only its channels without) sums occurrences in window ×
//!      points over its events, and fires at its threshold. A fire resets the rule's bucket.
//! - **A fire** ([`Fire`]) carries the resolved actions ([`report::resolve`]) and what the `[S]` line needs; the
//!   module reports it and runs the actions (`wire`).
//!
//! Scores live in memory only, as in GNUWorld. Times are unix seconds (GNUWorld's `time(0)`), given by the caller.

pub mod graph;
pub mod pattern;
pub mod repeats;
pub mod report;
pub mod score;
pub(crate) mod timers;
pub(crate) mod wire;

use std::collections::BTreeMap;

use rand::SeedableRng;
use rand::rngs::StdRng;
use rustworld_mesh::SessionId;

use self::graph::{BadPattern, Graph, RuleNode, lower};
use self::pattern::gnu_match;
use self::repeats::Repeats;
use self::report::Resolved;
use self::score::{Actor, Occurrence, Scores, repeat_key, scoring_key};
use crate::store::SpamTables;

/// GNUWorld's `spam_target` bits (`constants.h` 59-71): the sources an event watches.
pub mod target {
    /// A channel PRIVMSG.
    pub const CHAN_PRIV: i32 = 1;
    /// A PRIVMSG to the pseudo-user.
    pub const PRIVMSG: i32 = 2;
    /// A channel NOTICE.
    pub const CHAN_NOT: i32 = 4;
    /// A part reason.
    pub const PART: i32 = 8;
    /// A quit reason.
    pub const QUIT: i32 = 16;
    /// A NOTICE to the pseudo-user.
    pub const NOTICE: i32 = 32;
    /// A CTCP to the pseudo-user.
    pub const CTCP_PRIV: i32 = 64;
    /// A CTCP to a channel.
    pub const CTCP_CHAN: i32 = 128;
}

/// One text to check.
#[derive(Debug, Clone)]
pub struct Input<'a> {
    /// Who sent it, as they are now.
    pub actor: Actor,
    /// Whether the sender is an IRC operator now (for OPER exclusions).
    pub oper: bool,
    /// The text.
    pub text: &'a str,
    /// Its source, one [`target`] bit.
    pub target: i32,
    /// The channel it was in; `None` for a message to the pseudo-user.
    pub channel: Option<&'a str>,
    /// The channels the `[S]` line shows: the channel, or for a private message the monitored channels the sender is
    /// in (`dronescan.cc` 2994-2998).
    pub display_channels: String,
}

/// A rule that fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fire {
    /// The rule's id.
    pub rule_id: i32,
    /// The rule's name.
    pub rule: String,
    /// Whether the rule is silent.
    pub silent: bool,
    /// Whether the rule's `[S]` line is sent as the spy that saw the text (`report_source` `SPYCLIENT`, exactly, as
    /// GNUWorld compares it, `dronescan.cc` 3403).
    pub report_spy: bool,
    /// Who it fired for.
    pub actor: Actor,
    /// The channel of the text, if any.
    pub channel: Option<String>,
    /// The channels the `[S]` line shows.
    pub display_channels: String,
    /// The most recent text that scored for the rule (`dronescan.cc` 3159-3162).
    pub trigger_text: String,
    /// The enabled actions, resolved.
    pub actions: Vec<Resolved>,
    /// The monitored channel the fire is recorded in (`last_triggered_*`): the channel of the text.
    pub monitored_id: Option<i32>,
}

/// What one text did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The event types that matched, once per event (`TEXT` or `TEXT_REPEAT`), for the metrics.
    pub matches: Vec<&'static str>,
    /// The rules that fired, in order.
    pub fires: Vec<Fire>,
    /// Whether a cap of the repeat tracking dropped something ([`repeats`]).
    pub capped: bool,
}

/// The engine: the graph, the scores and the repeats.
#[derive(Debug)]
pub struct Spam {
    /// The linked graph.
    pub graph: Graph,
    /// The scoring buckets.
    pub scores: Scores,
    /// The repeat tracking.
    pub repeats: Repeats,
    /// The jitter's draws.
    rng: StdRng,
    /// Whether a repeat cap bit during the text being checked.
    capped: bool,
}

impl Spam {
    /// An empty engine whose jitter draws from `seed`.
    pub fn new(seed: u64) -> Spam {
        Spam {
            graph: Graph::default(),
            scores: Scores::new(),
            repeats: Repeats::new(),
            rng: StdRng::seed_from_u64(seed),
            capped: false,
        }
    }

    /// Rebuilds the graph from `tables` (GNUWorld's `refreshSpamCaches`): the repeat tracking is forgotten, the scores
    /// kept. The patterns that did not compile.
    pub fn load(&mut self, tables: &SpamTables) -> Vec<BadPattern> {
        let (graph, bad) = Graph::build(tables);
        self.graph = graph;
        self.repeats.clear();
        bad
    }

    /// Rebuilds the graph from `tables` after a SPAM command changed them (GNUWorld's `relinkSpamGraph` and pattern
    /// compiles, `dronescan.cc` 2409-2536): the scores and the repeat tracking are kept. The patterns that did not
    /// compile.
    pub fn relink(&mut self, tables: &SpamTables) -> Vec<BadPattern> {
        let (graph, bad) = Graph::build(tables);
        self.graph = graph;
        bad
    }

    /// Drops the scores with no occurrence left in their event's window at `now`, and the scores of events gone.
    /// GNUWorld never drops a score; a spent one counts for nothing and its next occurrence starts it afresh, so
    /// dropping it changes nothing but the memory it holds (a proposed deviation: GNUWorld's grows without bound).
    pub fn prune_scores(&mut self, now: i64) {
        let events = &self.graph.events;
        self.scores.retain(|_, bucket| {
            bucket.retain(|id, score| {
                events
                    .get(id)
                    .is_some_and(|e| score.in_window(now, i64::from(e.event.point_expiry)) > 0)
            });
            !bucket.is_empty()
        });
    }

    /// The rules (enabled or not) whose threshold is 0 or less, by name with the threshold: they fire on every text in scope
    /// (`dronescan.cc` 3166, nothing scored is 0), so the module warns of them at load.
    pub fn non_positive_thresholds(&self) -> Vec<(&str, i32)> {
        self.graph
            .rules
            .values()
            .filter(|r| r.rule.threshold <= 0)
            .map(|r| (r.rule.name.as_str(), r.rule.threshold))
            .collect()
    }

    /// GNUWorld's `isSpamExcluded` (`dronescan.cc` 2928-2953): whether an exclusion skips `input`.
    pub fn excluded(&self, input: &Input<'_>) -> bool {
        self.graph.exclusions.iter().any(|ex| {
            let v = ex.value.as_str();
            match ex.exclusion_type.as_str() {
                "CHAN" => input.channel.is_some_and(|c| gnu_match(v, c)),
                "NICK" => gnu_match(v, &input.actor.nick),
                "IP" => gnu_match(v, &input.actor.ip_text),
                "OPER" => input.oper && gnu_match(v, &input.actor.nick),
                _ => false,
            }
        })
    }

    /// GNUWorld's `glineNeedsIdent` (`dronescan.cc` 2959-2967): whether a GATEWAYIP exclusion names `ip`, so a
    /// G-line on it is `<user>@<ip>`.
    pub fn gateway(&self, ip: &str) -> bool {
        self.graph
            .exclusions
            .iter()
            .any(|ex| ex.exclusion_type == "GATEWAYIP" && gnu_match(&ex.value, ip))
    }

    /// Checks `input` at `now` (unix seconds); see the module documentation.
    pub fn process_text(&mut self, input: &Input<'_>, now: i64) -> Outcome {
        let mut out = Outcome::default();
        if self.excluded(input) {
            return out;
        }
        let mut evaluate: BTreeMap<SessionId, Actor> = BTreeMap::new();
        evaluate.insert(input.actor.session, input.actor.clone());
        let ids: Vec<i32> = self.graph.events.keys().copied().collect();
        for id in ids {
            let Some(node) = self.graph.events.get(&id) else {
                continue;
            };
            let ev = &node.event;
            if !ev.enabled || ev.target & input.target == 0 {
                continue;
            }
            if ev.event_type == "TEXT_REPEAT" {
                if self.repeat(id, input, now, &mut evaluate) {
                    out.matches.push("TEXT_REPEAT");
                }
                continue;
            }
            if ev.event_type != "TEXT" {
                continue;
            }
            if node
                .pattern
                .as_ref()
                .is_some_and(|p| p.is_match(input.text))
            {
                out.matches.push("TEXT");
                self.score(id, &input.actor, input.channel, now, input.text);
            }
        }
        for actor in evaluate.values() {
            self.evaluate(actor, input, now, &mut out.fires);
        }
        out.capped = std::mem::take(&mut self.capped);
        out
    }

    /// GNUWorld's `scoreEvent` (`dronescan.cc` 2826-2860): one occurrence of event `id` for `actor`, in the bucket of
    /// each enabled rule it is linked to, after the expired ones are dropped and unless `max_occurrence` is reached.
    fn score(&mut self, id: i32, actor: &Actor, channel: Option<&str>, now: i64, text: &str) {
        let Some(node) = self.graph.events.get(&id) else {
            return;
        };
        let expiry = i64::from(node.event.point_expiry);
        let max = node.event.max_occurrence.unwrap_or(-1);
        for rule_id in &node.rules {
            let Some(rule) = self.graph.rules.get(rule_id) else {
                continue;
            };
            if !rule.rule.enabled {
                continue;
            }
            let key = scoring_key(rule, actor, channel);
            let score = self.scores.entry(key).or_default().entry(id).or_default();
            score.evict(now, expiry);
            if max < 0 || score.occurrences.len() < usize::try_from(max).unwrap_or(0) {
                score.occurrences.push_back(now);
            }
            score.last_text = text.to_owned();
            score.last_text_ts = now;
        }
    }

    /// GNUWorld's `processRepeatEvent` (`dronescan.cc` 2869-2921) for event `id`; whether it scored.
    fn repeat(
        &mut self,
        id: i32,
        input: &Input<'_>,
        now: i64,
        evaluate: &mut BTreeMap<SessionId, Actor>,
    ) -> bool {
        let Some(node) = self.graph.events.get(&id) else {
            return false;
        };
        if node
            .repeat_exclusion
            .as_ref()
            .is_some_and(|p| p.is_match(input.text))
        {
            return false;
        }
        let ev = &node.event;
        let crossuser = ev.repeat_crossuser;
        let expiry = i64::from(ev.point_expiry);
        let min = i64::from(ev.repeat_min_count);
        let folded = if ev.case_sensitive {
            input.text.to_owned()
        } else {
            lower(input.text)
        };
        let key = repeat_key(id, input.channel, &input.actor, crossuser, &folded);
        let (entry, capped_texts) = self.repeats.entry(&key);
        entry.evict(now, expiry);
        let capped_occurrences = entry.push(Occurrence {
            ts: now,
            actor: input.actor.clone(),
        });
        let count = i64::try_from(entry.occurrences.len()).unwrap_or(i64::MAX);
        // Each participant once, as last seen in the window (GNUWorld's map by numeric).
        let participants: Vec<(SessionId, Actor)> = if crossuser && count >= min {
            entry
                .participants
                .iter()
                .map(|(s, (_, a))| (*s, a.clone()))
                .collect()
        } else {
            Vec::new()
        };
        self.repeats.set_expiry(&key, now.saturating_add(expiry));
        self.capped |= capped_texts || capped_occurrences;
        if count < min {
            return false;
        }
        if !crossuser {
            self.score(id, &input.actor, input.channel, now, input.text);
            return true;
        }
        for (session, actor) in participants {
            self.score(id, &actor, input.channel, now, input.text);
            evaluate.insert(session, actor);
        }
        true
    }

    /// Whether `rule` applies in `channel` (`dronescan.cc` 3098-3120): with `allchans` unless its channels list it,
    /// without only if they do. Every rule applies to a private message.
    fn in_scope(rule: &RuleNode, channel: Option<&str>) -> bool {
        let Some(channel) = channel else {
            return true;
        };
        let key = lower(channel);
        let listed = rule.channels.iter().any(|c| lower(c) == key);
        listed != rule.rule.allchans
    }

    /// GNUWorld's `evaluateSpamRules` (`dronescan.cc` 3078-3183) for `actor` after `input`.
    fn evaluate(&mut self, actor: &Actor, input: &Input<'_>, now: i64, fires: &mut Vec<Fire>) {
        let monitored_id = match input.channel {
            Some(c) => match self.graph.monitored(c) {
                Some(m) => Some(m.id),
                None => return,
            },
            None => None,
        };
        let Spam {
            graph, scores, rng, ..
        } = self;
        for rule in graph.rules.values() {
            if !rule.rule.enabled || !Self::in_scope(rule, input.channel) {
                continue;
            }
            let key = scoring_key(rule, actor, input.channel);
            let mut total: i64 = 0;
            let mut trigger = String::new();
            let mut trigger_ts: i64 = 0;
            for (event_id, points_override) in &rule.events {
                let (Some(event), Some(score)) = (
                    graph.events.get(event_id),
                    scores.get(&key).and_then(|b| b.get(event_id)),
                ) else {
                    continue;
                };
                let count = score.in_window(now, i64::from(event.event.point_expiry));
                if count == 0 {
                    continue;
                }
                let points = if *points_override >= 0 {
                    *points_override
                } else {
                    event.event.points
                };
                total = total.saturating_add(count.saturating_mul(i64::from(points)));
                if score.last_text_ts >= trigger_ts {
                    trigger_ts = score.last_text_ts;
                    trigger.clone_from(&score.last_text);
                }
            }
            if total < i64::from(rule.rule.threshold) {
                continue;
            }
            fires.push(Fire {
                rule_id: rule.rule.id,
                rule: rule.rule.name.clone(),
                silent: rule.rule.silent,
                report_spy: rule.rule.report_source == "SPYCLIENT",
                actor: actor.clone(),
                channel: input.channel.map(str::to_owned),
                display_channels: input.display_channels.clone(),
                trigger_text: trigger,
                actions: report::resolve(rule, rng),
                monitored_id,
            });
            if let Some(bucket) = scores.get_mut(&key) {
                for (event_id, _) in &rule.events {
                    bucket.remove(event_id);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
