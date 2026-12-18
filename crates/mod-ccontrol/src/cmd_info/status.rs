//! The module's own figures: MAXUSERS (and the record [`user_connected`] keeps), STATUS and LASTCOM.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustworld_core::{AuditEntry, AuditError, BoxFuture, Ctx, StateSeq};
use rustworld_mesh::State;
use rustworld_util::text::sanitize;
use rustworld_util::time::{format_ago, format_duration, format_time, now_unix_ms, time_and_age};
use tracing::Level as LogLevel;

use super::{clean, now_ms, unsigned_ms};
use crate::CControl;
use crate::commands::{CommandCtx, Reply};
use crate::store::{MaxUsers, Store};

/// LASTCOM's line count without an argument, and the most it shows.
const LASTCOM_DEFAULT: usize = 20;
const LASTCOM_MAX: usize = 100;

/// What the information commands keep between messages.
#[derive(Debug, Default)]
pub(crate) struct InfoState {
    /// When the instance was initialised (unix ms); 0 before.
    pub(crate) started_ms: u64,
    /// The highest user count recorded, read from the store on load ([`prime_max_users`]); a new maximum is written
    /// only above it. `None` when it could not be read: every new count is then offered to the table, which keeps the
    /// higher one.
    pub(crate) max_users: Option<u32>,
    /// Writes new maxima to the table off the module task.
    pub(crate) max_users_writer: MaxUsersWriter,
}

/// How often a failing user count record is warned about.
const WARN_INTERVAL_MS: u64 = 60_000;

/// Whether a warning last given at `last` (unix ms) may be repeated at `now`; if so `last` becomes `now`.
fn warn_due(last: &mut Option<u64>, now: u64) -> bool {
    let due = last.is_none_or(|at| now < at || now - at >= WARN_INTERVAL_MS);
    if due {
        *last = Some(now);
    }
    due
}

/// MAXUSERS: the current user count and the highest one recorded.
///
/// As GNUWorld, the count is of every client on the network, services' pseudo-users included.
pub(crate) fn maxusers_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let current = cx.ctx.net().state().users.len();
        match cx.store.max_users().await {
            Ok(max) => maxusers_lines(current, max.as_ref(), now_unix_ms()),
            Err(e) => {
                let text = format!("MAXUSERS: {e}");
                cx.ctx.log_event(LogLevel::WARN, None, &text);
                vec!["Error while reading the maximum number of users".to_owned()]
            }
        }
    })
}

/// The MAXUSERS reply for `current` users and the recorded maximum `max`.
pub(crate) fn maxusers_lines(current: usize, max: Option<&MaxUsers>, now: u64) -> Reply {
    let mut out = vec![format!("Current number of users is: {current}")];
    match max {
        Some(m) => {
            out.push(format!(
                "Maximum number of users ever recorded is: {}",
                m.count
            ));
            out.push(format!(
                "Recorded on {}",
                time_and_age(unsigned_ms(m.at), now)
            ));
        }
        None => out.push("No maximum number of users has been recorded yet".to_owned()),
    }
    out
}

/// Reads the recorded maximum user count into `info` (on load), so a connect never waits for the table. A failure is
/// logged; the cache then stays empty.
pub(crate) async fn prime_max_users(ctx: &Ctx, info: &mut InfoState, store: &Store) {
    match store.max_users().await {
        Ok(max) => {
            info.max_users = Some(max.map_or(0, |m| u32::try_from(m.count).unwrap_or(0)));
        }
        Err(e) => {
            let text = format!("reading the maximum number of users failed: {e}");
            ctx.log_event(LogLevel::WARN, None, &text);
        }
    }
}

