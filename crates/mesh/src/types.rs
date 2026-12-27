//! Mesh interface types: actions, updates, commands and the backend handle.

/// An ircu3 event (log entry), as carried in `MeshUpdate::Live` hints.
pub use ircu3_core::event::Event;
/// Hybrid logical clock stamp; totally ordered and unique per event.
pub use ircu3_core::hlc::Stamp;
/// ircu3 identifiers: event producer, configured server id and 128-bit session id.
pub use ircu3_core::ids::{OriginId, ServerId, SessionId};
/// The ircu3 network state.
pub use ircu3_core::state::State;
/// The records of the network state: a user and its modes, a channel with its modes, members and topic. Re-exported
/// so modules can name them (in helper signatures) without depending on ircu3 directly.
pub use ircu3_core::state::{Channel, ChannelModes, Membership, Topic, User, UserModes};

use crate::answer::Answer;

/// Capacity of both `MeshHandle` channels (`updates` and `commands`).
pub const MESH_CHANNEL_CAPACITY: usize = 4096;

/// Core-assigned id of a submitted `Action`, echoed in `MeshUpdate::Outcome`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct ActionId(pub u64);

/// Who an action is authored as, and with whose authority.
///
/// A network act (a mode change, kick, topic, kill, G-line, jupe or invite) can come from the member server or from
/// one of its pseudo-users, and the pseudo-user can act either as an ordinary user or on the grant's authority:
///
/// | Source | Clients see it from | Authority | Scope |
/// |---|---|---|---|
/// | `Server` | the server | the grant | the act's own (`channel.kick`, ...) |
/// | `PseudoAct(s)` | the pseudo-user | the grant | the act's own, as `Server` |
/// | `Pseudo(s)` | the pseudo-user | the user's own: channel operator status, IRC operator modes | `pseudo` |
///
/// `PseudoAct` is how a GNUWorld module's bot acts: shown under its nick, needing neither a seat on the channel nor
/// channel operator status. `Pseudo` is a user acting for itself (a clone that may kick only where it holds ops).
/// For messages and wallops, which carry no authority, `PseudoAct` is the same as `Pseudo`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    /// One of our pseudo-users, acting with its own authority as a user.
    Pseudo(SessionId),
    /// One of our pseudo-users as the visible source, acting with the member's grant (ircu3's `pseudo_act`).
    PseudoAct(SessionId),
    /// The RustWorld member server itself.
    Server,
}

impl Source {
    /// The pseudo-user the action is from, if any.
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Source::Pseudo(s) | Source::PseudoAct(s) => Some(*s),
            Source::Server => None,
        }
    }
}

/// Kind of an IRC message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MsgKind {
    /// `PRIVMSG`.
    Privmsg,
    /// `NOTICE`.
    Notice,
    /// `WALLCHOPS`: a notice to a channel's operators, outbound only. Valid from a pseudo-user to a
    /// [`MsgTarget::Channel`] alone; the core refuses any other source or target at submit. Clients see
    /// `NOTICE @#chan :@ <text>` from the pseudo-user, which need not be a member of the channel, nor an op.
    Wallchops,
}

/// Target of an outgoing message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MsgTarget {
    /// One user.
    User(SessionId),
    /// A channel, by name.
    Channel(String),
    /// Every user.
    Broadcast,
}

/// Description of a pseudo-user to introduce.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PseudoSpec {
    /// Session id from `MeshCommand::NewSession`.
    pub session: SessionId,
    /// Nickname.
    pub nick: String,
    /// Ident (username).
    pub ident: String,
    /// Hostname.
    pub host: String,
    /// Real name (gecos).
    pub realname: String,
    /// User modes, e.g. `"+ik"`.
    pub umodes: String,
    /// The address the network shows for the user. `None`: [`DEFAULT_PSEUDO_IP`] (see [`PseudoSpec::ip_text`]).
    pub ip: Option<std::net::IpAddr>,
    /// The account the user is logged in to at introduce. `None`: none.
    pub account: Option<String>,
    /// Whether the network shows the user as connected over TLS (`+z`, WHOIS `671`). `true` everywhere RustWorld
    /// introduces a user unless a module opts out: a service member's link is always mutual TLS. A spec handed over
    /// without the field (an older RustWorld) reads as `true`.
    #[serde(default = "tls_default")]
    pub tls: bool,
}

/// [`PseudoSpec::tls`] of a spec handed over without it.
fn tls_default() -> bool {
    true
}

/// The address an introduced user shows when its [`PseudoSpec`] gives none (as ircu3's own `introduce`).
pub const DEFAULT_PSEUDO_IP: &str = "127.0.0.1";

impl PseudoSpec {
    /// The address the network shows for the user, as text: [`Self::ip`], else [`DEFAULT_PSEUDO_IP`].
    pub fn ip_text(&self) -> String {
        self.ip
            .map_or_else(|| DEFAULT_PSEUDO_IP.to_owned(), |ip| ip.to_string())
    }
}

