//! Harness of the mod-cloner integration tests: the daemon core on the fake mesh with one cloner instance, a network
//! with a few users and channels, and a way to drive the module as a user sending private messages to it.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::time::Duration;

use ircu3_core::ids::ServerId as CoreServerId;
use ircu3_core::netconfig::NetConfig;
use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::state::{Membership, User};
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::{Registry, handover};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, InboundTarget, MsgKind, MsgTarget, ServerId, SessionId, Source, State,
};

use crate::common::*;

/// The module's pseudo-user.
pub const NICK: &str = "Cloner";
/// The account the module permits (the config says `mriron`; the user logs in as `MrIron`).
pub const PERMITTED: &str = "MrIron";
/// The sender of every command (session 1), logged in as [`PERMITTED`].
pub const PERM: u128 = 1;
/// A logged-in user the module does not permit.
pub const OTHER: u128 = 2;
/// A user without an account.
pub const ANON: u128 = 3;
/// An IRC operator without a permitted account.
pub const OPER: u128 = 4;
/// What the module answers `HELP HELP` with; the tests use it as a barrier.
pub const BARRIER_REPLY: &str = "HELP <topic> - Gives help on a topic";

/// The lists of `examples/modules/cloner.toml`, which the module config of the tests is made from.
pub const FAKEACCOUNTS: [&str; 4] = ["rwclone1", "rwclone2", "rwclone3", "rwclone4"];
pub const FAKEUSERS: [&str; 6] = ["bill", "hillary", "george", "lincoln", "kennedy", "obama"];
pub const FAKEHOSTS: [&str; 6] = [
    "this.is.a.fake.host.com",
    "clone.fbi.gov",
    "i.hacked.cia.gov",
    "88.99.26.152",
    "232.87.248.12",
    "d262:7591:409c:8d47:7f21:b957:a592:71bb",
];

#[derive(Clone)]
pub struct Opts {
    /// `max_pseudo_users` of the network grant.
    pub grant: u16,
    /// The user modes the grant allows.
    pub umodes: &'static str,
    pub permit: Vec<String>,
    pub allow_opers: bool,
    pub max_clones: i64,
    pub burst: i64,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            grant: 100,
            umodes: "idkxo",
            permit: vec!["mriron".into()],
            allow_opers: true,
            max_clones: 100,
            burst: 35,
        }
    }
}

pub fn cloner_mod(o: &Opts) -> Mod {
    let text = include_str!("../../../../examples/modules/cloner.toml");
    let mut table: toml::Table = toml::from_str(text).unwrap();
    table.insert("permit_user".into(), o.permit.clone().into());
    table.insert("allow_opers".into(), o.allow_opers.into());
    table.insert("max_clones".into(), o.max_clones.into());
    table.insert("cloneburstcount".into(), o.burst.into());
    Mod {
        instance: "cloner".into(),
        kind: "cloner",
        scopes: Vec::new(),
        inbox: 4096,
        control: false,
        enabled: true,
        table,
    }
}

pub fn registry() -> Registry {
    let mut r = Registry::new();
    r.register(rustworld_mod_cloner::KIND, rustworld_mod_cloner::factory);
    r
}

fn netconfig(o: &Opts) -> NetConfig {
    let member = |id: u32, name: &str, role: &str| {
        serde_json::json!({
            "id": id, "name": name, "role": role, "votes": 1, "cert_sha256": "ab".repeat(32),
        })
    };
    let mut config: NetConfig = serde_json::from_value(serde_json::json!({
        "version": 1,
        "name": "testnet",
        "admin_key": "0123456789abcdef".repeat(4),
        "members": [member(1, "hub.test", "hub"), member(7, MEMBER, "service")],
        "links": [],
        "services": [{
            "member": MEMBER, "scopes": ["pseudo", "account.set"], "nicks": ["*"],
            "max_pseudo_users": o.grant, "umodes": o.umodes,
        }],
    }))
    .unwrap();
    config.oper_classes = ircu3_core::oper::default_oper_classes();
    config
}

