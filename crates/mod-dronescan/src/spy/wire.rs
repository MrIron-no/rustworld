//! The spy clients wired to the network: [`SpyCx`] runs the bookkeeping on a [`World`] and applies its
//! [`Effect`]s (the core's user pool for introductions and quits, `Join` and `Part` by session, the console channel's
//! lines from the pseudo-user), then arms the module's one timer for the earliest due join or personal quit. The
//! module feeds it the pool's events, kicks, `Ready`, `Shutdown`, its timers and the minute's sweep (GNUWorld's
//! `scheduleSecondSpyCheck` and `scheduleSpyJoinRetry`, both every 60 seconds, `dronescan.cc` 1157-1169).

use std::collections::BTreeMap;
use std::time::Duration;

use rustworld_core::{Ctx, PoolEvent, SpawnError};
use rustworld_mesh::{Action, MsgTarget, SessionId, Source, State};

use super::{Effect, Spies, World};
use crate::Dronescan;
use crate::config::Config;
use crate::spam::wire::Clock;
use crate::store::SpamTables;
use crate::store::spam::MonitoredChannel;

/// How often the second-spy and missing-primary sweeps run (`dronescan.cc` 1158, 1165).
pub const SWEEP: Duration = Duration::from_secs(60);

/// What running the bookkeeping needs.
pub(crate) struct SpyCx<'a> {
    /// The module context.
    pub ctx: &'a Ctx,
    /// The config.
    pub config: &'a Config,
    /// The tables.
    pub tables: &'a SpamTables,
    /// The monitored channels by lower-case name.
    pub monitored: &'a BTreeMap<String, MonitoredChannel>,
    /// The bookkeeping.
    pub spies: &'a mut Spies,
    /// The clock.
    pub clock: Clock,
}

impl SpyCx<'_> {
    /// Runs `f` on the bookkeeping with the network `net`, then applies what it left to do and arms the timer.
    pub fn run(&mut self, net: &State, f: impl FnOnce(&mut Spies, &World<'_>)) {
        let w = World {
            config: self.config,
            tables: self.tables,
            monitored: self.monitored,
            net,
            now_ms: self.clock.now_ms(),
        };
        f(self.spies, &w);
        loop {
            let effects = self.spies.take_effects();
            if effects.is_empty() {
                break;
            }
            for failure in apply(self.ctx, self.config, effects) {
                match failure {
                    Failure::Spawn(tag, why) => self.spies.spawn_failed(&w, tag, &why),
                    Failure::Join(session, channel) => self.spies.join_failed(session, &channel),
                    Failure::Quit(session, reason) => self.spies.quit_failed(session, reason),
                }
            }
        }
        arm(self.ctx, self.spies, w.now_ms);
    }
}

/// An effect the core did not take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The introduce of a tag, and why.
    Spawn(u64, SpawnError),
    /// A spy's join of a channel.
    Join(SessionId, String),
    /// A spy's quit, with its reason.
    Quit(SessionId, String),
}

/// Applies `effects` in order; what the core did not take.
pub(crate) fn apply(ctx: &Ctx, config: &Config, effects: Vec<Effect>) -> Vec<Failure> {
    let mut failed = Vec::new();
    let warn = |text: String| ctx.log_event(tracing::Level::WARN, None, &text);
    for effect in effects {
        match effect {
            Effect::Spawn(spec) => {
                let tag = spec.tag;
                if let Err(e) = ctx.spawn_users(vec![spec]) {
                    failed.push(Failure::Spawn(tag, e));
                }
            }
            Effect::Join { session, channel } => {
                if let Err(e) = ctx.submit(Action::Join {
                    session,
                    channel: channel.clone(),
                }) {
                    warn(format!("spy join of {channel} failed: {e}"));
                    failed.push(Failure::Join(session, channel));
                }
            }
            Effect::Part { session, channel } => {
                let part = Action::Part {
                    session,
                    channel: channel.clone(),
                    reason: String::new(),
                };
                if let Err(e) = ctx.submit(part) {
                    warn(format!("spy part of {channel} failed: {e}"));
                }
            }
            Effect::Quit { session, reason } => {
                if let Err(e) = ctx.quit_user(session, &reason) {
                    warn(format!("spy quit failed: {e}"));
                    failed.push(Failure::Quit(session, reason));
                }
            }
            Effect::Console(text) => {
                if let Some(me) = ctx.my_pseudo() {
                    let to = MsgTarget::Channel(config.console_channel.clone());
                    if let Err(e) = ctx.privmsg(Source::Pseudo(me), to, &text) {
                        warn(format!("console line not sent: {e}"));
                    }
                }
            }
            Effect::Log(text) => warn(text),
        }
    }
    failed
}

