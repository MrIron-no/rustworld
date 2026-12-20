//! The SPAM commands' writes to `spam_events`, `spam_rules` and `spam_actions` (GNUWorld's `sqlSpamEvent`,
//! `sqlSpamRule` and `sqlSpamAction` `insert`, `commit` and `remove`).
//!
//! Each writes the database first and changes the cached [`SpamTables`](super::SpamTables) only once the database
//! accepted it, so the two never part (GNUWorld changes its objects first and keeps the change when the write fails).
//! A row is written whole, as GNUWorld's `commit` writes every column. A delete takes along what the database's
//! foreign keys take along: the links (`ON DELETE CASCADE`) and the references to it (`ON DELETE SET NULL`), which
//! GNUWorld's memory keeps until the next REHASH.

use super::spam::{SpamAction, SpamEvent, SpamRule};
use super::{Result, Store, StoreError};

macro_rules! event_cols {
    () => {
        "id, name, description, event_type, param, target, case_sensitive, points, point_expiry, max_occurrence, \
         requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex"
    };
}
macro_rules! rule_cols {
    () => {
        "id, name, description, threshold, wait_on_rule_id, allchans, points_per, score_globally, enabled, silent, \
         report_source"
    };
}
macro_rules! action_cols {
    () => {
        "id, name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto"
    };
}

/// Puts `row` into `rows` (ordered by id) in its place, replacing the row with its id.
pub(super) fn put_by_id<T>(rows: &mut Vec<T>, row: T, id: impl Fn(&T) -> i32) {
    let key = id(&row);
    match rows.binary_search_by_key(&key, &id) {
        Ok(i) => rows[i] = row,
        Err(i) => rows.insert(i, row),
    }
}

