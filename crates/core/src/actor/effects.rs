//! Applying presence steps and the module host's effects.

use std::collections::VecDeque;

use rustworld_mesh::{Action, SessionId};

use crate::event::NetEvent;
use crate::host::HostEffect;
use crate::presence::PresenceStep;

use super::{Actor, MAX_PENDING, MESH_TARGET, TARGET};

impl Actor {
    /// Runs presence steps in order; the steps a step yields run before the rest.
    pub(super) async fn run_steps(&mut self, steps: Vec<PresenceStep>) {
        let mut queue: VecDeque<PresenceStep> = steps.into();
        while let Some(step) = queue.pop_front() {
            let follow = match step {
                PresenceStep::NeedSession(instance) => match self.new_session().await {
                    Some(session) => self.presence.session_assigned(&instance, session),
                    None => Vec::new(),
                },
                PresenceStep::Submit {
                    instance,
                    kind,
                    action,
                } => {
                    let id = self.next_id();
                    match self.send_submit(id, action).await {
                        Ok(()) => {
                            self.presence_pending.insert(id, (instance, kind));
                            while self.presence_pending.len() > MAX_PENDING {
                                self.presence_pending.pop_first();
                            }
                            Vec::new()
                        }
                        Err(outcome) => self.presence.on_outcome(&instance, &kind, &outcome),
                    }
                }
                PresenceStep::SetPseudo(instance, session) => {
                    self.host.set_pseudo(&instance, session);
                    Vec::new()
                }
                PresenceStep::Failed(instance, reason) => {
                    let effects = self.host.fail(&instance, &reason);
                    self.apply(effects).await;
                    Vec::new()
                }
            };
            for s in follow.into_iter().rev() {
                queue.push_front(s);
            }
        }
    }

    /// Applies host effects in order (effects they cause are applied after them).
    pub(super) async fn apply(&mut self, effects: Vec<HostEffect>) {
        let mut queue: VecDeque<HostEffect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                HostEffect::Submit {
                    instance,
                    id,
                    action,
                    reply,
                } => match (self.send_submit(id, action).await, reply) {
                    (Ok(()), Some(reply)) => {
                        self.waiters.insert(id, reply);
                    }
                    (Ok(()), None) => {}
                    (Err(outcome), Some(reply)) => {
                        let _ = reply.send(outcome);
                    }
                    (Err(outcome), None) => {
                        tracing::debug!(target: TARGET, instance = %instance, ?outcome, "submission failed");
                        self.host
                            .deliver(self.delivery(NetEvent::ActionOutcome { id, outcome }));
                        queue.extend(self.host.take_effects());
                    }
                },
                HostEffect::Ask {
                    id,
                    action,
                    replies,
                    ..
                } => self.start_ask(id, action, replies).await,
                HostEffect::QuitPseudo { session, reason } => {
                    self.quit_pseudo(session, reason).await;
                }
                HostEffect::MountRoutes(instance, router) => {
                    if let Some(routes) = &self.routes {
                        routes.mount(&instance, router);
                    }
                }
                HostEffect::UnmountRoutes(instance) => {
                    if let Some(routes) = &self.routes {
                        routes.unmount(&instance);
                    }
                }
                HostEffect::Unloaded(instance) => {
                    queue.extend(self.stop_if_none_left(&instance));
                    self.presence.unregister(&instance);
                    self.host.temp_shared().remove_presence(&instance);
                    // Its temporary pseudo-user goes with it; the report is dropped with the load, and the outcomes
                    // of its introduce, lines and quit are swallowed.
                    if let Some(a) = self.temps.forget(&instance)
                        && let Some(session) = a.session
                    {
                        self.quit_temp(session, a.request.quit.clone()).await;
                    }
                }
                HostEffect::SendAsTemp {
                    instance,
                    granted,
                    request,
                } => {
                    self.start_temp(instance, granted, request).await;
                    queue.extend(self.host.take_effects());
                }
                HostEffect::SpawnUsers { instance, request } => {
                    self.spawn_users(&instance, request);
                    queue.extend(self.host.take_effects());
                }
                HostEffect::ForgetPool(instance) => self.forget_pool(&instance),
                HostEffect::QuitPoolUser {
                    instance,
                    sessions,
                    reason,
                } => self.quit_pool_users(&instance, sessions, &reason),
                HostEffect::Shutdown(reason) => queue.extend(self.begin_shutdown(reason, None)),
                HostEffect::Status(reply) => {
                    let _ = reply.send(self.status());
                }
                HostEffect::ReloadConfig(instance) => {
                    // On its own task: the module's `reload_config` runs in the module's task, which may be the one
                    // that asked.
                    let handle = self.handle.clone();
                    tokio::spawn(async move {
                        match handle.reload_config(&instance).await {
                            Ok(()) => {
                                tracing::info!(target: TARGET, instance = %instance, "module config reloaded")
                            }
                            Err(e) => {
                                tracing::warn!(target: TARGET, instance = %instance, "module config reload failed: {e}")
                            }
                        }
                    });
                }
                HostEffect::Rehash(reply) => {
                    let handle = self.handle.clone();
                    tokio::spawn(async move {
                        let result = handle.rehash().await.map_err(|e| e.to_string());
                        let _ = reply.send(result);
                    });
                }
            }
        }
    }

    /// Submits `Quit` for a pseudo-user as the core and tells presence it is gone.
    pub(super) async fn quit_pseudo(&mut self, session: SessionId, reason: String) {
        let owner = self
            .presence
            .snapshot()
            .pseudos
            .into_iter()
            .find(|(_, p)| p.session == Some(session))
            .map(|(instance, _)| instance);
        let id = self.next_id();
        if let Err(outcome) = self.send_submit(id, Action::Quit { session, reason }).await {
            tracing::warn!(target: MESH_TARGET, session = %session.0, ?outcome, "pseudo-user quit not submitted");
        }
        if let Some(instance) = owner {
            self.presence.on_quit(&instance);
        }
    }
}
