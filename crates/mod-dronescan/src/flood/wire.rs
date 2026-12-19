//! The flood state wired to the network: events, the three timers, the console, the metrics and the G-lines sent.
//!
//! - `Ready` (leaving BURSTING) and `ServerLinked` set the last link time, `ServerSplit` the last split time: the
//!   grace periods count from them. RustWorld has no per-server lag, so GNUWorld's lag exclusion
//!   (`jcIgnoreJoinFloodLag`) is gone.
//! - Joins (live ones only: the caller leaves out burst and create joins), parts and nick changes count only while
//!   RUNNING; the timers run in either state, as GNUWorld's.
//! - The join counter's timer runs every `jc_interval`, the nick counter's every `nc_interval`, from `init`.
//! - The G-line queue's timer runs every `gb_interval` from `init`, as GNUWorld's (`dronescan.cc` 1221-1226). When the
//!   queue holds G-lines it sends up to `gb_count` of them as server-sourced G-lines on `<user>@<ip>` for
//!   `jc_gline_length`, with the reason [`gline_reason`]: the user count is that of the mask on the live state when it
//!   is sent. An empty queue logs nothing.

use rustworld_core::Ctx;
use rustworld_mesh::{Action, Source, State};
use rustworld_util::irc::casefold;
use rustworld_util::mask::glob_match;
use rustworld_util::time::now_unix_ms;
use tokio::time::Instant;

use super::Line;
use super::gline::{QueuedGline, gline_reason, next_gline_id};
use crate::console::{self, ConsoleLevel};
use crate::{Dronescan, RunState};

/// Logs `lines` to the console.
fn log_lines(ctx: &Ctx, config: &crate::Config, lines: &[Line]) {
    for (level, text) in lines {
        console::log(ctx, config, *level, text);
    }
}

/// The clients `gline`'s mask covers in the live state: every client on the IP for `*`, else those whose ident matches.
fn users_covered(ctx: &Ctx, gline: &QueuedGline) -> usize {
    let net = ctx.net();
    let on_ip = net.users_by_ip(gline.ip);
    if gline.user == "*" {
        return on_ip.len();
    }
    on_ip
        .iter()
        .filter(|s| {
            net.user(**s)
                .is_some_and(|u| glob_match(&gline.user, &u.ident))
        })
        .count()
}

impl Dronescan {
    /// A link (`Ready` leaving BURSTING, or `ServerLinked`): the grace period starts again.
    pub(crate) fn mark_link(&mut self) {
        self.floods.last_burst = Some(Instant::now());
    }

    /// A split (`ServerSplit`): the G-line grace starts again.
    pub(crate) fn mark_split(&mut self) {
        self.floods.last_split = Some(Instant::now());
    }

    /// Whether `channel` is exceptional.
    fn is_exceptional(&self, channel: &str) -> bool {
        self.store
            .as_ref()
            .is_some_and(|s| s.is_exceptional(channel))
    }

    /// `session` joined `channel`: counted while RUNNING in a channel big enough and not exceptional.
    pub(crate) fn on_flood_join(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        session: rustworld_mesh::SessionId,
    ) {
        if self.state != RunState::Run || self.is_exceptional(channel) {
            return;
        }
        let Some(chan) = net.channels.get(&casefold(channel)) else {
            return;
        };
        let cutoff = usize::try_from(self.drone.settings.channel_cutoff).unwrap_or(usize::MAX);
        if chan.members.len() < cutoff {
            return;
        }
        if let Some(line) = self
            .floods
            .on_join(&self.config, net, chan, session, Instant::now())
        {
            console::log(ctx, &self.config, ConsoleLevel::Warn, &line);
            crate::metrics::join_flood(ctx);
        }
    }

    /// `session` parted `channel`: counted while RUNNING in a channel that is not exceptional.
    pub(crate) fn on_flood_part(
        &mut self,
        net: &State,
        channel: &str,
        session: rustworld_mesh::SessionId,
    ) {
        if self.state != RunState::Run || self.is_exceptional(channel) {
            return;
        }
        self.floods.on_part(net, channel, session);
    }

