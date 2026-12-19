//! Channel G-lines: SCHANGLINE and FORCECHANGLINE G-line the address of every member of a channel.
//!
//! Each member is G-lined as `*@<address>` (`~*@<address>` with `-u`, which takes only members whose ident the server
//! could not verify), an IPv6 address widened to its /64. IRC operators, network services (`+k`) and users logged in
//! to an oper account of the service are left alone, and a mask two members share is sent once. FORCECHANGLINE
//! refuses a channel with an IRC operator or a service in it, a NOMODE channel and anything longer than 24 hours, as
//! GNUWorld does. Like GNUWorld, neither command applies GLINE's limits on how many users a mask may hit or how long
//! a wildcard G-line may last: each mask is one member's address, and the channel is the target.
//!
//! A mask covering an address an IRC operator opered from (see [`OperIps`](crate::gline::OperIps)) stops the command,
//! naming the operator and the members concerned; the same oper running the same channel G-line again within five
//! minutes sends it anyway ([`ChannelGlineExceptions`]). Each G-line's reason is the one given, without the user
//! count GLINE puts first, and ends with its tracking id.
//!
//! The G-lines go out from the member itself (server-sourced) as one paced batch, `gline_burst_count` every
//! `gline_burst_interval`. Each G-line waits in [`PendingGlines`] under the action id `submit_paced` gave it, and is
//! stored in `ccontrol.glines` (with its own tracking id) only once the network confirms it; a refused or timed-out
//! one is logged and dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use rustworld_core::{BoxFuture, Ctx, PacedBatch, PacedId};
use rustworld_mesh::{ActionId, Outcome, SessionId};
use rustworld_util::ip::Cidr;
use rustworld_util::irc::casefold;
use rustworld_util::mask::UserHostMask;
use rustworld_util::time::{format_duration, now_unix_ms};
use tracing::Level as LogLevel;

use crate::cmd_gline::duration_arg;
use crate::commands::{CommandCtx, Reply};
use crate::gline::{
    BAD_CIDR_LEN, BAD_HOST, CHANNEL_MAX, GlineOrder, MAX_REASON_LEN, TOO_WIDE, build_gline,
    check_gline, default_duration, mask_hits, reason_text,
};
use crate::gline_ops::RecentMasks;
use crate::store::{NewGline, Store};

/// The longest FORCECHANGLINE, in seconds (24 hours).
pub const MAX_FORCE_CHANGLINE_SECS: u64 = 86_400;

/// How long a G-line stopped by an operator's address may be forced by sending it again, in ms.
const EXCEPTION_WINDOW_MS: i64 = 300_000;

/// The length at which a line of logged addresses is cut and a new one started.
const IP_LINE_MAX: usize = 300;

/// The G-lines stopped by an operator's address, by the casefolded target (a channel of SCHANGLINE and
/// FORCECHANGLINE, a mask of GLINE and FORCEGLINE), with the time (unix ms) they were stopped: GNUWorld's
/// `glinedExceptionList` (ccontrol.cc:3803-3820), shared by every oper.
#[derive(Debug, Default)]
pub struct ChannelGlineExceptions {
    stopped: BTreeMap<String, i64>,
}

impl ChannelGlineExceptions {
    /// Whether the G-line on `target` was stopped by an operator's address within the last five minutes at `now`
    /// (unix ms), by any oper; if not, records that it is stopped now. Forgets the stale records.
    pub fn check_and_record(&mut self, target: &str, now: i64) -> bool {
        self.stopped
            .retain(|_, at| now.saturating_sub(*at) <= EXCEPTION_WINDOW_MS);
        let key = casefold(target);
        if self.stopped.contains_key(&key) {
            return true;
        }
        self.stopped.insert(key, now);
        false
    }
}

/// How long past its batch's pacing span a G-line waits for its outcome before it is given up: the core's submit
/// timeout, after which the host answers `TimedOut`, and a margin for the answer to reach the module.
pub const OUTCOME_WAIT: Duration = Duration::from_secs(15);

/// G-lines sent to the network and not answered yet, by action id: each is stored when the network confirms it and
/// dropped when it is refused or times out. Every sent action gets an outcome; the actions of a paced batch that were
/// never sent (it was cancelled) are dropped when the batch ends, and everything is dropped at shutdown.
///
/// An outcome can still be lost (a module that falls behind loses directed events), so each G-line also has a
/// deadline: its batch's pacing span plus [`OUTCOME_WAIT`]. One past it is dropped by [`PendingGlines::expire`]. After a
/// `Resync`, [`PendingGlines::on_resync`] stores at once the G-lines the network shows active, whose outcome may be
/// among what was lost.
#[derive(Debug, Default)]
pub struct PendingGlines {
    rows: BTreeMap<ActionId, (NewGline, Instant)>,
    /// The G-lines confirmed lately, whose rows removal events and reconciliation leave alone for a while.
    pub(crate) recent: RecentMasks,
    /// The action ids of each paced batch still running, in sending order.
    batches: BTreeMap<PacedId, Vec<ActionId>>,
    /// The ids of [`Self::rows`], shared with the runner, which keeps their outcomes and may discard every other.
    wanted: WantedOutcomes,
}

/// The action ids whose `ActionOutcome` the module task acts on, shared between it and the runner.
pub type WantedOutcomes = Arc<Mutex<BTreeSet<ActionId>>>;

