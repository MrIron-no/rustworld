//! Pool users' sessions and introduces: the session request queue, the replies and the introduce outcomes (see the
//! parent module's docs, Spawn).

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use rustworld_mesh::{ActionId, MeshCommand, Outcome, SessionId};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, Sleep};

use crate::event::PoolEvent;
use crate::pool::{POOL_LAND_TIMEOUT, SpawnRequest};

use super::super::{Actor, MESH_TARGET, POOL_SESSIONS_IN_FLIGHT, TARGET};

/// The reply to one pool user's session request: resolves to [`SessionReply`]'s user and the reply, or to a failure
/// once [`POOL_LAND_TIMEOUT`] has passed without one, so a request the mesh never answers does not hold its place
/// among the [`POOL_SESSIONS_IN_FLIGHT`] for good.
#[derive(Debug)]
pub(in crate::actor) struct SessionRequest {
    instance: String,
    tag: u64,
    ticket: u64,
    rx: oneshot::Receiver<SessionId>,
    deadline: Pin<Box<Sleep>>,
}

/// Why a pool user's session request got no session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::actor) enum NoSession {
    /// The mesh dropped the request.
    Dropped,
    /// No reply within [`POOL_LAND_TIMEOUT`].
    TimedOut,
}

/// A pool user's session reply: instance, tag, request ticket and the session.
pub(in crate::actor) type SessionReply = (String, u64, u64, Result<SessionId, NoSession>);

impl SessionRequest {
    /// The request of pending user `tag` of `instance` as `ticket`, whose reply comes on `rx`; it times out
    /// [`POOL_LAND_TIMEOUT`] from now.
    pub(in crate::actor) fn new(
        instance: String,
        tag: u64,
        ticket: u64,
        rx: oneshot::Receiver<SessionId>,
    ) -> SessionRequest {
        SessionRequest {
            instance,
            tag,
            ticket,
            rx,
            deadline: Box::pin(tokio::time::sleep(POOL_LAND_TIMEOUT)),
        }
    }
}

impl Future for SessionRequest {
    type Output = SessionReply;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<SessionReply> {
        let reply = match Pin::new(&mut self.rx).poll(cx) {
            Poll::Ready(Ok(session)) => Ok(session),
            Poll::Ready(Err(_)) => Err(NoSession::Dropped),
            Poll::Pending => match self.deadline.as_mut().poll(cx) {
                Poll::Ready(()) => Err(NoSession::TimedOut),
                Poll::Pending => return Poll::Pending,
            },
        };
        Poll::Ready((
            std::mem::take(&mut self.instance),
            self.tag,
            self.ticket,
            reply,
        ))
    }
}

impl Actor {
    /// Starts introducing the users of `request` for `instance`: they queue up for their sessions (see
    /// [`Self::request_pool_sessions`]), and each introduce follows its session's reply ([`Self::pool_session`]).
    /// Nothing here waits. The caller applies the host's effects.
    pub(in crate::actor) fn spawn_users(&mut self, instance: &str, request: SpawnRequest) {
        let asked = request.users.len();
        let kind = self.pool_of(instance).kind.clone();
        for _ in 0..asked {
            self.metrics.core().pool_spawned(instance, &kind);
        }
        if !self.ready {
            let refused = request
                .users
                .iter()
                .map(|u| PoolEvent::Refused {
                    tag: u.tag,
                    reason: "link not ready".to_owned(),
                })
                .collect();
            // Dropping the request releases its reservation.
            drop(request);
            self.report_pool(instance, refused);
            return;
        }
        let tags: Vec<u64> = request.users.iter().map(|u| u.tag).collect();
        let pool = self.pool_of(instance);
        let refused = pool.users.begin(request, Instant::now());
        let queued: Vec<u64> = tags
            .into_iter()
            .filter(|t| pool.users.needs_session(*t))
            .collect();
        tracing::debug!(target: TARGET, instance, users = queued.len(), "introducing pool users");
        self.pools
            .queue
            .extend(queued.into_iter().map(|t| (instance.to_owned(), t)));
        self.report_pool(instance, refused);
    }