/// An act submitted to the mesh.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// Introduce a pseudo-user.
    ///
    /// Core-only for modules: the core introduces each module's pseudo-user itself (presence task), with a session
    /// from `MeshCommand::NewSession`. A module never chooses a session.
    Introduce(PseudoSpec),
    /// Remove a pseudo-user.
    Quit {
        /// The pseudo-user.
        session: SessionId,
        /// Quit reason.
        reason: String,
    },
    /// Send a `PRIVMSG` or `NOTICE`.
    Message {
        /// Author.
        source: Source,
        /// Recipient.
        target: MsgTarget,
        /// Message kind.
        kind: MsgKind,
        /// Message text.
        text: String,
    },
    /// A pseudo-user joins a channel.
    Join {
        /// The pseudo-user.
        session: SessionId,
        /// Channel name.
        channel: String,
    },
    /// A pseudo-user enters a channel as one member of an ircu2 `BURST` (ircu3's service burst join), as GNUWorld's
    /// `xServer::JoinChannel` puts its bots in: with op and voice as asked and `modes` added. A missing channel is
    /// created at `ts` (`None`: now) with exactly `modes`; an existing one keeps its TS when `ts` is `None` or not
    /// older, and takes `ts` (wiping its modes and every member's op and voice) when older. Scope `channel.burst`;
    /// with a `ts` also `channel.burst.ts`; `+R` in `modes` also `channel.register`. Clients see the `JOIN`, then a
    /// `MODE` from the server.
    BurstJoin {
        /// The pseudo-user (its own, or a pool user).
        session: SessionId,
        /// Channel name.
        channel: String,
        /// The channel TS to burst with; `None`: the channel's own (now for a new channel).
        ts: Option<u64>,
        /// Channel modes to add, `+` and letters only, e.g. `"+nst"` or `"+k"` (no `-`, no `o v b e`).
        modes: String,
        /// The arguments of `modes`: the key of `k`, the limit of `l`, in order.
        args: Vec<String>,
        /// Whether the pseudo-user gets op.
        op: bool,
        /// Whether the pseudo-user gets voice.
        voice: bool,
    },
    /// A pseudo-user leaves a channel.
    Part {
        /// The pseudo-user.
        session: SessionId,
        /// Channel name.
        channel: String,
        /// Part reason.
        reason: String,
    },
    /// Channel mode change.
    Mode {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// Mode string, e.g. `"+o-v"`.
        modes: String,
        /// Mode arguments.
        args: Vec<String>,
    },
    /// Operator mode change (`OPMODE`).
    OpMode {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// Mode string.
        modes: String,
        /// Mode arguments.
        args: Vec<String>,
    },
    /// Clear channel modes (`CLEARMODE`).
    ClearMode {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// Mode letters to clear.
        modes: String,
    },
    /// Kick a user from a channel.
    Kick {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// The user kicked.
        target: SessionId,
        /// Kick reason.
        reason: String,
    },
    /// Set a channel topic.
    Topic {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// Topic text.
        text: String,
    },
    /// Kill a user.
    Kill {
        /// Author.
        source: Source,
        /// The user killed.
        target: SessionId,
        /// Kill reason.
        reason: String,
    },
    /// Set or change a G-line.
    ///
    /// The mask is one of the forms [`gline_mask_kind`] recognises: `user@host`, `user@ip/bits` (or `user@ip`),
    /// `$R<realname>` (a realname G-line) or `#channel` (a BADCHAN G-line, which keeps users out of matching
    /// channels).
    Gline {
        /// Author.
        source: Source,
        /// The mask: `user@host`, `user@ip/bits`, `$R<realname>` or `#channel`.
        mask: String,
        /// G-line reason.
        reason: String,
        /// Absolute wall-clock time (milliseconds) until which the G-line is in force.
        expire_ms: u64,
        /// Absolute wall-clock time (milliseconds) after which the network forgets the record; `None` means the same
        /// as `expire_ms`.
        lifetime_ms: Option<u64>,
        /// `Some(true)` activates, `Some(false)` deactivates; `None` changes an existing G-line without touching its
        /// active state (a new G-line is then active).
        active: Option<bool>,
    },
    /// Deactivate a G-line (removal in IRC terms; the record expires on its own). Removing a G-line that does not
    /// exist or is already inactive changes nothing.
    GlineRemove {
        /// Author.
        source: Source,
        /// The mask, as given when the G-line was set.
        mask: String,
    },
    /// Jupe a server: keep a server of that name from linking.
    Jupe {
        /// Author.
        source: Source,
        /// Server name.
        server: String,
        /// Jupe reason.
        reason: String,
        /// Absolute wall-clock time (milliseconds) until which the jupe is in force.
        expire_ms: u64,
    },
    /// Remove a jupe.
    Unjupe {
        /// Author.
        source: Source,
        /// Server name.
        server: String,
    },
    /// Invite a user to a channel.
    Invite {
        /// Author.
        source: Source,
        /// Channel name.
        channel: String,
        /// The user invited.
        target: SessionId,
    },
    /// Send a `WALLOPS`.
    Wallops {
        /// Author.
        source: Source,
        /// Wallops text.
        text: String,
    },
    /// Set a user's account.
    AccountSet {
        /// The user.
        target: SessionId,
        /// Account name.
        account: String,
        /// Account id.
        id: u64,
        /// Account flags.
        flags: u64,
    },
    /// A user `OPMODE` from the member's server (as a uworld server's `OPMODE <nick> +o|-o|+x`): make a user an
    /// operator, remove its operator status, or hide its host. Only users of the mesh, never the member's own
    /// pseudo-users.
    UserOpMode {
        /// The user.
        target: SessionId,
        /// What to do.
        mode: UserOpMode,
    },
    /// Answer to a registration check (`InboundQuery`), iauthd grammar: `OK [text]`, `NO <reason>`, `MORE <text>`, `AGAIN <text>`.
    CheckReply {
        /// The query answered.
        query: QueryId,
        /// The reply line.
        reply: String,
    },
    /// Core-internal: answer to every stealth `name@member` message (`known=false` → the sender gets 401).
    /// Must be sent at once: without an answer within 10 s the sender gets 402.
    DirectedReply {
        /// The stealth message answered.
        message: MessageId,
        /// Whether the name is known.
        known: bool,
    },
    /// Look up an account in the network's policy backend (ircu3 `account_lookup`). The outcome says whether it was
    /// sent; the answer follows as one [`MeshUpdate::Answer`] with [`Answer::Account`].
    AccountLookup {
        /// The account name.
        name: String,
    },
    /// Send an `XQUERY` to a server (ircu3 `xquery`; ircu2's `m_xquery.c`). The outcome says whether it was sent;
    /// reply lines follow as [`MeshUpdate::Answer`]s with [`Answer::XReply`] (or one [`Answer::XQueryFailed`]) until
    /// the core closes it with [`MeshCommand::XQueryDone`].
    XQuery {
        /// The server asked: a P10 server name or a service member's.
        target: String,
        /// One word (1–64 bytes), unique among the open queries to `target`; given back with every reply.
        routing: String,
        /// The query text (1–450 bytes).
        query: String,
    },
    /// Change a pseudo-user's own SILENCE list (ircu2's `SILENCE`, P10 `U`): an addition keeps every client matching
    /// the mask from reaching the pseudo-user, a removal lifts it. The list is replicated, so the client's own server
    /// drops its messages before they enter the mesh, and the gateway passes it to P10 as ircu2 does. Needs only
    /// `pseudo`: a pseudo-user acting as an ordinary user. A server has no SILENCE list, so `Source::Server` is
    /// refused; `Source::PseudoAct` is the same as `Source::Pseudo`.
    ///
    /// The changes apply as a local user's (ircu2's `apply_ban`): an addition an entry already covers changes nothing,
    /// one that covers entries replaces them; a removal takes every entry it covers. Below ircu3's rules version 3 the
    /// list holds at most 25 entries and `25 * 40` bytes: an action that would add past that is refused whole
    /// ([`silence_refusal`]). From rules 3 a service member's pseudo-user has no cap.
    Silence {
        /// Author: the pseudo-user whose list changes.
        source: Source,
        /// The changes, in order.
        changes: Vec<SilenceChange>,
    },
}

/// One change of an [`Action::Silence`]: add (`on`) or remove `mask`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SilenceChange {
    /// The mask: `nick!user@host` (globs; the host may be an IPv4 or IPv6 CIDR), `~`-prefixed for an exception.
    pub mask: String,
    /// `true` adds the mask, `false` removes it.
    pub on: bool,
}

/// Why an [`Action::Silence`] with `Source::Server` is refused (the core refuses it before the backend does).
pub const SERVER_SILENCE: &str = "a silence needs a pseudo-user, not the server";

impl SilenceChange {
    /// The change as ircu3's.
    pub fn to_ircu3(&self) -> ircu3_core::event::SilenceChange {
        ircu3_core::event::SilenceChange {
            mask: self.mask.clone(),
            on: self.on,
        }
    }

    /// Adds `mask`.
    pub fn add(mask: &str) -> Self {
        SilenceChange {
            mask: mask.to_owned(),
            on: true,
        }
    }

    /// Removes `mask`.
    pub fn remove(mask: &str) -> Self {
        SilenceChange {
            mask: mask.to_owned(),
            on: false,
        }
    }
}