/// On a user connecting: records the network's user count in `net` (every client, services' pseudo-users included)
/// if it is a new maximum. It never waits: the write goes to the [`MaxUsersWriter`].
pub(crate) fn user_connected(module: &mut CControl, ctx: &Ctx, net: &State) {
    let Some(store) = module.store.as_ref() else {
        return;
    };
    let count = u32::try_from(net.users.len()).unwrap_or(u32::MAX);
    let info = &mut module.info;
    if info.max_users.is_some_and(|max| count <= max) {
        return;
    }
    info.max_users = Some(count);
    info.max_users_writer
        .record(ctx, store.pool.clone(), count, now_ms());
}

/// What the [`MaxUsersWriter`] shares with its task.
#[derive(Debug, Default)]
struct WriterState {
    /// The newest maximum not written yet: (count, unix ms).
    latest: Option<(u32, i64)>,
    /// Whether a task is writing.
    running: bool,
    /// When a failed write was last warned about (unix ms), so a database that stays down warns once a minute rather
    /// than on every connect.
    warned_ms: Option<u64>,
    /// How many writes were made.
    writes: u64,
}

/// Writes new maximum user counts on a task of its own, one write at a time: a count recorded while a write is under
/// way replaces any other waiting count, so a burst of connects ends in one more write of the latest maximum rather than
/// one write each. The table keeps only a higher count, so a late write never lowers it.
#[derive(Debug, Clone, Default)]
pub(crate) struct MaxUsersWriter {
    state: Arc<Mutex<WriterState>>,
}

impl MaxUsersWriter {
    fn lock(&self) -> std::sync::MutexGuard<'_, WriterState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `count` users seen at `at` (unix ms) for writing to the table of `pool`, starting the writing task if
    /// none runs.
    pub(crate) fn record(&self, ctx: &Ctx, pool: sqlx::PgPool, count: u32, at: i64) {
        {
            let mut state = self.lock();
            if state.latest.is_none_or(|(c, _)| count > c) {
                state.latest = Some((count, at));
            }
            if state.running {
                return;
            }
            state.running = true;
        }
        let (writer, ctx) = (self.clone(), ctx.clone());
        tokio::spawn(async move {
            loop {
                let next = {
                    let mut state = writer.lock();
                    let next = state.latest.take();
                    if next.is_none() {
                        state.running = false;
                    }
                    next
                };
                let Some((count, at)) = next else {
                    return;
                };
                let result = crate::store::record_max_users(&pool, count, at).await;
                let mut state = writer.lock();
                state.writes += 1;
                if let Err(e) = result
                    && warn_due(&mut state.warned_ms, now_unix_ms())
                {
                    drop(state);
                    let text = format!("recording the maximum number of users failed: {e}");
                    ctx.log_event(LogLevel::WARN, None, &text);
                }
            }
        });
    }

