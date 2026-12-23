//! The requests a [`Ctx`] sends to the module host, and the envelope of an inter-module call.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustworld_mesh::{Action, ActionId, Outcome, SessionId};
use tokio::sync::{mpsc, oneshot};

use crate::handle::CoreStatus;
use crate::module::ModuleStatus;
use crate::pool::SpawnRequest;
use crate::temp_pseudo::TempRequest;

use super::{AskReply, PacedId, Payload};

/// A request from a module's [`Ctx`](crate::ctx::Ctx) to the module host.
///
/// Every request carries the `generation` of the load that made its `Ctx`. The host drops any request whose
/// `(instance, generation)` is not the instance's current load, so a stale `Ctx` (kept by a task of an unloaded or
/// reloaded instance) can never act for its successor.
pub enum HostRequest {
    /// Submit an action (already scope-checked). When `reply` is set the outcome is sent on it only; otherwise it is
    /// delivered as `NetEvent::ActionOutcome`.
    Submit {
        /// The submitting instance.
        instance: String,
        /// The load generation of the submitting `Ctx`.
        generation: u64,
        /// The action id.
        id: ActionId,
        /// The action.
        action: Action,
        /// Where to send the outcome (`submit_wait`, `submit_with_outcome`).
        reply: Option<oneshot::Sender<Outcome>>,
    },
    /// Submit a question (already scope-checked: an `AccountLookup` or `XQuery`); its outcome and answers go to
    /// `replies`, never to the module's inbox.
    Ask {
        /// The asking instance.
        instance: String,
        /// The load generation of the asking `Ctx`.
        generation: u64,
        /// The action id.
        id: ActionId,
        /// The action.
        action: Action,
        /// Where its outcome and answers go.
        replies: mpsc::Sender<AskReply>,
    },
    /// Send `actions` (already scope-checked) at most `per_interval` per `interval`, each as its own submit.
    SubmitPaced {
        /// The submitting instance.
        instance: String,
        /// The load generation of the submitting `Ctx`.
        generation: u64,
        /// The batch id, already reserved in the load's paced queues.
        id: PacedId,
        /// The actions with their pre-allocated ids, in sending order.
        actions: Vec<(ActionId, Action)>,
        /// At most this many actions per interval.
        per_interval: u32,
        /// The interval.
        interval: Duration,
    },
    /// Internal: the pacing task of batch `id` says its next interval has begun (or that it was cancelled). Sent by
    /// the host's own pacing task, never by a `Ctx`.
    PacedTick {
        /// The submitting instance.
        instance: String,
        /// The load generation of the submitting `Ctx`.
        generation: u64,
        /// The batch.
        id: PacedId,
    },
    /// Deliver `NetEvent::Timer { id }` to `instance` after `after`.
    SetTimer {
        /// The instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// Timer id (per instance).
        id: u64,
        /// Delay.
        after: Duration,
    },
    /// Cancel a timer.
    CancelTimer {
        /// The instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// Timer id.
        id: u64,
    },
    /// Broadcast `NetEvent::Custom` to subscribed modules.
    Publish {
        /// The publishing instance.
        from: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// Topic.
        topic: String,
        /// Payload.
        payload: Payload,
    },
    /// Deliver `NetEvent::Custom` with a [`CallEnvelope`] payload to one instance.
    Call {
        /// The calling instance.
        from: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The called instance.
        to: String,
        /// Topic.
        topic: String,
        /// The request and its reply handle.
        envelope: Arc<CallEnvelope>,
    },
    /// LISTEN on `channel` of database `pool`; notifications arrive as `NetEvent::DbNotify`.
    Listen {
        /// The instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// Database (pool) name.
        pool: String,
        /// Channel name.
        channel: String,
    },
    /// Subscribe to the module's own log records at `min_level` or above; they arrive as `NetEvent::LogRecord`.
    SubscribeLog {
        /// The instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The least severe level delivered.
        min_level: tracing::Level,
    },
    /// Introduce a temporary pseudo-user, send its lines and quit it (already checked; see [`Ctx::send_as_temp`]).
    ///
    /// [`Ctx::send_as_temp`]: crate::ctx::Ctx::send_as_temp
    SendAsTemp {
        /// The requesting instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The checked request.
        request: TempRequest,
    },
    /// Introduce a batch of pool users (already checked and reserved; see [`Ctx::spawn_users`]).
    ///
    /// [`Ctx::spawn_users`]: crate::ctx::Ctx::spawn_users
    SpawnUsers {
        /// The requesting instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The checked batch.
        request: SpawnRequest,
    },
    /// Quit some of the instance's landed pool users (see [`Ctx::quit_user`] and [`Ctx::quit_users`]).
    ///
    /// [`Ctx::quit_user`]: crate::ctx::Ctx::quit_user
    /// [`Ctx::quit_users`]: crate::ctx::Ctx::quit_users
    QuitPoolUser {
        /// The requesting instance.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The pool users.
        sessions: Vec<SessionId>,
        /// Quit reason, sanitised.
        reason: String,
    },
    /// Core control, from a module whose manifest declares `control`.
    Control {
        /// The requesting instance, for the host to log and verify against its config.
        instance: String,
        /// The load generation of the `Ctx`.
        generation: u64,
        /// The request.
        request: ControlRequest,
    },
}

