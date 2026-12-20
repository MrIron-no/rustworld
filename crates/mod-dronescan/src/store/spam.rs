//! The spam tables (`spam_events`, `spam_rules`, `spam_rule_events`, `spam_actions`, `spam_rule_actions`,
//! `spam_exclusions`, `monitored_channels`, `spam_rule_channels`, and the spy client tables of [`super::spies`]):
//! typed rows, read together into [`SpamTables`] by
//! [`Store::load_all`] in GNUWorld's orders (`dronescan.cc` 2552-2774: every table by id, the links by rule and then
//! event or binding id, the rule channels by rule and name), and the one write the engine makes,
//! `monitored_channels.last_triggered_*` (GNUWorld's `sqlMonitoredChannel::commit`, `dronescan.cc` 3172-3175).

use std::future::Future;

use sqlx::{PgPool, Postgres, Transaction};

use super::spies::{ChannelSpy, SpyClient};
use super::{Result, Store};

/// A row of `spam_events` (GNUWorld's `sqlSpamEvent`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SpamEvent {
    /// Row id.
    pub id: i32,
    /// Unique name (any case).
    pub name: String,
    /// What it is for.
    pub description: Option<String>,
    /// `TEXT`, `TEXT_REPEAT` or one of the inert types.
    pub event_type: String,
    /// The pattern of a `TEXT` event.
    pub param: Option<String>,
    /// The sources it watches, GNUWorld's bitmask ([`crate::spam::target`]).
    pub target: i32,
    /// `TEXT_REPEAT` only: whether repeats compare with case (and the exclusion pattern matches with case).
    pub case_sensitive: bool,
    /// Points for each occurrence.
    pub points: i32,
    /// Seconds an occurrence counts.
    pub point_expiry: i32,
    /// The most occurrences counted in a window; `None`: no limit.
    pub max_occurrence: Option<i32>,
    /// Stored and inert, as in GNUWorld.
    pub requires_event_id: Option<i32>,
    /// Whether it is evaluated.
    pub enabled: bool,
    /// `TEXT_REPEAT` only: repeats by anyone count, and score every participant.
    pub repeat_crossuser: bool,
    /// `TEXT_REPEAT` only: how many occurrences make a repeat.
    pub repeat_min_count: i32,
    /// `TEXT_REPEAT` only: text it matches is never tracked.
    pub repeat_exclusion_regex: Option<String>,
}

/// A row of `spam_rules` (GNUWorld's `sqlSpamRule`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SpamRule {
    /// Row id.
    pub id: i32,
    /// Unique name (any case).
    pub name: String,
    /// What it is for.
    pub description: Option<String>,
    /// The score that fires it.
    pub threshold: i32,
    /// Stored and inert, as in GNUWorld.
    pub wait_on_rule_id: Option<i32>,
    /// Whether it applies to every monitored channel (its channels excluded) or only to its channels.
    pub allchans: bool,
    /// `CLIENT` or `IP`: what a score belongs to.
    pub points_per: String,
    /// Whether scores add up over every channel and private message.
    pub score_globally: bool,
    /// Whether it is evaluated.
    pub enabled: bool,
    /// Whether a fire with no enabled action is not reported.
    pub silent: bool,
    /// `BOT` or `SPYCLIENT`: who sends the `[S]` line.
    pub report_source: String,
}

/// A row of `spam_rule_events`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RuleEvent {
    /// The rule.
    pub rule_id: i32,
    /// The event.
    pub event_id: i32,
    /// The points instead of the event's; `None`: the event's.
    pub points_override: Option<i32>,
}

/// A row of `spam_actions` (GNUWorld's `sqlSpamAction`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SpamAction {
    /// Row id.
    pub id: i32,
    /// Unique name (any case).
    pub name: String,
    /// `GLINE` or `KILL`.
    pub action_type: String,
    /// Seconds a G-line lasts; `None`: 3600.
    pub duration: Option<i32>,
    /// The reason; `None` or empty: `Spam detected`.
    pub reason: Option<String>,
    /// Seconds to wait before acting.
    pub delay: i32,
    /// The jitter's lower bound, used with `rand_max`.
    pub rand_min: Option<i32>,
    /// The jitter's upper bound, used with `rand_min`.
    pub rand_max: Option<i32>,
    /// Whether it runs.
    pub enabled: bool,
    /// Whether a G-line's reason starts with `AUTO `.
    pub prefix_auto: bool,
}

/// A row of `spam_rule_actions` (GNUWorld's `sqlSpamRuleAction`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RuleAction {
    /// Row id: the order of a rule's actions.
    pub id: i32,
    /// The rule.
    pub rule_id: i32,
    /// The action.
    pub action_id: i32,
    /// `GLINE` or `KILL`, copied from the action when bound; this one is acted on.
    pub action_type: String,
    /// The duration instead of the action's.
    pub action_duration_override: Option<i32>,
    /// The reason instead of the action's (empty: none).
    pub action_reason_override: Option<String>,
    /// The delay instead of the action's.
    pub delay_override: Option<i32>,
}

/// A row of `spam_exclusions` (GNUWorld's `sqlSpamExclusion`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SpamExclusion {
    /// Row id.
    pub id: i32,
    /// `CHAN`, `NICK`, `IP`, `OPER` or `GATEWAYIP`.
    pub exclusion_type: String,
    /// The mask.
    pub value: String,
}