/// Arms the module's timer for the earliest due join or quit, when none is armed for that time or earlier. A timer
/// the host refuses is armed again at the next run.
fn arm(ctx: &Ctx, spies: &mut Spies, now_ms: u64) {
    let Some(due) = spies.next_due() else {
        return;
    };
    if let Some((id, at)) = spies.timer {
        if at <= due {
            return;
        }
        ctx.cancel_timer(id);
        spies.timer = None;
    }
    match ctx.set_timer(Duration::from_millis(due.saturating_sub(now_ms))) {
        Ok(id) => spies.timer = Some((id, due)),
        Err(e) => {
            let text = format!("the spy client timer could not be set: {e}");
            ctx.log_event(tracing::Level::WARN, None, &text);
        }
    }
}

impl Dronescan {
    /// Runs `f` on the spies' bookkeeping with the network `net` (see [`SpyCx::run`]); nothing before `init`.
    pub(crate) fn spies_run(
        &mut self,
        ctx: &Ctx,
        net: &State,
        f: impl FnOnce(&mut Spies, &World<'_>),
    ) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        SpyCx {
            ctx,
            config: &self.config,
            tables: store.spam(),
            monitored: &self.spam.graph.monitored,
            spies: &mut self.spies,
            clock: self.spam_clock,
        }
        .run(net, f);
    }

    /// A pool event about a spy.
    pub(crate) fn on_spy_pool(&mut self, ctx: &Ctx, net: &State, event: &PoolEvent) {
        self.spies_run(ctx, net, |s, w| match event {
            PoolEvent::Landed { tag, session } => s.landed(w, *tag, *session),
            PoolEvent::Refused { tag, reason } => s.refused(w, *tag, reason),
            PoolEvent::Gone { session, .. } => s.gone(w, *session),
            PoolEvent::Resync { landed, refused } => {
                s.pool_resync(w, landed);
                for (tag, reason) in refused {
                    s.refused(w, *tag, reason);
                }
            }
        });
    }

    /// `target` was kicked from `channel` by `by` with `reason`: GNUWorld's `OnNetworkKick` when it is a spy.
    pub(crate) fn on_spy_kick(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        target: SessionId,
        by: Option<SessionId>,
        reason: &str,
    ) {
        if self.spies.id_of(target).is_none() {
            return;
        }
        let name = net
            .channels
            .get(&rustworld_util::irc::casefold(channel))
            .map_or(channel, |c| c.name.as_str())
            .to_owned();
        let kicker = by.and_then(|s| net.users.get(&s)).map(|u| u.nick.clone());
        self.spies_run(ctx, net, |s, w| {
            s.kicked(w, &name, target, kicker.as_deref(), reason);
        });
    }

    /// The spies' timer fired: what is due runs.
    pub(crate) fn on_spy_timer(&mut self, ctx: &Ctx, net: &State) {
        self.spies.timer = None;
        self.spies_run(ctx, net, |s, w| s.tick(w));
    }

    /// Arms the minute's sweep (from `init`).
    pub(crate) fn arm_spy_sweep(&mut self, ctx: &Ctx) {
        match ctx.set_timer(SWEEP) {
            Ok(id) => self.spy_sweep_timer = Some(id),
            Err(e) => {
                self.spy_sweep_timer = None;
                let text = format!("the spy client sweep could not be set: {e}");
                ctx.log_event(tracing::Level::WARN, None, &text);
            }
        }
    }

    /// The minute's sweep ([`Spies::sweep`]) while RUNNING; armed again.
    pub(crate) fn on_spy_sweep(&mut self, ctx: &Ctx, net: &State) {
        self.arm_spy_sweep(ctx);
        if self.state != crate::RunState::Run {
            return;
        }
        self.spies_run(ctx, net, |s, w| s.sweep(w));
    }
}
