//! mod.ccontrol HTTP API routes, mounted by the core under `/api/<instance>/`.
//!
//! | Method and path | Does |
//! |---|---|
//! | `GET /opers` | The opers: account, level, flags, suspension; email addresses only for a write token |
//! | `GET /glines` | The G-lines stored by the module merged with the network's G-lines, by mask |
//! | `POST /glines` | Sets a G-line: body `{"mask":"user@host","duration":"1h","reason":"..."}` |
//! | `DELETE /glines/{mask}` | Removes a G-line (percent-encode `/` of an address block as `%2F`) |
//! | `GET /limits` | The connection-limit groups and their netblocks |
//! | `POST /limits/groups` | Creates a limit group |
//! | `DELETE /limits/groups/{name}` | Removes a limit group and its netblocks |
//! | `DELETE /limits/groups/{name}/netblocks/{cidr}` | Removes a netblock from that group (`/` of the block as `%2F`) |
//! | `POST /limits/netblocks` | Assigns a netblock to a group: body `{"cidr":"10.0.0.0/8","group":"name"}` |
//! | `DELETE /limits/netblocks/{cidr}` | Removes a netblock held by one group; `{group}%2F{cidr}` names the group |
//! | `GET /servers` | The tracked servers with their live link state |
//!
//! # Where the work happens
//!
//! Routes run on the API's tasks, but the module's tables, their cache and the live engines (the connection limits, the
//! addresses opers opered from) belong to the module task. So a route does nothing itself: it hands the request to the
//! module task with [`Ctx::call`] on the module's own instance and topic [`TOPIC`], and the module answers it between
//! two events. Every write therefore goes through the module's own store, so its cache and the connection-limit
//! engine see the change at once, and through the same code as the IRC commands: a G-line passes GLINE's mask rules,
//! [`check_gline`](crate::gline::check_gline) and [`gline_refusal`](crate::gline::gline_refusal) (the API sets plain
//! GLINEs, never FORCEGLINEs) and is sent and stored once the network answers; a removal passes REMGLINE's rules and
//! always sends the deactivation, deleting the stored row once the network confirms, so removing a G-line that is
//! only stored, or not set at all, succeeds as REMGLINE does. A G-line write is answered once the network has
//! answered: the module task does not wait for it, it answers the call later, while the route waits for that
//! answer.
//!
//! # Access
//!
//! The API layer decides who may call: a token with `read` access may only `GET` (and `HEAD`), so every change here
//! is a `POST` or a `DELETE`. It hands the routes the caller ([`ApiCaller`]: the token's name and access level), so a
//! write is audited, and its rows are stamped, with actor `api:<token name>`, and `GET /opers` shows email addresses
//! only to a write token.
//!
//! # Answers
//!
//! Every answer is JSON. Times are unix milliseconds. A request the checks refuse is `400 {"error":"..."}` (a reason
//! with a control character included), an unknown group or netblock is `404`, a name or block that exists already is
//! `409`, and a G-line the network refuses is `502`. A G-line the network did not answer about is stored and answered
//! `202`; a removal it did not answer about is `504` and keeps the row. A module that is not running, or too far
//! behind to take the request (nothing was done), is `503`, and one that does not answer within [`CALL_TIMEOUT`] is
//! `504`: then the outcome is unknown (the module may still carry the request out), so read the state back before
//! retrying.

mod glines;
mod limits;
mod opers;
mod reply;
mod serve;
mod servers;

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::Extension;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rustworld_api::ApiCaller;
use rustworld_core::Ctx;

pub use glines::GlineBody;
pub use limits::{GroupBody, NetblockBody};
pub(crate) use reply::ApiReply;
pub(crate) use serve::{busy_reply, serve};

/// The topic of the calls a route makes to its module.
pub const TOPIC: &str = "ccontrol.api";

/// The prefix of the actor of the audit records and stored rows of API writes: `api:<token name>`.
pub const ACTOR: &str = "api";

/// The actor of the writes of `caller`.
fn actor(caller: &ApiCaller) -> String {
    format!("{ACTOR}:{}", caller.token)
}

/// How long a route waits for the module's answer. A G-line waits for the network (the core's submit timeout, 10 s)
/// inside it.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A request handed from a route to the module task, with who made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiRequest {
    pub caller: ApiCaller,
    pub op: ApiOp,
}