impl HostRequest {
    /// The request's kind for a log line (`submit message`, `set_timer`, ...): never its free text, which may carry a
    /// secret (a password in a notice).
    pub fn kind_name(&self) -> std::borrow::Cow<'static, str> {
        match self {
            HostRequest::Submit { action, .. } => format!("submit {}", action.kind_name()).into(),
            HostRequest::Ask { .. } => "ask".into(),
            HostRequest::SubmitPaced { .. } => "submit_paced".into(),
            HostRequest::PacedTick { .. } => "paced_tick".into(),
            HostRequest::SetTimer { .. } => "set_timer".into(),
            HostRequest::CancelTimer { .. } => "cancel_timer".into(),
            HostRequest::Publish { .. } => "publish".into(),
            HostRequest::Call { .. } => "call".into(),
            HostRequest::Listen { .. } => "listen".into(),
            HostRequest::SubscribeLog { .. } => "subscribe_log".into(),
            HostRequest::SendAsTemp { .. } => "send_as_temp".into(),
            HostRequest::SpawnUsers { .. } => "spawn_users".into(),
            HostRequest::QuitPoolUser { .. } => "quit_pool_user".into(),
            HostRequest::Control { .. } => "control".into(),
        }
    }

    /// The requesting instance and the load generation of its `Ctx`.
    pub fn origin(&self) -> (&str, u64) {
        match self {
            HostRequest::Submit {
                instance,
                generation,
                ..
            }
            | HostRequest::SubmitPaced {
                instance,
                generation,
                ..
            }
            | HostRequest::Ask {
                instance,
                generation,
                ..
            }
            | HostRequest::PacedTick {
                instance,
                generation,
                ..
            }
            | HostRequest::SetTimer {
                instance,
                generation,
                ..
            }
            | HostRequest::CancelTimer {
                instance,
                generation,
                ..
            }
            | HostRequest::Listen {
                instance,
                generation,
                ..
            }
            | HostRequest::SubscribeLog {
                instance,
                generation,
                ..
            }
            | HostRequest::SendAsTemp {
                instance,
                generation,
                ..
            }
            | HostRequest::SpawnUsers {
                instance,
                generation,
                ..
            }
            | HostRequest::QuitPoolUser {
                instance,
                generation,
                ..
            }
            | HostRequest::Control {
                instance,
                generation,
                ..
            } => (instance, *generation),
            HostRequest::Publish {
                from, generation, ..
            }
            | HostRequest::Call {
                from, generation, ..
            } => (from, *generation),
        }
    }
}