    /// `session` changed nick: counted while RUNNING.
    pub(crate) fn on_flood_nick(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: rustworld_mesh::SessionId,
    ) {
        if self.state != RunState::Run {
            return;
        }
        let store = self.store.as_ref();
        let lines = self.floods.on_nick_change(
            &self.config,
            self.drone.settings.channel_cutoff,
            net,
            session,
            |c| store.is_some_and(|s| s.is_exceptional(c)),
        );
        for line in lines {
            console::log(ctx, &self.config, ConsoleLevel::Warn, &line);
        }
    }

    /// The join counter's timer fired: process the windows, queue the G-lines, arm the queue's timer and this one.
    pub(crate) fn on_join_timer(&mut self, ctx: &Ctx, net: &State) {
        let processed = self.floods.process_joins(&self.config, net, Instant::now());
        log_lines(ctx, &self.config, &processed.lines);
        crate::metrics::glines_queued(ctx, processed.queued);
        crate::metrics::queue_length(ctx, self.floods.queue.len());
        self.join_timer = crate::detect::arm(ctx, self.config.jc_interval, "join counter");
    }

    /// The nick counter's timer fired: report and reset, then arm it again.
    pub(crate) fn on_nick_timer(&mut self, ctx: &Ctx, net: &State) {
        let lines = self.floods.process_nicks(&self.config, net);
        log_lines(ctx, &self.config, &lines);
        self.nick_timer = crate::detect::arm(ctx, self.config.nc_interval, "nick counter");
    }

    /// Arms the join and nick counters' and the G-line queue's timers (from `init`).
    pub(crate) fn arm_flood_timers(&mut self, ctx: &Ctx) {
        self.join_timer = crate::detect::arm(ctx, self.config.jc_interval, "join counter");
        self.nick_timer = crate::detect::arm(ctx, self.config.nc_interval, "nick counter");
        self.arm_gline_queue(ctx);
    }

    /// Arms the G-line queue's timer for `gb_interval`.
    pub(crate) fn arm_gline_queue(&mut self, ctx: &Ctx) {
        self.gline_timer = crate::detect::arm(ctx, self.config.gb_interval, "G-line queue");
    }

    /// The G-line queue's timer fired (GNUWorld's `processGlineQueue`, `dronescan.cc` 1541-1592): with G-lines queued,
    /// send up to `gb_count`, skipping IPs G-lined recently; then arm it again. A G-line the host does not take goes
    /// back to the front.
    pub(crate) fn on_gline_timer(&mut self, ctx: &Ctx) {
        self.arm_gline_queue(ctx);
        if self.floods.queue.is_empty() {
            return;
        }
        console::log(
            ctx,
            &self.config,
            ConsoleLevel::Debug,
            "Processing gline queue",
        );
        let now = Instant::now();
        let mut sent = 0u32;
        while sent < self.config.gb_count {
            let (next, _) = self.floods.queue.next(now);
            let Some(gline) = next else {
                break;
            };
            let wall = now_unix_ms();
            let id = next_gline_id(wall / 1000);
            let reason = gline_reason(
                gline.prefix_auto,
                users_covered(ctx, &gline),
                &gline.reason,
                &id,
            );
            let length = u64::try_from(gline.length.as_millis()).unwrap_or(u64::MAX);
            let action = Action::Gline {
                source: Source::Server,
                mask: gline.mask(),
                reason,
                expire_ms: wall.saturating_add(length),
                lifetime_ms: None,
                active: None,
            };
            match ctx.submit(action) {
                Ok(_) => {
                    self.floods.queue.sent(gline.ip, now);
                    sent += 1;
                    crate::metrics::gline_sent(ctx);
                }
                Err(e) => {
                    let text = format!("G-line on {} not sent: {e}", gline.mask());
                    ctx.log_event(tracing::Level::ERROR, None, &text);
                    self.floods.queue.push_front(gline);
                    break;
                }
            }
        }
        let text = format!(
            "Processed {sent} glines from the gline queue, {} glines are left in the queue",
            self.floods.queue.len()
        );
        console::log(ctx, &self.config, ConsoleLevel::Debug, &text);
        crate::metrics::queue_length(ctx, self.floods.queue.len());
    }
}
