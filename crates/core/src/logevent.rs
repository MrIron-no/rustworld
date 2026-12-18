//! Tracing events under a target chosen at runtime: the module log targets `module::<instance>`
//! ([`Ctx::log_event`](crate::Ctx::log_event)) and the audit targets `audit::<instance>` ([`crate::audit`]).
//!
//! These targets are reserved: the logger drops every event under them that was not built by
//! [`rustworld_log::runtime::emit`], so a module cannot log under another module's target or forge an audit record
//! with a `tracing` macro. The core is the only caller, always with a target built from the module's own instance
//! name. See [`rustworld_log::runtime`].

pub(crate) use rustworld_log::runtime::{emit, emit_message};
