//! RustWorld core: config, event model, module host, presence routing and the core actor.
//!
//! Read in this order: [`actor`] (the single task that receives the mesh's live state and drives everything),
//! [`mod@derive`] (turns successive live states into events), [`host`] (runs modules isolated behind bounded inboxes),
//! [`presence`] (pseudo-users and stealth names), [`scope`] (what a module may submit), and [`handover`] (what carries
//! over a hot upgrade). [`module`] and [`ctx`] are the API a module author sees.

#![warn(missing_docs)]

pub mod actor;
pub mod audit;
pub mod check;
pub mod config;
pub mod ctx;
pub mod derive;
pub mod event;
mod footprint;
pub mod grant;
pub mod handle;
pub mod handover;
pub mod host;
mod logevent;
pub mod metrics;
pub mod module;
pub mod pool;
pub mod presence;
pub mod query;
pub mod scope;
pub mod temp_pseudo;
pub mod view;

pub use actor::{Core, CoreError, CoreHandle, CoreStatus, RouteRegistrar, Services};
pub use audit::{AuditEntry, AuditError, AuditLog, AuditRecord, AuditWriter};
pub use check::{CheckAnswer, CheckParseError, RegCheck};
pub use ctx::{
    ACCOUNT_ID_TIMEOUT, AskReply, CallEnvelope, ControlError, ControlRequest, CoreControl, Ctx,
    CtxParts, HostRequest, LookupError, MAX_PACED_QUEUED, MIN_PACED_INTERVAL, PacedBatch, PacedId,
    SubmitError,
};
pub use event::{
    ConnectKind, Delivery, EventKind, GoneReason, JoinKind, NetEvent, PoolEvent, StateSeq,
    Subscription,
};
pub use grant::{Grant, NetworkNeeds, RegistrationCheck};
pub use handover::{
    CoreHandoverBlob, HandoverError, ModuleBlob, SystemWallClock, TestWallClock, TimerBlob,
    WallClock,
};
pub use host::{HostDeps, HostEffect, HostError, ModuleHost, PacedQueues};
pub use module::{
    BoxFuture, ChannelJoin, Factory, LogChannel, Manifest, Module, ModuleError, ModuleState,
    ModuleStatus, Presence, Registry,
};
pub use pool::{SpawnError, UserSpec};
pub use presence::{
    ALLOWED_UMODES, PresenceAction, PresenceError, PresenceRouter, PresenceSnapshot, PresenceStep,
    PseudoConfig, PseudoState, Routed,
};
pub use query::{GlineInfo, JupeInfo, NetCache, NetIndex, NetQuery, ServerInfo};
pub use scope::{Scope, ScopeError};
pub use temp_pseudo::{TempError, TempId, TempPseudo};
pub use view::{ServiceView, ViewChannel, ViewUser};