/// The SILENCE list `list` after `changes`, as ircu3 applies them to a pseudo-user's list
/// ([`ircu3_core::silence::update`], ircu2's `apply_ban`): an addition an entry covers changes nothing, one covering
/// entries replaces them, a removal takes every entry it covers; an addition past the list's limits is dropped.
pub fn silence_list_after(list: &[String], changes: &[SilenceChange]) -> Vec<String> {
    let changes: Vec<_> = changes.iter().map(SilenceChange::to_ircu3).collect();
    ircu3_core::silence::update(list, &changes).list
}

/// Why ircu3 would not take `changes` to the SILENCE list `list` (a pseudo-user's, as the state has it) whole, or
/// `None` when it would: a mask that is empty or not one word (a space, a comma, CR, LF or NUL), or an addition the
/// list's limits would drop ([`ircu3_core::silence::update`]: 25 entries, `25 * 40` bytes; ircu2's
/// `ERR_SILELISTFULL`). ircu3 drops such an addition without a refusal, so the backend refuses the action instead.
/// With `uncapped` (a service member's pseudo-user from ircu3's rules version 3,
/// [`ircu3_core::rules::service_silence_uncapped`]) the list has no limits and only the masks are checked.
pub fn silence_refusal(
    list: &[String],
    changes: &[SilenceChange],
    uncapped: bool,
) -> Option<String> {
    if let Some(bad) = changes.iter().find(|c| {
        let mask = c.mask.strip_prefix('~').unwrap_or(&c.mask);
        mask.is_empty() || mask.contains([' ', ',', '\r', '\n', '\0'])
    }) {
        return Some(format!("invalid silence mask {:?}", bad.mask));
    }
    if uncapped {
        return None;
    }
    let changes: Vec<_> = changes.iter().map(SilenceChange::to_ircu3).collect();
    let full = ircu3_core::silence::update(list, &changes).full;
    (!full.is_empty()).then(|| {
        format!(
            "silence list full ({} entries, {} bytes): {}",
            ircu3_core::rules::MAX_SILENCE,
            ircu3_core::silence::MAX_SILENCE_LENGTH,
            full.join(" ")
        )
    })
}

/// What an [`Action::UserOpMode`] does to its user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UserOpMode {
    /// `+o`: makes a user who is no operator an operator of `class`, a class of the grant's `oper_classes`, or of
    /// the grant's default class (its first) when `None`. A user this member opered is re-classed; any other
    /// operator keeps the grant it has.
    Oper {
        /// The operator class; `None`: the grant's default.
        class: Option<String>,
    },
    /// `-o`: removes any operator status.
    Deoper,
    /// `+x`: hides the host of a user with an account.
    HideHost,
}

/// `text` with every CR, LF and NUL replaced by a space: none of them may appear inside one protocol line.
fn line_safe(text: String) -> String {
    if text.contains(['\r', '\n', '\0']) {
        text.replace(['\r', '\n', '\0'], " ")
    } else {
        text
    }
}

impl Action {
    /// The action with CR, LF and NUL replaced by spaces in every free-text field (message, topic and wallops texts;
    /// quit, part, kick, kill, G-line and jupe reasons; registration-check replies). Such a character would end the
    /// protocol line early and let the rest of the text pass as a line of its own, so the core applies this to every
    /// action a module submits, whatever the module checked itself.
    pub fn sanitised(self) -> Action {
        match self {
            Action::Quit { session, reason } => Action::Quit {
                session,
                reason: line_safe(reason),
            },
            Action::Message {
                source,
                target,
                kind,
                text,
            } => Action::Message {
                source,
                target,
                kind,
                text: line_safe(text),
            },
            Action::Part {
                session,
                channel,
                reason,
            } => Action::Part {
                session,
                channel,
                reason: line_safe(reason),
            },
            Action::Kick {
                source,
                channel,
                target,
                reason,
            } => Action::Kick {
                source,
                channel,
                target,
                reason: line_safe(reason),
            },
            Action::Topic {
                source,
                channel,
                text,
            } => Action::Topic {
                source,
                channel,
                text: line_safe(text),
            },
            Action::Kill {
                source,
                target,
                reason,
            } => Action::Kill {
                source,
                target,
                reason: line_safe(reason),
            },
            Action::Gline {
                source,
                mask,
                reason,
                expire_ms,
                lifetime_ms,
                active,
            } => Action::Gline {
                source,
                mask,
                reason: line_safe(reason),
                expire_ms,
                lifetime_ms,
                active,
            },
            Action::Jupe {
                source,
                server,
                reason,
                expire_ms,
            } => Action::Jupe {
                source,
                server,
                reason: line_safe(reason),
                expire_ms,
            },
            Action::Wallops { source, text } => Action::Wallops {
                source,
                text: line_safe(text),
            },
            Action::CheckReply { query, reply } => Action::CheckReply {
                query,
                reply: line_safe(reply),
            },
            Action::XQuery {
                target,
                routing,
                query,
            } => Action::XQuery {
                target,
                routing,
                query: line_safe(query),
            },
            other @ (Action::Introduce(_)
            | Action::Join { .. }
            | Action::BurstJoin { .. }
            | Action::Mode { .. }
            | Action::OpMode { .. }
            | Action::ClearMode { .. }
            | Action::GlineRemove { .. }
            | Action::Unjupe { .. }
            | Action::Invite { .. }
            | Action::AccountSet { .. }
            | Action::UserOpMode { .. }
            | Action::DirectedReply { .. }
            | Action::AccountLookup { .. }
            | Action::Silence { .. }) => other,
        }
    }

