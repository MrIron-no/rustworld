//! Sending to the mesh: action ids, the per-iteration send budget, the backpressure cooldown and new sessions.

use std::sync::atomic::Ordering;

use rustworld_mesh::{Action, ActionId, MeshCommand, Outcome, SessionId};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::{
    Actor, MAX_PENDING, MESH_COOLDOWN, MESH_TARGET, NEW_SESSION_TIMEOUT, SEND_BUDGET, SUBMIT_WAIT,
};

/// Why [`Actor::try_submit`] sent nothing.
#[derive(Debug)]
pub(super) enum TrySubmit {
    /// The command queue is full; the action, to try again later.
    Full(Box<Action>),
    /// The command queue is closed.
    Closed,
}

impl Actor {
    pub(super) fn next_id(&self) -> ActionId {
        ActionId(self.action_seq.fetch_add(1, Ordering::Relaxed))
    }

    /// Starts a new loop iteration's [`SEND_BUDGET`].
    pub(super) fn reset_send_budget(&mut self) {
        self.send_deadline = Instant::now() + SEND_BUDGET;
    }

    /// Whether the mesh backpressure cooldown is on at `now`.
    fn mesh_busy(&self, now: Instant) -> bool {
        self.mesh_busy_until.is_some_and(|until| now < until)
    }

    /// Starts the mesh backpressure cooldown (a send or `NewSession` timed out).
    fn mark_mesh_busy(&mut self) {
        if !self.mesh_busy(Instant::now()) {
            tracing::warn!(target: MESH_TARGET, "mesh command queue stuck; commands are try_send only for {}s", MESH_COOLDOWN.as_secs());
        }
        self.mesh_busy_until = Some(Instant::now() + MESH_COOLDOWN);
    }

    /// Sends a command to the backend: `try_send`, else wait for room at most [`SUBMIT_WAIT`] and within the
    /// iteration's [`SEND_BUDGET`]; during the cooldown (see the module docs) `try_send` only.
    pub(super) async fn send_command(&mut self, cmd: MeshCommand) -> Result<(), &'static str> {
        const FULL: &str = "mesh command queue full";
        const CLOSED: &str = "mesh command queue closed";
        let cmd = match self.commands.try_send(cmd) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => return Err(CLOSED),
            Err(mpsc::error::TrySendError::Full(cmd)) => cmd,
        };
        let now = Instant::now();
        if self.mesh_busy(now) {
            return Err(FULL);
        }
        let deadline = self.send_deadline.min(now + SUBMIT_WAIT);
        if deadline <= now {
            // The iteration's budget is spent: as good as a time-out.
            self.mark_mesh_busy();
            return Err(FULL);
        }
        match tokio::time::timeout_at(deadline, self.commands.send(cmd)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(CLOSED),
            Err(_) => {
                self.mark_mesh_busy();
                Err(FULL)
            }
        }
    }

    /// Submits `action` as `id`; on failure, the outcome to report for it.
    pub(super) async fn send_submit(
        &mut self,
        id: ActionId,
        action: Action,
    ) -> Result<(), Outcome> {
        let kind = action.kind_name();
        self.metrics.core().action_submitted(kind);
        match self.send_command(MeshCommand::Submit { id, action }).await {
            Ok(()) => {
                self.action_kinds.insert(id, kind);
                while self.action_kinds.len() > MAX_PENDING {
                    self.action_kinds.pop_first();
                }
                Ok(())
            }
            Err(e) => {
                self.metrics.core().action_outcome(kind, "refused");
                Err(Outcome::Refused(e.to_owned()))
            }
        }
    }

    /// Submits `action` as `id` with `try_send` only: never waits, and gives the action back when the command queue
    /// is full.
    pub(super) fn try_submit(&mut self, id: ActionId, action: Action) -> Result<(), TrySubmit> {
        let kind = action.kind_name();
        match self.commands.try_send(MeshCommand::Submit { id, action }) {
            Ok(()) => {
                self.metrics.core().action_submitted(kind);
                self.action_kinds.insert(id, kind);
                while self.action_kinds.len() > MAX_PENDING {
                    self.action_kinds.pop_first();
                }
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(MeshCommand::Submit { action, .. })) => {
                Err(TrySubmit::Full(Box::new(action)))
            }
            Err(_) => Err(TrySubmit::Closed),
        }
    }

    /// Gets a fresh pseudo-user session from the backend, bounded by [`NEW_SESSION_TIMEOUT`] (during the cooldown:
    /// sent with `try_send` only, and its reply awaited only within the iteration's remaining [`SEND_BUDGET`]).
    /// `None` means skipped: the pseudo-user is retried on the next `Ready`.
    pub(super) async fn new_session(&mut self) -> Option<SessionId> {
        let busy = self.mesh_busy(Instant::now());
        let (reply, rx) = oneshot::channel();
        if let Err(e) = self.send_command(MeshCommand::NewSession { reply }).await {
            tracing::warn!(target: MESH_TARGET, "new session not requested ({e}); retrying on the next Ready");
            return None;
        }
        let deadline = if busy {
            self.send_deadline.min(Instant::now() + NEW_SESSION_TIMEOUT)
        } else {
            Instant::now() + NEW_SESSION_TIMEOUT
        };
        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(session)) => Some(session),
            Ok(Err(_)) => {
                tracing::warn!(target: MESH_TARGET, "mesh dropped a new session request; retrying on the next Ready");
                None
            }
            Err(_) => {
                self.mark_mesh_busy();
                tracing::warn!(target: MESH_TARGET, "no new session in time; retrying on the next Ready");
                None
            }
        }
    }
}
