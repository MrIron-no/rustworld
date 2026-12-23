//! The module's own figures: MAXUSERS (and the record [`user_connected`] keeps), STATUS and LASTCOM.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustworld_core::{AuditEntry, AuditError, BoxFuture, Ctx};
use rustworld_mesh::State;
use rustworld_util::text::sanitize;
use rustworld_util::time::{format_ago, format_duration, now_unix_ms};
use tracing::Level as LogLevel;

use super::{clean, now_ms, unsigned_ms};
use crate::CControl;
use crate::commands::{CommandCtx, Reply};
use crate::gnutime::asc_time;
use crate::store::{MaxUsers, Store};

/// LASTCOM's line count without an argument.
const LASTCOM_DEFAULT: u32 = 20;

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

/// The MAXUSERS reply for `current` users and the recorded maximum `max` (MAXUSERSCommand.cc:34-40). Before any
/// maximum is recorded GNUWorld shows 0 recorded at the epoch.
pub(crate) fn maxusers_lines(current: usize, max: Option<&MaxUsers>, now: u64) -> Reply {
    let (count, at) = max.map_or((0, 0), |m| (m.count, m.at / 1000));
    vec![
        format!("Current number of users is: {current}"),
        format!("Maximum number of users ever recorded is: {count}"),
        format!(
            "Recorded on {} ({} ago)",
            asc_time(at),
            format_ago(unsigned_ms(at * 1000), now / 1000 * 1000)
        ),
    ]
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

/// What STATUS reports, as GNUWorld's `showStatus` (ccontrol.cc:4466-4481) names it.
pub(crate) struct StatusFacts {
    /// When the instance was initialised (unix ms; 0 when unknown).
    pub(crate) started_ms: u64,
    /// The addresses connected users come from (GNUWorld's clone hosts map).
    pub(crate) clone_hosts: usize,
    /// G-lines sent and waiting for the network's answer (GNUWorld's G-line queue).
    pub(crate) queued_glines: usize,
    /// The tracked servers (`ccServer`).
    pub(crate) servers: usize,
    /// The stored G-lines (`ccGline`).
    pub(crate) glines: usize,
    /// The opers (`ccUser`, and the users map).
    pub(crate) opers: usize,
    /// The limit groups (`ccIpLisp`).
    pub(crate) groups: usize,
    /// The netblocks (`ccIpLnb`).
    pub(crate) netblocks: usize,
    pub(crate) burst_count: u32,
    pub(crate) burst_interval: Duration,
    pub(crate) cclones_time: Duration,
    /// Whether G-lines are saved (`-SGline`).
    pub(crate) save_glines: bool,
}

/// STATUS: the module's diagnostics.
pub(crate) fn status_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        // STATUSCommand.cc:36.
        cx.chan_log("STATUS");
        let net = cx.ctx.net();
        let servers = match cx.store.servers().await {
            Ok(servers) => servers.len(),
            Err(e) => {
                let text = format!("STATUS: reading the servers failed: {e}");
                cx.ctx.log_event(LogLevel::WARN, None, &text);
                0
            }
        };
        let glines = match cx.store.glines().await {
            Ok(glines) => glines.len(),
            Err(e) => {
                let text = format!("STATUS: reading the G-lines failed: {e}");
                cx.ctx.log_event(LogLevel::WARN, None, &text);
                0
            }
        };
        let store = cx.store.snapshot();
        let clone_hosts = net
            .state()
            .users
            .values()
            .map(|u| u.ip.as_str())
            .filter(|ip| !ip.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let facts = StatusFacts {
            started_ms: cx.info.started_ms,
            clone_hosts,
            queued_glines: cx.pending_glines.len(),
            servers,
            glines,
            opers: store.opers.len(),
            groups: store.limit_groups.len(),
            netblocks: store.netblocks.len(),
            burst_count: store.settings.gline_burst_count,
            burst_interval: store.settings.gline_burst_interval,
            cclones_time: store.settings.cclones_time,
            save_glines: store.settings.sync_network_glines,
        };
        status_lines(&facts, now_unix_ms())
    })
}

/// The STATUS reply for `f`, GNUWorld's lines (ccontrol.cc:4466-4481). The version line names RustWorld's version;
/// RustWorld does not burst, so `Currently Bursting` is always NO.
pub(crate) fn status_lines(f: &StatusFacts, now: u64) -> Reply {
    let uptime = if f.started_ms == 0 {
        "0s".to_owned()
    } else {
        format_ago(f.started_ms, now)
    };
    vec![
        format!(
            "CControl version {}.{} [RustWorld {}]",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION")
        ),
        format!("Service Uptime: {uptime}"),
        format!("Monitoring {} different clones hosts", f.clone_hosts),
        format!("{} glines are waiting in the gline queue", f.queued_glines),
        "Allocated Structures:".to_owned(),
        format!(
            "ccServer: {}, ccGline: {}, ccUser: {}, ccIpLisp: {}, ccIpLnb: {}",
            f.servers, f.glines, f.opers, f.groups, f.netblocks
        ),
        format!("Total of {} users in the map", f.opers),
        format!(
            "(Gline Burst) - GBCount: {} , GBInterval: {}",
            f.burst_count,
            f.burst_interval.as_secs()
        ),
        format!(
            "  ({} between announcements per block)",
            format_duration(f.cclones_time)
        ),
        format!(
            "Save gline is: {}",
            if f.save_glines { "Enabled" } else { "Disabled" }
        ),
        "Currently Bursting: NO".to_owned(),
    ]
}

