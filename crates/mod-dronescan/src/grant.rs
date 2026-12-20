//! What an instance needs in the network's grant beyond its presence and scopes: why it needs each scope
//! ([`NetworkNeeds`], shown by `rustworld grant`).

use rustworld_core::Scope;
use rustworld_core::grant::NetworkNeeds;

/// Why the module needs each scope it asks for.
pub(crate) const SCOPE_NOTES: [(Scope, &str); 7] = [
    (
        Scope::Pseudo,
        "its pseudo-user: the console channel's log lines and the command replies",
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
        "its pseudo-user burst-joins the joinasservice monitored channels opped",
    ),
];

/// The network needs of an instance.
pub fn network_needs() -> NetworkNeeds {
    NetworkNeeds {
        scope_notes: SCOPE_NOTES
            .iter()
            .map(|(scope, note)| (*scope, (*note).to_owned()))
            .collect(),
        ..NetworkNeeds::default()
    }
}