    /// Sends the session requests of queued pool users, while fewer than [`POOL_SESSIONS_IN_FLIGHT`] are in flight
    /// and the command queue has room: `try_send` only, so it never waits; what does not fit stays queued for a later
    /// iteration. The caller applies the host's effects (a closed command queue refuses the users).
    pub(in crate::actor) fn request_pool_sessions(&mut self) {
        while self.pools.sessions.len() < POOL_SESSIONS_IN_FLIGHT {
            let Some((instance, tag)) = self.pools.queue.pop_front() else {
                return;
            };
            if !self
                .pools
                .by_instance
                .get(&instance)
                .is_some_and(|p| p.users.needs_session(tag))
            {
                continue;
            }
            let (reply, rx) = oneshot::channel();
            match self.commands.try_send(MeshCommand::NewSession { reply }) {
                Ok(()) => {
                    let ticket = self.pools.next_ticket;
                    self.pools.next_ticket += 1;
                    if let Some(p) = self.pools.by_instance.get_mut(&instance) {
                        p.users.requested(tag, ticket);
                    }
                    self.pools
                        .sessions
                        .push(SessionRequest::new(instance, tag, ticket, rx));
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.pools.queue.push_front((instance, tag));
                    return;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.fail_pool_user(
                        &instance,
                        tag,
                        "no session from the mesh: command queue closed",
                    );
                }
            }
        }
    }

    /// The reply to a pool user's session request: if the user still awaits it, submits its `Introduce` as the core
    /// (one submit, so one input stays within the send budget); a failed request refuses it. A reply no user awaits
    /// is dropped (see the module docs). The caller applies the host's effects.
    pub(in crate::actor) async fn pool_session(&mut self, reply: SessionReply) {
        let (instance, tag, ticket, result) = reply;
        let session = match result {
            Ok(session) => session,
            Err(why) => {
                let reason = match why {
                    NoSession::Dropped => "no session from the mesh",
                    NoSession::TimedOut => "no session from the mesh in time",
                };
                tracing::warn!(target: MESH_TARGET, instance = %instance, tag, "pool user's session request failed: {reason}");
                let event = self
                    .pools
                    .by_instance
                    .get_mut(&instance)
                    .and_then(|p| p.users.session_failed(tag, ticket, reason));
                self.report_pool(&instance, event.into_iter().collect());
                return;
            }
        };
        let Some(action) = self
            .pools
            .by_instance
            .get_mut(&instance)
            .and_then(|p| p.users.session_for(tag, ticket, session))
        else {
            tracing::debug!(target: TARGET, instance = %instance, tag, "session of a pool user no longer waiting dropped");
            return;
        };
        let id = self.next_id();
        match self.send_submit(id, action).await {
            Ok(()) => {
                if let Some(p) = self.pools.by_instance.get_mut(&instance) {
                    p.users.introduce_sent(tag, id, Instant::now());
                }
                self.pools.introduce_sent(id, &instance);
            }
            Err(outcome) => {
                let reason = format!("introduce not submitted: {outcome:?}");
                self.fail_pool_user(&instance, tag, &reason);
            }
        }
    }

    /// The outcome of a pool user's introduce `id`, if it is one: a refusal refuses the user; a confirmed or
    /// timed-out introduce waits for the state. `false` when `id` is no pool introduce.
    pub(in crate::actor) fn pool_outcome(&mut self, id: ActionId, outcome: &Outcome) -> bool {
        let Some(instance) = self.pools.introduces.remove(&id) else {
            return false;
        };
        if let Outcome::Refused(reason) = outcome {
            let event = self
                .pools
                .by_instance
                .get_mut(&instance)
                .and_then(|p| p.users.refused(id, reason));
            if event.is_some() {
                tracing::info!(target: TARGET, instance = %instance, %reason, "pool user refused");
            }
            self.report_pool(&instance, event.into_iter().collect());
        }
        true
    }
}
