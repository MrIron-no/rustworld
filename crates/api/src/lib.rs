//! RustWorld HTTP API engine: bearer-token auth, router and core routes.
//!
//! - [`auth`]: bearer tokens checked against argon2 hashes, scoped per module
//!   instance and access level (read or write).
//! - [`core_routes`]: `/api/core/...`, `/healthz` and `/readyz`, written against
//!   the [`CoreApi`] trait so this crate does not depend on the core.
//! - [`router`]: [`ApiServer`], which mounts module routers at
//!   `/api/<instance>/...` while the server runs and serves over HTTP or
//!   TLS 1.3. A module router gets the caller as an [`ApiCaller`] request extension (the token's name and access
//!   level, nothing secret).
//!
//! - [`metrics`]: [`MetricsServer`], the separate metrics listener (`GET /metrics` only, optional bearer token).
//!
//! Every request except `/healthz` and `/readyz` passes the auth layer first.
//! Anything that cannot be attributed to a token and an instance is refused
//! (fail closed).

#![warn(missing_docs)]

pub mod auth;
pub mod core_routes;
pub mod metrics;
pub mod router;
mod serve;

pub use auth::{
    Access, Authenticator, CACHE_TTL, MAX_CONCURRENT_VERIFICATIONS, TokenSpec, VerifyError,
};
pub use core_routes::{ApiError, BoxFuture, CoreApi, ModuleOp};
pub use metrics::MetricsServer;
pub use router::{
    ApiCaller, ApiServer, ApiSettings, ApiTls, ServeError, TLS_SHUTDOWN_GRACE, TlsPaths, bind,
};