/// The network the tests start from: [`PERM`], [`OTHER`], [`ANON`] and [`OPER`], channels `#open` (an ordinary one),
/// `#inv` (`+i`) and `#ban` (a ban on `*!*@*`).
pub fn base_state(o: &Opts) -> State {
    let mut s = StateBuilder::new()
        .netconfig(netconfig(o))
        .user(PERM, "Perm", "p", "perm.test", "10.0.0.1")
        .account(PERM, PERMITTED, 1, 0)
        .user(OTHER, "Other", "o", "other.test", "10.0.0.2")
        .account(OTHER, "someoneelse", 2, 0)
        .user(ANON, "Anon", "a", "anon.test", "10.0.0.3")
        .user(OPER, "Op", "op", "op.test", "10.0.0.4")
        .oper(OPER, "admin")
        .member("#open", PERM, true, false)
        .member("#open", OTHER, false, false)
        .member("#inv", PERM, true, false)
        .member("#ban", PERM, true, false)
        .ban("#ban", "*!*@*", "setter")
        .build();
    s.channels
        .get_mut(&casefold_rfc1459("#inv"))
        .unwrap()
        .modes
        .invite_only = true;
    s
}

pub struct Env {
    pub core: CoreHandle,
    pub fake: FakeControl,
    pub mods: Vec<Mod>,
    pub opts: Opts,
}

impl Env {
    pub async fn start(opts: Opts) -> Env {
        let mods = vec![cloner_mod(&opts)];
        let (cfg, path) = write_config(&mods);
        let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
        let services = Services {
            config_path: Some(path),
            ..Services::default()
        };
        let core = Core::start(cfg, mesh, registry(), services);
        fake.push_live(base_state(&opts), vec![]);
        fake.link();
        let env = Env {
            core,
            fake,
            mods,
            opts,
        };
        env.wait_module().await;
        env
    }

    /// Waits for the core to be ready and the module's pseudo-user to be in the state.
    pub async fn wait_module(&self) {
        wait_core_ready(&self.core).await;
        until_secs(10, "the Cloner pseudo-user", || {
            self.fake
                .state()
                .nicks
                .contains_key(&casefold_rfc1459(NICK))
        })
        .await;
    }

    /// A hot upgrade as the core does it: freeze, hand the blob (through bytes) and the network state to a new core on
    /// a new fake mesh, stop the old one without quitting anyone. Returns the new environment, linked and ready.
    pub async fn upgrade(self) -> Env {
        let blob = self.core.freeze().await.unwrap();
        let state = (*self.fake.state()).clone();
        self.core.shutdown_frozen().await.unwrap();
        let blob = handover::decode(&handover::encode(&blob).unwrap()).unwrap();
        let (cfg, path) = write_config(&self.mods);
        let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
        fake.push_live(state, vec![]);
        let services = Services {
            config_path: Some(path),
            ..Services::default()
        };
        let core = Core::start_restored(cfg, mesh, registry(), services, blob);
        fake.link();
        let env = Env {
            core,
            fake,
            mods: self.mods,
            opts: self.opts,
        };
        env.wait_module().await;
        env
    }

    pub fn me(&self) -> SessionId {
        self.fake.state().nicks[&casefold_rfc1459(NICK)]
    }

    /// The users the module introduced (the users of RustWorld's member but its own pseudo-user), by session.
    pub fn clones(&self) -> Vec<(SessionId, User)> {
        clones_of(&self.fake.state())
    }

    pub async fn wait_clones(&self, n: usize, secs: u64) {
        until_secs(secs, &format!("{n} clones"), || self.clones().len() == n).await;
    }

    /// Sends `text` to the module as user `from` (`account`), and returns the NOTICEs the module answered `from` with,
    /// once it has handled everything before it: a `HELP HELP` from [`PERM`] queued behind the command is the barrier.
    pub async fn say(
        &self,
        from: u128,
        nick: &str,
        account: Option<&str>,
        text: &str,
    ) -> Vec<String> {
        let start = self.fake.submitted().len();
        self.send(from, nick, account, MsgKind::Privmsg, text);
        self.send(PERM, "Perm", Some(PERMITTED), MsgKind::Privmsg, "HELP HELP");
        until_secs(10, &format!("the barrier after {text:?}"), || {
            self.replies_since(start, PERM)
                .iter()
                .any(|l| l == BARRIER_REPLY)
        })
        .await;
        let mut lines = self.replies_since(start, from);
        if from == PERM {
            let at = lines.iter().position(|l| l == BARRIER_REPLY).unwrap();
            lines.truncate(at);
        }
        lines
    }

