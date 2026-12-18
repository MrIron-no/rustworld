//! Answers to the actions that ask the network something: [`Action::AccountLookup`] and [`Action::XQuery`].
//!
//! [`Action::AccountLookup`]: crate::Action::AccountLookup
//! [`Action::XQuery`]: crate::Action::XQuery

/// The answer of the network's policy backend to an account lookup (ircu3's `AccountLookupResult`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AccountLookupResult {
    /// The account exists: its name as the backend spells it, and its ID.
    Found {
        /// The account's canonical name.
        name: String,
        /// The account ID.
        id: u64,
    },
    /// No such account.
    NotFound,
    /// The backend could not answer (none reachable, a transport error, a time-out), with the reason.
    Unavailable(String),
}

/// One answer carried by [`MeshUpdate::Answer`](crate::MeshUpdate::Answer).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Answer {
    /// The answer to an [`Action::AccountLookup`](crate::Action::AccountLookup); exactly one comes.
    Account(AccountLookupResult),
    /// One `XREPLY` line to an [`Action::XQuery`](crate::Action::XQuery), as many as the server sends; none is final.
    XReply {
        /// The server that answered.
        from: String,
        /// The line.
        text: String,
    },
    /// The [`Action::XQuery`](crate::Action::XQuery) failed after it was sent (e.g. `Server not online`): no reply
    /// comes.
    XQueryFailed {
        /// Why.
        reason: String,
    },
}