impl Store {
    /// Adds `event` (its id is ignored) as changed by `by`; the row as stored. A taken name is `Exists`.
    pub async fn insert_event(&mut self, event: &SpamEvent, by: &str) -> Result<SpamEvent> {
        super::limits::event(event)?;
        let row: SpamEvent = sqlx::query_as(concat!(
            "INSERT INTO dronescan.spam_events (name, description, event_type, param, target, case_sensitive, points, \
             point_expiry, max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, \
             repeat_exclusion_regex, modified_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, \
             $15) RETURNING ",
            event_cols!()
        ))
        .bind(&event.name)
        .bind(&event.description)
        .bind(&event.event_type)
        .bind(&event.param)
        .bind(event.target)
        .bind(event.case_sensitive)
        .bind(event.points)
        .bind(event.point_expiry)
        .bind(event.max_occurrence)
        .bind(event.requires_event_id)
        .bind(event.enabled)
        .bind(event.repeat_crossuser)
        .bind(event.repeat_min_count)
        .bind(&event.repeat_exclusion_regex)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.events, row.clone(), |e| e.id);
        Ok(row)
    }

    /// Writes `event` whole over the row with its id, as changed by `by`. A taken name is `Exists`.
    pub async fn update_event(&mut self, event: &SpamEvent, by: &str) -> Result<()> {
        super::limits::event(event)?;
        let row: SpamEvent = sqlx::query_as(concat!(
            "UPDATE dronescan.spam_events SET name = $2, description = $3, event_type = $4, param = $5, target = $6, \
             case_sensitive = $7, points = $8, point_expiry = $9, max_occurrence = $10, requires_event_id = $11, \
             enabled = $12, repeat_crossuser = $13, repeat_min_count = $14, repeat_exclusion_regex = $15, \
             modified_by = $16, modified_at = now() WHERE id = $1 RETURNING ",
            event_cols!()
        ))
        .bind(event.id)
        .bind(&event.name)
        .bind(&event.description)
        .bind(&event.event_type)
        .bind(&event.param)
        .bind(event.target)
        .bind(event.case_sensitive)
        .bind(event.points)
        .bind(event.point_expiry)
        .bind(event.max_occurrence)
        .bind(event.requires_event_id)
        .bind(event.enabled)
        .bind(event.repeat_crossuser)
        .bind(event.repeat_min_count)
        .bind(&event.repeat_exclusion_regex)
        .bind(by)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        put_by_id(&mut self.cache.spam.events, row, |e| e.id);
        Ok(())
    }

    /// Deletes the event `id`, its links to rules and the references to it.
    pub async fn delete_event(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spam_events WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        let spam = &mut self.cache.spam;
        spam.events.retain(|e| e.id != id);
        spam.rule_events.retain(|l| l.event_id != id);
        for e in &mut spam.events {
            if e.requires_event_id == Some(id) {
                e.requires_event_id = None;
            }
        }
        Ok(())
    }

    /// Adds `rule` (its id is ignored) as changed by `by`; the row as stored. A taken name is `Exists`.
    pub async fn insert_rule(&mut self, rule: &SpamRule, by: &str) -> Result<SpamRule> {
        super::limits::rule(rule)?;
        let row: SpamRule = sqlx::query_as(concat!(
            "INSERT INTO dronescan.spam_rules (name, description, threshold, wait_on_rule_id, allchans, points_per, \
             score_globally, enabled, silent, report_source, modified_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, \
             $10, $11) RETURNING ",
            rule_cols!()
        ))
        .bind(&rule.name)
        .bind(&rule.description)
        .bind(rule.threshold)
        .bind(rule.wait_on_rule_id)
        .bind(rule.allchans)
        .bind(&rule.points_per)
        .bind(rule.score_globally)
        .bind(rule.enabled)
        .bind(rule.silent)
        .bind(&rule.report_source)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.rules, row.clone(), |r| r.id);
        Ok(row)
    }

    /// Writes `rule` whole over the row with its id, as changed by `by`. With `clear_channels`, the rule's channel
    /// list is emptied in the same transaction (GNUWorld's SET allchans, `SPAMCommand.cc` 1259-1266). A taken name is
    /// `Exists`.
    pub async fn update_rule(
        &mut self,
        rule: &SpamRule,
        by: &str,
        clear_channels: bool,
    ) -> Result<()> {
        super::limits::rule(rule)?;
        let mut tx = self.pool.begin().await?;
        if clear_channels {
            sqlx::query("DELETE FROM dronescan.spam_rule_channels WHERE rule_id = $1")
                .bind(rule.id)
                .execute(&mut *tx)
                .await?;
        }
        let row: SpamRule = sqlx::query_as(concat!(
            "UPDATE dronescan.spam_rules SET name = $2, description = $3, threshold = $4, wait_on_rule_id = $5, \
             allchans = $6, points_per = $7, score_globally = $8, enabled = $9, silent = $10, report_source = $11, \
             modified_by = $12, modified_at = now() WHERE id = $1 RETURNING ",
            rule_cols!()
        ))
        .bind(rule.id)
        .bind(&rule.name)
        .bind(&rule.description)
        .bind(rule.threshold)
        .bind(rule.wait_on_rule_id)
        .bind(rule.allchans)
        .bind(&rule.points_per)
        .bind(rule.score_globally)
        .bind(rule.enabled)
        .bind(rule.silent)
        .bind(&rule.report_source)
        .bind(by)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound)?;
        tx.commit().await?;
        let spam = &mut self.cache.spam;
        if clear_channels {
            spam.rule_channels.retain(|c| c.rule_id != rule.id);
        }
        put_by_id(&mut spam.rules, row, |r| r.id);
        Ok(())
    }

    /// Deletes the rule `id`, its links to events, actions and channels, and the references to it.
    pub async fn delete_rule(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spam_rules WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        let spam = &mut self.cache.spam;
        spam.rules.retain(|r| r.id != id);
        spam.rule_events.retain(|l| l.rule_id != id);
        spam.rule_actions.retain(|l| l.rule_id != id);
        spam.rule_channels.retain(|l| l.rule_id != id);
        for r in &mut spam.rules {
            if r.wait_on_rule_id == Some(id) {
                r.wait_on_rule_id = None;
            }
        }
        Ok(())
    }

    /// Adds `action` (its id is ignored) as changed by `by`; the row as stored. A taken name is `Exists`.
    pub async fn insert_action(&mut self, action: &SpamAction, by: &str) -> Result<SpamAction> {
        super::limits::action(action)?;
        let row: SpamAction = sqlx::query_as(concat!(
            "INSERT INTO dronescan.spam_actions (name, action_type, duration, reason, delay, rand_min, rand_max, \
             enabled, prefix_auto, modified_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING ",
            action_cols!()
        ))
        .bind(&action.name)
        .bind(&action.action_type)
        .bind(action.duration)
        .bind(&action.reason)
        .bind(action.delay)
        .bind(action.rand_min)
        .bind(action.rand_max)
        .bind(action.enabled)
        .bind(action.prefix_auto)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.actions, row.clone(), |a| a.id);
        Ok(row)
    }

    /// Writes `action` whole over the row with its id, as changed by `by`. Its bindings keep the type they copied
    /// when bound, as GNUWorld's do. A taken name is `Exists`.
    pub async fn update_action(&mut self, action: &SpamAction, by: &str) -> Result<()> {
        super::limits::action(action)?;
        let row: SpamAction = sqlx::query_as(concat!(
            "UPDATE dronescan.spam_actions SET name = $2, action_type = $3, duration = $4, reason = $5, delay = $6, \
             rand_min = $7, rand_max = $8, enabled = $9, prefix_auto = $10, modified_by = $11, modified_at = now() \
             WHERE id = $1 RETURNING ",
            action_cols!()
        ))
        .bind(action.id)
        .bind(&action.name)
        .bind(&action.action_type)
        .bind(action.duration)
        .bind(&action.reason)
        .bind(action.delay)
        .bind(action.rand_min)
        .bind(action.rand_max)
        .bind(action.enabled)
        .bind(action.prefix_auto)
        .bind(by)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        put_by_id(&mut self.cache.spam.actions, row, |a| a.id);
        Ok(())
    }

    /// Deletes the action `id` and its bindings to rules.
    pub async fn delete_action(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spam_actions WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        let spam = &mut self.cache.spam;
        spam.actions.retain(|a| a.id != id);
        spam.rule_actions.retain(|l| l.action_id != id);
        Ok(())
    }
}