/// What an [`ApiRequest`] asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApiOp {
    Opers,
    Glines,
    AddGline(GlineBody),
    RemoveGline(String),
    Limits,
    AddGroup(GroupBody),
    RemoveGroup(String),
    AddNetblock(NetblockBody),
    RemoveNetblock(String),
    /// A netblock of a named group: the group's name, then the block.
    RemoveGroupNetblock(String, String),
    Servers,
}

/// The routes, relative to `/api/<instance>/`, answered by the module behind `ctx`.
pub fn router(ctx: Ctx) -> Router {
    Router::new()
        .route("/opers", get(opers))
        .route("/glines", get(glines).post(add_gline))
        .route("/glines/{mask}", delete(remove_gline_route))
        .route("/limits", get(limits))
        .route("/limits/groups", post(add_group))
        .route("/limits/groups/{name}", delete(remove_group))
        .route(
            "/limits/groups/{name}/netblocks/{cidr}",
            delete(remove_group_netblock),
        )
        .route("/limits/netblocks", post(add_netblock))
        .route("/limits/netblocks/{cidr}", delete(remove_netblock))
        .route("/servers", get(servers))
        .with_state(ctx)
}

// Every handler takes the caller the API layer attached; a request without one (not dispatched by the API layer) is
// refused by the extractor with `500`, before it reaches the module.

async fn opers(State(ctx): State<Ctx>, Extension(caller): Extension<ApiCaller>) -> Response {
    ask(&ctx, caller, ApiOp::Opers).await
}

async fn glines(State(ctx): State<Ctx>, Extension(caller): Extension<ApiCaller>) -> Response {
    ask(&ctx, caller, ApiOp::Glines).await
}

async fn add_gline(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    body: Result<Json<GlineBody>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(body)) => ask(&ctx, caller, ApiOp::AddGline(body)).await,
        Err(e) => bad_body(&e),
    }
}

/// `mask` arrives percent-decoded: `/glines/*@10.0.0.0%2F24` is `*@10.0.0.0/24`.
async fn remove_gline_route(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    Path(mask): Path<String>,
) -> Response {
    ask(&ctx, caller, ApiOp::RemoveGline(mask)).await
}

async fn limits(State(ctx): State<Ctx>, Extension(caller): Extension<ApiCaller>) -> Response {
    ask(&ctx, caller, ApiOp::Limits).await
}

async fn add_group(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    body: Result<Json<GroupBody>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(body)) => ask(&ctx, caller, ApiOp::AddGroup(body)).await,
        Err(e) => bad_body(&e),
    }
}

async fn remove_group(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    Path(name): Path<String>,
) -> Response {
    ask(&ctx, caller, ApiOp::RemoveGroup(name)).await
}

async fn add_netblock(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    body: Result<Json<NetblockBody>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(body)) => ask(&ctx, caller, ApiOp::AddNetblock(body)).await,
        Err(e) => bad_body(&e),
    }
}

async fn remove_netblock(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    Path(cidr): Path<String>,
) -> Response {
    ask(&ctx, caller, ApiOp::RemoveNetblock(cidr)).await
}

async fn remove_group_netblock(
    State(ctx): State<Ctx>,
    Extension(caller): Extension<ApiCaller>,
    Path((name, cidr)): Path<(String, String)>,
) -> Response {
    ask(&ctx, caller, ApiOp::RemoveGroupNetblock(name, cidr)).await
}

async fn servers(State(ctx): State<Ctx>, Extension(caller): Extension<ApiCaller>) -> Response {
    ask(&ctx, caller, ApiOp::Servers).await
}

/// A body that is no JSON of the expected shape: `400` with the parser's complaint.
fn bad_body(e: &JsonRejection) -> Response {
    ApiReply::bad_request(e.body_text()).into_response()
}

/// Hands `op` by `caller` to the module task and answers with its reply.
async fn ask(ctx: &Ctx, caller: ApiCaller, op: ApiOp) -> Response {
    let rx = ctx.call(ctx.instance(), TOPIC, Arc::new(ApiRequest { caller, op }));
    match tokio::time::timeout(CALL_TIMEOUT, rx).await {
        Ok(Ok(payload)) => match payload.downcast::<ApiReply>() {
            Ok(reply) => (*reply).clone().into_response(),
            Err(_) => ApiReply::error(StatusCode::INTERNAL_SERVER_ERROR, "unexpected answer")
                .into_response(),
        },
        Ok(Err(_)) => {
            ApiReply::error(StatusCode::SERVICE_UNAVAILABLE, "module not running").into_response()
        }
        Err(_) => ApiReply::error(
            StatusCode::GATEWAY_TIMEOUT,
            "the module did not answer in time; the outcome is unknown",
        )
        .into_response(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
