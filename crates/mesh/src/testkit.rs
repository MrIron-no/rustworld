//! Test kit: helpers to drive the fake mesh in tests.
//!
//! [`StateBuilder`] builds an ircu3 [`State`] by direct field edits (no events are applied). It keeps the derived
//! indexes consistent: `State::nicks` (casefolded nick → session) and each user's `channels` set (casefolded channel
//! names) agree with the users and the channel member maps. Channel keys are casefolded with
//! [`casefold_rfc1459`]; the display name is kept in `Channel::name`.
//!
//! Every method that takes a session takes it as a `u128` (mapped with [`sid`]) and panics if that user was not
//! added with [`StateBuilder::user`] first: a misspelt test fixture fails loudly rather than building an
//! inconsistent state. Methods that take a channel create it when it does not exist yet.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::hlc::Stamp;
use ircu3_core::ids::{AttachId, Generation, Incarnation, OriginId, ServerId, SessionId};
use ircu3_core::netconfig::NetConfig;
use ircu3_core::oper::OperGrant;
use ircu3_core::rules::{self, casefold_rfc1459};
use ircu3_core::state::{
    AccountMeta, Channel, ChannelModes, HydraSession, ListEntry, Membership, Standby, State, Topic,
    User, UserModes,
};

/// The `SessionId` for a test session number: `SessionId(n)` (`SessionId` is a plain `u128` newtype).
pub fn sid(n: u128) -> SessionId {
    SessionId(n)
}

/// Owner of users built by [`StateBuilder::user`] (until [`StateBuilder::hydra`] sets the primary's origin).
pub const DEFAULT_OWNER: OriginId = OriginId {
    server: ServerId(1),
    incarnation: Incarnation(1),
};

/// Expiry and lifetime of G-lines built by [`StateBuilder::gline`]: never.
pub const GLINE_FOREVER_MS: u64 = u64::MAX;

/// Builds an ircu3 [`State`] for tests by direct field edits. Methods take and return `Self`, so they chain.
#[derive(Debug, Clone, Default)]
pub struct StateBuilder {
    state: State,
}

impl StateBuilder {
    /// An empty state (`State::new()`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) user `session`, owned by [`DEFAULT_OWNER`] at generation 0, with no account, modes or
    /// channels. Replacing a user keeps its channels and renames it in `nicks`.
    ///
    /// # Panics
    /// If the nick (casefolded) already belongs to another session.
    pub fn user(mut self, session: u128, nick: &str, ident: &str, host: &str, ip: &str) -> Self {
        let s = sid(session);
        let folded = casefold_rfc1459(nick);
        if let Some(other) = self.state.nicks.get(&folded)
            && *other != s
        {
            panic!("StateBuilder::user: nick {nick} already used by {other}");
        }
        let channels = match self.state.users.remove(&s) {
            Some(old) => {
                self.state.nicks.remove(&casefold_rfc1459(&old.nick));
                old.channels
            }
            None => BTreeSet::new(),
        };
        self.state.nicks.insert(folded, s);
        self.state.users.insert(
            s,
            User {
                nick: nick.to_owned(),
                ident: ident.to_owned(),
                host: host.to_owned(),
                owner: DEFAULT_OWNER,
                generation: Generation(0),
                realname: String::new(),
                account: None,
                away: None,
                channels,
                invisible: false,
                nick_ts: Stamp::ZERO,
                hydra: None,
                ip: ip.to_owned(),
                umodes: UserModes::default(),
                oper: None,
                silence: Vec::new(),
                resume: None,
                bot: false,
                account_meta: AccountMeta::default(),
                connected_ms: 0,
            },
        );
        self
    }

    /// Sets the user's account name and its metadata (`account_meta.id`, `account_meta.flags`).
    pub fn account(mut self, session: u128, name: &str, id: u64, flags: u64) -> Self {
        let u = self.user_mut(session, "account");
        u.account = Some(name.to_owned());
        u.account_meta = AccountMeta { id, flags };
        self
    }

    /// Changes the user's `UserModes` with a mode string: `+` sets the letters that follow, `-` clears them; letters
    /// before any sign are set. Letters: `o` pseudo_oper, `w` wallops, `d` deaf, `k` chserv, `g` debug, `R` block_unauth, `x`
    /// hidden_host, `z` tls, `I` hide_idle, `c` common_chans.
    ///
    /// # Panics
    /// On any other letter.
    pub fn umodes(mut self, session: u128, modes: &str) -> Self {
        let m = &mut self.user_mut(session, "umodes").umodes;
        let mut on = true;
        for c in modes.chars() {
            let field = match c {
                '+' => {
                    on = true;
                    continue;
                }
                '-' => {
                    on = false;
                    continue;
                }
                'o' => &mut m.pseudo_oper,
                'w' => &mut m.wallops,
                'd' => &mut m.deaf,
                'k' => &mut m.chserv,
                'g' => &mut m.debug,
                'R' => &mut m.block_unauth,
                'x' => &mut m.hidden_host,
                'z' => &mut m.tls,
                'I' => &mut m.hide_idle,
                'c' => &mut m.common_chans,
                other => panic!("StateBuilder::umodes: unknown user mode {other:?}"),
            };
            *field = on;
        }
        self
    }