    /// Waits until nothing is left to write; returns how many writes were made in all. For tests.
    #[cfg(test)]
    pub(crate) async fn idle(&self) -> u64 {
        loop {
            {
                let state = self.lock();
                if !state.running {
                    return state.writes;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// What STATUS reports.
pub(crate) struct StatusFacts {
    /// When the instance was initialised (unix ms; 0 when unknown).
    pub(crate) started_ms: u64,
    pub(crate) opers: usize,
    /// Active G-lines on the network.
    pub(crate) glines: usize,
    pub(crate) groups: usize,
    pub(crate) netblocks: usize,
    pub(crate) nomode: usize,
    /// Users on the network.
    pub(crate) users: usize,
    pub(crate) burst_count: u32,
    pub(crate) burst_interval: Duration,
    /// Whether the audit log can be read.
    pub(crate) audit: Result<(), AuditError>,
    /// The core's current state.
    pub(crate) core: CoreState,
}

/// The core's state as STATUS shows it.
pub(crate) enum CoreState {
    /// The instance does not have core control.
    NoControl,
    /// The core did not answer; the error is logged.
    Unavailable,
    /// The core has no state yet.
    NoState,
    /// The core's current state number.
    Seq(StateSeq),
}

/// STATUS: the module's diagnostics.
pub(crate) fn status_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let net = cx.ctx.net();
        let now = now_unix_ms();
        let store = cx.store.snapshot();
        let audit = cx.ctx.audit_recent(1).await.map(|_| ());
        if let Err(e @ AuditError::Db(_)) = &audit {
            let text = format!("STATUS: reading the audit log failed: {e}");
            cx.ctx.log_event(LogLevel::WARN, None, &text);
        }
        let core = match cx.ctx.control() {
            None => CoreState::NoControl,
            Some(control) => match control.status().await {
                Ok(status) => status.seq.map_or(CoreState::NoState, CoreState::Seq),
                Err(e) => {
                    let text = format!("STATUS: reading the core state failed: {e}");
                    cx.ctx.log_event(LogLevel::WARN, None, &text);
                    CoreState::Unavailable
                }
            },
        };
        let facts = StatusFacts {
            started_ms: cx.info.started_ms,
            opers: store.opers.len(),
            glines: net
                .glines()
                .iter()
                .filter(|g| g.active && g.expire_ms > now)
                .count(),
            groups: store.limit_groups.len(),
            netblocks: store.netblocks.len(),
            nomode: store.nomode.len(),
            users: net.state().users.len(),
            burst_count: store.settings.gline_burst_count,
            burst_interval: store.settings.gline_burst_interval,
            audit,
            core,
        };
        status_lines(&facts, now)
    })
}

/// The STATUS reply for `f`.
pub(crate) fn status_lines(f: &StatusFacts, now: u64) -> Reply {
    let uptime = if f.started_ms == 0 {
        "unknown".to_owned()
    } else {
        format!(
            "{} [since {}]",
            format_ago(f.started_ms, now),
            format_time(f.started_ms)
        )
    };
    let audit = match &f.audit {
        Ok(()) => "available".to_owned(),
        Err(AuditError::NotConfigured) => "not configured".to_owned(),
        Err(AuditError::NotReady) => "not ready".to_owned(),
        Err(AuditError::Disabled) => "disabled".to_owned(),
        Err(_) => "unreadable (see the log)".to_owned(),
    };
    let core = match &f.core {
        CoreState::NoControl => "not available (the instance does not have control)".to_owned(),
        CoreState::Seq(seq) => format!("seq {}", seq.0),
        CoreState::NoState => "no state yet".to_owned(),
        CoreState::Unavailable => "unavailable (see the log)".to_owned(),
    };
    vec![
        format!("Service uptime: {uptime}"),
        format!("Users on the network: {}", f.users),
        format!(
            "Opers: {}, Active G-lines: {}, Limit groups: {}, Netblocks: {}, NOMODE channels: {}",
            f.opers, f.glines, f.groups, f.netblocks, f.nomode
        ),
        format!(
            "(Gline Burst) - GBCount: {}, GBInterval: {}",
            f.burst_count,
            format_duration(f.burst_interval)
        ),
        format!("Audit log: {audit}"),
        format!("Core state: {core}"),
    ]
}

/// LASTCOM [lines] [days]: the instance's audited commands. Without `days`, the latest ones, oldest first; with it,
/// the first ones from that many days back on, newest first. GNUWorld prints its query's rows in reverse either way:
/// the latest come newest first and the ones from `days` back oldest first.
pub(crate) fn lastcom_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let wanted = match lastcom_args(cx.args) {
            Ok(wanted) => wanted,
            Err(refusal) => return vec![refusal],
        };
        let result = match lastcom_since(wanted, now_unix_ms()) {
            Some(since) => cx.ctx.audit_since(wanted.count, since).await,
            None => cx.ctx.audit_recent(wanted.count).await,
        }
        .map(reversed);
        if let Err(AuditError::Db(e)) = &result {
            let text = format!("LASTCOM: {e}");
            cx.ctx.log_event(LogLevel::WARN, None, &text);
        }
        lastcom_lines(result, wanted)
    })
}

/// `entries` in reverse order.
fn reversed(mut entries: Vec<AuditEntry>) -> Vec<AuditEntry> {
    entries.reverse();
    entries
}

