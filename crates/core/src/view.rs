//! Pure service view over an ircu3 state.
//!
//! [`ServiceView`] is the projection of an ircu3 [`State`] that modules observe. It is pure (no clock, RNG or I/O) and
//! uses `BTreeMap`/`BTreeSet` only, so equal states give equal views.
//!
//! [`ServiceView::apply`] is the exact inverse of the derive step ([`crate::derive`]): for states `old` and `new`,
//! `ServiceView::from_state(old).apply_all(&derive(old, new, hints)) == ServiceView::from_state(new)`.
//!
//! # User mode encoding
//! [`ViewUser::umodes`] is `"+"` followed by the set letters in ASCII order (`"+Igw"`), or `""` when none is set.
//! Letters: `i` invisible (ircu3 `User::invisible`), then the ircu3 `UserModes` letters `w` wallops, `d` deaf, `k`
//! chserv, `g` debug, `R` block_unauth, `x` hidden_host, `z` tls, `I` hide_idle, `c` common_chans. Operator status is
//! not a mode letter: it is [`ViewUser::oper`].
//! `UserModeChange { added, removed }` carries bare letters (no `+`/`-`).
//!
//! # Channel mode encoding
//! [`ViewChannel::modes`] maps each set mode letter to its argument: `Some(arg)` for the parameterised letters
//! [`PARAM_MODES`] (`k` key text, `l` limit in decimal), `None` for every other letter. Letters (ircu3
//! `ChannelModes`): `i` invite_only, `m` moderated, `n` no_external, `t` topic_ops, `s` secret, `p` private, `k` key,
//! `l` limit, `r` reg_only, `D` del_joins, `R` registered, `c` no_colour, `C` no_ctcp, `u` no_part_msgs, `M`
//! moderate_noreg, `Z` tls_only. The key text is carried as is (modules may need it); displays must mask it.
//!
//! `ChannelModeChange { added, removed, args }`:
//! - `removed`: bare letters to clear (no args), in ASCII order;
//! - `added`: bare letters to set, in ASCII order: each letter that is absent, or (for `k`/`l`) whose argument
//!   changed. A changed key or limit is expressed by `k`/`l` in `added` alone, never in `removed`;
//! - `args`: the arguments of the [`PARAM_MODES`] letters of `added`, in the order those letters appear in `added`.
//!
//! [`ServiceView::apply`] clears `removed` first, then sets `added`, taking the next element of `args` for each
//! parameterised letter (overwriting any previous argument). A parameterised letter for which `args` has run out is
//! malformed: it is skipped (no mode is set without its argument) and trips a `debug_assert!`.
//!
//! [`ViewChannel::mode_string`] renders the modes for display: `"+"`, the letters in ASCII order, then a space and
//! each argument in letter order (`"+klnt secret 10"`), or `""` when no mode is set.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::state::{ChannelModes, UserModes};
use rustworld_mesh::{SessionId, State};

use crate::event::NetEvent;
use crate::query::{GlineInfo, JupeInfo};

/// The channel mode letters that take an argument: `k` (key) and `l` (limit).
pub const PARAM_MODES: [char; 2] = ['k', 'l'];

/// A user as modules see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewUser {
    /// Nick.
    pub nick: String,
    /// Account name, if logged in.
    pub account: Option<String>,
    /// User modes, see the module docs ("User mode encoding"): `"+gkw"` or `""`.
    pub umodes: String,
    /// Whether the user is an operator.
    pub oper: bool,
    /// Whether the user has a Hydra session.
    pub hydra: bool,
    /// Casefolded names of the channels the user is on.
    pub channels: BTreeSet<String>,
}

/// A channel as modules see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewChannel {
    /// Members: session → (op, voice).
    pub members: BTreeMap<SessionId, (bool, bool)>,
    /// Set mode letters and their arguments, see the module docs ("Channel mode encoding").
    pub modes: BTreeMap<char, Option<String>>,
    /// Ban masks, as given (`ListEntry::mask`).
    pub bans: BTreeSet<String>,
    /// Topic text.
    pub topic: Option<String>,
}