    /// Sets the user's SILENCE list to `masks`, as given.
    pub fn silence(mut self, session: u128, masks: &[String]) -> Self {
        self.user_mut(session, "silence").silence = masks.to_vec();
        self
    }

    /// Makes the user an operator of `class`, as a services grant (`OperGrant::Service`, class scope).
    pub fn oper(mut self, session: u128, class: &str) -> Self {
        self.user_mut(session, "oper").oper = Some(OperGrant::Service {
            class: class.to_owned(),
            scope: None,
        });
        self
    }

    /// Gives the user a Hydra session with `primary` and the `standbys` (attachment, acked). To satisfy ircu3's
    /// Hydra invariants the user's `owner` becomes `primary.origin`. `token_hash` is zero, `ip` is the user's IP,
    /// standbys have `since = Stamp::ZERO` and no uplinks, `acked_servers` holds the servers of the acked standbys and
    /// `domain` is empty. The user should also have an account (an ircu3 invariant this builder does not enforce).
    pub fn hydra(
        mut self,
        session: u128,
        primary: AttachId,
        standbys: &[(AttachId, bool)],
    ) -> Self {
        let u = self.user_mut(session, "hydra");
        u.owner = primary.origin;
        u.hydra = Some(HydraSession {
            primary,
            standbys: standbys
                .iter()
                .map(|&(a, acked)| {
                    (
                        a,
                        Standby {
                            acked,
                            since: Stamp::ZERO,
                            uplinks: BTreeSet::new(),
                        },
                    )
                })
                .collect(),
            token_hash: [0; 32],
            ip: u.ip.clone(),
            acked_servers: standbys
                .iter()
                .filter(|(_, acked)| *acked)
                .map(|(a, _)| a.origin.server)
                .collect(),
            domain: BTreeSet::new(),
        });
        self
    }

    /// Creates channel `name` (no members, no modes, created at `Stamp::ZERO`) if it does not exist.
    pub fn channel(mut self, name: &str) -> Self {
        self.channel_mut(name);
        self
    }

    /// Makes the user a member of the channel (created if needed) with the given op and voice flags, keeping the
    /// user's `channels` set in step.
    pub fn member(mut self, channel: &str, session: u128, op: bool, voice: bool) -> Self {
        let key = casefold_rfc1459(channel);
        self.user_mut(session, "member").channels.insert(key);
        self.channel_mut(channel).members.insert(
            sid(session),
            Membership {
                op,
                voice,
                delayed: false,
            },
        );
        self
    }

    /// Sets the channel's topic (created if needed), set by `by` at `Stamp::ZERO`.
    pub fn topic(mut self, channel: &str, text: &str, by: &str) -> Self {
        self.channel_mut(channel).topic = Some(Topic {
            text: text.to_owned(),
            set_by: by.to_owned(),
            set_at: Stamp::ZERO,
        });
        self
    }

    /// Adds a ban (keyed by the casefolded mask) to the channel (created if needed), set by `by` at `Stamp::ZERO`.
    pub fn ban(mut self, channel: &str, mask: &str, by: &str) -> Self {
        self.channel_mut(channel).bans.insert(
            casefold_rfc1459(mask),
            ListEntry {
                mask: mask.to_owned(),
                set_by: by.to_owned(),
                set_at: Stamp::ZERO,
            },
        );
        self
    }

    /// Adds an active G-line built by ircu3's `rules::make_gline`, never expiring ([`GLINE_FOREVER_MS`]), set by
    /// `"testkit"` at `Stamp::ZERO`, keyed by `Gline::key()`.
    ///
    /// # Panics
    /// If ircu3 rejects the mask (empty, or a `$` mask other than `$R...`).
    pub fn gline(mut self, mask: &str, reason: &str) -> Self {
        let Some(g) = rules::make_gline(
            mask,
            reason,
            GLINE_FOREVER_MS,
            GLINE_FOREVER_MS,
            true,
            "testkit",
            Stamp::ZERO,
        ) else {
            panic!("StateBuilder::gline: invalid mask {mask:?}");
        };
        self.state.glines.insert(g.key(), g);
        self
    }

    /// Sets the network config (`State::network`).
    pub fn netconfig(mut self, config: NetConfig) -> Self {
        self.state.network = Some(config);
        self
    }

    /// The built state.
    pub fn build(self) -> State {
        self.state
    }

    fn user_mut(&mut self, session: u128, method: &str) -> &mut User {
        match self.state.users.get_mut(&sid(session)) {
            Some(u) => u,
            None => panic!("StateBuilder::{method}: no user {session}; add it with user() first"),
        }
    }

    fn channel_mut(&mut self, name: &str) -> &mut Channel {
        self.state
            .channels
            .entry(casefold_rfc1459(name))
            .or_insert_with(|| Channel {
                name: name.to_owned(),
                created: Stamp::ZERO,
                members: BTreeMap::new(),
                modes: ChannelModes::default(),
                topic: None,
                bans: BTreeMap::new(),
                excepts: BTreeMap::new(),
                invites: BTreeSet::new(),
            })
    }
}
