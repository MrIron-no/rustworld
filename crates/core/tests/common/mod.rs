//! Helpers shared by the `derive` and `derive_live` tests: hint and config builders, and the random state-pair and
//! hint generators of the property tests.

// Each test binary compiles this module and uses only part of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::event::{Event, Payload};
use ircu3_core::hlc::Stamp;
use ircu3_core::ids::{AttachId, ServerId};
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::state::Jupe;
use proptest::prelude::*;
use rustworld_mesh::State;
use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};

pub fn hint(seq: u64, payload: Payload) -> Event {
    Event {
        origin: DEFAULT_OWNER,
        seq,
        stamp: Stamp::ZERO,
        session: None,
        payload,
    }
}

pub fn attach(n: u64) -> AttachId {
    AttachId {
        origin: DEFAULT_OWNER,
        n,
    }
}

pub fn netconfig(version: u64) -> NetConfig {
    NetConfig {
        version,
        name: "net".into(),
        admin_key: [0; 32],
        members: vec![],
        links: vec![],
        features: Default::default(),
        limits: Default::default(),
        quorum: Default::default(),
        settings: Default::default(),
        nick_jupes: Vec::new(),
        oper_classes: ircu3_core::oper::default_oper_classes(),
        p10: None,
        registration_checks: Vec::new(),
        sline: None,
        services: Vec::new(),
    }
}

pub fn jupe(server: &str) -> Jupe {
    Jupe {
        server: server.into(),
        reason: "r".into(),
        expire_ms: u64::MAX,
        lastmod: Stamp::ZERO,
        active: true,
        set_by: "o".into(),
    }
}

/// Nick pool: case variants and RFC 1459 equivalents (`[` ~ `{`) so collisions and case-only renames happen.
pub const NICKS: [&str; 10] = [
    "alice", "Alice", "bob", "BOB", "carol", "dave", "[x]", "{x}", "eve", "zed",
];
pub const CHANNELS: [&str; 6] = ["#a", "#A", "#b", "#c[", "#c{", "#d"];
pub const BANS: [&str; 5] = ["*!*@Bad", "*!*@bad", "x!*@*", "*!y@*", "*!*@BAD"];
pub const TOPICS: [&str; 3] = ["hi", "Hi", "x"];
pub const SETTERS: [&str; 2] = ["a", "b"];
pub const GLINES: [&str; 4] = ["*@a.example", "*@B.example", "*@b.example", "x@y"];
pub const JUPES: [&str; 3] = ["j1.example", "J1.example", "j2.example"];
pub const ACCOUNTS: [&str; 3] = ["acc1", "acc2", "Acc1"];
pub const UMODES: [char; 9] = ['w', 'd', 'k', 'g', 'R', 'x', 'z', 'I', 'c'];
/// Reasons and expiries of generated G-lines and jupes.
pub const RECORD_REASONS: [&str; 3] = ["r", "spam", "Spam"];
pub const EXPIRIES: [u64; 3] = [u64::MAX, 1_000, 5_000];
/// Network members of a generated config: (id, name, role). Member 3 is RustWorld's own, which is always on its
/// side; member 2 is configured only from config version 2 on, so members also join the config.
pub const MEMBERS: [(u32, &str, NetRole); 3] = [
    (1, "hub.example", NetRole::Hub),
    (2, "leaf.example", NetRole::Leaf),
    (3, "services.example", NetRole::Service),
];
/// Absence times of members away from the side.
pub const ABSENT_SINCE: [u64; 2] = [5_000, 6_000];

#[derive(Debug, Clone)]
pub struct UserSpec {
    pub nick: usize,
    pub account: Option<usize>,
    pub umodes: u16,
    pub invisible: bool,
    pub oper: bool,
    /// `None`: no Hydra; `Some(n)`: a Hydra session with primary `n % 3` and standbys from the bits of `n`.
    pub hydra: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct ChanSpec {
    pub members: BTreeMap<u128, (bool, bool)>,
    pub flags: u16,
    pub key: Option<u8>,
    pub limit: Option<u32>,
    pub bans: BTreeSet<usize>,
    pub topic: Option<(usize, usize)>,
}

/// A G-line's or jupe's fields beyond its mask: active state, reason and expiry, so records change, not only come and
/// go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordSpec {
    pub active: bool,
    pub reason: usize,
    pub expiry: usize,
}

