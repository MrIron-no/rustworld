//! The SPAM commands' writes to the links (`spam_rule_events`, `spam_rule_actions`, `spam_rule_channels`), to
//! `spam_exclusions` and to `monitored_channels`, database first and then the cache, as in [`super::spam_write`].
//!
//! A new link goes after the rule's other links in the cache, as GNUWorld's `push_back` puts it; a reload orders them
//! as the load does.

use super::spam::{MonitoredChannel, RuleAction, RuleChannel, RuleEvent, SpamExclusion};
use super::spam_write::put_by_id;
use super::{Result, Store, StoreError};

macro_rules! rule_action_cols {
    () => {
        "id, rule_id, action_id, action_type, action_duration_override, action_reason_override, delay_override"
    };
}
macro_rules! monitored_cols {
    () => {
        "id, name, forcejoin, joinasservice, enabled, \
         (extract(epoch FROM last_triggered_at) * 1000)::int8 AS last_triggered_at, last_triggered_rule, \
         second_spy_join_interval_min"
    };
}

/// A binding to add to a rule (GNUWorld's `linkActionToRule`, `SPAMCommand.cc` 266-305).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewBinding {
    /// The rule.
    pub rule_id: i32,
    /// The action.
    pub action_id: i32,
    /// The action's type, copied.
    pub action_type: String,
    /// The duration instead of the action's.
    pub duration_override: Option<i32>,
    /// The reason instead of the action's.
    pub reason_override: Option<String>,
    /// The delay instead of the action's.
    pub delay_override: Option<i32>,
}

/// Puts `row` after the other rows of its rule in `rows` (ordered by rule).
fn put_after_rule<T>(rows: &mut Vec<T>, row: T, rule: impl Fn(&T) -> i32) {
    let key = rule(&row);
    let at = rows.partition_point(|r| rule(r) <= key);
    rows.insert(at, row);
}