impl ViewChannel {
    /// The modes rendered for display: `"+"`, letters in ASCII order, then the arguments (`"+klnt secret 10"`); `""`
    /// when none is set. Includes the key text as is.
    pub fn mode_string(&self) -> String {
        if self.modes.is_empty() {
            return String::new();
        }
        let mut out: String = std::iter::once('+')
            .chain(self.modes.keys().copied())
            .collect();
        for arg in self.modes.values().flatten() {
            out.push(' ');
            out.push_str(arg);
        }
        out
    }
}

/// The projection of [`State`] that modules observe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceView {
    /// Users by session.
    pub users: BTreeMap<SessionId, ViewUser>,
    /// Channels by casefolded name.
    pub channels: BTreeMap<String, ViewChannel>,
    /// Every G-line record, active or not, by key (`Gline::key()`, the casefolded mask).
    pub glines: BTreeMap<String, GlineInfo>,
    /// Every jupe record, active or not, by key (`Jupe::key()`, the lowercased server name).
    pub jupes: BTreeMap<String, JupeInfo>,
    /// Version of the network config, `None` until one applies.
    pub netconfig_version: Option<u64>,
}

/// Renders a set of user mode letters (see "User mode encoding").
fn render_umodes(letters: &BTreeSet<char>) -> String {
    if letters.is_empty() {
        String::new()
    } else {
        std::iter::once('+')
            .chain(letters.iter().copied())
            .collect()
    }
}

/// The set user mode letters of a user (see "User mode encoding"); shared with `crate::derive`.
pub(crate) fn umode_letters(invisible: bool, m: &UserModes) -> BTreeSet<char> {
    [
        ('i', invisible),
        ('w', m.wallops),
        ('d', m.deaf),
        ('k', m.chserv),
        ('g', m.debug),
        ('R', m.block_unauth),
        ('x', m.hidden_host),
        ('z', m.tls),
        ('I', m.hide_idle),
        ('c', m.common_chans),
    ]
    .into_iter()
    .filter_map(|(c, on)| on.then_some(c))
    .collect()
}

/// The channel modes as the view encodes them (see "Channel mode encoding"); shared with `crate::derive`.
pub(crate) fn channel_modes(m: &ChannelModes) -> BTreeMap<char, Option<String>> {
    let flags = [
        ('i', m.invite_only),
        ('m', m.moderated),
        ('n', m.no_external),
        ('t', m.topic_ops),
        ('s', m.secret),
        ('p', m.private),
        ('r', m.reg_only),
        ('D', m.del_joins),
        ('R', m.registered),
        ('c', m.no_colour),
        ('C', m.no_ctcp),
        ('u', m.no_part_msgs),
        ('M', m.moderate_noreg),
        ('Z', m.tls_only),
    ];
    let mut out: BTreeMap<char, Option<String>> = flags
        .into_iter()
        .filter_map(|(c, on)| on.then_some((c, None)))
        .collect();
    if let Some(key) = &m.key {
        out.insert('k', Some(key.clone()));
    }
    if let Some(limit) = m.limit {
        out.insert('l', Some(limit.to_string()));
    }
    out
}

impl ServiceView {
    /// Projects `state`.
    pub fn from_state(state: &State) -> Self {
        let users = state
            .users
            .iter()
            .map(|(s, u)| {
                (
                    *s,
                    ViewUser {
                        nick: u.nick.clone(),
                        account: u.account.clone(),
                        umodes: render_umodes(&umode_letters(u.invisible, &u.umodes)),
                        oper: u.oper.is_some(),
                        hydra: u.hydra.is_some(),
                        channels: u.channels.clone(),
                    },
                )
            })
            .collect();
        let channels = state
            .channels
            .iter()
            .map(|(key, c)| {
                (
                    key.clone(),
                    ViewChannel {
                        members: c
                            .members
                            .iter()
                            .map(|(s, m)| (*s, (m.op, m.voice)))
                            .collect(),
                        modes: channel_modes(&c.modes),
                        bans: c.bans.values().map(|b| b.mask.clone()).collect(),
                        topic: c.topic.as_ref().map(|t| t.text.clone()),
                    },
                )
            })
            .collect();
        Self {
            users,
            channels,
            glines: state
                .glines
                .iter()
                .map(|(k, g)| (k.clone(), GlineInfo::from_gline(g)))
                .collect(),
            jupes: state
                .jupes
                .iter()
                .map(|(k, j)| (k.clone(), JupeInfo::from_jupe(j)))
                .collect(),
            netconfig_version: state.network.as_ref().map(|n| n.version),
        }
    }