/// LASTCOM [lines] [days]: the instance's audited commands, as LASTCOMCommand.cc:47-101 lists GNUWorld's command
/// log. Without `days`, the latest ones, oldest first; with it, the first ones from that many days back on, newest
/// first: GNUWorld prints its query's rows in reverse either way.
pub(crate) fn lastcom_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        // LASTCOMCommand.cc:49.
        cx.chan_log("LASTCOM");
        let wanted = match lastcom_args(cx.args) {
            Ok(wanted) => wanted,
            Err(refusal) => return vec![refusal],
        };
        let count = usize::try_from(wanted.count).unwrap_or(usize::MAX);
        let result = match lastcom_since(wanted, now_unix_ms()) {
            Some(since) => cx.ctx.audit_since(count, since).await,
            None => cx.ctx.audit_recent(count).await,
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

/// Where LASTCOM's list starts when `wanted` asks for it at `now` (unix ms): `days` back when days were given, or
/// `None` for the latest records.
pub(crate) fn lastcom_since(wanted: LastcomArgs, now: u64) -> Option<i64> {
    wanted
        .days_given
        .then(|| now.saturating_sub(u64::from(wanted.days) * 86_400_000))
        .and_then(|ms| i64::try_from(ms).ok())
}

/// The longest LASTCOM looks back, in days.
const LASTCOM_MAX_DAYS: u32 = 365;

/// What LASTCOM shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LastcomArgs {
    /// How many records at most.
    pub count: u32,
    /// How many days back.
    pub days: u32,
    /// Whether the days were given (GNUWorld's query then starts that many days back, even at 0).
    pub days_given: bool,
}

/// GNUWorld's `atoi`: the leading digits of `s`, 0 when there are none.
fn atoi(s: &str) -> u32 {
    let digits: String = s
        .trim_start()
        .trim_start_matches('+')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse()
        .unwrap_or(if digits.is_empty() { 0 } else { u32::MAX })
}

/// What LASTCOM with `args` shows (LASTCOMCommand.cc:54-77): [`LASTCOM_DEFAULT`] records without an argument, else
/// the number given (read as `atoi`), from at most [`LASTCOM_MAX_DAYS`] days back.
pub(crate) fn lastcom_args(args: &[String]) -> Result<LastcomArgs, String> {
    let count = args.first().map_or(LASTCOM_DEFAULT, |w| atoi(w));
    let days = args.get(1).map_or(0, |w| atoi(w));
    if days > LASTCOM_MAX_DAYS {
        return Err("You can't see the log for more than a year ago".to_owned());
    }
    Ok(LastcomArgs {
        count,
        days,
        days_given: args.len() > 1,
    })
}