/// The link state with a config: `side` is `None` (never partitioned) or the bits of members 1 and 2 on the side
/// (member 3 always is); `absent[i]` picks the absence time of member `i + 1` while away, if ircu3 recorded one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkSpec {
    pub side: Option<u8>,
    pub absent: [Option<usize>; 2],
}

#[derive(Debug, Clone)]
pub struct Spec {
    pub users: BTreeMap<u128, UserSpec>,
    pub channels: BTreeMap<usize, ChanSpec>,
    pub glines: BTreeMap<usize, RecordSpec>,
    pub jupes: BTreeMap<usize, RecordSpec>,
    pub netconfig: Option<u64>,
    pub links: LinkSpec,
}

pub fn record_spec() -> impl Strategy<Value = RecordSpec> {
    (
        proptest::bool::weighted(0.7),
        0..RECORD_REASONS.len(),
        0..EXPIRIES.len(),
    )
        .prop_map(|(active, reason, expiry)| RecordSpec {
            active,
            reason,
            expiry,
        })
}

pub fn link_spec() -> impl Strategy<Value = LinkSpec> {
    (
        proptest::option::of(0u8..4),
        proptest::option::of(0..ABSENT_SINCE.len()),
        proptest::option::of(0..ABSENT_SINCE.len()),
    )
        .prop_map(|(side, a1, a2)| LinkSpec {
            side,
            absent: [a1, a2],
        })
}

pub fn user_spec() -> impl Strategy<Value = UserSpec> {
    (
        0..NICKS.len(),
        proptest::option::of(0..ACCOUNTS.len()),
        0u16..512,
        any::<bool>(),
        any::<bool>(),
        proptest::option::of(any::<u8>()),
    )
        .prop_map(|(nick, account, umodes, invisible, oper, hydra)| UserSpec {
            nick,
            account,
            umodes,
            invisible,
            oper,
            hydra,
        })
}

pub fn chan_spec() -> impl Strategy<Value = ChanSpec> {
    (
        proptest::collection::btree_map(1u128..=10, (any::<bool>(), any::<bool>()), 0..6),
        0u16..(1 << 14),
        proptest::option::of(0u8..3),
        proptest::option::of(1u32..4),
        proptest::collection::btree_set(0..BANS.len(), 0..3),
        proptest::option::of((0..TOPICS.len(), 0..SETTERS.len())),
    )
        .prop_map(|(members, flags, key, limit, bans, topic)| ChanSpec {
            members,
            flags,
            key,
            limit,
            bans,
            topic,
        })
}

pub fn spec() -> impl Strategy<Value = Spec> {
    (
        proptest::collection::btree_map(1u128..=10, user_spec(), 0..=8),
        proptest::collection::btree_map(0..CHANNELS.len(), chan_spec(), 0..=4),
        proptest::collection::btree_map(0..GLINES.len(), record_spec(), 0..3),
        proptest::collection::btree_map(0..JUPES.len(), record_spec(), 0..3),
        proptest::option::of(1u64..4),
        link_spec(),
    )
        .prop_map(|(users, channels, glines, jupes, netconfig, links)| Spec {
            users,
            channels,
            glines,
            jupes,
            netconfig,
            links,
        })
}