    /// The local scope (ircu3 scope string) this action requires, shared by the core and the fake mesh.
    ///
    /// `None` for `DirectedReply` (core only). Source validity (e.g. `Source::Server` is meaningless for actions with a
    /// `session` actor) and pseudo-user ownership are checked in the core.
    pub fn required_scope_name(&self) -> Option<&'static str> {
        match self {
            Action::Introduce(_)
            | Action::Quit { .. }
            | Action::Join { .. }
            | Action::Part { .. } => Some("pseudo"),
            Action::BurstJoin { .. } => Some("channel.burst"),
            Action::Message { source, target, .. } => match (source, target) {
                (_, MsgTarget::Broadcast) => Some("broadcast"),
                (Source::Pseudo(_) | Source::PseudoAct(_), _) => Some("pseudo"),
                (Source::Server, MsgTarget::User(_) | MsgTarget::Channel(_)) => {
                    Some("server.notice")
                }
            },
            Action::Mode { source, .. } => match source {
                Source::Pseudo(_) => Some("pseudo"),
                Source::PseudoAct(_) | Source::Server => Some("channel.mode"),
            },
            Action::Kick { source, .. } => match source {
                Source::Pseudo(_) => Some("pseudo"),
                Source::PseudoAct(_) | Source::Server => Some("channel.kick"),
            },
            Action::Topic { source, .. } => match source {
                Source::Pseudo(_) => Some("pseudo"),
                Source::PseudoAct(_) | Source::Server => Some("channel.topic"),
            },
            Action::Invite { source, .. } => match source {
                Source::Pseudo(_) => Some("pseudo"),
                Source::PseudoAct(_) | Source::Server => Some("channel.invite"),
            },
            Action::OpMode { .. } => Some("channel.opmode"),
            Action::ClearMode { .. } => Some("channel.clearmode"),
            Action::Kill { .. } => Some("user.kill"),
            Action::Gline { .. } | Action::GlineRemove { .. } => Some("gline"),
            Action::Jupe { .. } | Action::Unjupe { .. } => Some("jupe"),
            Action::Wallops { .. } => Some("wallops"),
            Action::AccountSet { .. } => Some("account.set"),
            Action::UserOpMode { .. } => Some("user.opmode"),
            Action::CheckReply { .. } => Some("query.answer"),
            Action::AccountLookup { .. } => Some("account.lookup"),
            Action::XQuery { .. } => Some("query.xquery"),
            // A server has no SILENCE list: the core refuses `Source::Server` before the scope.
            Action::Silence { .. } => Some("pseudo"),
            Action::DirectedReply { .. } => None,
        }
    }

    /// The action's kind as a short lower-case name (`kick`, `gline_remove`, ...), for metrics and logs.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Action::Introduce(_) => "introduce",
            Action::Quit { .. } => "quit",
            Action::Message { .. } => "message",
            Action::Join { .. } => "join",
            Action::BurstJoin { .. } => "burst_join",
            Action::Part { .. } => "part",
            Action::Mode { .. } => "mode",
            Action::OpMode { .. } => "opmode",
            Action::ClearMode { .. } => "clearmode",
            Action::Kick { .. } => "kick",
            Action::Topic { .. } => "topic",
            Action::Kill { .. } => "kill",
            Action::Gline { .. } => "gline",
            Action::GlineRemove { .. } => "gline_remove",
            Action::Jupe { .. } => "jupe",
            Action::Unjupe { .. } => "unjupe",
            Action::Invite { .. } => "invite",
            Action::Wallops { .. } => "wallops",
            Action::AccountSet { .. } => "account_set",
            Action::UserOpMode { .. } => "user_opmode",
            Action::CheckReply { .. } => "check_reply",
            Action::DirectedReply { .. } => "directed_reply",
            Action::AccountLookup { .. } => "account_lookup",
            Action::XQuery { .. } => "xquery",
            Action::Silence { .. } => "silence",
        }
    }

    /// Scopes required in addition to `required_scope_name`: `channel.register` when a `Mode` (from either source) or
    /// an `OpMode` sets or clears `R`; a pseudo-sourced `Mode` touching `R` also needs `channel.mode` (as ircu3
    /// checks it: `channel.register`, then `channel.mode`). An `Introduce` of a user logged in to an account needs
    /// `account.set`.
    pub fn extra_scope_names(&self) -> Vec<&'static str> {
        match self {
            Action::Introduce(PseudoSpec {
                account: Some(_), ..
            }) => vec!["account.set"],
            Action::Mode {
                source: Source::Pseudo(_),
                modes,
                ..
            } if modes.contains('R') => vec!["channel.register", "channel.mode"],
            Action::Mode { modes, .. } | Action::OpMode { modes, .. } if modes.contains('R') => {
                vec!["channel.register"]
            }
            Action::BurstJoin { ts, modes, .. } => {
                let mut extra = Vec::new();
                if ts.is_some() {
                    extra.push("channel.burst.ts");
                }
                if modes.contains('R') {
                    extra.push("channel.register");
                }
                extra
            }
            _ => Vec::new(),
        }
    }
}

/// The form of a G-line mask, as [`gline_mask_kind`] classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlineMaskKind {
    /// `user@host`, the host a name or a wildcard pattern.
    UserHost,
    /// `user@ip` or `user@ip/bits`: an IPv4 or IPv6 address, optionally with a prefix length.
    UserIp,
    /// `$R<realname>`: matches users by real name.
    Realname,
    /// `#channel`: a BADCHAN G-line, keeping users out of matching channels.
    Channel,
}

/// Classifies a G-line mask, or `None` when it is none of the accepted forms.
///
/// - `#name` (non-empty name without spaces or commas) is [`GlineMaskKind::Channel`];
/// - `$R` followed by a non-empty pattern is [`GlineMaskKind::Realname`];
/// - `user@host` with a non-empty user and host, no spaces and no `!` is [`GlineMaskKind::UserIp`] when the host is
///   an IP address or `address/bits` (bits within the address length), else [`GlineMaskKind::UserHost`].
pub fn gline_mask_kind(mask: &str) -> Option<GlineMaskKind> {
    if let Some(name) = mask.strip_prefix('#') {
        let valid = !name.is_empty() && !name.contains([' ', ',']);
        return valid.then_some(GlineMaskKind::Channel);
    }
    if let Some(pattern) = mask.strip_prefix("$R") {
        return (!pattern.is_empty()).then_some(GlineMaskKind::Realname);
    }
    if mask.contains([' ', '!']) {
        return None;
    }
    let (user, host) = mask.rsplit_once('@')?;
    if user.is_empty() || host.is_empty() {
        return None;
    }
    Some(if is_ip_mask(host) {
        GlineMaskKind::UserIp
    } else {
        GlineMaskKind::UserHost
    })
}

/// Whether `host` is an IP address, or `address/bits` with `bits` no longer than the address.
fn is_ip_mask(host: &str) -> bool {
    let (addr, bits) = match host.split_once('/') {
        Some((addr, bits)) => (addr, Some(bits)),
        None => (host, None),
    };
    let Ok(addr) = addr.parse::<std::net::IpAddr>() else {
        return false;
    };
    let max = if addr.is_ipv4() { 32 } else { 128 };
    bits.is_none_or(|b| b.parse::<u8>().is_ok_and(|b| b <= max))
}

/// Mesh-assigned id of an inbound message.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct MessageId(pub u64);

/// Mesh-assigned id of an inbound query.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct QueryId(pub u64);

/// `Confirmed` = ircu3-service `Confirmed` for log submissions (the event reached another node), or immediate success
/// for off-log server messages (`send_as_server` has no request id). `Refused` = a `SubmitError` or an async
/// `Refused`. `TimedOut` = neither within 10 s. Truth is always the live state: apply may still void an accepted act, and a later
/// rewind may undo its effect.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Outcome {
    /// The act was confirmed.
    Confirmed,
    /// The act was refused, with the reason.
    ///
    /// Contract: an `Introduce` refused for a nick collision must carry a reason containing the word "nick" (any
    /// case). The core fails the module on any refused introduction and names the nick in its error when the reason
    /// does; the ircu3 adapter must keep "nick" in its collision refusal reasons, or map them to a reason containing it.
    Refused(String),
    /// No confirmation or refusal within 10 s.
    TimedOut,
}

/// Where an inbound message was addressed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InboundTarget {
    /// A message to one of our pseudo-users.
    Pseudo(SessionId),
    /// A stealth `name@member` message; `name` as written by the sender.
    Stealth(String),
    /// A channel message seen by one of our pseudo-users on that channel.
    Channel(String),
}