    /// [`Env::say`] as the permitted user.
    pub async fn cmd(&self, text: &str) -> Vec<String> {
        self.say(PERM, "Perm", Some(PERMITTED), text).await
    }

    pub fn send(&self, from: u128, nick: &str, account: Option<&str>, kind: MsgKind, text: &str) {
        self.fake.deliver(inbound(
            from,
            nick,
            account,
            false,
            InboundTarget::Pseudo(self.me()),
            kind,
            text,
        ));
    }

    /// The texts of the messages from the module's pseudo-user to user `to` in the actions after the first `start`.
    pub fn replies_since(&self, start: usize, to: u128) -> Vec<String> {
        let me = self.me();
        self.fake.submitted()[start..]
            .iter()
            .filter_map(|(_, a)| match a {
                Action::Message {
                    source: Source::Pseudo(s),
                    target: MsgTarget::User(t),
                    text,
                    ..
                } if *s == me && *t == SessionId(to) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every `(clone, kind, text)` message to channel `channel` submitted from index `start` on.
    pub fn channel_messages(
        &self,
        start: usize,
        channel: &str,
    ) -> Vec<(SessionId, MsgKind, String)> {
        self.fake.submitted()[start..]
            .iter()
            .filter_map(|(_, a)| match a {
                Action::Message {
                    source: Source::Pseudo(s),
                    target: MsgTarget::Channel(c),
                    kind,
                    text,
                } if c == channel => Some((*s, kind.clone(), text.clone())),
                _ => None,
            })
            .collect()
    }

    /// The sessions that joined `channel` in the actions after the first `start`.
    pub fn joins_since(&self, start: usize, channel: &str) -> Vec<SessionId> {
        self.fake.submitted()[start..]
            .iter()
            .filter_map(|(_, a)| match a {
                Action::Join {
                    session,
                    channel: c,
                } if c == channel => Some(*session),
                _ => None,
            })
            .collect()
    }

    /// The quits submitted from index `start` on: `(session, reason)`.
    pub fn quits_since(&self, start: usize) -> Vec<(SessionId, String)> {
        self.fake.submitted()[start..]
            .iter()
            .filter_map(|(_, a)| match a {
                Action::Quit { session, reason } => Some((*session, reason.clone())),
                _ => None,
            })
            .collect()
    }

    /// Makes the joins the module submitted so far true in the network state, as the network would: the fake leaves
    /// the state alone on a join. Call it when the module is idle.
    pub fn apply_joins(&self) {
        let mut state = (*self.fake.state()).clone();
        for (_, a) in self.fake.submitted() {
            if let Action::Join { session, channel } = a {
                let key = casefold_rfc1459(&channel);
                if !state.users.contains_key(&session) || !state.channels.contains_key(&key) {
                    continue;
                }
                state
                    .users
                    .get_mut(&session)
                    .unwrap()
                    .channels
                    .insert(key.clone());
                state.channels.get_mut(&key).unwrap().members.insert(
                    session,
                    Membership {
                        op: false,
                        voice: false,
                        delayed: false,
                    },
                );
            }
        }
        self.fake.push_live(state, vec![]);
    }

    pub async fn finish(self) {
        let _ = self.core.shutdown("test over").await;
    }
}

pub fn clones_of(state: &State) -> Vec<(SessionId, User)> {
    state
        .users
        .iter()
        .filter(|(_, u)| u.owner.server == CoreServerId(7) && u.nick != NICK)
        .map(|(s, u)| (*s, u.clone()))
        .collect()
}

pub fn sessions(clones: &[(SessionId, User)]) -> BTreeSet<SessionId> {
    clones.iter().map(|(s, _)| *s).collect()
}

pub async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}
