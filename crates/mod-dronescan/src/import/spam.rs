//! The spam and spy tables of the import (see the parent module for the mapping).
//!
//! Rows with an id keep GNUWorld's where the target has no row with it; a row that cannot keep its id takes one past
//! both sides' highest, so it collides with nothing. A row whose natural key is already in the target is updated and
//! keeps the target's id, and its `modified_at` unless GNUWorld has one. No sequence is touched until the commit
//! ([`settle_sequences`]), so a dry run leaves them as they were.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;

use super::source::{
    SrcAction, SrcChannelSpy, SrcEvent, SrcExclusion, SrcMonitored, SrcRule, SrcRuleAction,
    SrcRuleChannel, SrcRuleEvent, SrcSpy,
};
use super::{Accounts, Context, ImportError, Report, account_of, non_empty, none_if_negative};
use crate::spam::graph::lower;

/// Source ids to target ids.
pub(super) type Ids = BTreeMap<i32, i32>;

/// The id of a new row of `dronescan.<table>` for the source id bound as `$1`: that id when the target does not use
/// it, else one past the target's highest id and the source's highest (bound as `$<max>`).
macro_rules! free_id {
    ($table:literal, $max:literal) => {
        concat!(
            "(SELECT CASE WHEN EXISTS (SELECT 1 FROM dronescan.",
            $table,
            " WHERE id = $1) THEN (SELECT GREATEST(coalesce(max(id), 0), $",
            $max,
            ") + 1 FROM dronescan.",
            $table,
            ") ELSE $1 END)"
        )
    };
}

/// GNUWorld's event types (HEAD, after its migration 002), which RustWorld's schema holds.
const EVENT_TYPES: [&str; 8] = [
    "TEXT",
    "TEXT_REPEAT",
    "ENTROPY_TEXT",
    "ENTROPY_NICK",
    "JOIN_CHANNEL",
    "USERMODE",
    "KICK_MSG",
    "KICK_COUNT",
];

/// The action types RustWorld's schema holds (GNUWorld's migration 014 removed REPORT).
const ACTION_TYPES: [&str; 2] = ["GLINE", "KILL"];

/// The exclusion types.
const EXCLUSION_TYPES: [&str; 5] = ["CHAN", "NICK", "IP", "OPER", "GATEWAYIP"];

/// The tables whose rows the import may give ids of its own.
const ID_TABLES: [&str; 7] = [
    "spy_clients",
    "spam_events",
    "spam_rules",
    "spam_actions",
    "spam_rule_actions",
    "spam_exclusions",
    "monitored_channels",
];

/// Moves each table's sequence to its highest id, so the next row a command adds takes the next one; a table with no
/// row is left as it is. Run only before a commit: `setval` is not undone by a rollback.
pub(super) async fn settle_sequences(conn: &mut PgConnection) -> Result<(), ImportError> {
    for table in ID_TABLES {
        // The table name is a constant of this module, never input.
        let sql = format!(
            "SELECT setval(pg_get_serial_sequence('dronescan.{table}', 'id'), max(id), true) \
             FROM dronescan.{table} HAVING max(id) > 0"
        );
        sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .context(|| format!("moving the sequence of dronescan.{table}"))?;
    }
    Ok(())
}

/// Whether `name` is a channel name the SPAM commands take (`commands::spam::chan`).
fn channel_name(name: &str) -> bool {
    name.starts_with('#') && !name.chars().any(|c| c == ' ' || c == ',' || c.is_control())
}

