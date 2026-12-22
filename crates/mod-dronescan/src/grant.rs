//! What an instance needs in the network's grant beyond its presence and scopes: why it needs each scope, and room
//! for its spy clients ([`NetworkNeeds`], shown by `rustworld grant`).
//!
//! The spy clients are pool users: `extra_pseudo_users` is `max_spy_clients` plus one, the one for a spy coming back
//! (a personal quit's return, a kill's replacement) while the core still counts the user it replaces (the pool's
//! count is conservative: a user on its way may briefly be counted twice). Their nicks come from the spy client table,
//! with GNUWorld's 1-99 suffix on a collision, so any nick; their user modes are GNUWorld's default, `+i` (a spy
//! stored with other modes is refused by the network unless its grant allows them).

use rustworld_core::Scope;
use rustworld_core::grant::NetworkNeeds;

use crate::config::Config;

/// Why the module needs each scope it asks for.
pub(crate) const SCOPE_NOTES: [(Scope, &str); 12] = [
    (
        Scope::Pseudo,
        "its pseudo-user: the console channel's log lines and the command replies; its spy clients",
    ),
    (
        Scope::ServerNotice,
        "the console channel's log lines as server notices while the pseudo-user is off the network",
    ),
    (
        Scope::ChannelMode,
        "+o for IRC operators joining the console channel",
    ),
    (Scope::ChannelTopic, "the console channel's topic"),
    (Scope::ChannelInvite, "INVITE to the console channel"),
    (
        Scope::Gline,
        "G-lines from the G-line queue: on join-flooding IPs (with jc_gline_enable) and by spam rules' GLINE actions",
    ),
    (Scope::UserKill, "spam rules' KILL actions"),
    (
        Scope::ChannelBurst,
        "also the joinasservice monitored channels, opped",
    ),
    (
        Scope::ChannelJoin,
        "spy clients join forcejoin monitored channels past their bans, +i, +k, +l and +r",
    ),
    (
        Scope::AccountSet,
        "spy clients stored with an account are logged in to it",
    ),
    (
        Scope::AccountLookup,
        "users dronescan-import left pending, nobody logged in to their account: its ID from the policy backend",
    ),
    (
        Scope::QueryXquery,
        "users dronescan-import left pending, nobody logged in to their account: its ID from the channel service (XQUERY ISUSER)",
    ),
];

/// The network needs of an instance with `config`.
pub fn network_needs(config: &Config) -> NetworkNeeds {
    NetworkNeeds {
        scope_notes: SCOPE_NOTES
            .iter()
            .map(|(scope, note)| (*scope, (*note).to_owned()))
            .collect(),
        extra_pseudo_users: config.max_spy_clients.saturating_add(1),
        extra_nicks: vec!["*".to_owned()],
        extra_umodes: "+i".to_owned(),
        extra_note: "spy clients".to_owned(),
        ..NetworkNeeds::default()
    }
}
