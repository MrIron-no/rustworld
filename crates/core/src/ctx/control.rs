//! Core control for modules granted `control`: module list, shutdown, status and rehash.

use tokio::sync::{mpsc, oneshot};

use crate::handle::CoreStatus;
use crate::module::ModuleStatus;

use super::{ControlRequest, Ctx, HostRequest};

/// Errors of [`CoreControl`] requests.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    /// The host is gone or did not answer.
    #[error("control: host gone")]
    HostGone,
    /// The host's request queue is full.
    #[error("control: host busy")]
    HostBusy,
    /// The request failed.
    #[error("control: {0}")]
    Failed(String),
}

/// Core control for privileged modules (manifest `control: true`): module list, status, shutdown and rehash.
#[derive(Debug, Clone)]
pub struct CoreControl {
    host: mpsc::Sender<HostRequest>,
    instance: String,
    generation: u64,
}

impl CoreControl {
    fn send(&self, request: ControlRequest) -> Result<(), ControlError> {
        self.host
            .try_send(HostRequest::Control {
                instance: self.instance.clone(),
                generation: self.generation,
                request,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => ControlError::HostBusy,
                mpsc::error::TrySendError::Closed(_) => ControlError::HostGone,
            })
    }

    /// Every module instance and its status.
    pub async fn modules(&self) -> Result<Vec<ModuleStatus>, ControlError> {
        let (reply, rx) = oneshot::channel();
        self.send(ControlRequest::Modules { reply })?;
        rx.await.map_err(|_| ControlError::HostGone)
    }

    /// Asks the core to shut down with `reason`.
    pub fn shutdown(&self, reason: &str) -> Result<(), ControlError> {
        self.send(ControlRequest::Shutdown {
            reason: reason.to_owned(),
        })
    }

    /// Core status: member, link, state sequence number, final frontier, uptime and every module's status.
    pub async fn status(&self) -> Result<CoreStatus, ControlError> {
        let (reply, rx) = oneshot::channel();
        self.send(ControlRequest::Status { reply })?;
        rx.await.map_err(|_| ControlError::HostGone)
    }

    /// Reloads the core config, logging config and every module's config file.
    pub async fn rehash(&self) -> Result<(), ControlError> {
        let (reply, rx) = oneshot::channel();
        self.send(ControlRequest::Rehash { reply })?;
        rx.await
            .map_err(|_| ControlError::HostGone)?
            .map_err(ControlError::Failed)
    }
}

impl Ctx {
    /// Asks the core to re-read this instance's config file and apply it with [`crate::Module::reload_config`], as
    /// `rustworld ctl reload-config <instance>` does. Needs no `control` grant: it touches nothing but this instance.
    ///
    /// It returns at once. `reload_config` runs later in the module's own task, between two deliveries, so a module
    /// must not wait for it while handling one. The result is logged on `rustworld::core` (INFO, or WARN when the file
    /// cannot be read or `reload_config` refuses it); the module sees its new settings in `reload_config` itself.
    pub fn reload_own_config(&self) -> Result<(), ControlError> {
        let parts = &self.inner.parts;
        parts
            .host
            .try_send(HostRequest::Control {
                instance: parts.instance.clone(),
                generation: parts.generation,
                request: ControlRequest::ReloadOwnConfig,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => ControlError::HostBusy,
                mpsc::error::TrySendError::Closed(_) => ControlError::HostGone,
            })
    }

    /// Core control (module list, status, shutdown, rehash); `None` unless the module's config grants `control`.
    pub fn control(&self) -> Option<CoreControl> {
        let parts = &self.inner.parts;
        parts.control.then(|| CoreControl {
            host: parts.host.clone(),
            instance: parts.instance.clone(),
            generation: parts.generation,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::ControlError;

    use std::collections::BTreeSet;

    use crate::ctx::{ControlRequest, Ctx, CtxParts, HostRequest};
    use crate::handle::CoreStatus;

    #[test]
    fn control_is_none_without_grant() {
        let (ctx, _rx) = Ctx::new_for_test("a", BTreeSet::new(), None);
        assert!(ctx.control().is_none());
    }

    #[tokio::test]
    async fn control_requests_reach_host() {
        let (mut parts, mut rx) = CtxParts::for_test("a");
        parts.control = true;
        let ctx = Ctx::new(parts);
        let control = ctx.control().unwrap();
        control.shutdown("bye").unwrap();
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::Control {
                instance,
                request: ControlRequest::Shutdown { reason },
                ..
            } if instance == "a" && reason == "bye"
        ));
        let host = tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                let HostRequest::Control {
                    instance, request, ..
                } = req
                else {
                    continue;
                };
                assert_eq!(instance, "a");
                match request {
                    ControlRequest::Modules { reply } => {
                        let _ = reply.send(Vec::new());
                    }
                    ControlRequest::Rehash { reply } => {
                        let _ = reply.send(Err("bad config".into()));
                    }
                    ControlRequest::Shutdown { .. } | ControlRequest::ReloadOwnConfig => {}
                    ControlRequest::Status { reply } => {
                        let _ = reply.send(CoreStatus {
                            member: "rw.test".into(),
                            linked: true,
                            ready: false,
                            seq: None,
                            final_frontier: None,
                            uptime_secs: 5,
                            modules: Vec::new(),
                        });
                    }
                }
            }
        });
        assert_eq!(control.modules().await, Ok(Vec::new()));
        let status = control.status().await.unwrap();
        assert_eq!(status.member, "rw.test");
        assert!(status.linked && !status.ready);
        assert_eq!(status.uptime_secs, 5);
        assert_eq!(
            control.rehash().await,
            Err(ControlError::Failed("bad config".into()))
        );
        drop((ctx, control));
        host.await.unwrap();
    }
}