/// Where LASTCOM's list starts when `wanted` asks for it at `now` (unix ms): `days` back, or `None` for the latest
/// records.
pub(crate) fn lastcom_since(wanted: LastcomArgs, now: u64) -> Option<i64> {
    (wanted.days > 0)
        .then(|| now.saturating_sub(u64::from(wanted.days) * 86_400_000))
        .and_then(|ms| i64::try_from(ms).ok())
}

/// The longest LASTCOM looks back, in days.
const LASTCOM_MAX_DAYS: u32 = 365;

/// What LASTCOM shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LastcomArgs {
    /// How many records at most.
    pub count: usize,
    /// How many days back, at most; 0 for no limit.
    pub days: u32,
}

/// What LASTCOM with `args` shows: [`LASTCOM_DEFAULT`] records without an argument, at most [`LASTCOM_MAX`], from
/// at most [`LASTCOM_MAX_DAYS`] days back.
pub(crate) fn lastcom_args(args: &[String]) -> Result<LastcomArgs, String> {
    let count = match args.first().map(|w| w.parse::<usize>()) {
        None => LASTCOM_DEFAULT,
        Some(Ok(n)) if n > 0 => n.min(LASTCOM_MAX),
        Some(_) => {
            return Err(format!(
                "The number of lines must be a number from 1 to {LASTCOM_MAX}"
            ));
        }
    };
    let days = match args.get(1).map(|w| w.parse::<u32>()) {
        None => 0,
        Some(Ok(d)) if d > LASTCOM_MAX_DAYS => {
            return Err("You can't see the log for more than a year ago".to_owned());
        }
        Some(Ok(d)) => d,
        Some(Err(_)) => {
            return Err(format!(
                "The number of days must be a number from 0 to {LASTCOM_MAX_DAYS}"
            ));
        }
    };
    Ok(LastcomArgs { count, days })
}

