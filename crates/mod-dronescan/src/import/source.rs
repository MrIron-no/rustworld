//! Reading GNUWorld's rows (`doc/dronescan.sql`, after GNUWorld's migration 016). Its tables were created without
//! quoted names, so tables and columns are lower case.

use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool};

use super::{Context, ImportError};

#[derive(sqlx::FromRow)]
pub(super) struct SrcUser {
    pub(super) id: i32,
    pub(super) user_name: String,
    pub(super) created: i32,
    pub(super) last_seen: i32,
    pub(super) last_updated: i32,
    pub(super) last_updated_by: String,
    pub(super) access: i32,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcChannel {
    pub(super) name: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcSpy {
    pub(super) id: i32,
    pub(super) nickname: String,
    pub(super) username: String,
    pub(super) hostname: String,
    pub(super) ip: String,
    pub(super) realname: String,
    pub(super) account: Option<String>,
    pub(super) account_id: i32,
    pub(super) modes: String,
    pub(super) enabled: bool,
    pub(super) created_by: Option<i32>,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcEvent {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) event_type: String,
    pub(super) param: Option<String>,
    pub(super) target: i32,
    pub(super) case_sensitive: bool,
    pub(super) points: i32,
    pub(super) point_expiry: i32,
    pub(super) max_occurrence: Option<i32>,
    pub(super) requires_event_id: Option<i32>,
    pub(super) enabled: bool,
    pub(super) repeat_crossuser: bool,
    pub(super) repeat_min_count: i32,
    pub(super) repeat_exclusion_regex: Option<String>,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcRule {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) threshold: i32,
    pub(super) wait_on_rule_id: Option<i32>,
    pub(super) allchans: bool,
    pub(super) points_per: String,
    pub(super) score_globally: bool,
    pub(super) enabled: bool,
    pub(super) silent: bool,
    pub(super) report_source: String,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcRuleEvent {
    pub(super) rule_id: i32,
    pub(super) event_id: i32,
    pub(super) points_override: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcAction {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) action_type: String,
    pub(super) duration: Option<i32>,
    pub(super) reason: Option<String>,
    pub(super) delay: i32,
    pub(super) rand_min: Option<i32>,
    pub(super) rand_max: Option<i32>,
    pub(super) enabled: bool,
    pub(super) prefix_auto: bool,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcRuleAction {
    pub(super) id: i32,
    pub(super) rule_id: i32,
    pub(super) action_id: i32,
    pub(super) action_type: String,
    pub(super) action_duration_override: Option<i32>,
    pub(super) action_reason_override: Option<String>,
    pub(super) delay_override: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcExclusion {
    pub(super) id: i32,
    pub(super) exclusion_type: String,
    pub(super) value: String,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcMonitored {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) forcejoin: bool,
    pub(super) joinasservice: bool,
    pub(super) enabled: bool,
    pub(super) last_triggered_ts: Option<i32>,
    pub(super) last_triggered_rule: Option<String>,
    pub(super) second_spy_join_interval_min: Option<i32>,
    pub(super) created_ts: i32,
    pub(super) modified_ts: i32,
    pub(super) modified_by: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcRuleChannel {
    pub(super) rule_id: i32,
    pub(super) channel_name: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcChannelSpy {
    pub(super) channel_id: i32,
    pub(super) spyclient_id: i32,
}

/// GNUWorld's tables, read at once.
pub(super) struct Source {
    pub(super) users: Vec<SrcUser>,
    pub(super) channels: Vec<SrcChannel>,
    pub(super) spies: Vec<SrcSpy>,
    pub(super) events: Vec<SrcEvent>,
    pub(super) rules: Vec<SrcRule>,
    pub(super) rule_events: Vec<SrcRuleEvent>,
    pub(super) actions: Vec<SrcAction>,
    pub(super) rule_actions: Vec<SrcRuleAction>,
    pub(super) exclusions: Vec<SrcExclusion>,
    pub(super) monitored: Vec<SrcMonitored>,
    pub(super) rule_channels: Vec<SrcRuleChannel>,
    pub(super) channel_spies: Vec<SrcChannelSpy>,
}

/// Reads GNUWorld's tables in one read-only, repeatable-read transaction, so they are one consistent snapshot even
/// while GNUWorld keeps writing to them.
pub(super) async fn read_source(src: &PgPool) -> Result<Source, ImportError> {
    let mut tx = src
        .begin()
        .await
        .context(|| "starting the source transaction".to_owned())?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .context(|| "making the source transaction read-only".to_owned())?;
    let source = Source {
        users: fetch(
            &mut tx,
            "users",
            "SELECT id, user_name, created, last_seen, last_updated, last_updated_by, access FROM users ORDER BY id",
        )
        .await?,
        channels: fetch(
            &mut tx,
            "exceptionalchannels",
            "SELECT name FROM exceptionalchannels ORDER BY id",
        )
        .await?,
        spies: fetch(
            &mut tx,
            "spyclients",
            "SELECT id, nickname, username, hostname, ip, realname, account, account_id, modes, enabled, created_by, \
             created_ts, modified_ts, modified_by FROM spyclients ORDER BY id",
        )
        .await?,
        events: fetch(
            &mut tx,
            "spam_events",
            "SELECT id, name, description, event_type, param, target, case_sensitive, points, point_expiry, \
             max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex, \
             created_ts, modified_ts, modified_by FROM spam_events ORDER BY id",
        )
        .await?,
        rules: fetch(
            &mut tx,
            "spam_rules",
            "SELECT id, name, description, threshold, wait_on_rule_id, allchans, points_per, score_globally, enabled, \
             silent, report_source, created_ts, modified_ts, modified_by FROM spam_rules ORDER BY id",
        )
        .await?,
        rule_events: fetch(
            &mut tx,
            "spam_rule_events",
            "SELECT rule_id, event_id, points_override FROM spam_rule_events ORDER BY rule_id, event_id",
        )
        .await?,
        actions: fetch(
            &mut tx,
            "spam_actions",
            "SELECT id, name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto, \
             created_ts, modified_ts, modified_by FROM spam_actions ORDER BY id",
        )
        .await?,
        rule_actions: fetch(
            &mut tx,
            "spam_rule_actions",
            "SELECT id, rule_id, action_id, action_type, action_duration_override, action_reason_override, \
             delay_override FROM spam_rule_actions ORDER BY id",
        )
        .await?,
        exclusions: fetch(
            &mut tx,
            "spam_exclusions",
            "SELECT id, exclusion_type, value, created_ts, modified_ts, modified_by FROM spam_exclusions ORDER BY id",
        )
        .await?,
        monitored: fetch(
            &mut tx,
            "monitored_channels",
            "SELECT id, name, forcejoin, joinasservice, enabled, last_triggered_ts, last_triggered_rule, \
             second_spy_join_interval_min, created_ts, modified_ts, modified_by FROM monitored_channels ORDER BY id",
        )
        .await?,
        rule_channels: fetch(
            &mut tx,
            "spam_rule_channels",
            "SELECT rule_id, channel_name FROM spam_rule_channels ORDER BY rule_id, channel_name COLLATE \"C\"",
        )
        .await?,
        channel_spies: fetch(
            &mut tx,
            "monitored_channel_spyclients",
            "SELECT channel_id, spyclient_id FROM monitored_channel_spyclients ORDER BY channel_id, spyclient_id",
        )
        .await?,
    };
    // Nothing was written; ending the transaction either way releases the snapshot.
    tx.rollback()
        .await
        .context(|| "ending the source transaction".to_owned())?;
    Ok(source)
}

/// All rows of the source table `table` that `sql` selects.
async fn fetch<T>(
    conn: &mut PgConnection,
    table: &str,
    sql: &'static str,
) -> Result<Vec<T>, ImportError>
where
    T: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    sqlx::query_as(sql)
        .fetch_all(conn)
        .await
        .context(|| format!("reading the source table {table}"))
}
