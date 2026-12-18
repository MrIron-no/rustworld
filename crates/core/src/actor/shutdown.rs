//! Shutting the core down: unloading every module and waiting for them within the deadline.

use rustworld_mesh::{MeshCommand, SessionId};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::host::HostEffect;
use crate::module::ModuleState;

use super::{Actor, MESH_TARGET, SHUTDOWN_WAIT, Stopping, TARGET};

impl Actor {
    /// Starts shutting down (unloads every module); returns the effects to apply. A second request only waits.
    pub(super) fn begin_shutdown(
        &mut self,
        reason: String,
        reply: Option<oneshot::Sender<()>>,
    ) -> Vec<HostEffect> {
        if let Some(stopping) = &mut self.stopping {
            stopping.replies.extend(reply);
            return Vec::new();
        }
        tracing::info!(target: TARGET, %reason, "core shutting down");
        self.stopping = Some(Stopping {
            reason: reason.clone(),
            deadline: Instant::now() + SHUTDOWN_WAIT,
            replies: reply.into_iter().collect(),
        });
        self.host.shutdown_all(&reason)
    }

    /// Shutdown may finish: every module has stopped, or [`SHUTDOWN_WAIT`] has passed.
    pub(super) fn shutdown_done(&self) -> bool {
        let Some(stopping) = &self.stopping else {
            return false;
        };
        Instant::now() >= stopping.deadline
            || self
                .host
                .status()
                .iter()
                .all(|s| !matches!(s.state, ModuleState::Running | ModuleState::Stopping))
    }

    pub(super) async fn finish_shutdown(&mut self) {
        let Some(stopping) = self.stopping.take() else {
            return;
        };
        self.reset_send_budget();
        let effects = self.host.reap();
        self.apply(effects).await;
        // Pseudo-users of modules that did not stop in time.
        let left: Vec<SessionId> = self
            .host
            .status()
            .into_iter()
            .filter_map(|s| s.pseudo)
            .collect();
        for session in left {
            self.quit_pseudo(session, stopping.reason.clone()).await;
        }
        for a in self.temps.drain() {
            if let Some(session) = a.session {
                self.quit_temp(session, stopping.reason.clone()).await;
            }
        }
        // Pool users of modules that did not stop in time.
        self.forget_all_pools();
        self.flush_quits("shutdown").await;

        if let Err(e) = self
            .send_command(MeshCommand::Shutdown {
                reason: stopping.reason.clone(),
            })
            .await
        {
            tracing::warn!(target: MESH_TARGET, "mesh shutdown not sent: {e}");
        }
        tracing::info!(target: TARGET, reason = %stopping.reason, "core stopped");
        let _ = self.stopped.send(true);
        for reply in stopping.replies {
            let _ = reply.send(());
        }
    }
}