/// Mixes `old` and `fresh` item by item, as directed by `choices` (used cyclically): each user, channel, member,
/// G-line and jupe is kept from `old`, taken from `fresh`, or dropped. Most choices keep `old`, so most sessions
/// persist.
pub fn mutate(old: &Spec, fresh: &Spec, choices: &[u8]) -> Spec {
    let mut i = 0usize;
    let mut pick = || {
        let c = choices[i % choices.len()];
        i += 1;
        c % 8
    };
    // 0..=4 keep old, 5..=6 take fresh, 7 drop.
    let mut users = BTreeMap::new();
    let ids: BTreeSet<u128> = old
        .users
        .keys()
        .chain(fresh.users.keys())
        .copied()
        .collect();
    for id in ids {
        let c = pick();
        let chosen = match c {
            0..=4 => old.users.get(&id).or(fresh.users.get(&id)),
            5..=6 => fresh.users.get(&id).or(old.users.get(&id)),
            _ => None,
        };
        if let Some(u) = chosen {
            let mut u = u.clone();
            // Sometimes keep the session but change a single field from fresh.
            if let (5, Some(f)) = (pick(), fresh.users.get(&id).or(fresh.users.values().next())) {
                u.nick = f.nick;
                u.hydra = f.hydra;
            }
            users.insert(id, u);
        }
    }
    let mut channels = BTreeMap::new();
    let keys: BTreeSet<usize> = old
        .channels
        .keys()
        .chain(fresh.channels.keys())
        .copied()
        .collect();
    for k in keys {
        let c = pick();
        let base = match c {
            0..=4 => old.channels.get(&k).or(fresh.channels.get(&k)),
            5..=6 => fresh.channels.get(&k).or(old.channels.get(&k)),
            _ => None,
        };
        let Some(base) = base else { continue };
        let mut ch = base.clone();
        if let Some(f) = fresh.channels.get(&k) {
            for (m, st) in &f.members {
                match pick() {
                    0..=3 => {}
                    4..=5 => {
                        ch.members.insert(*m, *st);
                    }
                    _ => {
                        ch.members.remove(m);
                    }
                }
            }
            match pick() {
                0..=3 => {}
                4 => ch.flags = f.flags,
                5 => (ch.key, ch.limit) = (f.key, f.limit),
                6 => ch.bans.clone_from(&f.bans),
                _ => ch.topic = f.topic,
            }
        }
        channels.insert(k, ch);
    }
    // Record by record: kept, replaced by the fresh one (a changed active state, reason or expiry when both have it),
    // or dropped.
    let mut mix_records = |a: &BTreeMap<usize, RecordSpec>, b: &BTreeMap<usize, RecordSpec>| {
        let keys: BTreeSet<usize> = a.keys().chain(b.keys()).copied().collect();
        let mut out = BTreeMap::new();
        for k in keys {
            let chosen = match pick() {
                0..=4 => a.get(&k).or(b.get(&k)),
                5..=6 => b.get(&k).or(a.get(&k)),
                _ => None,
            };
            if let Some(r) = chosen {
                out.insert(k, *r);
            }
        }
        out
    };
    let glines = mix_records(&old.glines, &fresh.glines);
    let jupes = mix_records(&old.jupes, &fresh.jupes);
    let netconfig = if pick() < 5 {
        old.netconfig
    } else {
        fresh.netconfig.or(old.netconfig)
    };
    let links = if pick() < 4 { old.links } else { fresh.links };
    Spec {
        users,
        channels,
        glines,
        jupes,
        netconfig,
        links,
    }
}

