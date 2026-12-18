//! mod.cloner: **test only.** GNUWorld's clone loader, ported to RustWorld. Do not enable it on a production network.
//!
//! It fills the network with users for load and behaviour tests: clones introduced through the core's user pool, on
//! RustWorld's own member, with random nicks and the idents, hosts and accounts of its config ([`config`]).
//!
//! # Access
//!
//! Commands come by PRIVMSG to the module's pseudo-user. A message is handled when the sender's services account is in
//! `permit_user` (compared ASCII case-insensitively), or when the sender is an IRC operator and `allow_opers` is true.
//! Anyone else, channel messages and NOTICEs are ignored silently, as in GNUWorld. Operator status is read from the
//! state the message came with. `permit_user` and `allow_opers` are applied live by a config reload.
//!
//! # Commands
//!
//! GNUWorld's commands and replies ([`commands`]). The clone list follows the core's pool events: a clone joins it
//! when it lands and leaves it when it is gone. It is also reconciled with the pool users the core holds
//! ([`commands::Clones::reconcile`]) on `Ready`, on every tick of the timer and on a `PoolEvent::Resync` (sent after
//! the module missed pool events), and cleared on `LinkLost`.
//!
//! # Timers
//!
//! One timer introduces the queued clones in bursts, runs the delayed JOIN and the CYCLE ([`timers`]); clones get
//! random identities ([`random`]). It runs only while there is work, and stops when the module is unloaded or
//! reloaded.
//!
//! # Metrics
//!
//! `rustworld_module_cloner_*`: the clones, and the clones spawned, gone, cycled and joins skipped ([`metrics`]).

#![warn(missing_docs)]

pub mod commands;
pub mod config;
pub mod metrics;
pub mod random;
pub mod timers;

use std::collections::{BTreeMap, BTreeSet};

use rand::rngs::StdRng;

use rustworld_core::grant::NetworkNeeds;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, Manifest, Module, ModuleError, NetEvent, PoolEvent,
    Presence, Scope, Subscription,
};
use rustworld_mesh::{InboundMessage, InboundTarget, MsgKind, SessionId, State};
use rustworld_util::command::AccountGate;

use crate::commands::{CloneSettings, Clones, CtxNet, Followed, InFlight};
pub use crate::config::Config;
use crate::timers::Timers;

/// Factory kind of this module.
pub const KIND: &str = "cloner";

/// The WARN logged at every start.
pub const TEST_ONLY_WARNING: &str =
    "mod.cloner is for testing only; do not run it on a production network";

/// Why it needs each scope.
const SCOPE_NOTES: [(Scope, &str); 2] = [
    (
        Scope::Pseudo,
        "its pseudo-user, and the clones it introduces and acts as",
    ),
    (
        Scope::AccountSet,
        "LOADCLONES -r logs clones in to an account",
    ),
];

/// Who may use the module: `permit_user` and `allow_opers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// Accounts allowed whatever their operator status.
    pub permit: AccountGate,
    /// Whether IRC operators are allowed too.
    pub allow_opers: bool,
}

impl Access {
    /// The access a config gives.
    pub fn new(cfg: &Config) -> Access {
        Access {
            permit: cfg.permitted(),
            allow_opers: cfg.allow_opers,
        }
    }

    /// Whether a sender logged in to `account` (`None`: not logged in), an IRC operator or not, may use the module.
    pub fn allows(&self, account: Option<&str>, oper: bool) -> bool {
        self.permit.allows(account) || (oper && self.allow_opers)
    }

    /// Whether `msg` is a command to handle: a PRIVMSG to the pseudo-user from an allowed sender, whose operator
    /// status is read from `state`.
    pub fn accepts(&self, state: &State, msg: &InboundMessage) -> bool {
        if msg.kind != MsgKind::Privmsg || !matches!(msg.target, InboundTarget::Pseudo(_)) {
            return false;
        }
        let oper = state.users.get(&msg.from).is_some_and(|u| u.oper.is_some());
        self.allows(msg.from_account.as_deref(), oper)
    }
}

/// The clones the core refused since they were last logged: logged at WARN once per tick, not once per clone.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Refusals {
    /// Refused clones queued again.
    pub retried: usize,
    /// Refused clones dropped, their retries used up.
    pub dropped: usize,
    /// The reason of the last refusal.
    pub last_reason: String,
}

impl Refusals {
    /// Counts a refusal for `reason` that the clones followed as `followed`; others are not counted.
    pub fn count(&mut self, followed: &Followed, reason: &str) {
        match followed {
            Followed::Retried => self.retried += 1,
            Followed::GaveUp => self.dropped += 1,
            _ => return,
        }
        reason.clone_into(&mut self.last_reason);
    }

