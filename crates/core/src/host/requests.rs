//! Serving the requests modules send through their `Ctx`: submissions and their scope check, timers, LISTEN bridges,
//! log subscriptions and core control.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rustworld_db::Notification;
use rustworld_log::subscribe::LogRecord;
use rustworld_mesh::{Action, ActionId, Outcome};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::ctx::{AskReply, ControlRequest, HostRequest, MAX_TIMER};
use crate::event::{Delivery, NetEvent};
use crate::module::ModuleState;
use crate::scope;

use super::slot::{Bridge, LogBridge, Timer, log_reserve};
use super::task::read_snapshot;
use super::{HostEffect, MAX_PENDING_OUTCOMES, ModuleHost, NOTIFY_BRIDGE_CAP, TARGET};

impl ModuleHost {
    /// Handles one request from a module's `Ctx`. Never waits. Call [`Self::take_effects`] afterwards.
    ///
    /// A request is dropped (with its reply sender or call envelope, so the caller errors) unless its `(instance,
    /// generation)` is the instance's current load and that load is `Running`, or `Stopping` and the request is a
    /// goodbye: a `Message` submit from the server or its own pseudo-user, or the quit of one of its pool users (a
    /// `Quit` submit or [`HostRequest::QuitPoolUser`]).
    pub fn handle_request(&mut self, req: HostRequest) -> Option<HostEffect> {
        let (instance, generation) = req.origin();
        let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.instance == instance && s.generation == generation)
        else {
            let request = req.kind_name();
            tracing::debug!(target: TARGET, instance, generation, request = %request, "request from a stale context dropped");
            return None;
        };
        let slot = &self.slots[idx];
        let allowed = match (&req, slot.state) {
            (_, ModuleState::Running) => true,
            (
                HostRequest::Submit {
                    action: Action::Quit { session, .. },
                    ..
                },
                ModuleState::Stopping,
            ) => self.pool.owns(instance, *session),
            (HostRequest::Submit { action, .. }, ModuleState::Stopping) => {
                slot.goodbye_allowed(action)
            }
            (HostRequest::QuitPoolUser { .. }, ModuleState::Stopping) => true,
            _ => false,
        };
        if !allowed {
            tracing::debug!(
                target: TARGET,
                instance,
                generation,
                state = ?slot.state,
                request = %req.kind_name(),
                "request from a module that is not running dropped"
            );
            return None;
        }
        match req {
            HostRequest::Submit {
                instance,
                generation,
                id,
                action,
                reply,
            } => {
                if let Err(e) = self.host_check(idx, &action) {
                    tracing::warn!(target: TARGET, instance = %instance, id = ?id, "submit refused by the host: {e}");
                    if let Some(reply) = reply {
                        let _ = reply.send(Outcome::Refused(e.to_string()));
                    }
                    return None;
                }
                Some(self.submit_effect(idx, instance, generation, id, action, reply))
            }
            HostRequest::Ask {
                instance,
                id,
                action,
                replies,
                ..
            } => {
                if let Err(e) = self.host_check(idx, &action) {
                    tracing::warn!(target: TARGET, instance = %instance, id = ?id, "question refused by the host: {e}");
                    let _ = replies.try_send(AskReply::Outcome(Outcome::Refused(e.to_string())));
                    return None;
                }
                Some(HostEffect::Ask {
                    instance,
                    id,
                    action,
                    replies,
                })
            }
            HostRequest::SubmitPaced {
                id,
                actions,
                per_interval,
                interval,
                ..
            } => {
                self.start_paced(idx, id, actions, per_interval, interval);
                None
            }
            HostRequest::PacedTick { id, .. } => {
                self.paced_round(idx, id);
                None
            }
            HostRequest::SetTimer { id, after, .. } => {
                self.set_timer(idx, id, after);
                None
            }
            HostRequest::CancelTimer { id, .. } => {
                if let Some(timer) = self.slots[idx].timers.remove(&id) {
                    timer.task.abort();
                }
                None
            }
            HostRequest::Publish {
                from,
                topic,
                payload,
                ..
            } => {
                let d = self.host_delivery(NetEvent::Custom {
                    from: from.clone(),
                    topic,
                    payload,
                });
                let now = Instant::now();
                for i in 0..self.slots.len() {
                    let slot = &self.slots[i];
                    if i != idx && slot.running() && slot.subscription.matches(&d.event) {
                        self.offer_at(i, d.clone(), now);
                    }
                }
                None
            }
            HostRequest::Call {
                from,
                to,
                topic,
                envelope,
                ..
            } => {
                // On failure the delivery, and with it the envelope's reply handle, is dropped: the caller errors.
                let d = self.host_delivery(NetEvent::Custom {
                    from: from.clone(),
                    topic,
                    payload: envelope,
                });
                if !self.deliver_to(&to, d) {
                    tracing::debug!(target: TARGET, from = %from, to = %to, "call not delivered");
                }
                None
            }
            HostRequest::Listen { pool, channel, .. } => {
                self.listen(idx, &pool, &channel);
                None
            }
            HostRequest::SubscribeLog { min_level, .. } => {
                self.subscribe_log(idx, min_level);
                None
            }
            HostRequest::SendAsTemp {
                instance, request, ..
            } => Some(HostEffect::SendAsTemp {
                instance,
                granted: self.slots[idx].granted.clone(),
                request,
            }),
            HostRequest::SpawnUsers {
                instance, request, ..
            } => Some(HostEffect::SpawnUsers { instance, request }),
            HostRequest::QuitPoolUser {
                instance,
                mut sessions,
                reason,
                ..
            } => {
                let asked = sessions.len();
                sessions.retain(|s| self.pool.owns(&instance, *s));
                if sessions.len() < asked {
                    tracing::warn!(target: TARGET, instance = %instance, dropped = asked - sessions.len(), "quit of sessions that are not pool users of the instance dropped");
                }
                if sessions.is_empty() {
                    return None;
                }
                Some(HostEffect::QuitPoolUser {
                    instance,
                    sessions,
                    reason,
                })
            }
            HostRequest::Control { request, .. } => self.control(idx, request),
        }
    }

    /// The host's scope check of a submit from slot `idx`. `Ctx` checked it already; this checks again against the
    /// host's own view of the grant and the pseudo-user, so a request that bypassed (or raced) that check never
    /// reaches the mesh.
    pub(super) fn host_check(&self, idx: usize, action: &Action) -> Result<(), scope::ScopeError> {
        let slot = &self.slots[idx];
        let owns = crate::pool::owner(&self.pool, &slot.instance, slot.pseudo());
        scope::check(&slot.instance, &slot.granted, &owns, action)
    }

    /// The `Submit` effect of a checked action of slot `idx`, recording who awaits its outcome.
    pub(super) fn submit_effect(
        &mut self,
        idx: usize,
        instance: String,
        generation: u64,
        id: ActionId,
        action: Action,
        reply: Option<oneshot::Sender<Outcome>>,
    ) -> HostEffect {
        // Only a running load can receive its outcome, and only a submit without a reply gets one.
        if reply.is_none() && self.slots[idx].running() {
            self.submitters.insert(id, (instance.clone(), generation));
            while self.submitters.len() > MAX_PENDING_OUTCOMES {
                self.submitters.pop_first();
            }
        }
        HostEffect::Submit {
            instance,
            id,
            action,
            reply,
        }
    }

    fn set_timer(&mut self, idx: usize, id: u64, after: Duration) {
        let after = after.min(MAX_TIMER);
        let due_unix_ms = self
            .clock
            .now_unix_ms()
            .saturating_add(u64::try_from(after.as_millis()).unwrap_or(u64::MAX));
        self.arm_timer(idx, id, after, due_unix_ms);
    }

    /// Arms timer `id` of slot `idx` to fire after `after` (wall-clock deadline `due_unix_ms`), replacing a timer
    /// with the same id. `after` is clamped to [`MAX_TIMER`], so a module's huge delay (or a far restored deadline)
    /// can never overflow the deadline.
    pub(super) fn arm_timer(&mut self, idx: usize, id: u64, after: Duration, due_unix_ms: u64) {
        let after = after.min(MAX_TIMER);
        let snapshot = Arc::clone(&self.snapshot);
        let slot = &mut self.slots[idx];
        let Some(tx) = slot.inbox.clone() else {
            return;
        };
        slot.timers.retain(|_, t| !t.task.is_finished());
        let now = Instant::now();
        // Cannot overflow with `after` clamped; should it ever, the timer fires at once rather than panic the actor.
        let deadline = now.checked_add(after).unwrap_or(now);
        let task = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            // A timer is never dropped: with the inbox full it waits for room (the snapshot read once it has it).
            // The wait ends when the module goes (the inbox closes) or the timer is cancelled or replaced (aborted).
            let Ok(permit) = tx.reserve().await else {
                return;
            };
            permit.send(Delivery {
                event: NetEvent::Timer { id },
                snapshot: read_snapshot(&snapshot),
                seq: None,
            });
        });
        let timer = Timer {
            task: task.abort_handle(),
            due_unix_ms,
        };
        if let Some(old) = slot.timers.insert(id, timer) {
            old.task.abort();
        }
    }

    fn listen(&mut self, idx: usize, pool: &str, channel: &str) {
        let snapshot = Arc::clone(&self.snapshot);
        let slot = &mut self.slots[idx];
        let instance = slot.instance.as_str();
        let Some(notify) = self.notify.clone() else {
            tracing::warn!(target: TARGET, instance, pool, channel, "LISTEN requested but no database is configured");
            return;
        };
        if !slot.databases.contains(pool) {
            tracing::warn!(target: TARGET, instance, pool, "LISTEN on a database not granted to the module");
            return;
        }
        let Some(inbox) = slot.inbox.clone() else {
            return;
        };
        let bridge = slot.bridge.get_or_insert_with(|| {
            let (tx, mut rx) = mpsc::channel::<Notification>(NOTIFY_BRIDGE_CAP);
            let dropped = Arc::clone(&slot.dropped);
            let task = tokio::spawn(async move {
                while let Some((pool, channel, payload)) = rx.recv().await {
                    let d = Delivery {
                        event: NetEvent::DbNotify {
                            pool,
                            channel,
                            payload,
                        },
                        snapshot: read_snapshot(&snapshot),
                        seq: None,
                    };
                    match inbox.try_send(d) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
            });
            Bridge {
                tx,
                task: task.abort_handle(),
            }
        });
        if let Err(e) = notify.listen(pool, channel, slot.subscriber_id, bridge.tx.clone()) {
            tracing::warn!(target: TARGET, instance, pool, channel, "LISTEN failed: {e}");
        }
    }

    /// Subscribes slot `idx` to its own log records at `min_level` or above, replacing an earlier subscription. A task
    /// forwards each record into the inbox while more than [`log_reserve`] slots are free; a record that finds less
    /// room is dropped and counted in `log_dropped`, as are those the subscription queue could not hold. Records never
    /// count in `dropped` and never make the module stale.
    fn subscribe_log(&mut self, idx: usize, min_level: tracing::Level) {
        let snapshot = Arc::clone(&self.snapshot);
        let Some(log) = &self.log_subscriber else {
            return;
        };
        let slot = &mut self.slots[idx];
        let Some(inbox) = slot.inbox.clone() else {
            return;
        };
        if let Some(old) = slot.log.take() {
            slot.log_dropped += old.dropped();
            old.task.abort();
        }
        let (sub, mut rx) = log.subscribe(&slot.instance, min_level);
        let reserve = log_reserve(slot.inbox_cap);
        let forward_dropped = Arc::new(AtomicU64::new(0));
        let dropped = Arc::clone(&forward_dropped);
        let task = tokio::spawn(async move {
            while let Some(LogRecord {
                target,
                level,
                text,
            }) = rx.recv().await
            {
                if inbox.is_closed() {
                    break;
                }
                // `capacity` is the number of free slots.
                if inbox.capacity() <= reserve {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let d = Delivery {
                    event: NetEvent::LogRecord {
                        target,
                        level,
                        text,
                    },
                    snapshot: read_snapshot(&snapshot),
                    seq: None,
                };
                match inbox.try_send(d) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
            }
        });
        slot.log = Some(LogBridge {
            sub,
            task: task.abort_handle(),
            forward_dropped,
        });
    }

    fn control(&mut self, idx: usize, request: ControlRequest) -> Option<HostEffect> {
        let slot = &self.slots[idx];
        let instance = slot.instance.as_str();
        // A module's own config file is its own business: no grant needed.
        if matches!(request, ControlRequest::ReloadOwnConfig) {
            tracing::info!(target: TARGET, instance, "config reload requested by the module");
            return Some(HostEffect::ReloadConfig(instance.to_owned()));
        }
        if !slot.control {
            tracing::warn!(target: TARGET, instance, ?request, "control request refused: not granted");
            return None;
        }
        match request {
            ControlRequest::Modules { reply } => {
                let _ = reply.send(self.status());
                None
            }
            ControlRequest::Shutdown { reason } => {
                tracing::info!(target: TARGET, instance, reason = %reason, "shutdown requested by module");
                Some(HostEffect::Shutdown(reason))
            }
            ControlRequest::Rehash { reply } => {
                tracing::info!(target: TARGET, instance, "rehash requested by module");
                Some(HostEffect::Rehash(reply))
            }
            ControlRequest::Status { reply } => Some(HostEffect::Status(reply)),
            ControlRequest::ReloadOwnConfig => None,
        }
    }
}