/// Builds a consistent ircu3 `State` from a spec: users whose nick collides (casefolded) with an earlier session's are
/// dropped, and members that are not users are ignored.
pub fn build(spec: &Spec) -> State {
    let mut b = StateBuilder::new();
    let mut taken = BTreeSet::new();
    let mut present = BTreeSet::new();
    for (id, u) in &spec.users {
        if !taken.insert(casefold_rfc1459(NICKS[u.nick])) {
            continue;
        }
        present.insert(*id);
        b = b.user(*id, NICKS[u.nick], "i", "h", "10.0.0.1");
        if let Some(a) = u.account {
            b = b.account(*id, ACCOUNTS[a], a as u64, 0);
        }
        let modes: String = std::iter::once('+')
            .chain(
                UMODES
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| u.umodes & (1 << i) != 0)
                    .map(|(_, c)| *c),
            )
            .collect();
        b = b.umodes(*id, &modes);
        if u.oper {
            b = b.oper(*id, "admin");
        }
        if let Some(h) = u.hydra {
            let standbys: Vec<(AttachId, bool)> = (0..4u64)
                .filter(|i| h & (1 << (i + 2)) != 0)
                .map(|i| (attach(10 + i), i % 2 == 0))
                .collect();
            b = b.hydra(*id, attach(u64::from(h % 3)), &standbys);
        }
    }
    for (k, c) in &spec.channels {
        let name = CHANNELS[*k];
        b = b.channel(name);
        for (m, (op, voice)) in &c.members {
            if present.contains(m) {
                b = b.member(name, *m, *op, *voice);
            }
        }
        for ban in &c.bans {
            b = b.ban(name, BANS[*ban], "x");
        }
        if let Some((t, s)) = c.topic {
            b = b.topic(name, TOPICS[t], SETTERS[s]);
        }
    }
    for g in spec.glines.keys() {
        b = b.gline(GLINES[*g], "r");
    }
    if let Some(v) = spec.netconfig {
        b = b.netconfig(member_config(v));
    }
    let mut state = b.build();
    // Several spec G-lines may fold to one key: the last spec entry's fields win.
    for (g, r) in &spec.glines {
        let mut gline = state.glines.get_mut(&casefold_rfc1459(GLINES[*g])).unwrap();
        gline.active = r.active;
        gline.reason = RECORD_REASONS[r.reason].into();
        gline.expire_ms = EXPIRIES[r.expiry];
    }
    if let Some(net) = &state.network {
        let configured: Vec<u32> = net.members.iter().map(|m| m.id.0).collect();
        if let Some(bits) = spec.links.side {
            let side: BTreeSet<ServerId> = configured
                .iter()
                .filter(|id| **id == 3 || bits & (1 << (*id - 1)) != 0)
                .map(|id| ServerId(*id))
                .collect();
            // ircu3 keeps when each member away from the side left, if it saw it go.
            for id in configured
                .iter()
                .filter(|id| !side.contains(&ServerId(**id)))
            {
                if let Some(t) = spec.links.absent[(*id - 1) as usize] {
                    state.absent_since.insert(
                        ServerId(*id),
                        Stamp {
                            wall_ms: ABSENT_SINCE[t],
                            ..Stamp::ZERO
                        },
                    );
                }
            }
            state.side = Some(side);
        }
    }
    for (id, u) in &spec.users {
        if let Some(user) = state.users.get_mut(&sid(*id)) {
            user.invisible = u.invisible;
        }
    }
    for (k, c) in &spec.channels {
        let ch = state
            .channels
            .get_mut(&casefold_rfc1459(CHANNELS[*k]))
            .unwrap();
        let m = &mut ch.modes;
        let f = |bit: u16| c.flags & (1 << bit) != 0;
        // Several spec channels may fold to one: the last spec entry's modes win.
        m.invite_only = f(0);
        m.moderated = f(1);
        m.no_external = f(2);
        m.topic_ops = f(3);
        m.secret = f(4);
        m.private = f(5);
        m.reg_only = f(6);
        m.del_joins = f(7);
        m.registered = f(8);
        m.no_colour = f(9);
        m.no_ctcp = f(10);
        m.no_part_msgs = f(11);
        m.moderate_noreg = f(12);
        m.tls_only = f(13);
        m.key = c
            .key
            .map(|k| ["k0", "K0", "k1"][usize::from(k)].to_string());
        m.limit = c.limit;
    }
    for (j, r) in &spec.jupes {
        let mut j = jupe(JUPES[*j]);
        j.active = r.active;
        j.reason = RECORD_REASONS[r.reason].into();
        j.expire_ms = EXPIRIES[r.expiry];
        state.jupes.insert(j.key(), j);
    }
    state
}

/// Network config `version` with the [`MEMBERS`] it has: member 2 only from version 2 on.
pub fn member_config(version: u64) -> NetConfig {
    let mut c = netconfig(version);
    c.members = MEMBERS
        .iter()
        .filter(|(id, ..)| *id != 2 || version >= 2)
        .map(|(id, name, role)| NetMember {
            id: ServerId(*id),
            name: (*name).into(),
            role: *role,
            votes: u16::from(*role != NetRole::Service),
            address: None,
            cert_sha256: vec!["0".repeat(64)],
            key_sha256: Vec::new(),
            client_address: None,
        })
        .collect();
    c
}

/// (old, new) specs: about half the time `new` is a mutation of `old`, otherwise independent. ircu3 never drops an
/// applied network config, so `new` keeps one whenever `old` has it.
pub fn spec_pair() -> impl Strategy<Value = (Spec, Spec)> {
    (
        spec(),
        spec(),
        any::<bool>(),
        proptest::collection::vec(any::<u8>(), 1..64),
    )
        .prop_map(|(old, fresh, independent, choices)| {
            let mut new = if independent {
                fresh
            } else {
                mutate(&old, &fresh, &choices)
            };
            if new.netconfig.is_none() {
                new.netconfig = old.netconfig;
            }
            (old, new)
        })
}