/// The LASTCOM reply for the records read (in the order shown) or the failure to read them, `wanted` asking for them:
/// `[ <time> - <account> (<nick!user@host>) ] <command line>` per record, as GNUWorld's command log has them.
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
            "[ {} - {} ({}) ] {} {}",
            asc_time(e.ts_unix_ms / 1000),
            clean(e.actor_account.as_deref().unwrap_or("Unknown")),
            clean(&e.actor),
            sanitize(&e.command),
            clean(&e.args)
        );
        line.trim_end().to_owned()
    }));
    out.push("End of debug log".to_owned());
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

    /// MAXUSERSCommand.cc:34-40 with convertToAscTime (ccontrol.cc:2615-2621) and Ago (ccontrol_generic.cc:67-73).
    #[test]
    fn maxusers_lines_with_and_without_a_record() {
        let at = i64::try_from(NOW).unwrap() - 7_200_000;
        assert_eq!(
            maxusers_lines(3, Some(&MaxUsers { count: 10, at }), NOW),
            strs(&[
                "Current number of users is: 3",
                "Maximum number of users ever recorded is: 10",
                "Recorded on Tue Dec 15 10:34:56 2026 (2h ago)",
            ])
        );
        assert_eq!(
            maxusers_lines(3, None, NOW),
            strs(&[
                "Current number of users is: 3",
                "Maximum number of users ever recorded is: 0",
                "Recorded on Thu Jan  1 00:00:00 1970 (20802d12h34m56s ago)",
            ])
        );
    }

    /// ccontrol.cc:4466-4481: GNUWorld's eleven STATUS lines.
    #[test]
    fn status_lines_show_the_facts() {
        let facts = StatusFacts {
            started_ms: NOW - 90_000,
            clone_hosts: 7,
            queued_glines: 2,
            servers: 3,
            glines: 4,
            opers: 2,
            groups: 3,
            netblocks: 5,
            burst_count: 5,
            burst_interval: Duration::from_secs(5),
            cclones_time: Duration::from_secs(60),
            save_glines: true,
        };
        let version = format!(
            "CControl version {}.{} [RustWorld {}]",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION")
        );
        let lines = status_lines(&facts, NOW);
        assert_eq!(lines[0], version);
        assert_eq!(
            lines[1..],
            strs(&[
                "Service Uptime: 1m30s",
                "Monitoring 7 different clones hosts",
                "2 glines are waiting in the gline queue",
                "Allocated Structures:",
                "ccServer: 3, ccGline: 4, ccUser: 2, ccIpLisp: 3, ccIpLnb: 5",
                "Total of 2 users in the map",
                "(Gline Burst) - GBCount: 5 , GBInterval: 5",
                "  (1m between announcements per block)",
                "Save gline is: Enabled",
                "Currently Bursting: NO",
            ])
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

    const ALL: LastcomArgs = LastcomArgs {
        count: 20,
        days: 0,
        days_given: false,
    };

    /// LASTCOMCommand.cc:83-99: `[ <asctime> - <oper> (<nick!user@host>) ] <line>`, `End of debug log`.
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
                "[ Tue Dec 15 12:33:56 2026 - Unknown (alice!a@a.example) ] GLINE *@x 1h spam",
                "[ Tue Dec 15 12:34:56 2026 - alice (alice!a@a.example) ] MAXUSERS",
                "End of debug log",
            ])
        );
        assert_eq!(
            lastcom_lines(Ok(Vec::new()), ALL),
            ["Listing last 20 messages from day 0", "End of debug log"]
        );
    }

    /// Without days LASTCOM shows the latest records; with them, the first records from that many days back on.
    #[test]
    fn lastcom_days_start_the_list_that_many_days_back() {
        const DAY: u64 = 86_400_000;
        assert_eq!(lastcom_since(ALL, NOW), None);
        let one_day = LastcomArgs {
            count: 5,
            days: 1,
            days_given: true,
        };
        assert_eq!(
            lastcom_since(one_day, NOW),
            Some(i64::try_from(NOW - DAY).unwrap())
        );
        let zero = LastcomArgs {
            count: 5,
            days: 0,
            days_given: true,
        };
        assert_eq!(lastcom_since(zero, NOW), Some(i64::try_from(NOW).unwrap()));
        assert_eq!(
            lastcom_lines(Ok(Vec::new()), one_day),
            ["Listing last 5 messages from day 1", "End of debug log"]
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

    /// LASTCOMCommand.cc:54-77: the numbers read as `atoi`, no cap on the count, more than 365 days refused.
    #[test]
    fn lastcom_counts_and_days() {
        let ok = |count, days, days_given| {
            Ok(LastcomArgs {
                count,
                days,
                days_given,
            })
        };
        assert_eq!(lastcom_args(&[]), ok(20, 0, false));
        assert_eq!(lastcom_args(&args("5")), ok(5, 0, false));
        assert_eq!(lastcom_args(&args("500")), ok(500, 0, false));
        assert_eq!(lastcom_args(&args("x")), ok(0, 0, false));
        assert_eq!(lastcom_args(&args("7x")), ok(7, 0, false));
        assert_eq!(lastcom_args(&args("5 3")), ok(5, 3, true));
        assert_eq!(lastcom_args(&args("5 x")), ok(5, 0, true));
        assert_eq!(lastcom_args(&args("5 365")), ok(5, 365, true));
        assert_eq!(
            lastcom_args(&args("5 366")),
            Err("You can't see the log for more than a year ago".to_owned())
        );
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
        // LASTCOMCommand.cc:49.
        assert_eq!(f.take_logs().1, ["LASTCOM"]);
    }

    #[tokio::test]
    async fn maxusers_and_status_through_dispatch() {
        let Some(mut f) = Fixture::new("maxusers_and_status_through_dispatch").await else {
            return;
        };
        let maxusers = f.notices(1, "MAXUSERS").await;
        assert_eq!(maxusers[0], "Current number of users is: 16");
        assert_eq!(maxusers[1], "Maximum number of users ever recorded is: 0");
        let status = f.notices(1, "STATUS").await;
        assert_eq!(status.len(), 11);
        assert_eq!(status[3], "0 glines are waiting in the gline queue");
        // STATUSCommand.cc:36; MAXUSERS logs nothing.
        assert_eq!(f.take_logs().1, ["STATUS"]);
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
                kind: rustworld_core::ConnectKind::Live,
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
                    kind: rustworld_core::ConnectKind::Live,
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
            "[ Tue Dec 15 12:34:56 2026 - alice (alice!a@a.example) ] GLINE *@x 1h spam"
        );
    }
}