    /// Applies every event of `events` in order; returns `self` for chaining.
    pub fn apply_all(&mut self, events: &[NetEvent]) -> &mut Self {
        for e in events {
            self.apply(e);
        }
        self
    }

    /// Applies one event. Channel names in events are casefolded here. An event naming an unknown user or channel
    /// changes only what it can (e.g. `Join` on an unknown channel creates no channel and changes nothing).
    ///
    /// Effects (the derive step must describe changes in exactly these terms):
    /// - `UserConnected { session, nick }`: inserts (replaces) the user with `nick`, account `None`, umodes `""`, not
    ///   oper, no Hydra, no channels. The derive step must follow it with `AccountChange`, `UserModeChange`,
    ///   `OperChange` and `HydraChange` for each of those fields that is not default in the new state, and with
    ///   `Join`/`MemberStatus` for its memberships.
    /// - `UserQuit` / `UserKilled { session }`: removes the user and its membership in every channel. Channels are not
    ///   removed (an emptied channel goes with `ChannelDestroyed`).
    /// - `NickChange { session, new }`: sets the nick to `new`.
    /// - `AccountChange { session, account }`: sets the account.
    /// - `UserModeChange { session, added, removed }`: clears the letters of `removed`, then sets those of `added`.
    /// - `OperChange { session, oper }`: sets `oper`.
    /// - `HydraChange { session }`: **toggles** `hydra`. The derive step emits it exactly when Hydra presence flips
    ///   (including once for a newly connected user that has a Hydra session).
    /// - `ChannelCreated { channel }`: inserts an empty channel if absent (an existing one is kept).
    /// - `ChannelDestroyed { channel }`: removes the channel and drops it from its members' `channels`.
    /// - `Join { channel, session, .. }`: adds the member as `(false, false)` (keeps an existing member's status) and
    ///   adds the channel to the user's `channels`; the kind is not part of the view. A `Join` naming an unknown user
    ///   or an unknown channel is a no-op.
    /// - `MemberStatus { channel, session, op, voice }`: sets the member's `(op, voice)`.
    /// - `Part` / `Kick`: removes the member (`session` / `target`) and drops the channel from its `channels`.
    /// - `ChannelModeChange`: see the module docs ("Channel mode encoding").
    /// - `BanAdded` / `BanRemoved { channel, mask }`: inserts / removes `mask` (as given) in `bans`.
    /// - `TopicChange { channel, topic }`: sets the topic.
    /// - `GlineAdded { mask, info }`: inserts (replaces) `info` under the key `mask`.
    /// - `GlineChanged { info }`: replaces the record under the key `casefold_rfc1459(&info.mask)`, if there is one.
    /// - `GlineRemoved { mask }`: removes the record under the key `mask`.
    /// - `JupeAdded { mask, info }`: inserts (replaces) `info` under the key `mask`.
    /// - `JupeChanged { info }`: replaces the record under the key `info.server.to_ascii_lowercase()`, if there is one.
    /// - `JupeRemoved { mask }`: removes the record under the key `mask`.
    /// - `NetConfigChanged { version }`: sets `netconfig_version` to `Some(version)`.
    /// - `ServerLinked` / `ServerSplit`: change nothing. Link state is not part of the view: a member dropped from the
    ///   config while split leaves with no event of its own (`NetConfigChanged` covers it), so the view could not
    ///   follow it. Read it from the snapshot (`NetQuery::servers`).
    /// - Every other event (`Ready`, `Resync`, `LinkLost`, `Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`,
    ///   `PacedDone`, `TempDone`, `PoolUser`, `DbNotify`, `Timer`, `LogRecord`, `Custom`, `Shutdown`) changes nothing.
    pub fn apply(&mut self, event: &NetEvent) {
        match event {
            NetEvent::UserConnected { session, nick, .. } => {
                self.users.insert(
                    *session,
                    ViewUser {
                        nick: nick.clone(),
                        ..ViewUser::default()
                    },
                );
            }
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                self.users.remove(session);
                for c in self.channels.values_mut() {
                    c.members.remove(session);
                }
            }
            NetEvent::NickChange { session, new, .. } => {
                if let Some(u) = self.users.get_mut(session) {
                    u.nick.clone_from(new);
                }
            }
            NetEvent::AccountChange { session, account } => {
                if let Some(u) = self.users.get_mut(session) {
                    u.account.clone_from(account);
                }
            }
            NetEvent::UserModeChange {
                session,
                added,
                removed,
            } => {
                if let Some(u) = self.users.get_mut(session) {
                    let mut letters: BTreeSet<char> =
                        u.umodes.chars().filter(|c| *c != '+').collect();
                    for c in removed.chars() {
                        letters.remove(&c);
                    }
                    letters.extend(added.chars());
                    u.umodes = render_umodes(&letters);
                }
            }
            NetEvent::OperChange { session, oper } => {
                if let Some(u) = self.users.get_mut(session) {
                    u.oper = *oper;
                }
            }
            NetEvent::HydraChange { session } => {
                if let Some(u) = self.users.get_mut(session) {
                    u.hydra = !u.hydra;
                }
            }
            NetEvent::ChannelCreated { channel } => {
                self.channels.entry(casefold_rfc1459(channel)).or_default();
            }
            NetEvent::ChannelDestroyed { channel } => {
                let key = casefold_rfc1459(channel);
                if let Some(c) = self.channels.remove(&key) {
                    for s in c.members.keys() {
                        if let Some(u) = self.users.get_mut(s) {
                            u.channels.remove(&key);
                        }
                    }
                }
            }
            NetEvent::Join {
                channel, session, ..
            } => {
                let key = casefold_rfc1459(channel);
                if let (Some(c), Some(u)) =
                    (self.channels.get_mut(&key), self.users.get_mut(session))
                {
                    c.members.entry(*session).or_insert((false, false));
                    u.channels.insert(key);
                }
            }
            NetEvent::MemberStatus {
                channel,
                session,
                op,
                voice,
                ..
            } => {
                if let Some(m) = self
                    .channels
                    .get_mut(&casefold_rfc1459(channel))
                    .and_then(|c| c.members.get_mut(session))
                {
                    *m = (*op, *voice);
                }
            }
            NetEvent::Part {
                channel, session, ..
            }
            | NetEvent::Kick {
                channel,
                target: session,
                ..
            } => {
                let key = casefold_rfc1459(channel);
                if let Some(c) = self.channels.get_mut(&key) {
                    c.members.remove(session);
                }
                if let Some(u) = self.users.get_mut(session) {
                    u.channels.remove(&key);
                }
            }
            NetEvent::ChannelModeChange {
                channel,
                added,
                removed,
                args,
            } => {
                if let Some(c) = self.channels.get_mut(&casefold_rfc1459(channel)) {
                    for letter in removed.chars() {
                        c.modes.remove(&letter);
                    }
                    let mut args = args.iter();
                    for letter in added.chars() {
                        if PARAM_MODES.contains(&letter) {
                            let Some(arg) = args.next() else {
                                debug_assert!(
                                    false,
                                    "ChannelModeChange: no argument for +{letter}"
                                );
                                continue;
                            };
                            c.modes.insert(letter, Some(arg.clone()));
                        } else {
                            c.modes.insert(letter, None);
                        }
                    }
                }
            }
            NetEvent::BanAdded { channel, mask } => {
                if let Some(c) = self.channels.get_mut(&casefold_rfc1459(channel)) {
                    c.bans.insert(mask.clone());
                }
            }
            NetEvent::BanRemoved { channel, mask } => {
                if let Some(c) = self.channels.get_mut(&casefold_rfc1459(channel)) {
                    c.bans.remove(mask);
                }
            }
            NetEvent::TopicChange { channel, topic, .. } => {
                if let Some(c) = self.channels.get_mut(&casefold_rfc1459(channel)) {
                    c.topic.clone_from(topic);
                }
            }
            NetEvent::GlineAdded { mask, info } => {
                self.glines.insert(mask.clone(), info.clone());
            }
            NetEvent::GlineChanged { info } => {
                if let Some(g) = self.glines.get_mut(&casefold_rfc1459(&info.mask)) {
                    g.clone_from(info);
                }
            }
            NetEvent::GlineRemoved { mask } => {
                self.glines.remove(mask);
            }
            NetEvent::JupeAdded { mask, info } => {
                self.jupes.insert(mask.clone(), info.clone());
            }
            NetEvent::JupeChanged { info } => {
                if let Some(j) = self.jupes.get_mut(&info.server.to_ascii_lowercase()) {
                    j.clone_from(info);
                }
            }
            NetEvent::JupeRemoved { mask } => {
                self.jupes.remove(mask);
            }
            NetEvent::NetConfigChanged { version } => {
                self.netconfig_version = Some(*version);
            }
            NetEvent::Ready
            | NetEvent::Resync
            | NetEvent::LinkLost { .. }
            | NetEvent::ServerLinked { .. }
            | NetEvent::ServerSplit { .. }
            | NetEvent::Message(_)
            | NetEvent::RegCheck { .. }
            | NetEvent::RegCheckDone { .. }
            | NetEvent::ActionOutcome { .. }
            | NetEvent::PacedDone { .. }
            | NetEvent::TempDone { .. }
            | NetEvent::PoolUser(_)
            | NetEvent::DbNotify { .. }
            | NetEvent::Timer { .. }
            | NetEvent::LogRecord { .. }
            | NetEvent::Custom { .. }
            | NetEvent::Shutdown { .. } => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ircu3_core::hlc::Stamp;
    use ircu3_core::ids::AttachId;
    use ircu3_core::state::Jupe;
    use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};