impl fmt::Debug for HostRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostRequest::Submit {
                instance,
                generation,
                id,
                action,
                reply,
            } => f
                .debug_struct("Submit")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .field("action", action)
                .field("reply", &reply.is_some())
                .finish(),
            HostRequest::Ask {
                instance,
                generation,
                id,
                action,
                ..
            } => f
                .debug_struct("Ask")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .field("action", action)
                .finish_non_exhaustive(),
            HostRequest::SubmitPaced {
                instance,
                generation,
                id,
                actions,
                per_interval,
                interval,
            } => f
                .debug_struct("SubmitPaced")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .field("actions", &actions.len())
                .field("per_interval", per_interval)
                .field("interval", interval)
                .finish(),
            HostRequest::PacedTick {
                instance,
                generation,
                id,
            } => f
                .debug_struct("PacedTick")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .finish(),
            HostRequest::SetTimer {
                instance,
                generation,
                id,
                after,
            } => f
                .debug_struct("SetTimer")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .field("after", after)
                .finish(),
            HostRequest::CancelTimer {
                instance,
                generation,
                id,
            } => f
                .debug_struct("CancelTimer")
                .field("instance", instance)
                .field("generation", generation)
                .field("id", id)
                .finish(),
            HostRequest::Publish {
                from,
                generation,
                topic,
                ..
            } => f
                .debug_struct("Publish")
                .field("from", from)
                .field("generation", generation)
                .field("topic", topic)
                .finish_non_exhaustive(),
            HostRequest::Call {
                from,
                generation,
                to,
                topic,
                ..
            } => f
                .debug_struct("Call")
                .field("from", from)
                .field("generation", generation)
                .field("to", to)
                .field("topic", topic)
                .finish_non_exhaustive(),
            HostRequest::Listen {
                instance,
                generation,
                pool,
                channel,
            } => f
                .debug_struct("Listen")
                .field("instance", instance)
                .field("generation", generation)
                .field("pool", pool)
                .field("channel", channel)
                .finish(),
            HostRequest::SubscribeLog {
                instance,
                generation,
                min_level,
            } => f
                .debug_struct("SubscribeLog")
                .field("instance", instance)
                .field("generation", generation)
                .field("min_level", min_level)
                .finish(),
            HostRequest::SendAsTemp {
                instance,
                generation,
                request,
            } => f
                .debug_struct("SendAsTemp")
                .field("instance", instance)
                .field("generation", generation)
                .field("request", request)
                .finish(),
            HostRequest::SpawnUsers {
                instance,
                generation,
                request,
            } => f
                .debug_struct("SpawnUsers")
                .field("instance", instance)
                .field("generation", generation)
                .field("request", request)
                .finish(),
            HostRequest::QuitPoolUser {
                instance,
                generation,
                sessions,
                reason,
            } => f
                .debug_struct("QuitPoolUser")
                .field("instance", instance)
                .field("generation", generation)
                .field("sessions", &sessions.len())
                .field("reason", reason)
                .finish(),
            HostRequest::Control {
                instance,
                generation,
                request,
            } => f
                .debug_struct("Control")
                .field("instance", instance)
                .field("generation", generation)
                .field("request", request)
                .finish(),
        }
    }
}

/// A core control request ([`CoreControl`](crate::ctx::CoreControl)).
#[derive(Debug)]
pub enum ControlRequest {
    /// List modules and their status.
    Modules {
        /// Where to send the list.
        reply: oneshot::Sender<Vec<ModuleStatus>>,
    },
    /// Shut the core down.
    Shutdown {
        /// Shutdown reason.
        reason: String,
    },
    /// Reload the core config, logging config and every module's config file.
    Rehash {
        /// `Err(reason)` when the reload failed.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Re-read the requesting instance's own config file and apply it with its `reload_config` (as
    /// [`crate::CoreHandle::reload_config`]). Needs no `control` grant: see [`Ctx::reload_own_config`].
    ///
    /// [`Ctx::reload_own_config`]: crate::Ctx::reload_own_config
    ReloadOwnConfig,
    /// Core status: member, link, state sequence number, final frontier, uptime and modules (as
    /// [`crate::CoreHandle::status`]).
    Status {
        /// Where to send the status.
        reply: oneshot::Sender<CoreStatus>,
    },
}

/// Payload of an inter-module `call`: the request payload and a one-time reply handle.
pub struct CallEnvelope {
    /// The request payload.
    pub payload: Payload,
    /// The reply handle; taken by the first [`CallEnvelope::reply`].
    pub reply: Mutex<Option<oneshot::Sender<Payload>>>,
}

impl CallEnvelope {
    /// Sends `value` to the caller. `false` if already replied or the caller is gone.
    pub fn reply(&self, value: Payload) -> bool {
        let sender = self
            .reply
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        sender.is_some_and(|s| s.send(value).is_ok())
    }
}

impl fmt::Debug for CallEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallEnvelope").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod kind_name_tests {
    use rustworld_mesh::{Action, ActionId, MsgKind, MsgTarget, SessionId, Source};

    use super::HostRequest;

    /// A notice's text never reaches the log line: the kind names the request and the action only.
    #[test]
    fn a_submit_names_its_kind_without_its_text() {
        let req = HostRequest::Submit {
            instance: "cservice".into(),
            generation: 1,
            id: ActionId(7),
            action: Action::Message {
                source: Source::Server,
                target: MsgTarget::User(SessionId(1)),
                kind: MsgKind::Notice,
                text: "secret".into(),
            },
            reply: None,
        };
        let name = req.kind_name();
        assert_eq!(name, "submit message");
        assert!(!name.contains("secret"));
    }
}