/// The LASTCOM reply for the records read (in the order shown) or the failure to read them, `wanted` asking for them.
pub(crate) fn lastcom_lines(
    result: Result<Vec<AuditEntry>, AuditError>,
    wanted: LastcomArgs,
) -> Reply {
    let entries = match result {
        Ok(entries) => entries,
        Err(AuditError::NotConfigured) => {
            return vec!["The audit log is not configured".to_owned()];
        }
        Err(AuditError::NotReady) => return vec!["The audit log is not ready yet".to_owned()],
        Err(AuditError::Disabled) => return vec!["The audit log is disabled".to_owned()],
        Err(AuditError::Db(_)) => return vec!["The audit log could not be read".to_owned()],
    };
    let mut out = vec![format!(
        "Listing last {} messages from day {}",
        wanted.count, wanted.days
    )];
    out.extend(entries.iter().map(|e| {
        let line = format!(
            "[{}] ({}) {}: {} {}",
            format_time(unsigned_ms(e.ts_unix_ms)),
            clean(e.actor_account.as_deref().unwrap_or("-")),
            clean(&e.actor),
            sanitize(&e.command),
            clean(&e.args)
        );
        line.trim_end().to_owned()
    }));
    out.push("End of command log".to_owned());
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use rustworld_core::{CtxParts, Delivery, Module, NetEvent};
    use rustworld_mesh::SessionId;
    use rustworld_mesh::testkit::StateBuilder;

    use super::super::test_support::{NOW, args, strs};
    use super::*;
    use crate::commands::tests::Fixture;

    #[test]
    fn maxusers_lines_with_and_without_a_record() {
        let at = i64::try_from(NOW).unwrap() - 7_200_000;
        assert_eq!(
            maxusers_lines(3, Some(&MaxUsers { count: 10, at }), NOW),
            strs(&[
                "Current number of users is: 3",
                "Maximum number of users ever recorded is: 10",
                "Recorded on 2026-12-15 10:34:56 UTC (2h ago)",
            ])
        );
        assert_eq!(
            maxusers_lines(3, None, NOW),
            strs(&[
                "Current number of users is: 3",
                "No maximum number of users has been recorded yet",
            ])
        );
    }

    #[test]
    fn status_lines_show_the_facts() {
        let facts = StatusFacts {
            started_ms: NOW - 90_000,
            opers: 2,
            glines: 4,
            groups: 3,
            netblocks: 5,
            nomode: 1,
            users: 42,
            burst_count: 5,
            burst_interval: Duration::from_secs(5),
            audit: Ok(()),
            core: CoreState::Seq(StateSeq(17)),
        };
        assert_eq!(
            status_lines(&facts, NOW),
            strs(&[
                "Service uptime: 1m30s [since 2026-12-15 12:33:26 UTC]",
                "Users on the network: 42",
                "Opers: 2, Active G-lines: 4, Limit groups: 3, Netblocks: 5, NOMODE channels: 1",
                "(Gline Burst) - GBCount: 5, GBInterval: 5s",
                "Audit log: available",
                "Core state: seq 17",
            ])
        );
        let facts = StatusFacts {
            audit: Err(AuditError::NotReady),
            core: CoreState::NoControl,
            ..facts
        };
        let lines = status_lines(&facts, NOW);
        assert_eq!(lines[4], "Audit log: not ready");
        assert_eq!(
            lines[5],
            "Core state: not available (the instance does not have control)"
        );
        let facts = StatusFacts {
            audit: Err(AuditError::Disabled),
            core: CoreState::NoState,
            ..facts
        };
        let lines = status_lines(&facts, NOW);
        assert_eq!(lines[4], "Audit log: disabled");
        assert_eq!(lines[5], "Core state: no state yet");
        // The core's error goes to the log, not to the reply.
        let facts = StatusFacts {
            core: CoreState::Unavailable,
            ..facts
        };
        assert_eq!(
            status_lines(&facts, NOW)[5],
            "Core state: unavailable (see the log)"
        );
    }

    fn entry(ts: u64, account: Option<&str>, command: &str, args: &str) -> AuditEntry {
        AuditEntry {
            id: 0,
            ts_unix_ms: i64::try_from(ts).unwrap(),
            actor_account: account.map(str::to_owned),
            actor: "alice!a@a.example".to_owned(),
            command: command.to_owned(),
            args: args.to_owned(),
            outcome: None,
        }
    }

    const ALL: LastcomArgs = LastcomArgs { count: 20, days: 0 };

    #[test]
    fn lastcom_lines_oldest_first() {
        let entries = vec![
            entry(NOW - 60_000, None, "GLINE", "*@x 1h spam"),
            entry(NOW, Some("alice"), "MAXUSERS", ""),
        ];
        assert_eq!(
            lastcom_lines(Ok(entries), ALL),
            strs(&[
                "Listing last 20 messages from day 0",
                "[2026-12-15 12:33:56 UTC] (-) alice!a@a.example: GLINE *@x 1h spam",
                "[2026-12-15 12:34:56 UTC] (alice) alice!a@a.example: MAXUSERS",
                "End of command log",
            ])
        );
        assert_eq!(
            lastcom_lines(Ok(Vec::new()), ALL),
            ["Listing last 20 messages from day 0", "End of command log"]
        );
    }

    /// Without days LASTCOM shows the latest records; with them, the first records from that many days back on.
    #[test]
    fn lastcom_days_start_the_list_that_many_days_back() {
        const DAY: u64 = 86_400_000;
        assert_eq!(lastcom_since(ALL, NOW), None);
        let one_day = LastcomArgs { count: 5, days: 1 };
        assert_eq!(
            lastcom_since(one_day, NOW),
            Some(i64::try_from(NOW - DAY).unwrap())
        );
        let year = LastcomArgs {
            count: 5,
            days: 365,
        };
        assert_eq!(
            lastcom_since(year, NOW),
            Some(i64::try_from(NOW - 365 * DAY).unwrap())
        );
        assert_eq!(
            lastcom_lines(Ok(Vec::new()), one_day),
            ["Listing last 5 messages from day 1", "End of command log"]
        );
    }

    #[test]
    fn lastcom_error_texts() {
        assert_eq!(
            lastcom_lines(Err(AuditError::NotConfigured), ALL),
            ["The audit log is not configured"]
        );
        assert_eq!(
            lastcom_lines(Err(AuditError::NotReady), ALL),
            ["The audit log is not ready yet"]
        );
        assert_eq!(
            lastcom_lines(Err(AuditError::Disabled), ALL),
            ["The audit log is disabled"]
        );
        assert_eq!(
            lastcom_lines(Err(AuditError::Db(sqlx::Error::PoolClosed)), ALL),
            ["The audit log could not be read"]
        );
    }

    #[test]
    fn lastcom_counts_and_days() {
        let ok = |count, days| Ok(LastcomArgs { count, days });
        assert_eq!(lastcom_args(&[]), ok(20, 0));
        assert_eq!(lastcom_args(&args("5")), ok(5, 0));
        assert_eq!(lastcom_args(&args("500")), ok(100, 0));
        assert_eq!(lastcom_args(&args("5 3")), ok(5, 3));
        assert_eq!(lastcom_args(&args("5 365")), ok(5, 365));
        for bad in ["0", "-1", "x", "x 3"] {
            assert_eq!(
                lastcom_args(&args(bad)),
                Err("The number of lines must be a number from 1 to 100".to_owned())
            );
        }
        assert_eq!(
            lastcom_args(&args("5 366")),
            Err("You can't see the log for more than a year ago".to_owned())
        );
        for bad in ["5 x", "5 -1"] {
            assert_eq!(
                lastcom_args(&args(bad)),
                Err("The number of days must be a number from 0 to 365".to_owned())
            );
        }
    }

    #[tokio::test]
    async fn lastcom_without_an_audit_log() {
        let Some(mut f) = Fixture::new("lastcom_without_an_audit_log").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "LASTCOM").await,
            ["The audit log is not configured"]
        );
        assert_eq!(
            f.notices(1, "LASTCOM 0").await,
            ["The number of lines must be a number from 1 to 100"]
        );
    }

    #[tokio::test]
    async fn maxusers_and_status_through_dispatch() {
        let Some(mut f) = Fixture::new("maxusers_and_status_through_dispatch").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "MAXUSERS").await,
            [
                "Current number of users is: 16",
                "No maximum number of users has been recorded yet",
            ]
        );
        let status = f.notices(1, "STATUS").await;
        assert_eq!(status[4], "Audit log: not configured");
        assert_eq!(status.len(), 6);
    }

    /// The module of `f`'s database with the stored maximum read, as after a load.
    async fn module(f: &Fixture) -> (CControl, Ctx) {
        let config = crate::Config::parse(
            &toml::from_str(
                "nick = \"uworld\"\nident = \"uworld\"\nhost = \"uworld.example.net\"\n\
                 realname = \"Oper services\"\nchannels = [\"#opers\"]\nmsgchan = \"#opers\"\n",
            )
            .unwrap(),
        )
        .unwrap();
        let mut m = CControl::new(config);
        let store = Store::open(f.pool.clone()).await.unwrap();
        let (parts, _rx) = CtxParts::for_test("ccontrol");
        let ctx = Ctx::new(parts);
        prime_max_users(&ctx, &mut m.info, &store).await;
        m.store = Some(store);
        (m, ctx)
    }

    /// A state of `n` users.
    fn users(n: u128) -> Arc<rustworld_mesh::State> {
        let mut b = StateBuilder::new();
        for i in 0..n {
            b = b.user(i + 1, &format!("u{i}"), "u", "h", "10.0.0.1");
        }
        Arc::new(b.build())
    }

    async fn connect(m: &mut CControl, ctx: &Ctx, n: u128) {
        let d = Delivery {
            event: NetEvent::UserConnected {
                session: SessionId(n),
                nick: format!("u{n}"),
            },
            snapshot: users(n),
            seq: None,
        };
        m.handle(ctx, d).await.unwrap();
        m.info.max_users_writer.idle().await;
    }

    #[tokio::test]
    async fn user_connected_records_only_a_higher_maximum() {
        let Some(f) = Fixture::new("user_connected_records_only_a_higher_maximum").await else {
            return;
        };
        let (mut m, ctx) = module(&f).await;
        let stored = || async {
            Store::open(f.pool.clone())
                .await
                .unwrap()
                .max_users()
                .await
                .unwrap()
        };
        connect(&mut m, &ctx, 3).await;
        assert_eq!(stored().await.map(|m| m.count), Some(3));
        assert_eq!(m.info.max_users, Some(3));
        let first = stored().await.unwrap().at;
        // Fewer or as many users change nothing.
        connect(&mut m, &ctx, 2).await;
        connect(&mut m, &ctx, 3).await;
        assert_eq!(
            stored().await.unwrap(),
            MaxUsers {
                count: 3,
                at: first
            }
        );
        connect(&mut m, &ctx, 5).await;
        assert_eq!(stored().await.map(|m| m.count), Some(5));

        // A fresh load reads the stored maximum before the first connect, so it never lowers it.
        let (mut again, ctx) = module(&f).await;
        assert_eq!(again.info.max_users, Some(5));
        connect(&mut again, &ctx, 4).await;
        assert_eq!(again.info.max_users, Some(5));
        assert_eq!(again.info.max_users_writer.idle().await, 0);
        assert_eq!(stored().await.map(|m| m.count), Some(5));
    }

    /// A connect never waits for the table: while it is held, new maxima queue and the latest is written once it is
    /// free, in one more write rather than one per connect.
    #[tokio::test]
    async fn new_maxima_are_written_off_the_module_task_latest_first() {
        let Some(f) = Fixture::new("new_maxima_are_written_off_the_module_task").await else {
            return;
        };
        let (mut m, ctx) = module(&f).await;
        let mut lock = f.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE ccontrol.max_users IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let started = tokio::time::Instant::now();
        for n in [3, 4, 5, 6] {
            let d = Delivery {
                event: NetEvent::UserConnected {
                    session: SessionId(n),
                    nick: format!("u{n}"),
                },
                snapshot: users(n),
                seq: None,
            };
            m.handle(&ctx, d).await.unwrap();
            // Let the writer reach the table and block on it.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(m.info.max_users, Some(6));
        lock.rollback().await.unwrap();
        // The first count, then only the latest of those that waited behind it.
        assert_eq!(m.info.max_users_writer.idle().await, 2);
        let stored = Store::open(f.pool.clone()).await.unwrap();
        assert_eq!(stored.max_users().await.unwrap().map(|m| m.count), Some(6));
    }

    #[test]
    fn warn_due_once_a_minute() {
        let mut last = None;
        assert!(warn_due(&mut last, NOW));
        assert_eq!(last, Some(NOW));
        assert!(!warn_due(&mut last, NOW + 1));
        assert!(!warn_due(&mut last, NOW + 59_999));
        assert!(warn_due(&mut last, NOW + 60_000));
        assert_eq!(last, Some(NOW + 60_000));
        // A clock stepping back warns at once rather than staying silent until it catches up.
        assert!(warn_due(&mut last, NOW));
    }

    #[test]
    fn lastcom_strips_formatting() {
        let entries = vec![entry(NOW, Some("\x02alice"), "GLINE", "*@x 1h \x034spam")];
        assert_eq!(
            lastcom_lines(Ok(entries), ALL)[1],
            "[2026-12-15 12:34:56 UTC] (alice) alice!a@a.example: GLINE *@x 1h spam"
        );
    }
}