    fn jupe(server: &str) -> Jupe {
        Jupe {
            server: server.into(),
            reason: "r".into(),
            expire_ms: u64::MAX,
            lastmod: Stamp::ZERO,
            active: true,
            set_by: "o".into(),
        }
    }

    fn sample_state() -> State {
        let primary = AttachId {
            origin: DEFAULT_OWNER,
            n: 1,
        };
        let mut state = StateBuilder::new()
            .user(1, "Alice", "a", "h1", "10.0.0.1")
            .account(1, "alice", 7, 0)
            .umodes(1, "+wgI")
            .oper(1, "admin")
            .hydra(1, primary, &[])
            .user(2, "Bob", "b", "h2", "10.0.0.2")
            .member("#Chan", 1, true, false)
            .member("#Chan", 2, false, true)
            .topic("#Chan", "hello", "Alice")
            .ban("#Chan", "*!*@Bad", "Alice")
            .channel("#empty")
            .gline("*@evil.example", "spam")
            .build();
        let c = state.channels.get_mut("#chan").unwrap();
        c.modes.no_external = true;
        c.modes.topic_ops = true;
        c.modes.registered = true;
        c.modes.key = Some("sekrit".into());
        c.modes.limit = Some(10);
        let j = jupe("Fake.Server");
        state.jupes.insert(j.key(), j);
        state
    }