/// A row of `monitored_channels` (GNUWorld's `sqlMonitoredChannel`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MonitoredChannel {
    /// Row id.
    pub id: i32,
    /// The channel, as added.
    pub name: String,
    /// Spies join it past its modes and bans (with the grant's `channel.join`).
    pub forcejoin: bool,
    /// The pseudo-user watches it itself.
    pub joinasservice: bool,
    /// Whether it is watched.
    pub enabled: bool,
    /// When a rule last fired in it (unix ms).
    pub last_triggered_at: Option<i64>,
    /// The rule that last fired in it.
    pub last_triggered_rule: Option<String>,
    /// Minutes between second-spy joins; `None`: the config's.
    pub second_spy_join_interval_min: Option<i32>,
}

/// A row of `spam_rule_channels`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RuleChannel {
    /// The rule.
    pub rule_id: i32,
    /// The channel, as added.
    pub channel_name: String,
}

/// The spam tables, each in GNUWorld's load order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpamTables {
    /// By id.
    pub events: Vec<SpamEvent>,
    /// By id.
    pub rules: Vec<SpamRule>,
    /// By rule, then event.
    pub rule_events: Vec<RuleEvent>,
    /// By id.
    pub actions: Vec<SpamAction>,
    /// By rule, then binding id.
    pub rule_actions: Vec<RuleAction>,
    /// By id.
    pub exclusions: Vec<SpamExclusion>,
    /// By id.
    pub monitored: Vec<MonitoredChannel>,
    /// By rule, then name.
    pub rule_channels: Vec<RuleChannel>,
    /// The spy clients, by id.
    pub spy_clients: Vec<SpyClient>,
    /// The spy clients dedicated to monitored channels, by channel, then spy client.
    pub channel_spies: Vec<ChannelSpy>,
}

impl SpamTables {
    /// Reads every spam table in `tx`.
    pub(super) async fn load(tx: &mut Transaction<'_, Postgres>) -> Result<SpamTables> {
        let events = sqlx::query_as(
            "SELECT id, name, description, event_type, param, target, case_sensitive, points, point_expiry, \
             max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex \
             FROM dronescan.spam_events ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let rules = sqlx::query_as(
            "SELECT id, name, description, threshold, wait_on_rule_id, allchans, points_per, score_globally, \
             enabled, silent, report_source FROM dronescan.spam_rules ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let rule_events = sqlx::query_as(
            "SELECT rule_id, event_id, points_override FROM dronescan.spam_rule_events \
             ORDER BY rule_id, event_id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let actions = sqlx::query_as(
            "SELECT id, name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto \
             FROM dronescan.spam_actions ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let rule_actions = sqlx::query_as(
            "SELECT id, rule_id, action_id, action_type, action_duration_override, action_reason_override, \
             delay_override FROM dronescan.spam_rule_actions ORDER BY rule_id, id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let exclusions = sqlx::query_as(
            "SELECT id, exclusion_type, value FROM dronescan.spam_exclusions ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let monitored = sqlx::query_as(
            "SELECT id, name, forcejoin, joinasservice, enabled, \
             (extract(epoch FROM last_triggered_at) * 1000)::int8 AS last_triggered_at, last_triggered_rule, \
             second_spy_join_interval_min FROM dronescan.monitored_channels ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let rule_channels = sqlx::query_as(
            "SELECT rule_id, channel_name FROM dronescan.spam_rule_channels ORDER BY rule_id, channel_name",
        )
        .fetch_all(&mut **tx)
        .await?;
        let spy_clients = sqlx::query_as(
            "SELECT id, nick, ident, host, ip, realname, account, account_id, modes, enabled \
             FROM dronescan.spy_clients ORDER BY id",
        )
        .fetch_all(&mut **tx)
        .await?;
        let channel_spies = sqlx::query_as(
            "SELECT channel_id, spy_client_id FROM dronescan.monitored_channel_spy_clients \
             ORDER BY channel_id, spy_client_id",
        )
        .fetch_all(&mut **tx)
        .await?;
        Ok(SpamTables {
            events,
            rules,
            rule_events,
            actions,
            rule_actions,
            exclusions,
            monitored,
            rule_channels,
            spy_clients,
            channel_spies,
        })
    }
}

/// Writes `rule` fired at `at` (unix ms) into the monitored channel `id`. A write that lands after a later one (they
/// run apart) changes nothing.
async fn write_last_triggered(pool: PgPool, id: i32, at: i64, rule: String) -> Result<()> {
    sqlx::query(concat!(
        "UPDATE dronescan.monitored_channels SET last_triggered_at = ",
        ts!(2),
        ", last_triggered_rule = $3 WHERE id = $1 AND (last_triggered_at IS NULL OR last_triggered_at <= ",
        ts!(2),
        ")"
    ))
    .bind(id)
    .bind(at)
    .bind(rule)
    .execute(&pool)
    .await?;
    Ok(())
}

impl Store {
    /// The cached spam tables.
    pub fn spam(&self) -> &SpamTables {
        &self.cache.spam
    }

    /// Records in the cache that `rule` fired at `at` (unix ms) in the monitored channel `id`, and returns the write
    /// of it to the database, to run apart from the module's task (a slow database must not hold the engine up).
    pub fn last_triggered(
        &mut self,
        id: i32,
        at: i64,
        rule: &str,
    ) -> impl Future<Output = Result<()>> + Send + 'static {
        if let Some(channel) = self.cache.spam.monitored.iter_mut().find(|c| c.id == id) {
            channel.last_triggered_at = Some(at);
            channel.last_triggered_rule = Some(rule.to_owned());
        }
        write_last_triggered(self.pool.clone(), id, at, rule.to_owned())
    }
}
