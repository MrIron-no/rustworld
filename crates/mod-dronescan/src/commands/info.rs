//! LASTCOM, STATUS and REHASH.

use std::time::Duration;

use rustworld_core::BoxFuture;
use rustworld_core::audit::{AuditEntry, AuditError};
use rustworld_util::text::sanitize;
use rustworld_util::time::{format_duration, now_unix_ms};

use super::{CommandCtx, Reply, atoi};
use crate::RunState;

/// The most days LASTCOM looks back.
const LASTCOM_MAX_DAYS: i64 = 365;

/// The records LASTCOM shows by default (GNUWorld's).
const LASTCOM_DEFAULT: i64 = 20;

/// LASTCOM [count] [days]: the instance's latest audited commands, newest first, at most `count` (20 by default; the
/// audit log gives at most 100), from the last `days` days when given.
pub(super) fn lastcom_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let count = cx.args.first().map_or(LASTCOM_DEFAULT, |w| atoi(w)).max(0);
        let days = cx.args.get(1).map_or(0, |w| atoi(w)).max(0);
        if days > LASTCOM_MAX_DAYS {
            return vec!["You cannot see logs more than one year ago.".to_owned()];
        }
        let now = now_unix_ms();
        let since = (days > 0).then(|| {
            let back = u64::try_from(days).unwrap_or(0).saturating_mul(86_400_000);
            i64::try_from(now.saturating_sub(back)).unwrap_or(0)
        });
        // The newest records that fall in the window are the newest `count` records filtered to it.
        let result = cx
            .ctx
            .audit_recent(usize::try_from(count).unwrap_or(0))
            .await
            .map(|entries| {
                entries
                    .into_iter()
                    .filter(|e| since.is_none_or(|s| e.ts_unix_ms > s))
                    .collect::<Vec<_>>()
            });
        if let Err(AuditError::Db(e)) = &result {
            // LASTCOMCommand.cc 71: GNUWorld's log(ERR, ...), a console line.
            let text = format!("LASTCOM query failed: {e}");
            crate::console::log(cx.ctx, crate::console::ConsoleLevel::Error, &text);
        }
        lastcom_lines(result, count, days, now)
    })
}

/// The LASTCOM reply for the records read (newest first) or the failure to read them.
pub(super) fn lastcom_lines(
    result: Result<Vec<AuditEntry>, AuditError>,
    count: i64,
    days: i64,
    now: u64,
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
    let suffix = if days > 0 {
        format!(" from the last {days} day(s)")
    } else {
        String::new()
    };
    let mut out = vec![format!("Listing last {count} commands{suffix}.")];
    out.extend(entries.iter().map(|e| {
        let ago = format_duration(Duration::from_millis(
            now.saturating_sub(u64::try_from(e.ts_unix_ms).unwrap_or(0)),
        ));
        let who = e.actor_account.as_deref().unwrap_or(&e.actor);
        let line = format!("{} {}", e.command, e.args);
        format!(
            "[ {ago} ago - {} ] {}",
            sanitize(who),
            sanitize(line.trim_end())
        )
    }));
    out.push("End of LASTCOM report.".to_owned());
    out
}

/// GNUWorld's `Convert::ConvertSecondsToString`: days, hours and minutes once a larger unit is reached, then seconds
/// (`1h0m5s`).
pub(super) fn seconds_string(secs: u64) -> String {
    let (s, rest) = (secs % 60, secs / 60);
    if rest == 0 {
        return format!("{s}s");
    }
    let (m, rest) = (rest % 60, rest / 60);
    if rest == 0 {
        return format!("{m}m{s}s");
    }
    let (h, d) = (rest % 24, rest / 24);
    if d == 0 {
        return format!("{h}h{m}m{s}s");
    }
    format!("{d}d{h}h{m}m{s}s")
}

/// The STATUS lines at `now` (unix ms) for a module started at `started_ms` in `state`, with the drone tests' lines
/// `tests` and `queue` G-lines waiting.
pub(super) fn status_lines(
    started_ms: u64,
    state: RunState,
    now: u64,
    tests: Reply,
    queue: usize,
) -> Reply {
    // STATUSCommand.cc 50: `::time(0) - getStartTime()`, whole seconds.
    let uptime = (now / 1000).saturating_sub(started_ms / 1000);
    let mut out = vec![
        format!("Uptime: {uptime} ({})", seconds_string(uptime)),
        "Tests:".to_owned(),
    ];
    out.extend(tests);
    out.extend([
        format!("GLINEQUEUE : {queue}"),
        format!(
            "Current State: {}",
            match state {
                RunState::Burst => "BURSTING",
                RunState::Run => "RUNNING",
            }
        ),
    ]);
    out
}

/// STATUS: uptime, tests, G-line queue and state; any argument gets the syntax, as in GNUWorld.
pub(super) fn status_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = if cx.args.is_empty() {
        status_lines(
            cx.started_ms,
            cx.state,
            now_unix_ms(),
            super::drone::status_test_lines(cx),
            cx.floods.queue.len(),
        )
    } else {
        cx.usage()
    };
    Box::pin(async move { lines })
}

/// REHASH: reloads the cached tables from the database and rebuilds the spam graph from them (GNUWorld's
/// `refreshSpamCaches`: the repeat tracking is forgotten, the scores kept). GNUWorld answers `Done.` whatever its
/// reloads did (`REHASHCommand.cc` 47-54); a failure is only logged, and the caches stay as they were. Then the users
/// `dronescan-import` left pending are resolved (`crate::pending`): started at once while the network is up (after
/// the running resolution, if any), the lookups' results applied later.
pub(super) fn rehash_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        if let Err(e) = cx.store.refresh().await {
            let text = format!("REHASH: reloading the caches failed: {e}");
            crate::console::log_only(cx.ctx, tracing::Level::ERROR, &text);
        }
        let bad = cx.spam.load(cx.store.spam());
        crate::spam::wire::log_load_warnings(cx.ctx, cx.spam, &bad);
        // GNUWorld's refreshSpamCaches ends with resyncSpyClients (dronescan.cc 2384-2387).
        crate::spy::wire::SpyCx {
            ctx: cx.ctx,
            config: cx.config,
            tables: cx.store.spam(),
            monitored: &cx.spam.graph.monitored,
            spies: cx.spies,
            clock: cx.clock,
        }
        .run(cx.net, |s, w| s.resync(w));
        // The users dronescan-import left pending: now while the network is up, else at the next Ready.
        if cx.state == RunState::Run {
            cx.pending.start(cx.ctx, cx.config, cx.store, cx.net).await;
        } else {
            *cx.pending_users_due = true;
        }
        vec![
            "Reloading all caches from the database...".to_owned(),
            "Done.".to_owned(),
        ]
    })
}

/// INVITE: invites the sender to the console channel, from the pseudo-user (GNUWorld's `Invite`, `dronescan.cc`
/// 650-653), and says nothing, as GNUWorld. While the pseudo-user is off the network there is no invite; a failure
/// is only logged.
pub(super) fn invite_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    if let Some(me) = cx.ctx.my_pseudo() {
        let action = rustworld_mesh::Action::Invite {
            source: rustworld_mesh::Source::PseudoAct(me),
            channel: cx.config.console_channel.clone(),
            target: cx.msg.from,
        };
        if let Err(e) = cx.ctx.submit(action) {
            let text = format!("INVITE of {} failed: {e}", cx.msg.from_nick);
            crate::console::log_only(cx.ctx, tracing::Level::WARN, &text);
        }
    }
    Box::pin(async move { Vec::new() })
}