pub(super) async fn import_spies(
    conn: &mut PgConnection,
    spies: Vec<SrcSpy>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<Ids, ImportError> {
    report.table("spy_clients");
    let src_max = spies.iter().map(|s| s.id).max().unwrap_or(0);
    let mut ids = Ids::new();
    let mut seen = BTreeSet::new();
    for s in spies {
        let row = format!("{} (id {})", s.nickname, s.id);
        if !seen.insert(lower(&s.nickname)) {
            report.skip(
                "spyclients",
                row,
                "the same nick was imported under another case",
            );
            continue;
        }
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO dronescan.spy_clients AS t (id, nick, ident, host, ip, realname, account, account_id, modes, ",
            "enabled, created_by, created_at, modified_at, modified_by) VALUES (",
            free_id!("spy_clients", "15"),
            ", $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, ",
            super::secs_or_now!(12),
            ", ",
            super::secs_or_now!(13),
            ", $14) ON CONFLICT ((lower(nick))) DO UPDATE SET nick = EXCLUDED.nick, ident = EXCLUDED.ident, ",
            "host = EXCLUDED.host, ip = EXCLUDED.ip, realname = EXCLUDED.realname, account = EXCLUDED.account, ",
            "account_id = EXCLUDED.account_id, modes = EXCLUDED.modes, enabled = EXCLUDED.enabled, ",
            "modified_at = ", super::secs_or_keep!(13, "modified_at"), ", modified_by = EXCLUDED.modified_by RETURNING id"
        ))
        .bind(s.id)
        .bind(&s.nickname)
        .bind(&s.username)
        .bind(&s.hostname)
        .bind(&s.ip)
        .bind(&s.realname)
        .bind(non_empty(s.account))
        .bind(i64::from(s.account_id.max(0)))
        .bind(&s.modes)
        .bind(s.enabled)
        .bind(account_of(accounts, s.created_by))
        .bind(s.created_ts)
        .bind(s.modified_ts)
        .bind(account_of(accounts, s.modified_by))
        .bind(src_max)
        .fetch_one(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spy_clients for {row}"))?;
        ids.insert(s.id, id);
        report.add("spy_clients");
    }
    Ok(ids)
}

pub(super) async fn import_events(
    conn: &mut PgConnection,
    events: Vec<SrcEvent>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<Ids, ImportError> {
    report.table("spam_events");
    let src_max = events.iter().map(|e| e.id).max().unwrap_or(0);
    let mut ids = Ids::new();
    let mut requires = Vec::new();
    let mut seen = BTreeSet::new();
    for e in events {
        let row = format!("{} (id {})", e.name, e.id);
        if !EVENT_TYPES.contains(&e.event_type.as_str()) {
            report.skip(
                "spam_events",
                row,
                format!("event type {:?} is not GNUWorld's", e.event_type),
            );
            continue;
        }
        if !(0..=255).contains(&e.target) {
            report.skip(
                "spam_events",
                row,
                format!("target {} is outside 0 to 255", e.target),
            );
            continue;
        }
        if !seen.insert(lower(&e.name)) {
            report.skip(
                "spam_events",
                row,
                "the same name was imported under another case",
            );
            continue;
        }
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO dronescan.spam_events AS t (id, name, description, event_type, param, target, case_sensitive, ",
            "points, point_expiry, max_occurrence, enabled, repeat_crossuser, repeat_min_count, ",
            "repeat_exclusion_regex, created_at, modified_at, modified_by) VALUES (",
            free_id!("spam_events", "18"),
            ", $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, ",
            super::secs_or_now!(15),
            ", ",
            super::secs_or_now!(16),
            ", $17) ON CONFLICT ((lower(name))) DO UPDATE SET name = EXCLUDED.name, ",
            "description = EXCLUDED.description, event_type = EXCLUDED.event_type, param = EXCLUDED.param, ",
            "target = EXCLUDED.target, case_sensitive = EXCLUDED.case_sensitive, points = EXCLUDED.points, ",
            "point_expiry = EXCLUDED.point_expiry, max_occurrence = EXCLUDED.max_occurrence, ",
            "enabled = EXCLUDED.enabled, repeat_crossuser = EXCLUDED.repeat_crossuser, ",
            "repeat_min_count = EXCLUDED.repeat_min_count, repeat_exclusion_regex = EXCLUDED.repeat_exclusion_regex, ",
            "modified_at = ", super::secs_or_keep!(16, "modified_at"), ", modified_by = EXCLUDED.modified_by RETURNING id"
        ))
        .bind(e.id)
        .bind(&e.name)
        .bind(e.description)
        .bind(&e.event_type)
        .bind(e.param)
        .bind(e.target)
        .bind(e.case_sensitive)
        .bind(e.points)
        .bind(e.point_expiry)
        .bind(none_if_negative(e.max_occurrence))
        .bind(e.enabled)
        .bind(e.repeat_crossuser)
        .bind(e.repeat_min_count)
        .bind(e.repeat_exclusion_regex)
        .bind(e.created_ts)
        .bind(e.modified_ts)
        .bind(account_of(accounts, e.modified_by))
        .bind(src_max)
        .fetch_one(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_events for {row}"))?;
        ids.insert(e.id, id);
        requires.push((id, e.name.clone(), e.requires_event_id));
        report.add("spam_events");
    }
    // Stored and inert, as in GNUWorld: an event that was not imported is none, and listed.
    for (id, name, req) in requires {
        let mapped = req.and_then(|r| ids.get(&r).copied());
        if let (Some(r), None) = (req, mapped) {
            report.skip(
                "spam_events",
                format!("{name} requires_event_id {r}"),
                "that event was not imported: written as none",
            );
        }
        let req = mapped;
        sqlx::query("UPDATE dronescan.spam_events SET requires_event_id = $2 WHERE id = $1")
            .bind(id)
            .bind(req)
            .execute(&mut *conn)
            .await
            .context(|| format!("writing dronescan.spam_events {id}'s requires_event_id"))?;
    }
    Ok(ids)
}

pub(super) async fn import_rules(
    conn: &mut PgConnection,
    rules: Vec<SrcRule>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<Ids, ImportError> {
    report.table("spam_rules");
    let src_max = rules.iter().map(|r| r.id).max().unwrap_or(0);
    let mut ids = Ids::new();
    let mut waits = Vec::new();
    let mut seen = BTreeSet::new();
    for r in rules {
        let row = format!("{} (id {})", r.name, r.id);
        if !seen.insert(lower(&r.name)) {
            report.skip(
                "spam_rules",
                row,
                "the same name was imported under another case",
            );
            continue;
        }
        // GNUWorld scores per IP only for exactly `IP` (dronescan.cc 3042) and signs as the spy only for exactly
        // `SPYCLIENT` (dronescan.cc 3403); anything else is its default.
        let points_per = if r.points_per == "IP" { "IP" } else { "CLIENT" };
        let report_source = if r.report_source == "SPYCLIENT" {
            "SPYCLIENT"
        } else {
            "BOT"
        };
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO dronescan.spam_rules AS t (id, name, description, threshold, allchans, points_per, ",
            "score_globally, enabled, silent, report_source, created_at, modified_at, modified_by) VALUES (",
            free_id!("spam_rules", "14"),
            ", $2, $3, $4, $5, $6, $7, $8, $9, $10, ",
            super::secs_or_now!(11),
            ", ",
            super::secs_or_now!(12),
            ", $13) ON CONFLICT ((lower(name))) DO UPDATE SET name = EXCLUDED.name, ",
            "description = EXCLUDED.description, threshold = EXCLUDED.threshold, allchans = EXCLUDED.allchans, ",
            "points_per = EXCLUDED.points_per, score_globally = EXCLUDED.score_globally, enabled = EXCLUDED.enabled, ",
            "silent = EXCLUDED.silent, report_source = EXCLUDED.report_source, modified_at = ", super::secs_or_keep!(12, "modified_at"), ", ",
            "modified_by = EXCLUDED.modified_by RETURNING id"
        ))
        .bind(r.id)
        .bind(&r.name)
        .bind(r.description)
        .bind(r.threshold)
        .bind(r.allchans)
        .bind(points_per)
        .bind(r.score_globally)
        .bind(r.enabled)
        .bind(r.silent)
        .bind(report_source)
        .bind(r.created_ts)
        .bind(r.modified_ts)
        .bind(account_of(accounts, r.modified_by))
        .bind(src_max)
        .fetch_one(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_rules for {row}"))?;
        ids.insert(r.id, id);
        waits.push((id, r.name.clone(), r.wait_on_rule_id));
        report.add("spam_rules");
    }
    for (id, name, wait) in waits {
        let mapped = wait.and_then(|w| ids.get(&w).copied());
        if let (Some(w), None) = (wait, mapped) {
            report.skip(
                "spam_rules",
                format!("{name} wait_on_rule_id {w}"),
                "that rule was not imported: written as none",
            );
        }
        let wait = mapped;
        sqlx::query("UPDATE dronescan.spam_rules SET wait_on_rule_id = $2 WHERE id = $1")
            .bind(id)
            .bind(wait)
            .execute(&mut *conn)
            .await
            .context(|| format!("writing dronescan.spam_rules {id}'s wait_on_rule_id"))?;
    }
    Ok(ids)
}

pub(super) async fn import_rule_events(
    conn: &mut PgConnection,
    links: Vec<SrcRuleEvent>,
    rules: &Ids,
    events: &Ids,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("spam_rule_events");
    for l in links {
        let row = format!("rule {} event {}", l.rule_id, l.event_id);
        let (Some(rule), Some(event)) = (rules.get(&l.rule_id), events.get(&l.event_id)) else {
            report.skip(
                "spam_rule_events",
                row,
                "its rule or event was not imported",
            );
            continue;
        };
        sqlx::query(
            "INSERT INTO dronescan.spam_rule_events (rule_id, event_id, points_override) VALUES ($1, $2, $3) \
             ON CONFLICT (rule_id, event_id) DO UPDATE SET points_override = EXCLUDED.points_override",
        )
        .bind(rule)
        .bind(event)
        .bind(none_if_negative(l.points_override))
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_rule_events for {row}"))?;
        report.add("spam_rule_events");
    }
    Ok(())
}

pub(super) async fn import_actions(
    conn: &mut PgConnection,
    actions: Vec<SrcAction>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<Ids, ImportError> {
    report.table("spam_actions");
    let src_max = actions.iter().map(|a| a.id).max().unwrap_or(0);
    let mut ids = Ids::new();
    let mut seen = BTreeSet::new();
    for a in actions {
        let row = format!("{} (id {})", a.name, a.id);
        if !ACTION_TYPES.contains(&a.action_type.as_str()) {
            report.skip(
                "spam_actions",
                row,
                format!("action type {:?} is not GLINE or KILL", a.action_type),
            );
            continue;
        }
        if !seen.insert(lower(&a.name)) {
            report.skip(
                "spam_actions",
                row,
                "the same name was imported under another case",
            );
            continue;
        }
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO dronescan.spam_actions AS t (id, name, action_type, duration, reason, delay, rand_min, rand_max, ",
            "enabled, prefix_auto, created_at, modified_at, modified_by) VALUES (",
            free_id!("spam_actions", "14"),
            ", $2, $3, $4, $5, $6, $7, $8, $9, $10, ",
            super::secs_or_now!(11),
            ", ",
            super::secs_or_now!(12),
            ", $13) ON CONFLICT ((lower(name))) DO UPDATE SET name = EXCLUDED.name, ",
            "action_type = EXCLUDED.action_type, duration = EXCLUDED.duration, reason = EXCLUDED.reason, ",
            "delay = EXCLUDED.delay, rand_min = EXCLUDED.rand_min, rand_max = EXCLUDED.rand_max, ",
            "enabled = EXCLUDED.enabled, prefix_auto = EXCLUDED.prefix_auto, modified_at = ", super::secs_or_keep!(12, "modified_at"), ", ",
            "modified_by = EXCLUDED.modified_by RETURNING id"
        ))
        .bind(a.id)
        .bind(&a.name)
        .bind(&a.action_type)
        .bind(none_if_negative(a.duration))
        .bind(a.reason)
        .bind(a.delay)
        .bind(none_if_negative(a.rand_min))
        .bind(none_if_negative(a.rand_max))
        .bind(a.enabled)
        .bind(a.prefix_auto)
        .bind(a.created_ts)
        .bind(a.modified_ts)
        .bind(account_of(accounts, a.modified_by))
        .bind(src_max)
        .fetch_one(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_actions for {row}"))?;
        ids.insert(a.id, id);
        report.add("spam_actions");
    }
    Ok(ids)
}

pub(super) async fn import_rule_actions(
    conn: &mut PgConnection,
    links: Vec<SrcRuleAction>,
    rules: &Ids,
    actions: &Ids,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("spam_rule_actions");
    let src_max = links.iter().map(|l| l.id).max().unwrap_or(0);
    for l in links {
        let row = format!("{} (rule {} action {})", l.id, l.rule_id, l.action_id);
        let (Some(rule), Some(action)) = (rules.get(&l.rule_id), actions.get(&l.action_id)) else {
            report.skip(
                "spam_rule_actions",
                row,
                "its rule or action was not imported",
            );
            continue;
        };
        if !ACTION_TYPES.contains(&l.action_type.as_str()) {
            report.skip(
                "spam_rule_actions",
                row,
                format!("action type {:?} is not GLINE or KILL", l.action_type),
            );
            continue;
        }
        sqlx::query(concat!(
            "INSERT INTO dronescan.spam_rule_actions AS t (id, rule_id, action_id, action_type, action_duration_override, ",
            "action_reason_override, delay_override) VALUES (",
            free_id!("spam_rule_actions", "8"),
            ", $2, $3, $4, $5, $6, $7) ON CONFLICT (rule_id, action_id) DO UPDATE SET ",
            "action_type = EXCLUDED.action_type, action_duration_override = EXCLUDED.action_duration_override, ",
            "action_reason_override = EXCLUDED.action_reason_override, delay_override = EXCLUDED.delay_override"
        ))
        .bind(l.id)
        .bind(rule)
        .bind(action)
        .bind(&l.action_type)
        .bind(none_if_negative(l.action_duration_override))
        .bind(l.action_reason_override)
        .bind(none_if_negative(l.delay_override))
        .bind(src_max)
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_rule_actions for {row}"))?;
        report.add("spam_rule_actions");
    }
    Ok(())
}

pub(super) async fn import_exclusions(
    conn: &mut PgConnection,
    exclusions: Vec<SrcExclusion>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("spam_exclusions");
    let src_max = exclusions.iter().map(|x| x.id).max().unwrap_or(0);
    for x in exclusions {
        let row = format!("{} {} (id {})", x.exclusion_type, x.value, x.id);
        if !EXCLUSION_TYPES.contains(&x.exclusion_type.as_str()) {
            report.skip(
                "spam_exclusions",
                row,
                format!("exclusion type {:?} is not GNUWorld's", x.exclusion_type),
            );
            continue;
        }
        sqlx::query(concat!(
            "INSERT INTO dronescan.spam_exclusions AS t (id, exclusion_type, value, created_at, modified_at, modified_by) ",
            "VALUES (",
            free_id!("spam_exclusions", "7"),
            ", $2, $3, ",
            super::secs_or_now!(4),
            ", ",
            super::secs_or_now!(5),
            ", $6) ON CONFLICT (exclusion_type, value) DO UPDATE SET modified_at = ", super::secs_or_keep!(5, "modified_at"), ", ",
            "modified_by = EXCLUDED.modified_by"
        ))
        .bind(x.id)
        .bind(&x.exclusion_type)
        .bind(&x.value)
        .bind(x.created_ts)
        .bind(x.modified_ts)
        .bind(account_of(accounts, x.modified_by))
        .bind(src_max)
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_exclusions for {row}"))?;
        report.add("spam_exclusions");
    }
    Ok(())
}

pub(super) async fn import_monitored(
    conn: &mut PgConnection,
    channels: Vec<SrcMonitored>,
    accounts: &Accounts,
    report: &mut Report,
) -> Result<Ids, ImportError> {
    report.table("monitored_channels");
    let src_max = channels.iter().map(|c| c.id).max().unwrap_or(0);
    let mut ids = Ids::new();
    let mut seen = BTreeSet::new();
    for c in channels {
        let row = format!("{} (id {})", c.name, c.id);
        if !channel_name(&c.name) {
            report.skip("monitored_channels", row, "not a channel name");
            continue;
        }
        // In lower case, as SPAM CHAN ADD stores it (GNUWorld's does too).
        let name = lower(&c.name);
        if !seen.insert(name.clone()) {
            report.skip(
                "monitored_channels",
                row,
                "the same channel was imported under another case",
            );
            continue;
        }
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO dronescan.monitored_channels AS t (id, name, forcejoin, joinasservice, enabled, ",
            "last_triggered_at, last_triggered_rule, second_spy_join_interval_min, created_at, modified_at, ",
            "modified_by) VALUES (",
            free_id!("monitored_channels", "12"),
            ", $2, $3, $4, $5, to_timestamp($6::int8), $7, $8, ",
            super::secs_or_now!(9),
            ", ",
            super::secs_or_now!(10),
            ", $11) ON CONFLICT (name) DO UPDATE SET forcejoin = EXCLUDED.forcejoin, ",
            "joinasservice = EXCLUDED.joinasservice, enabled = EXCLUDED.enabled, ",
            "last_triggered_at = EXCLUDED.last_triggered_at, last_triggered_rule = EXCLUDED.last_triggered_rule, ",
            "second_spy_join_interval_min = EXCLUDED.second_spy_join_interval_min, ",
            "modified_at = ", super::secs_or_keep!(10, "modified_at"), ", modified_by = EXCLUDED.modified_by RETURNING id"
        ))
        .bind(c.id)
        .bind(&name)
        .bind(c.forcejoin)
        .bind(c.joinasservice)
        .bind(c.enabled)
        .bind(c.last_triggered_ts)
        .bind(c.last_triggered_rule)
        .bind(none_if_negative(c.second_spy_join_interval_min))
        .bind(c.created_ts)
        .bind(c.modified_ts)
        .bind(account_of(accounts, c.modified_by))
        .bind(src_max)
        .fetch_one(&mut *conn)
        .await
        .context(|| format!("writing dronescan.monitored_channels for {row}"))?;
        ids.insert(c.id, id);
        report.add("monitored_channels");
    }
    Ok(ids)
}

pub(super) async fn import_rule_channels(
    conn: &mut PgConnection,
    links: Vec<SrcRuleChannel>,
    rules: &Ids,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("spam_rule_channels");
    for l in links {
        let row = format!("rule {} {}", l.rule_id, l.channel_name);
        let Some(rule) = rules.get(&l.rule_id) else {
            report.skip("spam_rule_channels", row, "its rule was not imported");
            continue;
        };
        // GNUWorld's ADDCHAN lower-cases the name (SPAMCommand.cc 1309) and REMCHAN compares it exactly.
        let added = sqlx::query(
            "INSERT INTO dronescan.spam_rule_channels (rule_id, channel_name) VALUES ($1, $2) \
             ON CONFLICT (rule_id, channel_name) DO NOTHING",
        )
        .bind(rule)
        .bind(lower(&l.channel_name))
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.spam_rule_channels for {row}"))?
        .rows_affected();
        if added > 0 {
            report.add("spam_rule_channels");
        }
    }
    Ok(())
}

pub(super) async fn import_channel_spies(
    conn: &mut PgConnection,
    links: Vec<SrcChannelSpy>,
    channels: &Ids,
    spies: &Ids,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("monitored_channel_spy_clients");
    for l in links {
        let row = format!("channel {} spy client {}", l.channel_id, l.spyclient_id);
        let (Some(channel), Some(spy)) = (channels.get(&l.channel_id), spies.get(&l.spyclient_id))
        else {
            report.skip(
                "monitored_channel_spyclients",
                row,
                "its channel or spy client was not imported",
            );
            continue;
        };
        let added = sqlx::query(
            "INSERT INTO dronescan.monitored_channel_spy_clients (channel_id, spy_client_id) VALUES ($1, $2) \
             ON CONFLICT (channel_id, spy_client_id) DO NOTHING",
        )
        .bind(channel)
        .bind(spy)
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.monitored_channel_spy_clients for {row}"))?
        .rows_affected();
        if added > 0 {
            report.add("monitored_channel_spy_clients");
        }
    }
    Ok(())
}