/// A message received from the network.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InboundMessage {
    /// Message id (answered by `Action::DirectedReply` for stealth messages).
    pub id: MessageId,
    /// Sender session.
    pub from: SessionId,
    /// Sender nick.
    pub from_nick: String,
    /// Sender account, if logged in.
    pub from_account: Option<String>,
    /// `true` for `name@member` messages.
    pub secure: bool,
    /// Where the message was addressed.
    pub target: InboundTarget,
    /// Message kind.
    pub kind: MsgKind,
    /// Message text.
    pub text: String,
    /// The receiving module's own users the message reached: its pseudo-user or the pool user addressed, or those of
    /// them on the channel (filled in by the core for each module it delivers to; empty from the mesh).
    #[serde(default)]
    pub seen_by: Vec<SessionId>,
}

/// A query routed to RustWorld, answered by `Action::CheckReply`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InboundQuery {
    /// Query id.
    pub id: QueryId,
    /// The origin that asked.
    pub from: OriginId,
    /// What is asked.
    pub kind: QueryKind,
}

/// What an inbound query asks. Only registration checks are carried. SASL (`sasl.answer`) is not supported: the
/// adapter refuses to start if the grant has `sasl.answer`, so ircu3 never routes SASL to RustWorld.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QueryKind {
    /// A registration check line.
    Check {
        /// Client key.
        key: u64,
        /// The check line.
        query: String,
    },
    /// The registration check for a client ended.
    CheckDone {
        /// Client key.
        key: u64,
        /// Whether the client was disconnected.
        disconnect: bool,
    },
}

/// An update from the mesh backend to the core.
#[derive(Debug, Clone)]
pub enum MeshUpdate {
    /// ircu3-service `Event::Ready` (can act). The backend follows it at once with a `Snapshot` of the current live
    /// state, so the core always (re)seeds from a complete state.
    Linked,
    /// Mesh link lost; pseudo-users are gone network-wide.
    Lost {
        /// Why the link was lost.
        reason: String,
    },
    /// The live state changed. `hints`: ircu3 events inserted since the previous update, in order. `full`: the
    /// state may differ by more than `hints` (rewind, released stall, loaded log).
    Live {
        /// The new live state.
        state: std::sync::Arc<State>,
        /// The ircu3 events inserted since the previous update, in order. With `full == false` the state moved from
        /// the previous one exactly by applying these at the end (an event may still have been refused by apply).
        hints: Vec<Event>,
        /// The state may differ from the previous one by more than `hints`: a rewind (an event arrived out of stamp
        /// order and history was replayed), a released stall, or a loaded log. Consumers swap in the state silently.
        full: bool,
        /// The latest final frontier the backend has seen (every event at or below it is final). Diagnostic only.
        frontier: Option<Stamp>,
    },
    /// The live state as a whole (the seed right after `Linked`): consumers resync.
    Snapshot {
        /// The live state.
        state: std::sync::Arc<State>,
    },
    /// An inbound message.
    Message(InboundMessage),
    /// An inbound query.
    Query(InboundQuery),
    /// The outcome of a submitted action.
    Outcome {
        /// The action.
        id: ActionId,
        /// Its outcome.
        outcome: Outcome,
    },
    /// ircu3-service `Event::Warning`: logged at WARN `rustworld::mesh`.
    Warning(String),
    /// An answer to an [`Action::AccountLookup`] or [`Action::XQuery`] submitted as `id` (after its `Confirmed`).
    Answer {
        /// The action asked.
        id: ActionId,
        /// The answer.
        answer: Answer,
    },
}

/// A command from the core to the mesh backend.
#[derive(Debug)]
pub enum MeshCommand {
    /// Submit an action; its outcome arrives as `MeshUpdate::Outcome`.
    Submit {
        /// Action id.
        id: ActionId,
        /// The action.
        action: Action,
    },
    /// A fresh pseudo-user SessionId from the backend (ircu3: `ServiceCore::new_session`).
    NewSession {
        /// Where the backend sends the new session id.
        reply: tokio::sync::oneshot::Sender<SessionId>,
    },
    /// Close the [`Action::XQuery`] submitted as `id` (ircu3 `xquery_done`): later reply lines are dropped. Unknown
    /// or closed ids are ignored.
    XQueryDone {
        /// The query.
        id: ActionId,
    },
    /// Shut the backend down.
    Shutdown {
        /// Shutdown reason.
        reason: String,
    },
}

/// The two channel ends a backend gives the core. The backend runs on its own task.
///
/// Both channels have capacity `MESH_CHANNEL_CAPACITY` (4096).
pub struct MeshHandle {
    /// Updates from the backend.
    pub updates: tokio::sync::mpsc::Receiver<MeshUpdate>,
    /// Commands to the backend.
    pub commands: tokio::sync::mpsc::Sender<MeshCommand>,
    /// This member's server name.
    pub member_name: String,
    /// This member's server id.
    pub member_id: ServerId,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn s(n: u128) -> SessionId {
        SessionId(n)
    }

    #[test]
    fn ip_text_is_the_ip_or_the_default() {
        let mut spec = PseudoSpec {
            tls: true,
            session: s(1),
            nick: "n".into(),
            ident: "i".into(),
            host: "h".into(),
            realname: "r".into(),
            umodes: String::new(),
            ip: None,
            account: None,
        };
        assert_eq!(spec.ip_text(), DEFAULT_PSEUDO_IP);
        assert_eq!(spec.ip_text(), "127.0.0.1");
        spec.ip = Some("2001:db8::7".parse().unwrap());
        assert_eq!(spec.ip_text(), "2001:db8::7");
    }

    /// A spec handed over by a RustWorld from before `tls` reads as connected over TLS.
    #[test]
    fn a_spec_handed_over_without_tls_reads_as_tls() {
        let spec = PseudoSpec {
            tls: false,
            session: s(1),
            nick: "n".into(),
            ident: "i".into(),
            host: "h".into(),
            realname: "r".into(),
            umodes: String::new(),
            ip: None,
            account: None,
        };
        let mut json = serde_json::to_value(&spec).unwrap();
        assert_eq!(
            json.as_object_mut().unwrap().remove("tls"),
            Some(false.into())
        );
        let read: PseudoSpec = serde_json::from_value(json).unwrap();
        assert_eq!(read, PseudoSpec { tls: true, ..spec });
    }

    /// Text with every character `sanitised` replaces.
    const DIRTY: &str = "a\rb\nc\0d";
    const CLEAN: &str = "a b c d";

    /// Every action with a free-text field, built with `text` there, paired with the same action built with `clean`.
    fn texts(text: &str) -> Vec<Action> {
        let t = || text.to_owned();
        vec![
            Action::Quit {
                session: s(1),
                reason: t(),
            },
            Action::Message {
                source: Source::Server,
                target: MsgTarget::Channel("#c".into()),
                kind: MsgKind::Privmsg,
                text: t(),
            },
            Action::Part {
                session: s(1),
                channel: "#c".into(),
                reason: t(),
            },
            Action::Kick {
                source: Source::Server,
                channel: "#c".into(),
                target: s(2),
                reason: t(),
            },
            Action::Topic {
                source: Source::Server,
                channel: "#c".into(),
                text: t(),
            },
            Action::Kill {
                source: Source::Server,
                target: s(2),
                reason: t(),
            },
            Action::Gline {
                source: Source::Server,
                mask: "*@h".into(),
                reason: t(),
                expire_ms: 1,
                lifetime_ms: None,
                active: Some(true),
            },
            Action::Jupe {
                source: Source::Server,
                server: "j.example".into(),
                reason: t(),
                expire_ms: 1,
            },
            Action::Wallops {
                source: Source::Server,
                text: t(),
            },
            Action::CheckReply {
                query: QueryId(1),
                reply: t(),
            },
        ]
    }

