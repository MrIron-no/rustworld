//! The contract between the RustWorld core and a mesh backend, plus an in-memory backend for tests and development.
//!
//! A backend connects RustWorld to an IRC network. The core never talks to the network directly: it holds a
//! [`MeshHandle`], two bounded channels to a backend running on its own task. Updates flow from the backend
//! ([`MeshUpdate`]); commands flow to it ([`MeshCommand`]). The ircu3 backend lives in `rustworld-mesh-ircu3`; the
//! [`fake`] backend implements the same contract in memory.
//!
//! # The contract
//!
//! - **Live state, silent correction.** The core reads network state from [`MeshUpdate::Live`] and
//!   [`MeshUpdate::Snapshot`], which carry ircu3's live state: the network as this member sees it now, as soon as
//!   the first hub delivers an event. A `Live` carries the events inserted since the previous update as hints. When
//!   its `full` flag is clear the new state is the previous one with those hints applied at the end; when it is set
//!   (ircu3 rewound history because an event arrived out of stamp order, released a stall, or loaded its log) the
//!   state may differ by more, and the consumer swaps it in silently: there is no correction event and no position
//!   to compare. The state carried is always the truth. `Live`'s `frontier` is the latest final frontier the
//!   backend has seen, for diagnostics only. After [`MeshUpdate::Linked`] the backend sends a `Snapshot` so the core
//!   always (re)seeds from a complete state; [`MeshUpdate::Lost`] means every pseudo-user is gone network-wide.
//! - **Never awaiting the core.** A backend must not block on a full update channel: a stalled core would then stall
//!   the backend's event loop, and on ircu3 a member that stops consuming delays the final watermark for the whole
//!   network. Updates go through an outbox that tries to send, and buffers when the channel is full.
//! - **A coalescing outbox with an ordering guarantee.** While updates are buffered, consecutive `Live`s merge into
//!   one (newest state, all hints in order, `full` if any was, latest frontier), so a slow core catches up in one
//!   step instead of replaying every intermediate state. Messages, queries, outcomes and warnings are never dropped
//!   or reordered, and every update is delivered after a state at least as new as the one current when it was
//!   emitted. `Linked`, `Lost` and `Snapshot` are barriers that `Live`s do not merge across. The details are in
//!   [`fake`].
//! - **Actions and outcomes.** The core submits an [`Action`] with an [`ActionId`] in [`MeshCommand::Submit`]. The
//!   backend answers with [`MeshUpdate::Outcome`]: [`Outcome::Confirmed`], [`Outcome::Refused`] (with a reason) or
//!   [`Outcome::TimedOut`]. An outcome says whether the act was accepted, not whether it took effect: apply may still
//!   void an accepted act, and a later rewind may undo it, so the live state is the truth. A state-changing act's
//!   `Live` is sent before its outcome. [`Action::required_scope_name`] gives the ircu3 scope an
//!   action needs, so the core and the fake can check grants the same way.
//! - **Inbound traffic.** Messages and registration-check queries arrive as [`MeshUpdate::Message`] and
//!   [`MeshUpdate::Query`] and are answered with [`Action::DirectedReply`] and [`Action::CheckReply`].
//! - **Questions.** [`Action::AccountLookup`] and [`Action::XQuery`] ask the network something. Their outcome says
//!   only whether they were sent (`Confirmed` at once, or `Refused`); the answers follow as [`MeshUpdate::Answer`]s
//!   under the same id, after the outcome: one for a lookup, any number of reply lines for an `XQUERY` until the core
//!   closes it with [`MeshCommand::XQueryDone`]. Answers, like outcomes, are never dropped or reordered.
//!
//! # Modules
//!
//! - [`types`]: the shared vocabulary (re-exported at the crate root).
//! - [`answer`]: the answers to [`Action::AccountLookup`] and [`Action::XQuery`] (re-exported at the crate root).
//! - [`modes`]: the channel mode string grammar ([`modes::parse_channel_modes`]).
//! - [`fake`]: the in-memory test and development backend, selected with `backend = "fake"`. It is always compiled.
//! - `testkit`: a `StateBuilder` and helpers for building states and driving the fake in tests. Compiled only for
//!   tests or with the `testkit` feature.

#![warn(missing_docs)]

pub mod answer;
pub mod fake;
pub mod modes;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
pub mod types;

pub use answer::{AccountLookupResult, Answer};
pub use types::*;
