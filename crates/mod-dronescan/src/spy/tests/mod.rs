//! The spy bookkeeping as pure code: selection ([`select`]), the channels ([`channels`]), the life of a spy
//! ([`life`]), and the wiring through `handle` ([`wire`]). `dc` = dronescan.cc, `SC` = SPAMCommand.cc.

mod apply;
mod channels;
mod events;
mod handover;
mod life;
mod select;
mod wire;

use std::collections::BTreeMap;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{SessionId, State};

use super::*;
use crate::store::spies::ChannelSpy;

/// The config of `text` (TOML).
pub(super) fn config(text: &str) -> Config {
    Config::parse(&toml::from_str(text).unwrap()).unwrap()
}

/// The enabled spy client `id` named `nick`, GNUWorld's defaults otherwise (`sqlSpyClient.cc` 37-40).
pub(super) fn spy(id: i32, nick: &str) -> SpyClient {
    SpyClient {
        id,
        nick: nick.to_owned(),
        ident: "spy".to_owned(),
        host: "spy.example".to_owned(),
        ip: format!("10.9.0.{id}"),
        realname: "A spy".to_owned(),
        account: None,
        account_id: 0,
        modes: "+i".to_owned(),
        enabled: true,
    }
}

/// The enabled monitored channel `id` named `name`, watched by a spy.
pub(super) fn chan(id: i32, name: &str) -> MonitoredChannel {
    MonitoredChannel {
        id,
        name: name.to_owned(),
        forcejoin: false,
        joinasservice: false,
        enabled: true,
        last_triggered_at: None,
        last_triggered_rule: None,
        second_spy_join_interval_min: None,
    }
}

/// The session spy `id` lands with.
pub(super) fn session(id: i32) -> SessionId {
    SessionId(1000 + u128::try_from(id).unwrap())
}

/// A user `nick` in `#watch` and `#other` (session 1), the console channel with the pseudo-user (99).
pub(super) fn base() -> StateBuilder {
    StateBuilder::new()
        .user(1, "someone", "some", "some.example", "10.0.0.1")
        .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
        .member("#ds.console", 99, true, false)
        .member("#watch", 1, true, false)
        .member("#other", 1, true, false)
}

/// The bookkeeping and what it sees: spies 1 `spyone`, 2 `spytwo`, 3 `spythree`; `#watch` (1) and `#other` (2)
/// monitored.
pub(super) struct T {
    pub(super) s: Spies,
    pub(super) config: Config,
    pub(super) tables: SpamTables,
    pub(super) net: State,
    pub(super) now_ms: u64,
}

impl T {
    pub(super) fn new() -> T {
        T::with_config("")
    }

    pub(super) fn with_config(text: &str) -> T {
        T {
            s: Spies::new(7),
            config: config(text),
            tables: SpamTables {
                spy_clients: vec![spy(1, "spyone"), spy(2, "spytwo"), spy(3, "spythree")],
                monitored: vec![chan(1, "#watch"), chan(2, "#other")],
                ..SpamTables::default()
            },
            net: base().build(),
            now_ms: 1_000_000_000,
        }
    }

    /// Runs `f` on the bookkeeping; what it left to do.
    pub(super) fn run(&mut self, f: impl FnOnce(&mut Spies, &World<'_>)) -> Vec<Effect> {
        let monitored = monitored_by_name(&self.tables);
        let w = World {
            config: &self.config,
            tables: &self.tables,
            monitored: &monitored,
            net: &self.net,
            now_ms: self.now_ms,
        };
        f(&mut self.s, &w);
        self.s.take_effects()
    }

    /// Spy `id` is on the network as [`session`] (in the state and the bookkeeping), covering nothing.
    pub(super) fn land(&mut self, id: i32) {
        let nick = self
            .tables
            .spy_clients
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .nick
            .clone();
        add_user(&mut self.net, session(id), &nick);
        self.s.live.insert(
            id,
            Live {
                session: session(id),
                nick,
            },
        );
    }

    /// Spy `id` is in `channel` in the state too (as the join it was asked for would do).
    pub(super) fn enter(&mut self, id: i32, channel: &str) {
        let key = rustworld_util::irc::casefold(channel);
        let c = self.net.channels.get_mut(&key).unwrap();
        c.members.insert(
            session(id),
            rustworld_mesh::Membership {
                op: false,
                voice: false,
                delayed: false,
            },
        );
        self.net
            .users
            .get_mut(&session(id))
            .unwrap()
            .channels
            .insert(key);
    }

    /// Advances the clock by `secs` seconds.
    pub(super) fn wait(&mut self, secs: u64) {
        self.now_ms += secs * 1000;
    }

    /// Dedicates spy `spy` to monitored channel `channel`.
    pub(super) fn dedicate(&mut self, channel: i32, spy: i32) {
        self.tables.channel_spies.push(ChannelSpy {
            channel_id: channel,
            spy_client_id: spy,
        });
    }

    /// The console lines among `effects`.
    pub(super) fn console(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Console(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// The joins among `effects`, as (session, channel).
    pub(super) fn joins(effects: &[Effect]) -> Vec<(SessionId, String)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Join { session, channel } => Some((*session, channel.clone())),
                _ => None,
            })
            .collect()
    }

    /// The channels each spy covers, as (id, channels).
    pub(super) fn covers(&self) -> BTreeMap<i32, Vec<String>> {
        self.s
            .covers
            .iter()
            .map(|(id, c)| (*id, c.iter().cloned().collect()))
            .collect()
    }
}

/// Adds the user `nick` as `session` to `net`.
pub(super) fn add_user(net: &mut State, session: SessionId, nick: &str) {
    let one = StateBuilder::new()
        .user(session.0, nick, "spy", "spy.example", "10.9.0.1")
        .build();
    let user = one.users.get(&session).unwrap().clone();
    net.users.insert(session, user);
}