    #[test]
    fn sanitised_replaces_cr_lf_and_nul_in_every_free_text_field() {
        for (dirty, clean) in texts(DIRTY).into_iter().zip(texts(CLEAN)) {
            assert_eq!(dirty.sanitised(), clean);
        }
    }

    #[test]
    fn sanitised_keeps_clean_text_and_other_actions() {
        for clean in texts("plain text \u{e9} | ok") {
            assert_eq!(clean.clone().sanitised(), clean);
        }
        for (action, _) in all_simple() {
            assert_eq!(action.clone().sanitised(), action);
        }
    }

    fn msg(source: Source, target: MsgTarget) -> Action {
        Action::Message {
            source,
            target,
            kind: MsgKind::Notice,
            text: "hi".into(),
        }
    }

    fn mode(source: Source, modes: &str) -> Action {
        Action::Mode {
            source,
            channel: "#c".into(),
            modes: modes.into(),
            args: vec![],
        }
    }

    fn opmode(modes: &str) -> Action {
        Action::OpMode {
            source: Source::Server,
            channel: "#c".into(),
            modes: modes.into(),
            args: vec![],
        }
    }

    fn all_simple() -> Vec<(Action, Option<&'static str>)> {
        vec![
            (
                Action::Introduce(PseudoSpec {
                    tls: true,
                    session: s(1),
                    nick: "X".into(),
                    ident: "x".into(),
                    host: "h".into(),
                    realname: "r".into(),
                    umodes: "+ik".into(),
                    ip: None,
                    account: None,
                }),
                Some("pseudo"),
            ),
            (
                Action::Quit {
                    session: s(1),
                    reason: "bye".into(),
                },
                Some("pseudo"),
            ),
            (
                Action::Join {
                    session: s(1),
                    channel: "#c".into(),
                },
                Some("pseudo"),
            ),
            (
                Action::Part {
                    session: s(1),
                    channel: "#c".into(),
                    reason: "r".into(),
                },
                Some("pseudo"),
            ),
            (
                Action::Kick {
                    source: Source::Pseudo(s(1)),
                    channel: "#c".into(),
                    target: s(2),
                    reason: "r".into(),
                },
                Some("pseudo"),
            ),
            (
                Action::Topic {
                    source: Source::Pseudo(s(1)),
                    channel: "#c".into(),
                    text: "t".into(),
                },
                Some("pseudo"),
            ),
            (opmode("+o"), Some("channel.opmode")),
            (
                Action::ClearMode {
                    source: Source::Server,
                    channel: "#c".into(),
                    modes: "ob".into(),
                },
                Some("channel.clearmode"),
            ),
            (
                Action::Kill {
                    source: Source::Pseudo(s(1)),
                    target: s(2),
                    reason: "r".into(),
                },
                Some("user.kill"),
            ),
            (
                Action::Gline {
                    source: Source::Pseudo(s(1)),
                    mask: "*@h".into(),
                    reason: "r".into(),
                    expire_ms: 1000,
                    lifetime_ms: None,
                    active: Some(true),
                },
                Some("gline"),
            ),
            (
                Action::GlineRemove {
                    source: Source::Pseudo(s(1)),
                    mask: "*@h".into(),
                },
                Some("gline"),
            ),
            (
                Action::Jupe {
                    source: Source::Pseudo(s(1)),
                    server: "evil.example".into(),
                    reason: "r".into(),
                    expire_ms: 1000,
                },
                Some("jupe"),
            ),
            (
                Action::Unjupe {
                    source: Source::Pseudo(s(1)),
                    server: "evil.example".into(),
                },
                Some("jupe"),
            ),
            (
                Action::Invite {
                    source: Source::Pseudo(s(1)),
                    channel: "#c".into(),
                    target: s(2),
                },
                Some("pseudo"),
            ),
            (
                Action::Wallops {
                    source: Source::Server,
                    text: "w".into(),
                },
                Some("wallops"),
            ),
            (
                Action::AccountSet {
                    target: s(2),
                    account: "acc".into(),
                    id: 7,
                    flags: 0,
                },
                Some("account.set"),
            ),
            (
                Action::CheckReply {
                    query: QueryId(3),
                    reply: "OK".into(),
                },
                Some("query.answer"),
            ),
            (
                Action::DirectedReply {
                    message: MessageId(4),
                    known: false,
                },
                None,
            ),
            (
                Action::UserOpMode {
                    target: s(2),
                    mode: UserOpMode::Oper { class: None },
                },
                Some("user.opmode"),
            ),
            (
                Action::UserOpMode {
                    target: s(2),
                    mode: UserOpMode::Oper {
                        class: Some("netadmin".into()),
                    },
                },
                Some("user.opmode"),
            ),
            (
                Action::UserOpMode {
                    target: s(2),
                    mode: UserOpMode::Deoper,
                },
                Some("user.opmode"),
            ),
            (
                Action::UserOpMode {
                    target: s(2),
                    mode: UserOpMode::HideHost,
                },
                Some("user.opmode"),
            ),
            (
                Action::Silence {
                    source: Source::Pseudo(s(1)),
                    changes: vec![SilenceChange::add("*!*@h")],
                },
                Some("pseudo"),
            ),
            (
                Action::Silence {
                    source: Source::PseudoAct(s(1)),
                    changes: vec![SilenceChange::remove("*!*@h")],
                },
                Some("pseudo"),
            ),
        ]
    }

    #[test]
    fn user_opmode_needs_no_extra_scope_and_is_unchanged_by_sanitising() {
        for mode in [
            UserOpMode::Oper { class: None },
            UserOpMode::Oper {
                class: Some("netadmin".into()),
            },
            UserOpMode::Deoper,
            UserOpMode::HideHost,
        ] {
            let action = Action::UserOpMode { target: s(2), mode };
            assert!(action.extra_scope_names().is_empty());
            assert_eq!(action.clone().sanitised(), action);
        }
    }

    #[test]
    fn required_scope_simple_variants() {
        for (action, want) in all_simple() {
            assert_eq!(action.required_scope_name(), want, "{action:?}");
        }
    }

    #[test]
    fn required_scope_message_all_combinations() {
        let p = Source::Pseudo(s(1));
        assert_eq!(
            msg(p.clone(), MsgTarget::User(s(2))).required_scope_name(),
            Some("pseudo")
        );
        assert_eq!(
            msg(p.clone(), MsgTarget::Channel("#c".into())).required_scope_name(),
            Some("pseudo")
        );
        assert_eq!(
            msg(p, MsgTarget::Broadcast).required_scope_name(),
            Some("broadcast")
        );
        assert_eq!(
            msg(Source::Server, MsgTarget::User(s(2))).required_scope_name(),
            Some("server.notice")
        );
        assert_eq!(
            msg(Source::Server, MsgTarget::Broadcast).required_scope_name(),
            Some("broadcast")
        );
        assert_eq!(
            msg(Source::Server, MsgTarget::Channel("#c".into())).required_scope_name(),
            Some("server.notice")
        );
    }