/// Locks `wanted`; a poisoned lock is taken over (the set stays usable).
pub fn lock_wanted(wanted: &Mutex<BTreeSet<ActionId>>) -> MutexGuard<'_, BTreeSet<ActionId>> {
    wanted.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PendingGlines {
    /// The ids whose outcomes this table waits for, shared.
    pub fn wanted(&self) -> WantedOutcomes {
        Arc::clone(&self.wanted)
    }

    /// Waits for the outcome of action `id` before storing `row`, until `deadline`.
    fn insert(&mut self, id: ActionId, row: NewGline, deadline: Instant) {
        self.rows.insert(id, (row, deadline));
        lock_wanted(&self.wanted).insert(id);
    }

    /// Stops waiting for action `id`; its row, if it was waited for.
    fn take(&mut self, id: &ActionId) -> Option<(NewGline, Instant)> {
        lock_wanted(&self.wanted).remove(id);
        self.rows.remove(id)
    }

    /// Waits for the outcomes of paced `batch`, whose actions G-line `rows` in the same order, sent `per_interval`
    /// every `interval` from `now`.
    pub fn insert_batch(
        &mut self,
        batch: &PacedBatch,
        rows: Vec<NewGline>,
        per_interval: u32,
        interval: Duration,
        now: Instant,
    ) {
        let rounds = batch
            .actions
            .len()
            .div_ceil(usize::try_from(per_interval.max(1)).unwrap_or(1));
        let span = interval.saturating_mul(u32::try_from(rounds).unwrap_or(u32::MAX));
        let deadline = now + span.saturating_add(OUTCOME_WAIT);
        for (id, row) in batch.actions.iter().zip(rows) {
            self.insert(*id, row, deadline);
        }
        self.batches.insert(batch.id, batch.actions.clone());
    }

    /// How many G-lines wait for an outcome.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether no G-line waits for an outcome.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The casefolded masks of the G-lines waiting for their outcome.
    pub fn masks(&self) -> BTreeSet<String> {
        self.rows
            .values()
            .map(|(row, _)| casefold(&row.mask))
            .collect()
    }

    /// Acts on the outcome of action `id`: stores its G-line once confirmed, logs and drops it otherwise. An action
    /// that is no pending G-line is ignored.
    pub async fn on_outcome(&mut self, ctx: &Ctx, store: &Store, id: ActionId, outcome: &Outcome) {
        let Some((row, _)) = self.take(&id) else {
            return;
        };
        match outcome {
            Outcome::Confirmed => {
                self.recent.note(&casefold(&row.mask), Instant::now());
                store_row(ctx, store, &row).await;
            }
            Outcome::Refused(reason) => {
                let text = format!("the network refused the G-line {}: {reason}", row.mask);
                ctx.log_event(LogLevel::WARN, None, &text);
            }
            Outcome::TimedOut => {
                let text = format!(
                    "the G-line {} was not confirmed in time; not stored",
                    row.mask
                );
                ctx.log_event(LogLevel::WARN, None, &text);
            }
        }
    }

    /// Paced batch `id` ended after sending its first `sent` actions: the rest will never get an outcome.
    pub fn on_paced_done(&mut self, id: PacedId, sent: usize) {
        if let Some(ids) = self.batches.remove(&id) {
            for never_sent in ids.iter().skip(sent) {
                self.take(never_sent);
            }
        }
    }

    /// Gives up the G-lines whose outcome is overdue at `now` (it was lost): those the network shows active, set by this
    /// member, are stored, the others dropped with a warning that they may still be set. Returns how many were given
    /// up.
    pub async fn expire(&mut self, ctx: &Ctx, store: &Store, now: Instant) -> usize {
        let overdue: Vec<ActionId> = self
            .rows
            .iter()
            .filter(|(_, (_, deadline))| *deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        if overdue.is_empty() {
            return 0;
        }
        let net = ctx.net();
        let mut dropped = 0;
        for id in &overdue {
            let Some((row, _)) = self.take(id) else {
                continue;
            };
            if net.gline(&row.mask).is_some_and(|g| set_here(ctx, &g)) {
                store_row(ctx, store, &row).await;
            } else {
                dropped += 1;
            }
        }
        let alive: BTreeSet<ActionId> = self.rows.keys().copied().collect();
        self.batches
            .retain(|_, ids| ids.iter().any(|id| alive.contains(id)));
        if dropped > 0 {
            let text = format!(
                "{dropped} channel G-lines got no answer from the network; not stored, but they may still be set"
            );
            ctx.log_event(LogLevel::WARN, None, &text);
        }
        overdue.len()
    }

    /// After a `Resync` (outcomes may have been lost): stores the waiting G-lines the network now shows active, set by
    /// this member, and stops waiting for them. The others keep waiting until their outcome or deadline.
    pub async fn on_resync(&mut self, ctx: &Ctx, store: &Store) {
        let active: BTreeSet<String> = ctx
            .net()
            .glines()
            .into_iter()
            .filter(|g| set_here(ctx, g))
            .map(|g| casefold(&g.mask))
            .collect();
        let set: Vec<ActionId> = self
            .rows
            .iter()
            .filter(|(_, (row, _))| active.contains(&casefold(&row.mask)))
            .map(|(id, _)| *id)
            .collect();
        for id in set {
            if let Some((row, _)) = self.take(&id) {
                store_row(ctx, store, &row).await;
            }
        }
    }

    /// Drops everything still waiting; returns how many G-lines that was.
    pub fn clear(&mut self) -> usize {
        self.batches.clear();
        lock_wanted(&self.wanted).clear();
        std::mem::take(&mut self.rows).len()
    }
}

/// Whether the network G-line `g` is active and was set by this member (so it may be the one waited for).
fn set_here(ctx: &Ctx, g: &rustworld_core::GlineInfo) -> bool {
    g.active && g.set_by.eq_ignore_ascii_case(ctx.member_name())
}

/// Stores the confirmed channel G-line `row`; a failure is logged.
async fn store_row(ctx: &Ctx, store: &Store, row: &NewGline) {
    match store.upsert_gline(row).await {
        Ok(_) => crate::metrics::glines_set(ctx, "gchan", 1),
        Err(e) => {
            let text = format!("storing the G-line {} failed: {e}", row.mask);
            ctx.log_event(LogLevel::WARN, None, &text);
        }
    }
}

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// SCHANGLINE [-u] <#channel> [duration] <reason>.
pub fn schangline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { changline(cx, false).await.unwrap_or_else(|r| r) })
}

/// FORCECHANGLINE [-u] <#channel> [duration] <reason>.
pub fn forcechangline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { changline(cx, true).await.unwrap_or_else(|r| r) })
}