    fn view() -> ServiceView {
        ServiceView::from_state(&sample_state())
    }

    #[test]
    fn from_state_projects_users() {
        let v = view();
        assert_eq!(v.users.len(), 2);
        assert_eq!(
            v.users[&sid(1)],
            ViewUser {
                nick: "Alice".into(),
                account: Some("alice".into()),
                umodes: "+Igw".into(),
                oper: true,
                hydra: true,
                channels: BTreeSet::from(["#chan".to_string()]),
            }
        );
        assert_eq!(
            v.users[&sid(2)],
            ViewUser {
                nick: "Bob".into(),
                channels: BTreeSet::from(["#chan".to_string()]),
                ..ViewUser::default()
            }
        );
    }

    #[test]
    fn from_state_projects_channels_and_lists() {
        let v = view();
        assert_eq!(
            v.channels.keys().collect::<Vec<_>>(),
            vec!["#chan", "#empty"]
        );
        let c = &v.channels["#chan"];
        assert_eq!(
            c.members,
            BTreeMap::from([(sid(1), (true, false)), (sid(2), (false, true))])
        );
        assert_eq!(
            c.modes,
            BTreeMap::from([
                ('R', None),
                ('k', Some("sekrit".to_string())),
                ('l', Some("10".to_string())),
                ('n', None),
                ('t', None),
            ])
        );
        assert_eq!(c.mode_string(), "+Rklnt sekrit 10");
        assert_eq!(c.bans, BTreeSet::from(["*!*@Bad".to_string()]));
        assert_eq!(c.topic.as_deref(), Some("hello"));
        assert_eq!(v.channels["#empty"], ViewChannel::default());
        assert_eq!(v.channels["#empty"].mode_string(), "");
        assert_eq!(v.glines.keys().collect::<Vec<_>>(), vec!["*@evil.example"]);
        assert_eq!(v.glines["*@evil.example"].reason, "spam");
        assert_eq!(v.jupes.keys().collect::<Vec<_>>(), vec!["fake.server"]);
        assert_eq!(v.jupes["fake.server"].reason, "r");
        assert_eq!(v.netconfig_version, None);
    }