    #[test]
    fn required_scope_server_kick_topic_kill_gline() {
        let kick = |source| Action::Kick {
            source,
            channel: "#c".into(),
            target: s(2),
            reason: "r".into(),
        };
        let topic = |source| Action::Topic {
            source,
            channel: "#c".into(),
            text: "t".into(),
        };
        let kill = |source| Action::Kill {
            source,
            target: s(2),
            reason: "r".into(),
        };
        let gline = |source| Action::Gline {
            source,
            mask: "*@h".into(),
            reason: "r".into(),
            expire_ms: 1000,
            lifetime_ms: Some(2000),
            active: None,
        };
        assert_eq!(
            kick(Source::Server).required_scope_name(),
            Some("channel.kick")
        );
        assert_eq!(
            topic(Source::Server).required_scope_name(),
            Some("channel.topic")
        );
        assert_eq!(
            kill(Source::Server).required_scope_name(),
            Some("user.kill")
        );
        assert_eq!(gline(Source::Server).required_scope_name(), Some("gline"));
        let p = Source::Pseudo(s(1));
        assert_eq!(kick(p.clone()).required_scope_name(), Some("pseudo"));
        assert_eq!(topic(p.clone()).required_scope_name(), Some("pseudo"));
        assert_eq!(kill(p.clone()).required_scope_name(), Some("user.kill"));
        assert_eq!(gline(p).required_scope_name(), Some("gline"));
        // On the grant's authority, a pseudo-user needs what the server needs.
        let g = Source::PseudoAct(s(1));
        assert_eq!(kick(g.clone()).required_scope_name(), Some("channel.kick"));
        assert_eq!(
            topic(g.clone()).required_scope_name(),
            Some("channel.topic")
        );
        assert_eq!(kill(g.clone()).required_scope_name(), Some("user.kill"));
        assert_eq!(gline(g).required_scope_name(), Some("gline"));
    }

    #[test]
    fn a_pseudo_act_needs_the_servers_scope_and_its_messages_the_pseudo_users() {
        let g = Source::PseudoAct(s(1));
        let mode = Action::Mode {
            source: g.clone(),
            channel: "#c".into(),
            modes: "+m".into(),
            args: vec![],
        };
        assert_eq!(mode.required_scope_name(), Some("channel.mode"));
        let invite = Action::Invite {
            source: g.clone(),
            channel: "#c".into(),
            target: s(2),
        };
        assert_eq!(invite.required_scope_name(), Some("channel.invite"));
        assert_eq!(
            msg(g.clone(), MsgTarget::User(s(2))).required_scope_name(),
            Some("pseudo")
        );
        assert_eq!(g.session(), Some(s(1)));
        assert_eq!(Source::Server.session(), None);
    }

    #[test]
    fn required_scope_new_actions_both_sources() {
        let gline_remove = |source| Action::GlineRemove {
            source,
            mask: "*@h".into(),
        };
        let jupe = |source| Action::Jupe {
            source,
            server: "evil.example".into(),
            reason: "r".into(),
            expire_ms: 1000,
        };
        let unjupe = |source| Action::Unjupe {
            source,
            server: "evil.example".into(),
        };
        let invite = |source| Action::Invite {
            source,
            channel: "#c".into(),
            target: s(2),
        };
        for source in [Source::Server, Source::Pseudo(s(1))] {
            assert_eq!(
                gline_remove(source.clone()).required_scope_name(),
                Some("gline")
            );
            assert_eq!(jupe(source.clone()).required_scope_name(), Some("jupe"));
            assert_eq!(unjupe(source).required_scope_name(), Some("jupe"));
        }
        assert_eq!(
            invite(Source::Server).required_scope_name(),
            Some("channel.invite")
        );
        assert_eq!(
            invite(Source::Pseudo(s(1))).required_scope_name(),
            Some("pseudo")
        );
    }

    #[test]
    fn silence_changes_add_and_remove() {
        assert_eq!(
            SilenceChange::add("*!*@h"),
            SilenceChange {
                mask: "*!*@h".into(),
                on: true
            }
        );
        assert_eq!(
            SilenceChange::remove("*!*@h"),
            SilenceChange {
                mask: "*!*@h".into(),
                on: false
            }
        );
        let silence = Action::Silence {
            source: Source::Pseudo(s(1)),
            changes: vec![],
        };
        assert_eq!(silence.kind_name(), "silence");
    }