/// The address block a member at `ip` is G-lined by: the address itself (an IPv4 /32), or for IPv6 its /64.
fn member_block(ip: IpAddr) -> Option<Cidr> {
    let ip = ip.to_canonical();
    let bits = if ip.is_ipv4() { 32 } else { 64 };
    Cidr::mask(ip, bits).ok()
}

/// The G-line mask for a member at `ip`: `*@<address>`, or `~*@<address>` when `unidented`; an IPv6 address widened
/// to its /64.
fn member_mask(ip: IpAddr, unidented: bool) -> String {
    let user = if unidented { "~*" } else { "*" };
    let host = match member_block(ip) {
        Some(c) if c.addr().is_ipv6() => c.to_string(),
        Some(c) => c.addr().to_string(),
        None => ip.to_string(),
    };
    format!("{user}@{host}")
}

/// The lines logging the addresses G-lined from `channel`, as GNUWorld writes them: a first line naming the
/// channel, the addresses comma-separated, a new `IPs: ` line once one grows past [`IP_LINE_MAX`]. Empty unless
/// `show`.
fn ip_log_lines(show: bool, channel: &str, hosts: &[String]) -> Vec<String> {
    if !show {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut line = format!("IP addresses glined from {channel}: ");
    let mut count = 0;
    for host in hosts {
        count += 1;
        if count > 1 {
            line.push(',');
        }
        line.push_str(host);
        if line.len() > IP_LINE_MAX {
            lines.push(std::mem::replace(&mut line, "IPs: ".to_owned()));
            count = 0;
        }
    }
    lines.push(line);
    lines
}

/// The G-lines a channel G-line sends: masks in member order, each sent once.
struct Planned {
    masks: Vec<String>,
    /// Lines naming members at an address an IRC operator opered from.
    oper_ip_lines: Vec<String>,
    /// FORCECHANGLINE met an IRC operator or a service on the channel (GNUWorld stops there).
    found_oper: bool,
}

/// The masks for the members of `members` (sessions of `cx.net`), as `glineChannelUsers` (ccontrol.cc:4831-4890)
/// walks them: with `force` an IRC operator or a service stops the walk; every member's address is checked against
/// the addresses IRC operators opered from; with `unidented` only members whose ident starts with `~` go on; an
/// address seen before is skipped (it is marked for every member that gets this far, even one left out next); IRC
/// operators, services and users logged in to an oper account are left out.
fn plan(
    cx: &CommandCtx<'_>,
    members: &[SessionId],
    unidented: bool,
    force: bool,
    now: i64,
) -> Planned {
    let mut seen = BTreeSet::new();
    let mut planned = Planned {
        masks: Vec::new(),
        oper_ip_lines: Vec::new(),
        found_oper: false,
    };
    for session in members {
        let Some(user) = cx.net.users.get(session) else {
            continue;
        };
        if force && (user.oper.is_some() || user.umodes.chserv) {
            planned.found_oper = true;
            break;
        }
        let Ok(ip) = user.ip.parse::<IpAddr>() else {
            continue;
        };
        if let Some(nuh) = cx.oper_ips.nuh_for_host(&ip.to_string(), now) {
            planned.oper_ip_lines.push(format!(
                "{nuh} opered globally before and uses the same IP this user uses: {}!{}@{}",
                user.nick, user.ident, user.ip
            ));
        }
        if unidented && !user.ident.starts_with('~') {
            continue;
        }
        let mask = member_mask(ip, unidented);
        let host = mask.split_once('@').map_or("", |(_, h)| h).to_owned();
        if !seen.insert(host) {
            continue;
        }
        let logged_in = user
            .account
            .as_deref()
            .is_some_and(|a| cx.store.oper_by_account(a).is_some());
        if user.oper.is_some() || user.umodes.chserv || logged_in {
            continue;
        }
        planned.masks.push(mask);
    }
    planned
}

/// How many users the member mask `mask` (`*@<block>` or `~*@<block>`, see [`member_mask`]) matches on `net`, read
/// through the address index; any other mask is counted by a scan.
fn matching_users(net: &rustworld_core::NetQuery, mask: &str, parsed: &UserHostMask) -> usize {
    let Some((user, host)) = mask.split_once('@') else {
        return 0;
    };
    let block = host
        .parse::<IpAddr>()
        .ok()
        .and_then(|ip| Cidr::mask(ip, if ip.is_ipv4() { 32 } else { 128 }).ok())
        .or_else(|| Cidr::parse(host).ok());
    match block {
        Some(block) => net
            .users_in_cidr(&block)
            .into_iter()
            .filter(|s| user == "*" || net.user(*s).is_some_and(|u| u.ident.starts_with('~')))
            .count(),
        None => mask_hits(net, parsed).count,
    }
}

/// SCHANGLINE (`force` false, SCHANGLINECommand.cc:49-112) or FORCECHANGLINE (`force` true,
/// FORCECHANGLINECommand.cc:55-136).
async fn changline(cx: &mut CommandCtx<'_>, force: bool) -> Result<Reply, Reply> {
    let arg = |i: usize| cx.args.get(i).map_or("", String::as_str);
    let syntax = || vec![cx.usage()];
    let unidented = arg(0) == "-u";
    let at = usize::from(unidented);
    // The gate wants a channel and two more words, whether or not one is a duration, as GNUWorld does; after `-u`
    // that is one word more.
    if unidented && cx.args.len() < 4 {
        return Err(syntax());
    }
    cx.chan_log_command();
    let channel = arg(at).to_owned();
    if !channel.starts_with('#') {
        let name = if force { "CHANGLINE" } else { "SCHANGLINE" };
        return Err(vec![format!(
            "Umm... this is {name}, not GLINE - Try glining a channel maybe?"
        )]);
    }
    let (secs, reason_at) = match duration_arg(cx.args.get(at + 1).map(String::as_str))? {
        Some(secs) => (secs, at + 2),
        None => (default_duration(cx.config).as_secs(), at + 1),
    };
    if force && secs > MAX_FORCE_CHANGLINE_SECS {
        return Err(vec![format!(
            "FORCECHANGLINE is limited for maximum {MAX_FORCE_CHANGLINE_SECS} seconds, please use the CHANGLINE \
             command instead"
        )]);
    }
    let Some(reason) = cx
        .rest(reason_at)
        .map(reason_text)
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
    else {
        return Err(syntax());
    };
    if channel.len() > CHANNEL_MAX {
        return Err(vec![format!(
            "Channel name can't be more than {CHANNEL_MAX} characters"
        )]);
    }
    if force && cx.store.nomode(&channel).is_some() {
        return Err(vec!["You cant gline a nomode channel".to_owned()]);
    }
    let Some(chan) = cx.net.channels.get(&casefold(&channel)) else {
        return Err(vec![format!("Unable to find channel {channel}")]);
    };
    // The user's addition: a channel G-line's reason is held to GLINE's limit (GNUWorld does not check it).
    if reason.chars().count() > MAX_REASON_LEN {
        return Err(vec![format!(
            "Gline reason can't be more than {MAX_REASON_LEN} characters"
        )]);
    }
    let channel = chan.name.clone();
    let members: Vec<SessionId> = chan.members.keys().copied().collect();
    let now = now_ms();
    let planned = plan(cx, &members, unidented, force, now);

    // Every mask must pass the checks no G-line may fail. The checks on how many users a mask hits and on durations
    // are skipped on purpose, as GNUWorld does for channel G-lines (see the module documentation).
    let mut sends = Vec::new();
    for mask in &planned.masks {
        let parsed = UserHostMask::parse(mask).map_err(|_| vec![format!("{mask}: {BAD_HOST}")])?;
        let check = check_gline(&parsed, 0, 0);
        let problem = [
            (check.too_wide, TOO_WIDE),
            (check.bad_host, BAD_HOST),
            (check.bad_cidr_len, BAD_CIDR_LEN),
        ]
        .into_iter()
        .find(|(set, _)| *set);
        if let Some((_, text)) = problem {
            return Err(vec![format!("{mask}: {text}")]);
        }
        sends.push((mask.clone(), parsed));
    }

    // ccontrol.cc:4908-4920: an exception is forced by any oper sending the same channel G-line within five minutes.
    let mut lines = planned.oper_ip_lines;
    let found_oper = planned.found_oper;
    let mut stopped = false;
    if !lines.is_empty() {
        if cx.changline_exceptions.check_and_record(&channel, now) {
            if !found_oper {
                lines.push(
                    "There is an exception for at least one host on the channel. Channel G-line sent (forced)"
                        .to_owned(),
                );
            }
        } else {
            stopped = true;
            if !found_oper {
                lines.push(
                    "There is an exception for at least one host on the channel. Send the channel gline again to \
                     force."
                        .to_owned(),
                );
            }
        }
    }
    if found_oper {
        lines.push("You cant gline a channel which has an oper in it".to_owned());
        return Err(lines);
    }
    if stopped {
        return Err(lines);
    }
    if sends.is_empty() {
        lines.push(format!("Channel G-line on {channel}: nobody to G-line"));
        return Ok(lines);
    }

    let actor = cx.net.users.get(&cx.msg.from).map_or_else(
        || cx.msg.from_nick.clone(),
        |u| format!("{}!{}@{}", u.nick, u.ident, u.host),
    );
    let net = cx.ctx.net();
    let mut actions = Vec::with_capacity(sends.len());
    let mut rows = Vec::with_capacity(sends.len());
    for (mask, parsed) in &sends {
        // processGlineQueue (ccontrol.cc:3433-3446): the reason starts with the number of users the mask matches,
        // counted here when the G-line is queued (through the address index, so a big channel stays linear).
        let count = matching_users(&net, mask, parsed);
        let order = GlineOrder {
            mask: mask.clone(),
            secs,
            permanent: false,
            reason: reason.clone(),
            user_count: Some(count),
            set_by: actor.clone(),
        };
        // The reason's length was checked above, so this cannot fail.
        if let Ok((action, row)) = build_gline(order, now) {
            actions.push(action);
            rows.push(row);
        }
    }
    let settings = cx.store.settings();
    let batch = match cx.ctx.submit_paced(
        actions,
        settings.gline_burst_count,
        settings.gline_burst_interval,
    ) {
        Ok(batch) => batch,
        Err(e) => {
            lines.push(format!("The G-lines on {channel} could not be queued: {e}"));
            return Err(lines);
        }
    };

    cx.pending_glines.insert_batch(
        &batch,
        rows,
        settings.gline_burst_count,
        settings.gline_burst_interval,
        tokio::time::Instant::now(),
    );
    let hosts: Vec<String> = sends
        .iter()
        .map(|(mask, _)| mask.split_once('@').map_or("", |(_, h)| h).to_owned())
        .collect();
    // ccontrol.cc:4931-4950: the addresses go to the command log (GNUWorld's DailyLog), not the msgchan.
    for line in ip_log_lines(cx.config.show_changline_ips, &channel, &hosts) {
        cx.ctx.audit(rustworld_core::AuditRecord {
            actor_account: Some(cx.oper.account.clone()),
            actor: actor.clone(),
            command: cx.command.name.to_owned(),
            args: line,
            outcome: None,
        });
    }
    lines.push(format!(
        "Channel G-line on {channel}: {} G-lines queued for {}",
        sends.len(),
        format_duration(Duration::from_secs(secs))
    ));
    Ok(lines)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::NetEvent;
    use rustworld_core::ctx::RecordedPaced;
    use rustworld_mesh::State;
    use rustworld_mesh::testkit::StateBuilder;

    use crate::config::Config;

    use super::*;
    use crate::commands::tests::Fixture;
    use rustworld_mesh::{Action, Source};

    const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    fn config(show_ips: bool) -> Config {
        let text = format!("{CONFIG}\nshow_changline_ips = {show_ips}\n");
        Config::parse(&toml::from_str(&text).unwrap()).unwrap()
    }

    /// Session 1 `alice` (IRC operator, oper account), 2 `bob` (oper account, no IRC operator), 3 `X` (+k), 10
    /// `victim` and 11 `twin` (`~` idents, both 10.9.9.9), 12 `joe` (idented, 10.9.9.20), 13 `six` (`~six`, IPv6), 14
    /// `eve` (`~eve`, an account that is no oper's). `#lamers` holds them all; `#clean` victim and joe; `#withk` X
    /// and victim; `#withoper` alice and victim; `#quiet` victim (a NOMODE channel in the tests that use it);
    /// `#opers` only alice.
    fn net() -> State {
        let mut b = StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .user(3, "X", "cservice", "undernet.org", "10.0.0.3")
            .umodes(3, "+k")
            .user(10, "victim", "~vic", "v.example", "10.9.9.9")
            .user(11, "twin", "~twin", "t.example", "10.9.9.9")
            .user(12, "joe", "joe", "j.example", "10.9.9.20")
            .user(13, "six", "~six", "s.example", "2001:db8:1:2::5")
            .user(14, "eve", "~eve", "e.example", "10.9.9.30")
            .account(14, "eve", 14, 0);
        for s in [1, 2, 3, 10, 11, 12, 13, 14] {
            b = b.member("#lamers", s, false, false);
        }
        b.member("#clean", 10, false, false)
            .member("#clean", 12, false, false)
            .member("#withk", 3, false, false)
            .member("#withk", 10, false, false)
            .member("#withoper", 1, false, false)
            .member("#withoper", 10, false, false)
            .member("#quiet", 10, false, false)
            .member("#opers", 1, false, false)
            .build()
    }

    /// The fixture on [`net`] with `show_changline_ips` off.
    async fn fixture(test: &str) -> Option<Fixture> {
        Some(
            Fixture::new(test)
                .await?
                .with_net(net())
                .with_config(config(false)),
        )
    }

    /// What a run produced.
    struct Ran {
        reply: Reply,
        actions: Vec<Action>,
        paced: Vec<RecordedPaced>,
        /// The module log lines other than the command's own record.
        logged: Vec<String>,
    }

    /// Runs `line` as alice; the host records the paced batches without sending them.
    async fn run(f: &mut Fixture, line: &str) -> Ran {
        f.take_logs();
        let reply = f.notices(1, line).await;
        let (actions, paced) = f.sent();
        let logged = f
            .take_logs()
            .1
            .into_iter()
            .filter(|l| !l.starts_with("SCHANGLINE ") && !l.starts_with("FORCECHANGLINE "))
            .collect();
        Ran {
            reply,
            actions,
            paced,
            logged,
        }
    }

    /// The reply of `line` when nothing is sent.
    async fn refused(f: &mut Fixture, line: &str) -> Reply {
        let ran = run(f, line).await;
        assert!(ran.actions.is_empty() && ran.paced.is_empty(), "{line}");
        ran.reply
    }

    /// Delivers `outcome` for action `id`.
    async fn answer(f: &mut Fixture, id: ActionId, outcome: Outcome) {
        f.deliver(NetEvent::ActionOutcome { id, outcome }).await;
    }

    /// Confirms every action of `batch`.
    async fn confirm_all(f: &mut Fixture, batch: &RecordedPaced) {
        for id in &batch.ids {
            answer(f, *id, Outcome::Confirmed).await;
        }
    }

    /// (mask, reason) of each G-line of `batch`, checking that each is server-sourced, active, expires `secs` from
    /// about now and has a reason ending with its tracking id (left out of the reason returned).
    fn glines(batch: &RecordedPaced, secs: u64) -> Vec<(String, String)> {
        let now = now_unix_ms();
        batch
            .actions
            .iter()
            .map(|a| match a {
                Action::Gline {
                    source,
                    mask,
                    reason,
                    expire_ms,
                    lifetime_ms,
                    active,
                } => {
                    assert_eq!(*source, Source::Server);
                    assert_eq!((*lifetime_ms, *active), (None, Some(true)));
                    let len = secs * 1000;
                    assert!(*expire_ms <= now + len && *expire_ms + 10_000 > now + len);
                    let (reason, id) = reason.rsplit_once(" - ID: ").unwrap();
                    assert!(id.starts_with('U'), "{id}");
                    (mask.clone(), reason.to_owned())
                }
                other => panic!("not a G-line: {other:?}"),
            })
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(m, r)| ((*m).to_owned(), (*r).to_owned()))
            .collect()
    }

    #[test]
    fn member_masks_widen_ipv6_to_its_64() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(member_mask(ip("10.1.2.3"), false), "*@10.1.2.3");
        assert_eq!(member_mask(ip("10.1.2.3"), true), "~*@10.1.2.3");
        assert_eq!(
            member_mask(ip("2001:db8:1:2:3::5"), false),
            "*@2001:db8:1:2::/64"
        );
        assert_eq!(member_mask(ip("::ffff:10.1.2.3"), false), "*@10.1.2.3");
    }

    #[test]
    fn ip_lines_are_cut_like_gnuworld() {
        let hosts = |n: usize| -> Vec<String> { (0..n).map(|i| format!("10.0.0.{i}")).collect() };
        assert!(ip_log_lines(false, "#x", &hosts(3)).is_empty());
        assert_eq!(
            ip_log_lines(true, "#x", &hosts(2)),
            ["IP addresses glined from #x: 10.0.0.0,10.0.0.1"]
        );
        let lines = ip_log_lines(true, "#x", &hosts(60));
        assert!(lines.len() > 1, "{lines:?}");
        assert!(lines[0].starts_with("IP addresses glined from #x: 10.0.0.0,"));
        assert!(lines[1].starts_with("IPs: 10.0.0."), "{lines:?}");
        assert!(!lines[1].starts_with("IPs: ,"));
        let all: Vec<String> = lines
            .iter()
            .map(|l| l.split_once(": ").unwrap().1.to_owned())
            .collect();
        assert_eq!(all.join(","), hosts(60).join(","));
    }

    /// ccontrol.cc:3803-3820: one list for every oper, by target, 300 seconds.
    #[test]
    fn exceptions_hold_for_five_minutes_per_target_for_every_oper() {
        let mut e = ChannelGlineExceptions::default();
        assert!(!e.check_and_record("#Chan", 1_000), "first time: recorded");
        assert!(
            e.check_and_record("#chan", 1_000 + EXCEPTION_WINDOW_MS),
            "casefolded, within the window"
        );
        assert!(!e.check_and_record("#other", 2_000));
        assert!(!e.check_and_record("*@10.1.2.3", 2_000));
        assert!(e.check_and_record("*@10.1.2.3", 2_000));
        // Past the window the record is stale: recorded anew.
        assert!(!e.check_and_record("#CHAN", 2_001 + EXCEPTION_WINDOW_MS));
        assert!(e.check_and_record("#chan", 2_001 + EXCEPTION_WINDOW_MS));
    }

    #[tokio::test]
    async fn schangline_glines_members_skipping_opers_services_and_logged_in_opers() {
        let Some(mut f) = fixture("schangline_glines_members").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE #LAMERS 1h go away | flood bots").await;
        assert_eq!(
            ran.reply,
            ["Channel G-line on #lamers: 4 G-lines queued for 1h"]
        );
        assert!(ran.actions.is_empty(), "{:?}", ran.actions);
        assert_eq!(ran.paced.len(), 1);
        let batch = &ran.paced[0];
        assert_eq!(batch.per_interval, 5);
        assert_eq!(batch.interval, Duration::from_secs(5));
        // alice (IRC operator), bob (oper account) and X (+k) are left out; victim and twin share one mask.
        assert_eq!(
            glines(batch, 3600),
            pairs(&[
                // processGlineQueue (ccontrol.cc:3433-3446): `[<users matching>] ` before the reason.
                ("*@10.9.9.9", "[2] go away"),
                ("*@10.9.9.20", "[1] go away"),
                ("*@2001:db8:1:2::/64", "[1] go away"),
                ("*@10.9.9.30", "[1] go away"),
            ])
        );
        // Nothing is stored before the network confirms it.
        assert!(f.store().glines().await.unwrap().is_empty());
        confirm_all(&mut f, batch).await;
        let rows = f.store().glines().await.unwrap();
        assert_eq!(rows.len(), 4, "{rows:?}");
        let ids: BTreeSet<&str> = rows.iter().map(|r| r.tracking_id.as_str()).collect();
        assert_eq!(ids.len(), 4, "each with its own tracking id");
        let row = f.store().gline("*@10.9.9.9").await.unwrap().unwrap();
        assert_eq!(row.reason, format!("[2] go away - ID: {}", row.tracking_id));
        assert_eq!(row.set_by, "alice!a@a.example");
        let Action::Gline { expire_ms, .. } = &batch.actions[0] else {
            unreachable!()
        };
        assert_eq!(row.expires_at, Some(i64::try_from(*expire_ms).unwrap()));
        assert!(f.module_mut().pending_glines.is_empty());
        // The addresses are not logged unless show_changline_ips is on.
        assert!(ran.logged.is_empty(), "{:?}", ran.logged);
    }

    #[tokio::test]
    async fn only_confirmed_glines_are_stored() {
        let Some(mut f) = fixture("only_confirmed_glines_are_stored").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE #lamers 1h r").await;
        let batch = &ran.paced[0];
        let [confirmed, refused_id, timed_out, late] = batch.ids[..] else {
            panic!("{:?}", batch.ids)
        };
        answer(&mut f, confirmed, Outcome::Confirmed).await;
        answer(&mut f, refused_id, Outcome::Refused("no".into())).await;
        answer(&mut f, timed_out, Outcome::TimedOut).await;
        let (_, logged) = f.take_logs();
        assert_eq!(logged.len(), 2, "{logged:?}");
        assert!(
            logged[0].contains("*@10.9.9.20") && logged[0].contains("no"),
            "{logged:?}"
        );
        assert!(logged[1].contains("*@2001:db8:1:2::/64"), "{logged:?}");
        // The batch ends before the last outcome comes in: the sent G-line still waits for it.
        f.deliver(NetEvent::PacedDone {
            id: batch.id,
            sent: 4,
            cancelled: false,
        })
        .await;
        answer(&mut f, late, Outcome::Confirmed).await;
        let masks: BTreeSet<String> = f
            .store()
            .glines()
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.mask)
            .collect();
        assert_eq!(
            masks,
            BTreeSet::from(["*@10.9.9.9".to_owned(), "*@10.9.9.30".to_owned()])
        );
        assert!(f.module_mut().pending_glines.is_empty());
        // An outcome nobody waits for changes nothing.
        answer(&mut f, confirmed, Outcome::Confirmed).await;
        assert_eq!(f.store().glines().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_lost_outcome_does_not_keep_its_g_line_for_ever() {
        let Some(mut f) = fixture("a_lost_outcome_does_not_keep_its_g_line").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE #lamers 1h r").await;
        // Four G-lines, five a burst every 5 s: one round, then the submit timeout and the margin.
        assert_eq!(ran.paced[0].ids.len(), 4);
        let ctx = f.ctx().clone();
        let start = tokio::time::Instant::now();
        let store = crate::store::Store::open(f.pool.clone()).await.unwrap();
        let pending = &mut f.module_mut().pending_glines;
        assert_eq!(
            pending
                .expire(&ctx, &store, start + Duration::from_secs(19))
                .await,
            0
        );
        assert_eq!(pending.len(), 4);
        assert_eq!(
            pending
                .expire(&ctx, &store, start + Duration::from_secs(21))
                .await,
            4
        );
        assert!(pending.is_empty());
        assert!(f.store().glines().await.unwrap().is_empty());
    }

    /// The runner discards every outcome but those this table waits for: the ids follow the waiting rows.
    #[tokio::test]
    async fn the_wanted_outcomes_follow_the_waiting_g_lines() {
        let Some(mut f) = fixture("the_wanted_outcomes_follow_the_waiting_g_lines").await else {
            return;
        };
        let wanted = f.module_mut().pending_glines.wanted();
        let ran = run(&mut f, "SCHANGLINE #lamers 1h r").await;
        let batch = &ran.paced[0];
        assert_eq!(
            *lock_wanted(&wanted),
            batch.ids.iter().copied().collect::<BTreeSet<_>>()
        );
        answer(&mut f, batch.ids[0], Outcome::Confirmed).await;
        assert!(!lock_wanted(&wanted).contains(&batch.ids[0]));
        f.deliver(NetEvent::PacedDone {
            id: batch.id,
            sent: 1,
            cancelled: true,
        })
        .await;
        assert!(lock_wanted(&wanted).is_empty());
    }

    /// An overdue G-line is stored only when the network shows it set by this member: one set by someone else on the
    /// same mask is not the one waited for.
    #[tokio::test]
    async fn an_overdue_g_line_set_by_someone_else_is_not_stored() {
        let Some(f) = fixture("an_overdue_g_line_set_by_someone_else").await else {
            return;
        };
        let mut state = net();
        state.glines = StateBuilder::new()
            .gline("*@10.9.9.9", "[2] r")
            .build()
            .glines;
        let mut f = f.with_net(state);
        run(&mut f, "SCHANGLINE #lamers 1h r").await;
        let ctx = f.ctx().clone();
        let store = crate::store::Store::open(f.pool.clone()).await.unwrap();
        let late = tokio::time::Instant::now() + Duration::from_secs(60);
        let pending = &mut f.module_mut().pending_glines;
        assert_eq!(pending.expire(&ctx, &store, late).await, 4);
        assert!(f.store().glines().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_resync_stores_the_waiting_g_lines_the_network_shows() {
        let Some(mut f) = fixture("a_resync_stores_the_waiting_g_lines").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE #lamers 1h r").await;
        assert_eq!(ran.paced[0].ids.len(), 4);
        // The confirmation of one G-line was lost with the events the Resync stands for; the network shows it set by
        // this member (the setter the test network names).
        let mut state = net();
        state.glines = StateBuilder::new()
            .gline("*@10.9.9.9", "[2] r")
            .build()
            .glines;
        let mut f = f
            .with_parts(|p| p.member_name = "testkit".to_owned())
            .with_net(state);
        f.deliver(NetEvent::Resync).await;
        let rows = f.store().glines().await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].mask, "*@10.9.9.9");
        assert_eq!(rows[0].set_by, "alice!a@a.example");
        assert_eq!(f.module_mut().pending_glines.len(), 3);
    }

    #[tokio::test]
    async fn a_cancelled_batch_drops_what_was_never_sent() {
        let Some(mut f) = fixture("a_cancelled_batch_drops_what_was_never_sent").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE #clean 1h r").await;
        let batch = &ran.paced[0];
        assert_eq!(batch.ids.len(), 2);
        // Only the first was sent: the second never gets an outcome and is forgotten.
        f.deliver(NetEvent::PacedDone {
            id: batch.id,
            sent: 1,
            cancelled: true,
        })
        .await;
        assert_eq!(f.module_mut().pending_glines.len(), 1);
        confirm_all(&mut f, batch).await;
        let rows = f.store().glines().await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].mask, "*@10.9.9.9");
        // Shutting down forgets whatever still waits.
        run(&mut f, "SCHANGLINE #withk 1h r").await;
        assert_eq!(f.module_mut().pending_glines.len(), 1);
        f.deliver(NetEvent::Shutdown {
            reason: "bye".into(),
        })
        .await;
        assert!(f.module_mut().pending_glines.is_empty());
    }

    #[tokio::test]
    async fn dash_u_takes_only_unidented_members() {
        let Some(mut f) = fixture("dash_u_takes_only_unidented_members").await else {
            return;
        };
        let ran = run(&mut f, "SCHANGLINE -u #lamers spam bots").await;
        assert_eq!(ran.paced.len(), 1);
        let secs = default_duration(&config(false)).as_secs();
        assert_eq!(
            glines(&ran.paced[0], secs),
            pairs(&[
                ("~*@10.9.9.9", "[2] spam bots"),
                ("~*@2001:db8:1:2::/64", "[1] spam bots"),
                ("~*@10.9.9.30", "[1] spam bots"),
            ])
        );
        confirm_all(&mut f, &ran.paced[0]).await;
        assert!(f.store().gline("~*@10.9.9.30").await.unwrap().is_some());
        assert!(f.store().gline("*@10.9.9.20").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn pacing_follows_the_settings() {
        let Some(mut f) = fixture("changline_pacing_follows_the_settings").await else {
            return;
        };
        f.store_mut()
            .set_setting("gline_burst_count", "2")
            .await
            .unwrap();
        f.store_mut()
            .set_setting("gline_burst_interval", "30s")
            .await
            .unwrap();
        let ran = run(&mut f, "FORCECHANGLINE #clean 2h bye").await;
        assert_eq!(
            ran.reply,
            ["Channel G-line on #clean: 2 G-lines queued for 2h"]
        );
        let batch = &ran.paced[0];
        assert_eq!(
            (batch.per_interval, batch.interval),
            (2, Duration::from_secs(30))
        );
        assert_eq!(
            glines(batch, 7200),
            pairs(&[("*@10.9.9.9", "[2] bye"), ("*@10.9.9.20", "[1] bye")])
        );
    }

    #[tokio::test]
    async fn forcechangline_refusals() {
        let Some(mut f) = fixture("forcechangline_refusals").await else {
            return;
        };
        f.store_mut()
            .add_nomode("#quiet", "abuse", "alice", 0)
            .await
            .unwrap();
        let oper = ["You cant gline a channel which has an oper in it"];
        assert_eq!(refused(&mut f, "FORCECHANGLINE #withoper 1h r").await, oper);
        assert_eq!(refused(&mut f, "FORCECHANGLINE #withk 1h r").await, oper);
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE -u #lamers 1h r").await,
            oper
        );
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE #quiet 1h r").await,
            ["You cant gline a nomode channel"]
        );
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE #clean 25h r").await,
            [
                "FORCECHANGLINE is limited for maximum 86400 seconds, please use the CHANGLINE command instead"
            ]
        );
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE clean 1h r").await,
            ["Umm... this is CHANGLINE, not GLINE - Try glining a channel maybe?"]
        );
        // SCHANGLINE takes the channels FORCECHANGLINE refuses.
        let ran = run(&mut f, "SCHANGLINE #withoper 1h r").await;
        assert_eq!(
            glines(&ran.paced[0], 3600),
            pairs(&[("*@10.9.9.9", "[2] r")])
        );
        confirm_all(&mut f, &ran.paced[0]).await;
        let ran = run(&mut f, "SCHANGLINE #quiet 2d r").await;
        assert_eq!(ran.paced.len(), 1);
        confirm_all(&mut f, &ran.paced[0]).await;
        // 24 hours exactly is allowed.
        let ran = run(&mut f, "FORCECHANGLINE #clean 24h r").await;
        assert_eq!(ran.paced.len(), 1);
        confirm_all(&mut f, &ran.paced[0]).await;
        // Re-sent masks update their rows.
        assert_eq!(f.store().glines().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn schangline_refusals() {
        let Some(mut f) = fixture("schangline_refusals").await else {
            return;
        };
        assert_eq!(
            refused(&mut f, "SCHANGLINE lamers 1h r").await,
            ["Umm... this is SCHANGLINE, not GLINE - Try glining a channel maybe?"]
        );
        assert_eq!(
            refused(&mut f, "SCHANGLINE #nowhere 1h r").await,
            ["Unable to find channel #nowhere"]
        );
        // SCHANGLINE has no length cap (M5): 101 days are sent.
        let ran = run(&mut f, "SCHANGLINE #lamers 101d r").await;
        assert_eq!(ran.paced.len(), 1, "{:?}", ran.reply);
        assert_eq!(
            refused(&mut f, "SCHANGLINE #lamers 9999d r").await,
            ["Invalid duration: 9999d"]
        );
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE -u #lamers 9999d r").await,
            ["Invalid duration: 9999d"]
        );
        let syntax = ["Usage:  SCHANGLINE [-u] <#channel> [duration] <reason>"];
        assert_eq!(refused(&mut f, "SCHANGLINE #lamers 1h").await, syntax);
        assert_eq!(refused(&mut f, "SCHANGLINE -u #lamers").await, syntax);
        // A channel and two more words at least, as GNUWorld wants.
        assert_eq!(refused(&mut f, "SCHANGLINE #lamers r").await, syntax);
        assert_eq!(refused(&mut f, "SCHANGLINE -u #lamers r").await, syntax);
        assert_eq!(
            refused(&mut f, "FORCECHANGLINE #lamers r").await,
            ["Usage:  FORCECHANGLINE [-u] <#channel> [duration] <reason>"]
        );
        let long = format!("SCHANGLINE #{} 1h r", "a".repeat(CHANNEL_MAX));
        assert_eq!(
            refused(&mut f, &long).await,
            ["Channel name can't be more than 300 characters"]
        );
        // The user's addition: the reason as given must fit 255 characters, the `[<n>] ` not counted.
        let reason = "x".repeat(MAX_REASON_LEN + 1);
        assert_eq!(
            refused(&mut f, &format!("SCHANGLINE #clean 1h {reason}")).await,
            ["Gline reason can't be more than 255 characters"]
        );
        // Only opers and services in the channel: nothing to send.
        assert_eq!(
            refused(&mut f, "SCHANGLINE #opers 1h r").await,
            ["Channel G-line on #opers: nobody to G-line"]
        );
    }

    #[tokio::test]
    async fn an_operators_address_needs_the_command_twice() {
        let Some(mut f) = fixture("an_operators_address_needs_the_command_twice").await else {
            return;
        };
        f.module_mut()
            .oper_ips
            .record_as("10.9.9.20".parse().unwrap(), "op!o@o.example", now_ms());
        let line = "SCHANGLINE #clean 1h r";
        let first = run(&mut f, line).await;
        assert!(first.paced.is_empty());
        assert_eq!(
            first.reply,
            [
                "op!o@o.example opered globally before and uses the same IP this user uses: joe!joe@10.9.9.20",
                "There is an exception for at least one host on the channel. Send the channel gline again to force.",
            ]
        );
        assert!(f.module_mut().pending_glines.is_empty());
        let second = run(&mut f, line).await;
        assert_eq!(second.paced.len(), 1);
        assert_eq!(
            second.reply,
            [
                "op!o@o.example opered globally before and uses the same IP this user uses: joe!joe@10.9.9.20",
                "There is an exception for at least one host on the channel. Channel G-line sent (forced)",
                "Channel G-line on #clean: 2 G-lines queued for 1h",
            ]
        );
        // An IPv6 operator address inside a member's /64 counts too.
        f.module_mut()
            .oper_ips
            .record("2001:db8:1:2::99".parse().unwrap(), now_ms());
        let ran = run(&mut f, "SCHANGLINE -u #lamers 1h r").await;
        assert!(ran.paced.is_empty());
        assert_eq!(ran.reply.len(), 2, "{:?}", ran.reply);
    }

    #[tokio::test]
    async fn show_changline_ips_logs_the_addresses() {
        let Some(f) = fixture("show_changline_ips_logs_the_addresses").await else {
            return;
        };
        let mut f = f.with_config(config(true));
        // ccontrol.cc:4931-4950: to the command log (the audit), not the msgchan.
        f.take_logs();
        f.notices(1, "SCHANGLINE #clean 1h r").await;
        let (audit, logged) = f.take_logs();
        assert_eq!(logged, ["SCHANGLINE #clean 1h r"]);
        assert_eq!(
            audit.last().unwrap()["args"],
            "IP addresses glined from #clean: 10.9.9.9,10.9.9.20"
        );
        f.sent();
        let mut f = f.with_config(config(false));
        let ran = run(&mut f, "SCHANGLINE #clean 1h r").await;
        assert_eq!(ran.paced.len(), 1);
        assert!(ran.logged.is_empty(), "{:?}", ran.logged);
    }

    #[tokio::test]
    async fn the_commands_are_registered() {
        let Some(mut f) = Fixture::new("changline_commands_are_registered").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "SCHANGLINE #nowhere 1h r").await,
            ["Unable to find channel #nowhere"]
        );
        assert_eq!(
            f.notices(1, "FORCECHANGLINE #nowhere 1h r").await,
            ["Unable to find channel #nowhere"]
        );
    }
}