impl Store {
    /// Links the event `event_id` to the rule `rule_id`, with the points instead of the event's. A link already there
    /// is `Exists`.
    pub async fn link_event(
        &mut self,
        rule_id: i32,
        event_id: i32,
        points_override: Option<i32>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO dronescan.spam_rule_events (rule_id, event_id, points_override) VALUES ($1, $2, $3)",
        )
        .bind(rule_id)
        .bind(event_id)
        .bind(points_override)
        .execute(&self.pool)
        .await?;
        let link = RuleEvent {
            rule_id,
            event_id,
            points_override,
        };
        put_after_rule(&mut self.cache.spam.rule_events, link, |l| l.rule_id);
        Ok(())
    }

    /// Unlinks the event `event_id` from the rule `rule_id`; no link is no error, as in GNUWorld.
    pub async fn unlink_event(&mut self, rule_id: i32, event_id: i32) -> Result<()> {
        sqlx::query("DELETE FROM dronescan.spam_rule_events WHERE rule_id = $1 AND event_id = $2")
            .bind(rule_id)
            .bind(event_id)
            .execute(&self.pool)
            .await?;
        self.cache
            .spam
            .rule_events
            .retain(|l| !(l.rule_id == rule_id && l.event_id == event_id));
        Ok(())
    }

    /// Binds an action to a rule; the binding as stored. A binding of the same action to the rule is `Exists`.
    pub async fn link_action(&mut self, new: &NewBinding) -> Result<RuleAction> {
        let row: RuleAction = sqlx::query_as(concat!(
            "INSERT INTO dronescan.spam_rule_actions (rule_id, action_id, action_type, action_duration_override, \
             action_reason_override, delay_override) VALUES ($1, $2, $3, $4, $5, $6) RETURNING ",
            rule_action_cols!()
        ))
        .bind(new.rule_id)
        .bind(new.action_id)
        .bind(&new.action_type)
        .bind(new.duration_override)
        .bind(&new.reason_override)
        .bind(new.delay_override)
        .fetch_one(&self.pool)
        .await?;
        put_after_rule(&mut self.cache.spam.rule_actions, row.clone(), |l| {
            l.rule_id
        });
        Ok(row)
    }

    /// Removes the binding `id`.
    pub async fn unlink_action(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spam_rule_actions WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.spam.rule_actions.retain(|l| l.id != id);
        Ok(())
    }

    /// Adds `channel` to the channel list of the rule `rule_id`. A channel already listed is `Exists`.
    pub async fn add_rule_channel(&mut self, rule_id: i32, channel: &str) -> Result<()> {
        super::limits::rule_channel(channel)?;
        sqlx::query(
            "INSERT INTO dronescan.spam_rule_channels (rule_id, channel_name) VALUES ($1, $2)",
        )
        .bind(rule_id)
        .bind(channel)
        .execute(&self.pool)
        .await?;
        let row = RuleChannel {
            rule_id,
            channel_name: channel.to_owned(),
        };
        put_after_rule(&mut self.cache.spam.rule_channels, row, |l| l.rule_id);
        Ok(())
    }

    /// Removes `channel` from the channel list of the rule `rule_id`; whether it was listed.
    pub async fn remove_rule_channel(&mut self, rule_id: i32, channel: &str) -> Result<bool> {
        let done = sqlx::query(
            "DELETE FROM dronescan.spam_rule_channels WHERE rule_id = $1 AND channel_name = $2",
        )
        .bind(rule_id)
        .bind(channel)
        .execute(&self.pool)
        .await?;
        self.cache
            .spam
            .rule_channels
            .retain(|l| !(l.rule_id == rule_id && l.channel_name == channel));
        Ok(done.rows_affected() > 0)
    }

    /// Adds the exclusion `exclusion_type` `value`, by `by`. The same type and value again is `Exists`.
    pub async fn insert_exclusion(
        &mut self,
        exclusion_type: &str,
        value: &str,
        by: &str,
    ) -> Result<SpamExclusion> {
        super::limits::exclusion(value)?;
        let row: SpamExclusion = sqlx::query_as(
            "INSERT INTO dronescan.spam_exclusions (exclusion_type, value, modified_by) VALUES ($1, $2, $3) \
             RETURNING id, exclusion_type, value",
        )
        .bind(exclusion_type)
        .bind(value)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.exclusions, row.clone(), |e| e.id);
        Ok(row)
    }

    /// Writes `exclusion` over the row with its id, by `by`. The same type and value as another is `Exists`.
    pub async fn update_exclusion(&mut self, exclusion: &SpamExclusion, by: &str) -> Result<()> {
        super::limits::exclusion(&exclusion.value)?;
        let row: SpamExclusion = sqlx::query_as(
            "UPDATE dronescan.spam_exclusions SET exclusion_type = $2, value = $3, modified_by = $4, \
             modified_at = now() WHERE id = $1 RETURNING id, exclusion_type, value",
        )
        .bind(exclusion.id)
        .bind(&exclusion.exclusion_type)
        .bind(&exclusion.value)
        .bind(by)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        put_by_id(&mut self.cache.spam.exclusions, row, |e| e.id);
        Ok(())
    }

    /// Deletes the exclusion `id`.
    pub async fn delete_exclusion(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spam_exclusions WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.spam.exclusions.retain(|e| e.id != id);
        Ok(())
    }

    /// Adds the monitored channel `channel` (its id and last fire are ignored), by `by`. A name already there is
    /// `Exists`.
    pub async fn insert_monitored(
        &mut self,
        channel: &MonitoredChannel,
        by: &str,
    ) -> Result<MonitoredChannel> {
        super::limits::monitored(channel)?;
        let row: MonitoredChannel = sqlx::query_as(concat!(
            "INSERT INTO dronescan.monitored_channels (name, forcejoin, joinasservice, enabled, \
             second_spy_join_interval_min, modified_by) VALUES ($1, $2, $3, $4, $5, $6) RETURNING ",
            monitored_cols!()
        ))
        .bind(&channel.name)
        .bind(channel.forcejoin)
        .bind(channel.joinasservice)
        .bind(channel.enabled)
        .bind(channel.second_spy_join_interval_min)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.monitored, row.clone(), |c| c.id);
        Ok(row)
    }

    /// Writes the settings of `channel` (`forcejoin`, `joinasservice`, `enabled`, `second_spy_join_interval_min`)
    /// over the row with its id, by `by`. The last fire is left to [`Store::last_triggered`].
    pub async fn update_monitored(&mut self, channel: &MonitoredChannel, by: &str) -> Result<()> {
        let mut row: MonitoredChannel = sqlx::query_as(concat!(
            "UPDATE dronescan.monitored_channels SET forcejoin = $2, joinasservice = $3, enabled = $4, \
             second_spy_join_interval_min = $5, modified_by = $6, modified_at = now() WHERE id = $1 RETURNING ",
            monitored_cols!()
        ))
        .bind(channel.id)
        .bind(channel.forcejoin)
        .bind(channel.joinasservice)
        .bind(channel.enabled)
        .bind(channel.second_spy_join_interval_min)
        .bind(by)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        // A fire cached whose write has not landed yet is newer than the row read back.
        if let Some(cached) = self.cache.spam.monitored.iter().find(|c| c.id == row.id)
            && cached.last_triggered_at > row.last_triggered_at
        {
            row.last_triggered_at = cached.last_triggered_at;
            row.last_triggered_rule
                .clone_from(&cached.last_triggered_rule);
        }
        put_by_id(&mut self.cache.spam.monitored, row, |c| c.id);
        Ok(())
    }

    /// Deletes the monitored channel `id`, and with it (the database cascades) its dedicated spy clients.
    pub async fn delete_monitored(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.monitored_channels WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.spam.monitored.retain(|c| c.id != id);
        self.cache.spam.channel_spies.retain(|c| c.channel_id != id);
        Ok(())
    }
}