    /// Applies `e` to the sample view and returns (before, after).
    fn applied(e: NetEvent) -> (ServiceView, ServiceView) {
        let before = view();
        let mut after = before.clone();
        after.apply(&e);
        (before, after)
    }

    #[test]
    fn apply_user_connected() {
        let (mut before, after) = applied(NetEvent::UserConnected {
            session: sid(3),
            nick: "Carol".into(),
            kind: crate::event::ConnectKind::Live,
        });
        before.users.insert(
            sid(3),
            ViewUser {
                nick: "Carol".into(),
                ..ViewUser::default()
            },
        );
        assert_eq!(before, after);
    }

    #[test]
    fn apply_user_quit_removes_memberships() {
        for e in [
            NetEvent::UserQuit {
                session: sid(1),
                nick: "Alice".into(),
                reason: "Quit".into(),
                hinted: true,
            },
            NetEvent::UserKilled {
                session: sid(1),
                nick: "Alice".into(),
                by: Some("oper".into()),
                reason: "bye".into(),
            },
        ] {
            let (mut before, after) = applied(e);
            before.users.remove(&sid(1));
            before
                .channels
                .get_mut("#chan")
                .unwrap()
                .members
                .remove(&sid(1));
            assert_eq!(before, after);
        }
    }

    #[test]
    fn apply_user_field_changes() {
        let (mut before, after) = applied(NetEvent::NickChange {
            session: sid(2),
            old: "Bob".into(),
            new: "Robert".into(),
        });
        before.users.get_mut(&sid(2)).unwrap().nick = "Robert".into();
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::AccountChange {
            session: sid(2),
            account: Some("bob".into()),
        });
        before.users.get_mut(&sid(2)).unwrap().account = Some("bob".into());
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::UserModeChange {
            session: sid(1),
            added: "xR".into(),
            removed: "g".into(),
        });
        before.users.get_mut(&sid(1)).unwrap().umodes = "+IRwx".into();
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::OperChange {
            session: sid(1),
            oper: false,
        });
        before.users.get_mut(&sid(1)).unwrap().oper = false;
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::HydraChange { session: sid(2) });
        before.users.get_mut(&sid(2)).unwrap().hydra = true;
        assert_eq!(before, after);
    }

    #[test]
    fn apply_user_mode_change_to_empty() {
        let (mut before, after) = applied(NetEvent::UserModeChange {
            session: sid(1),
            added: String::new(),
            removed: "Igw".into(),
        });
        before.users.get_mut(&sid(1)).unwrap().umodes = String::new();
        assert_eq!(before, after);
    }

    #[test]
    fn apply_channel_lifecycle() {
        let (mut before, after) = applied(NetEvent::ChannelCreated {
            channel: "#New".into(),
        });
        before
            .channels
            .insert("#new".into(), ViewChannel::default());
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::ChannelDestroyed {
            channel: "#CHAN".into(),
        });
        before.channels.remove("#chan");
        for s in [1, 2] {
            before.users.get_mut(&sid(s)).unwrap().channels.clear();
        }
        assert_eq!(before, after);
    }

    #[test]
    fn apply_membership_changes() {
        let (mut before, after) = applied(NetEvent::Join {
            channel: "#EMPTY".into(),
            session: sid(2),
            kind: crate::event::JoinKind::Live,
        });
        before
            .channels
            .get_mut("#empty")
            .unwrap()
            .members
            .insert(sid(2), (false, false));
        before
            .users
            .get_mut(&sid(2))
            .unwrap()
            .channels
            .insert("#empty".into());
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::MemberStatus {
            channel: "#chan".into(),
            session: sid(2),
            op: true,
            voice: true,
            by: None,
            was_op: false,
            was_voice: false,
        });
        before
            .channels
            .get_mut("#chan")
            .unwrap()
            .members
            .insert(sid(2), (true, true));
        assert_eq!(before, after);

        for e in [
            NetEvent::Part {
                channel: "#Chan".into(),
                session: sid(2),
                reason: String::new(),
            },
            NetEvent::Kick {
                channel: "#Chan".into(),
                target: sid(2),
                by: Some(sid(1)),
                reason: "out".into(),
            },
        ] {
            let (mut before, after) = applied(e);
            before
                .channels
                .get_mut("#chan")
                .unwrap()
                .members
                .remove(&sid(2));
            before.users.get_mut(&sid(2)).unwrap().channels.clear();
            assert_eq!(before, after);
        }
    }

    #[test]
    fn apply_channel_mode_change() {
        let (mut before, after) = applied(NetEvent::ChannelModeChange {
            channel: "#chan".into(),
            added: "ikm".into(),
            removed: "Rl".into(),
            args: vec!["newkey".into()],
        });
        let modes = &mut before.channels.get_mut("#chan").unwrap().modes;
        modes.remove(&'R');
        modes.remove(&'l');
        modes.insert('i', None);
        modes.insert('m', None);
        modes.insert('k', Some("newkey".into()));
        assert_eq!(before, after);
        assert_eq!(after.channels["#chan"].mode_string(), "+ikmnt newkey");

        // Both parameterised letters: args follow the letters' order in `added`.
        let (_, after) = applied(NetEvent::ChannelModeChange {
            channel: "#empty".into(),
            added: "kl".into(),
            removed: String::new(),
            args: vec!["k1".into(), "5".into()],
        });
        assert_eq!(after.channels["#empty"].mode_string(), "+kl k1 5");
    }

    #[test]
    fn invisible_is_mode_i() {
        let mut state = sample_state();
        state.users.get_mut(&sid(1)).unwrap().invisible = true;
        state.users.get_mut(&sid(2)).unwrap().invisible = true;
        let v = ServiceView::from_state(&state);
        assert_eq!(v.users[&sid(1)].umodes, "+Igiw");
        assert_eq!(v.users[&sid(2)].umodes, "+i");
    }

    #[test]
    fn join_of_unknown_user_is_noop() {
        let (before, after) = applied(NetEvent::Join {
            channel: "#chan".into(),
            session: sid(9),
            kind: crate::event::JoinKind::Live,
        });
        assert_eq!(before, after);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "no argument for +l")]
    fn channel_mode_change_short_args_asserts() {
        applied(NetEvent::ChannelModeChange {
            channel: "#empty".into(),
            added: "kl".into(),
            removed: String::new(),
            args: vec!["k1".into()],
        });
    }

    #[test]
    #[cfg(not(debug_assertions))]
    fn channel_mode_change_short_args_skips_letter() {
        let (_, after) = applied(NetEvent::ChannelModeChange {
            channel: "#empty".into(),
            added: "kl".into(),
            removed: String::new(),
            args: vec!["k1".into()],
        });
        assert_eq!(after.channels["#empty"].mode_string(), "+k k1");
    }

    #[test]
    fn apply_bans_and_topic() {
        let (mut before, after) = applied(NetEvent::BanAdded {
            channel: "#chan".into(),
            mask: "x!*@*".into(),
        });
        before
            .channels
            .get_mut("#chan")
            .unwrap()
            .bans
            .insert("x!*@*".into());
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::BanRemoved {
            channel: "#chan".into(),
            mask: "*!*@Bad".into(),
        });
        before.channels.get_mut("#chan").unwrap().bans.clear();
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::TopicChange {
            channel: "#chan".into(),
            topic: None,
            by: Some("Bob".into()),
        });
        before.channels.get_mut("#chan").unwrap().topic = None;
        assert_eq!(before, after);
    }

    #[test]
    fn apply_network_lists() {
        let info = GlineInfo {
            mask: "*@B".into(),
            reason: "r".into(),
            set_by: "o".into(),
            expire_ms: 1,
            lifetime_ms: 2,
            active: true,
        };
        let (mut before, after) = applied(NetEvent::GlineAdded {
            mask: "*@b".into(),
            info: info.clone(),
        });
        before.glines.insert("*@b".into(), info);
        assert_eq!(before, after);

        // A change is found under the casefolded mask; one for an unknown key changes nothing.
        let mut info = before.glines["*@evil.example"].clone();
        info.mask = "*@EVIL.example".into();
        info.active = false;
        let (mut before, after) = applied(NetEvent::GlineChanged { info: info.clone() });
        before.glines.insert("*@evil.example".into(), info.clone());
        assert_eq!(before, after);
        info.mask = "*@other".into();
        let (before, after) = applied(NetEvent::GlineChanged { info });
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::GlineRemoved {
            mask: "*@evil.example".into(),
        });
        before.glines.clear();
        assert_eq!(before, after);

        let info = JupeInfo {
            server: "X.y".into(),
            reason: "r".into(),
            expire_ms: 1,
            active: true,
            set_by: "o".into(),
        };
        let (mut before, after) = applied(NetEvent::JupeAdded {
            mask: "x.y".into(),
            info: info.clone(),
        });
        before.jupes.insert("x.y".into(), info);
        assert_eq!(before, after);

        // A change is found under the lowercased server name; one for an unknown key changes nothing.
        let mut info = before.jupes["fake.server"].clone();
        info.server = "FAKE.server".into();
        info.active = false;
        let (mut before, after) = applied(NetEvent::JupeChanged { info: info.clone() });
        before.jupes.insert("fake.server".into(), info.clone());
        assert_eq!(before, after);
        info.server = "other.server".into();
        let (before, after) = applied(NetEvent::JupeChanged { info });
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::JupeRemoved {
            mask: "fake.server".into(),
        });
        before.jupes.clear();
        assert_eq!(before, after);

        let (mut before, after) = applied(NetEvent::NetConfigChanged { version: 4 });
        before.netconfig_version = Some(4);
        assert_eq!(before, after);
    }

    #[test]
    fn non_state_events_are_noops() {
        for e in [
            NetEvent::Ready,
            NetEvent::Resync,
            NetEvent::LinkLost { reason: "r".into() },
            NetEvent::Timer { id: 1 },
            NetEvent::DbNotify {
                pool: "p".into(),
                channel: "c".into(),
                payload: "x".into(),
            },
            NetEvent::Custom {
                from: "m".into(),
                topic: "t".into(),
                payload: std::sync::Arc::new(()),
            },
            NetEvent::Shutdown { reason: "r".into() },
            NetEvent::ServerLinked { name: "s".into() },
            NetEvent::ServerSplit {
                name: "s".into(),
                since_ms: Some(1),
            },
        ] {
            let (before, after) = applied(e);
            assert_eq!(before, after);
        }
    }

    #[test]
    fn apply_all_rebuilds_state() {
        // From an empty view, a derive-shaped sequence reproduces the sample's user 2 on #empty.
        let target = ServiceView::from_state(
            &StateBuilder::new()
                .user(2, "Bob", "b", "h2", "10.0.0.2")
                .umodes(2, "+x")
                .member("#Empty", 2, true, false)
                .build(),
        );
        let mut v = ServiceView::default();
        v.apply_all(&[
            NetEvent::UserConnected {
                session: sid(2),
                nick: "Bob".into(),
                kind: crate::event::ConnectKind::Live,
            },
            NetEvent::UserModeChange {
                session: sid(2),
                added: "x".into(),
                removed: String::new(),
            },
            NetEvent::ChannelCreated {
                channel: "#Empty".into(),
            },
            NetEvent::Join {
                channel: "#Empty".into(),
                session: sid(2),
                kind: crate::event::JoinKind::Live,
            },
            NetEvent::MemberStatus {
                channel: "#Empty".into(),
                session: sid(2),
                op: true,
                voice: false,
                by: None,
                was_op: false,
                was_voice: false,
            },
        ]);
        assert_eq!(v, target);
    }
}
