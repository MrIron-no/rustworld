//! The module's answer to a route ([`ApiReply`]) and the helpers every route shares to build it: error replies,
//! store failures, and the log line and audit record of a write.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rustworld_core::{AuditRecord, Ctx};
use serde_json::{Value, json};
use tracing::Level as LogLevel;

use crate::store::StoreError;

/// The module's answer to an [`ApiRequest`](super::ApiRequest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiReply {
    pub status: StatusCode,
    pub body: Value,
}

impl ApiReply {
    pub(super) fn ok(body: Value) -> ApiReply {
        ApiReply {
            status: StatusCode::OK,
            body,
        }
    }

    pub(super) fn error(status: StatusCode, error: impl Into<String>) -> ApiReply {
        ApiReply {
            status,
            body: json!({ "error": error.into() }),
        }
    }

    pub(super) fn bad_request(error: impl Into<String>) -> ApiReply {
        ApiReply::error(StatusCode::BAD_REQUEST, error)
    }

    pub(super) fn not_found(error: impl Into<String>) -> ApiReply {
        ApiReply::error(StatusCode::NOT_FOUND, error)
    }

    /// The error text, for the audit record; `ok` for a success.
    pub(super) fn outcome(&self) -> String {
        match self.body.get("error").and_then(Value::as_str) {
            Some(error) if !self.status.is_success() => error.to_owned(),
            _ => "ok".to_owned(),
        }
    }
}

impl IntoResponse for ApiReply {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// `args` with control characters and runs of whitespace made single spaces: what the caller sent never reaches the
/// log line or the audit record with a control character in it.
pub(super) fn clean_args(args: &str) -> String {
    args.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Logs the write `command` with `args` (already cleaned) by `actor` and its `reply` to the module's log target, and
/// audits it.
pub(super) fn record_write(ctx: &Ctx, actor: String, command: &str, args: &str, reply: &ApiReply) {
    let outcome = reply.outcome();
    let line = format!("{actor} {command} {args} -> {outcome}");
    ctx.log_event(LogLevel::INFO, None, &line);
    crate::metrics::audit_record(ctx);
    ctx.audit(AuditRecord {
        actor_account: None,
        actor,
        command: command.to_owned(),
        args: args.to_owned(),
        outcome: Some(outcome),
    });
}

/// A failed store call: logged to the module's log target, answered `500`.
pub(super) fn store_failure(ctx: &Ctx, what: &str, e: &StoreError) -> ApiReply {
    ctx.log_event(LogLevel::WARN, None, &format!("API {what}: {e}"));
    ApiReply::error(StatusCode::INTERNAL_SERVER_ERROR, "database error")
}