/// One generated hint: `kind` picks the payload (kill, quit, ResumeExpire, part, kick, join, topic). `targeted` aims
/// it at a real removal of the pair (a gone user or a gone membership) instead of random sessions and channels;
/// `upper` names the channel in upper case; `dup` emits it twice.
#[derive(Debug, Clone)]
pub struct HintSpec {
    pub kind: u8,
    pub actor: u128,
    pub target: u128,
    pub chan: usize,
    pub reason: usize,
    pub pick: usize,
    pub targeted: bool,
    pub upper: bool,
    pub dup: bool,
}

pub const REASONS: [&str; 3] = ["r1", "R1", ""];

pub fn hint_spec() -> impl Strategy<Value = HintSpec> {
    (
        0u8..7,
        1u128..=11,
        1u128..=11,
        0..CHANNELS.len(),
        0..REASONS.len(),
        any::<usize>(),
        any::<bool>(),
        any::<bool>(),
        proptest::bool::weighted(0.15),
    )
        .prop_map(
            |(kind, actor, target, chan, reason, pick, targeted, upper, dup)| HintSpec {
                kind,
                actor,
                target,
                chan,
                reason,
                pick,
                targeted,
                upper,
                dup,
            },
        )
}

/// The hint events of `specs` for the pair (`old`, `new`): stale, orphaned, duplicated and misdirected ones as
/// generated, plus ones aimed at the pair's real removals.
pub fn hints_for(old: &State, new: &State, specs: &[HintSpec]) -> Vec<Event> {
    let gone: Vec<u128> = old
        .users
        .keys()
        .filter(|s| !new.users.contains_key(*s))
        .map(|s| s.0)
        .collect();
    let mut left: Vec<(String, u128)> = Vec::new();
    for (key, c) in &old.channels {
        for s in c.members.keys() {
            if new
                .channels
                .get(key)
                .is_none_or(|n| !n.members.contains_key(s))
            {
                left.push((c.name.clone(), s.0));
            }
        }
    }
    // Actors that pass the guard: opers of `old` (for kills and kicks) and the ops of each channel of `old`.
    let opers: Vec<u128> = old
        .users
        .iter()
        .filter(|(_, u)| u.oper.is_some())
        .map(|(s, _)| s.0)
        .collect();
    let ops = |name: &str| -> Vec<u128> {
        old.channels
            .get(&casefold_rfc1459(name))
            .map(|c| {
                c.members
                    .iter()
                    .filter(|(_, m)| m.op)
                    .map(|(s, _)| s.0)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for h in specs {
        let mut actor = h.actor;
        let mut target = h.target;
        let mut channel = CHANNELS[h.chan].to_string();
        if h.targeted {
            if h.kind <= 2 && !gone.is_empty() {
                target = gone[h.pick % gone.len()];
            } else if h.kind > 2 && !left.is_empty() {
                let (c, s) = &left[h.pick % left.len()];
                channel.clone_from(c);
                target = *s;
            }
            // Mostly an actor with authority, sometimes (odd `actor`) the random one.
            let able = if h.kind == 4 {
                [ops(&channel), opers.clone()].concat()
            } else {
                opers.clone()
            };
            if h.actor % 2 == 0 && !able.is_empty() {
                actor = able[(h.pick / 7) % able.len()];
            }
        }
        if h.upper {
            channel = channel.to_ascii_uppercase();
        }
        let reason = REASONS[h.reason].to_string();
        let payload = match h.kind {
            0 => Payload::UserKill {
                session: sid(actor),
                target: sid(target),
                reason,
            },
            1 => Payload::UserQuit {
                session: sid(target),
                reason,
            },
            2 => Payload::ResumeExpire {
                session: sid(target),
                reason,
            },
            3 => Payload::ChannelPart {
                session: sid(target),
                channel,
                reason,
            },
            4 => Payload::ChannelKick {
                session: sid(actor),
                channel,
                target: sid(target),
                reason,
            },
            5 => Payload::ChannelJoin {
                session: sid(target),
                channel,
                key: None,
            },
            _ => Payload::ChannelTopic {
                session: sid(actor),
                channel,
                text: reason,
            },
        };
        let copies = if h.dup { 2 } else { 1 };
        for _ in 0..copies {
            out.push(hint(out.len() as u64, payload.clone()));
        }
    }
    out
}