    /// Logs the refusals counted, if any, at WARN and starts counting again.
    pub fn flush(&mut self, ctx: &Ctx) {
        let Refusals {
            retried,
            dropped,
            last_reason,
        } = std::mem::take(self);
        if retried + dropped > 0 {
            tracing::warn!(
                instance = %ctx.instance(),
                "{} clones refused by the core ({retried} queued again, {dropped} dropped after {} retries): \
                 {last_reason}",
                retried + dropped,
                commands::MAX_RETRIES,
            );
        }
    }
}

/// The clone loader (test only).
pub struct Cloner {
    cfg: Config,
    access: Access,
    clones: Clones,
    timers: Timers,
    rng: StdRng,
    refusals: Refusals,
    in_flight: InFlight,
}

impl Cloner {
    /// The module from its parsed config, its random identities seeded from the wall clock.
    pub fn new(cfg: Config) -> Cloner {
        Cloner::with_seed(cfg, random::seed())
    }

    /// The module from its parsed config, its random identities seeded with `seed`.
    pub fn with_seed(cfg: Config, seed: u64) -> Cloner {
        Cloner {
            access: Access::new(&cfg),
            cfg,
            clones: Clones::new(),
            timers: Timers::new(),
            rng: random::rng(seed),
            refusals: Refusals::default(),
            in_flight: InFlight::default(),
        }
    }

    /// The config in force.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The most clones this instance has at once (`max_clones`).
    pub fn max_clones(&self) -> u16 {
        self.cfg.max_clones
    }

    /// The clones: landed, pending and queued, and the CYCLE and delayed JOIN settings.
    pub fn clones(&self) -> &Clones {
        &self.clones
    }

    fn on_message(&mut self, ctx: &Ctx, state: &State, msg: &InboundMessage) {
        // Commands come to the pseudo-user only: a channel message, or one to a clone, is not one.
        if !matches!(msg.target, InboundTarget::Pseudo(s) if ctx.my_pseudo() == Some(s)) {
            return;
        }
        if !self.access.accepts(state, msg) {
            tracing::debug!(instance = %ctx.instance(), "ignored {}: not permitted", msg.from_nick);
            return;
        }
        self.dispatch(ctx, state, msg);
    }

    /// The module's timer.
    pub fn timers(&self) -> &Timers {
        &self.timers
    }

    /// Runs an accepted command against the state it came with.
    fn dispatch(&mut self, ctx: &Ctx, state: &State, msg: &InboundMessage) {
        let word = msg.text.split_whitespace().next().unwrap_or_default();
        tracing::debug!(instance = %ctx.instance(), "command from {}: {word}", msg.from_nick);
        let mut net = CtxNet {
            ctx,
            msg: Some(msg),
            state,
            in_flight: Some(&mut self.in_flight),
        };
        commands::run(&mut self.clones, self.cfg.max_clones, &mut net, &msg.text);
    }

    /// Follows a pool event: a clone that was pending and landed is counted and joins its channels (those of a
    /// cycled clone); a refused one is counted for the next WARN. A clone the core announces again after a hot upgrade
    /// is not counted as spawned. A `Resync` reconciles the clones with the users it lists, then follows its
    /// refusals.
    fn on_pool(&mut self, ctx: &Ctx, state: &State, event: &PoolEvent) {
        if let PoolEvent::Resync { landed, refused } = event {
            self.reconcile(ctx, state, landed);
            for (tag, reason) in refused {
                let refused = PoolEvent::Refused {
                    tag: *tag,
                    reason: reason.clone(),
                };
                self.on_pool(ctx, state, &refused);
            }
            return;
        }
        let followed = self.clones.on_pool(event);
        match (event, &followed) {
            (PoolEvent::Landed { session, .. }, Followed::Landed(settings)) => {
                Self::landed(ctx, state, *session, settings);
            }
            (PoolEvent::Gone { .. }, _) => metrics::quit(ctx),
            (PoolEvent::Refused { tag, reason }, _) => {
                tracing::debug!(instance = %ctx.instance(), "clone {tag} refused: {reason} ({followed:?})");
                self.refusals.count(&followed, reason);
            }
            _ => {}
        }
    }

    /// A pending clone landed as `session`: counted, and it joins the channels of `settings`.
    fn landed(ctx: &Ctx, state: &State, session: SessionId, settings: &CloneSettings) {
        metrics::spawned(ctx);
        timers::rejoin(
            &mut CtxNet {
                ctx,
                msg: None,
                state,
                in_flight: None,
            },
            session,
            settings,
        );
    }