    fn list(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("*!*@h{i}.example")).collect()
    }

    /// ircu3 applies a pseudo-user's SILENCE as a local user's: past 25 entries an addition is dropped
    /// (`ERR_SILELISTFULL`). The refusal names the masks it would drop.
    #[test]
    fn a_silence_past_the_cap_is_refused() {
        assert_eq!(
            silence_refusal(&list(24), &[SilenceChange::add("*!*@new")], false),
            None
        );
        let why = silence_refusal(&list(25), &[SilenceChange::add("*!*@new")], false).unwrap();
        assert!(why.contains("silence list full"), "{why}");
        assert!(why.contains("*!*@new"), "{why}");
        // A removal frees a place for an addition after it.
        assert_eq!(
            silence_refusal(
                &list(25),
                &[
                    SilenceChange::remove("*!*@h0.example"),
                    SilenceChange::add("*!*@new")
                ],
                false
            ),
            None
        );
        // Removals and an addition an entry covers drop nothing.
        assert_eq!(
            silence_refusal(&list(25), &[SilenceChange::remove("*!*@gone")], false),
            None
        );
        assert_eq!(
            silence_refusal(&list(25), &[SilenceChange::add("*!*@h3.example")], false),
            None
        );
    }

    /// From ircu3's rules version 3 a service member's pseudo-user has no cap: nothing is refused for its size,
    /// while a bad mask still is.
    #[test]
    fn an_uncapped_silence_is_refused_only_for_a_bad_mask() {
        assert_eq!(
            silence_refusal(&list(25), &[SilenceChange::add("*!*@new")], true),
            None
        );
        assert!(silence_refusal(&list(25), &[SilenceChange::add("a b@h")], true).is_some());
    }

    #[test]
    fn a_silence_list_changes_as_ircu3_applies_it() {
        let one = vec!["*!~*@h".to_owned()];
        assert_eq!(
            silence_list_after(&one, &[SilenceChange::add("*!*@h")]),
            ["*!*@h"]
        );
        assert_eq!(
            silence_list_after(&one, &[SilenceChange::add("*!~*@h")]),
            one
        );
        assert_eq!(
            silence_list_after(&["*!*@h".to_owned()], &[SilenceChange::add("*!~*@h")]),
            ["*!*@h"]
        );
        assert!(silence_list_after(&one, &[SilenceChange::remove("*!*@*")]).is_empty());
        assert_eq!(
            silence_list_after(&list(25), &[SilenceChange::add("*!*@x")]),
            list(25)
        );
    }

    /// The byte budget (`MAXSILES * AVBANLEN`) counts too.
    #[test]
    fn a_silence_past_the_byte_budget_is_refused() {
        let long: Vec<String> = (0..9)
            .map(|i| format!("*!*@{i}{}", "x".repeat(100)))
            .collect();
        assert!(
            silence_refusal(
                &long,
                &[SilenceChange::add(&format!("*!*@{}", "y".repeat(100)))],
                false
            )
            .is_some()
        );
    }

    /// A mask goes onto one P10 line, its masks split on commas: an empty one, or one with a space, a comma or a
    /// line-ending character, is refused.
    #[test]
    fn a_silence_mask_must_be_one_word() {
        for bad in ["", "a b@h", "a,b@h", "a\rb@h", "a\nb@h", "a\0b@h", "~"] {
            let why = silence_refusal(&[], &[SilenceChange::add(bad)], false).unwrap();
            assert!(why.contains("invalid silence mask"), "{bad:?}: {why}");
            assert!(silence_refusal(&[], &[SilenceChange::remove(bad)], false).is_some());
        }
        assert_eq!(
            silence_refusal(&[], &[SilenceChange::add("~*!*@h")], false),
            None
        );
    }

    #[test]
    fn gline_mask_kinds() {
        let cases = [
            ("*@bad.host", Some(GlineMaskKind::UserHost)),
            ("user@host.example", Some(GlineMaskKind::UserHost)),
            ("~u*@*.example", Some(GlineMaskKind::UserHost)),
            ("*@10.0.0.1", Some(GlineMaskKind::UserIp)),
            ("*@10.0.0.0/8", Some(GlineMaskKind::UserIp)),
            ("u@2001:db8::1", Some(GlineMaskKind::UserIp)),
            ("u@2001:db8::/32", Some(GlineMaskKind::UserIp)),
            ("$Rspam*bot", Some(GlineMaskKind::Realname)),
            ("#badchan", Some(GlineMaskKind::Channel)),
            ("#bad*", Some(GlineMaskKind::Channel)),
            ("foo", None),
            ("@host", None),
            ("user@", None),
            ("#", None),
            ("$R", None),
            ("a b@c", None),
            ("", None),
            ("#a b", None),
            ("#a,b", None),
            ("n!u@h", None),
            ("u@h st", None),
            ("$Xfoo", None),
        ];
        for (mask, want) in cases {
            assert_eq!(gline_mask_kind(mask), want, "{mask:?}");
        }
    }

    #[test]
    fn required_scope_mode_both_sources() {
        assert_eq!(
            mode(Source::Pseudo(s(1)), "+o").required_scope_name(),
            Some("pseudo")
        );
        assert_eq!(
            mode(Source::Server, "+o").required_scope_name(),
            Some("channel.mode")
        );
    }

    #[test]
    fn extra_scope_register_on_r() {
        assert_eq!(
            mode(Source::Server, "+R").extra_scope_names(),
            vec!["channel.register"]
        );
        assert_eq!(
            mode(Source::Server, "+o-R").extra_scope_names(),
            vec!["channel.register"]
        );
        assert_eq!(opmode("+R").extra_scope_names(), vec!["channel.register"]);
        assert_eq!(opmode("-R").extra_scope_names(), vec!["channel.register"]);
        assert_eq!(
            mode(Source::Pseudo(s(1)), "+R").extra_scope_names(),
            vec!["channel.register", "channel.mode"]
        );
        assert_eq!(
            mode(Source::Pseudo(s(1)), "-R").extra_scope_names(),
            vec!["channel.register", "channel.mode"]
        );
        assert_eq!(
            mode(Source::Pseudo(s(1)), "+o-R").extra_scope_names(),
            vec!["channel.register", "channel.mode"]
        );
    }

    #[test]
    fn extra_scope_account_set_on_an_introduce_with_an_account() {
        let spec = |account: Option<&str>| {
            Action::Introduce(PseudoSpec {
                tls: true,
                session: s(1),
                nick: "N".into(),
                ident: "n".into(),
                host: "h".into(),
                realname: "r".into(),
                umodes: "+i".into(),
                ip: None,
                account: account.map(str::to_owned),
            })
        };
        assert_eq!(spec(Some("acct")).extra_scope_names(), vec!["account.set"]);
        assert!(spec(None).extra_scope_names().is_empty());
    }

    #[test]
    fn extra_scope_empty_without_r() {
        assert!(mode(Source::Server, "+nt").extra_scope_names().is_empty());
        assert!(opmode("+o").extra_scope_names().is_empty());
        assert!(
            mode(Source::Pseudo(s(1)), "+nt")
                .extra_scope_names()
                .is_empty()
        );
        for (action, _) in all_simple() {
            if !matches!(action, Action::OpMode { .. }) {
                assert!(action.extra_scope_names().is_empty(), "{action:?}");
            }
        }
    }

    #[test]
    fn action_json_round_trip() {
        let mut actions: Vec<Action> = all_simple().into_iter().map(|(a, _)| a).collect();
        actions.push(msg(Source::Pseudo(s(9)), MsgTarget::Channel("#c".into())));
        actions.push(msg(Source::Server, MsgTarget::Broadcast));
        actions.push(mode(Source::Server, "+R"));
        actions.push(Action::Kill {
            source: Source::Server,
            target: s(2),
            reason: "r".into(),
        });
        actions.push(Action::Gline {
            source: Source::Server,
            mask: "$Rbot".into(),
            reason: "r".into(),
            expire_ms: 5,
            lifetime_ms: Some(10),
            active: Some(false),
        });
        actions.push(Action::GlineRemove {
            source: Source::Server,
            mask: "#bad".into(),
        });
        actions.push(Action::Jupe {
            source: Source::Server,
            server: "evil.example".into(),
            reason: "r".into(),
            expire_ms: 5,
        });
        actions.push(Action::Unjupe {
            source: Source::Server,
            server: "evil.example".into(),
        });
        actions.push(Action::Invite {
            source: Source::Server,
            channel: "#c".into(),
            target: s(3),
        });
        actions.push(Action::Silence {
            source: Source::Pseudo(s(1)),
            changes: vec![
                SilenceChange::add("*!~*@2001:db8::/64"),
                SilenceChange::remove("*!*@h"),
            ],
        });
        for action in actions {
            let json = serde_json::to_string(&action).unwrap();
            let back: Action = serde_json::from_str(&json).unwrap();
            assert_eq!(back, action, "{json}");
        }
    }

    #[test]
    fn inbound_message_json_round_trip() {
        for target in [
            InboundTarget::Pseudo(s(1)),
            InboundTarget::Stealth("Debug".into()),
            InboundTarget::Channel("#c".into()),
        ] {
            let m = InboundMessage {
                id: MessageId(5),
                from: s(u128::MAX),
                from_nick: "nick".into(),
                from_account: Some("acc".into()),
                secure: matches!(target, InboundTarget::Stealth(_)),
                target,
                kind: MsgKind::Privmsg,
                text: "hello".into(),
                seen_by: Vec::new(),
            };
            let json = serde_json::to_string(&m).unwrap();
            let back: InboundMessage = serde_json::from_str(&json).unwrap();
            assert_eq!(back, m, "{json}");
        }
    }
}