    /// Reconciles the clones with the pool users the core holds now, against the latest state (which holds every
    /// one of them).
    fn reconcile_now(&mut self, ctx: &Ctx) {
        let owned = ctx.pool_landed();
        self.reconcile(ctx, &ctx.snapshot(), &owned);
    }

    /// Reconciles the clones with `owned`, the pool users the core holds (see [`commands::Clones::reconcile`]).
    fn reconcile(&mut self, ctx: &Ctx, state: &State, owned: &[(u64, SessionId)]) {
        let r = self.clones.reconcile(owned);
        for (session, settings) in &r.landed {
            Self::landed(ctx, state, *session, settings);
        }
        if r.adopted + r.dropped > 0 || !r.landed.is_empty() {
            tracing::debug!(
                instance = %ctx.instance(),
                "clones reconciled with the core: {} landed, {} adopted, {} dropped",
                r.landed.len(),
                r.adopted,
                r.dropped
            );
        }
    }

    /// One tick of the timer, against the state it came with: first reconciles the clones with the core's pool.
    fn tick(&mut self, ctx: &Ctx, state: &State) {
        self.reconcile_now(ctx);
        let mut net = CtxNet {
            ctx,
            msg: None,
            state,
            in_flight: Some(&mut self.in_flight),
        };
        let t = self
            .timers
            .tick(&mut self.clones, &self.cfg, &mut self.rng, &mut net);
        metrics::cycled(ctx, t.cycled);
        self.refusals.flush(ctx);
        if t != timers::Tick::default() {
            tracing::debug!(instance = %ctx.instance(), "tick: {t:?}");
        }
    }
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Cloner::new(Config::parse(table)?)))
}

/// What the network's grant must allow: the scopes' reasons, and `max_clones` clones with any nick and the user modes
/// a clone may carry.
pub fn network_needs(cfg: &Config) -> NetworkNeeds {
    NetworkNeeds {
        scope_notes: BTreeMap::from(SCOPE_NOTES.map(|(s, n)| (s, n.to_owned()))),
        extra_pseudo_users: cfg.max_clones,
        extra_nicks: vec!["*".to_owned()],
        extra_umodes: cfg.clone_umodes(),
        extra_note: "clones".to_owned(),
        ..NetworkNeeds::default()
    }
}

impl Module for Cloner {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::Pseudo {
                nick: self.cfg.nick.clone(),
                ident: self.cfg.ident.clone(),
                host: self.cfg.host.clone(),
                realname: self.cfg.realname.clone(),
                umodes: self.cfg.umodes.clone(),
                channels: Vec::new(),
                join: Default::default(),
            },
            subscription: Subscription {
                kinds: BTreeSet::from([
                    EventKind::Message,
                    EventKind::PoolLanded,
                    EventKind::PoolRefused,
                    EventKind::PoolGone,
                    EventKind::Timer,
                ]),
                channels: None,
            },
            scopes: BTreeSet::from([Scope::Pseudo, Scope::AccountSet]),
            network: network_needs(&self.cfg),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        tracing::warn!(instance = %ctx.instance(), "{TEST_ONLY_WARNING}");
        metrics::register(ctx);
        metrics::clones(ctx, 0);
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            match &d.event {
                NetEvent::Message(msg) => self.on_message(ctx, &d.snapshot, msg),
                NetEvent::PoolUser(event) => self.on_pool(ctx, &d.snapshot, event),
                // Only the armed timer counts: one handed over by a hot upgrade, or fired after a stop, is ignored.
                NetEvent::Timer { id } if self.timers.fired(*id) => self.tick(ctx, &d.snapshot),
                NetEvent::Shutdown { .. } => self.timers.stop(ctx),
                NetEvent::Ready => self.reconcile_now(ctx),
                NetEvent::PacedDone { id, .. } => self.in_flight.ended(*id),
                // A recovery: a `PacedDone` may have been lost on the way.
                NetEvent::Resync => self.in_flight.clear(),
                NetEvent::LinkLost { .. } => self.clones.link_lost(),
                _ => {}
            }
            self.timers.arm(ctx, &self.clones);
            // Without a timer to log them on its next tick, refusals are logged now.
            if self.timers.armed().is_none() {
                self.refusals.flush(ctx);
            }
            metrics::clones(ctx, self.clones.clones.len());
            Ok(())
        })
    }

    /// Applies `permit_user` and `allow_opers` live; the rest of the file takes effect on reload.
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        self.access = Access::new(&Config::parse(raw)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bulk;
