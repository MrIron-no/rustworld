//! Submitting actions: at once, awaiting the outcome, or paced over time.

use std::sync::atomic::Ordering;
use std::time::Duration;

use rustworld_mesh::{Action, ActionId, Outcome};
use tokio::sync::oneshot;

use crate::scope;

use super::{
    Ctx, DEFAULT_SUBMIT_TIMEOUT, HostRequest, MIN_PACED_INTERVAL, PacedBatch, PacedId, SubmitError,
};

impl Ctx {
    fn try_submit(
        &self,
        action: Action,
        reply: Option<oneshot::Sender<Outcome>>,
    ) -> Result<ActionId, SubmitError> {
        // Free text never carries a line break or NUL to the mesh, whatever the module checked (see `Action::sanitised`).
        let action = action.sanitised();
        let parts = &self.inner.parts;
        scope::check(&parts.instance, &parts.granted, &self.owner(), &action)?;
        let id = ActionId(parts.action_ids.fetch_add(1, Ordering::Relaxed));
        parts.host.try_send(HostRequest::Submit {
            instance: parts.instance.clone(),
            generation: parts.generation,
            id,
            action,
            reply,
        })?;
        Ok(id)
    }

    /// Submits `action` after the local scope check. Never blocks. CR, LF and NUL in its free text become spaces
    /// ([`Action::sanitised`]); so it is for [`Self::submit_wait`] and [`Self::submit_paced`]. The outcome arrives later as
    /// `NetEvent::ActionOutcome`. A refusal is [`SubmitError::Scope`], a full host queue [`SubmitError::Busy`] and a
    /// closed one [`SubmitError::Gone`]; in each case nothing was queued.
    pub fn submit(&self, action: Action) -> Result<ActionId, SubmitError> {
        self.try_submit(action, None)
    }

    /// Submits `action` and awaits its outcome for `timeout` ([`DEFAULT_SUBMIT_TIMEOUT`] when `None`).
    ///
    /// Every [`SubmitError`] maps to `Outcome::Refused(<its Display>)`: a scope refusal, `"host: request queue full"`
    /// ([`SubmitError::Busy`]) and `"host: gone"` ([`SubmitError::Gone`], also when the host drops the reply). No
    /// outcome in time is `Outcome::TimedOut`.
    pub async fn submit_wait(&self, action: Action, timeout: Option<Duration>) -> Outcome {
        self.submit_with_outcome(action, timeout).await
    }

    /// Submits `action` now, during the call, and returns a future of its outcome within `timeout`
    /// ([`DEFAULT_SUBMIT_TIMEOUT`] when `None`), mapped as [`Self::submit_wait`] maps it. Actions submitted by
    /// successive calls reach the host in call order whenever their futures are awaited, so the future can be awaited
    /// on a spawned task (it is `Send + 'static`) without the submission moving with it.
    pub fn submit_with_outcome(
        &self,
        action: Action,
        timeout: Option<Duration>,
    ) -> impl Future<Output = Outcome> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        let submitted = self.try_submit(action, Some(tx));
        let timeout = timeout.unwrap_or(DEFAULT_SUBMIT_TIMEOUT);
        async move {
            if let Err(e) = submitted {
                return Outcome::Refused(e.to_string());
            }
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(_)) => Outcome::Refused(SubmitError::Gone.to_string()),
                Err(_) => Outcome::TimedOut,
            }
        }
    }

    /// Submits `actions` paced: the host sends at most `per_interval` of them per `interval`, the first ones at once,
    /// in order. Never blocks. Use it for mass operations (kick every member of a channel, G-line every address in
    /// it) that would otherwise flood the host queue and the network.
    ///
    /// All or nothing: every action is scope-checked here first, and if any is refused the whole batch is
    /// ([`SubmitError::Scope`]). `per_interval` 0 or an `interval` under [`MIN_PACED_INTERVAL`] is
    /// [`SubmitError::InvalidPacing`]; a batch that would take the module past [`MAX_PACED_QUEUED`] queued paced
    /// actions is [`SubmitError::Busy`], as is a full host queue. In each case nothing was queued.
    ///
    /// Every action gets its `ActionId` here, in order ([`PacedBatch::actions`]), from the same counter as
    /// [`Self::submit`]. Each action, when its turn comes, is submitted like [`Self::submit`] under that id: the host
    /// checks its scope again, and its outcome arrives as `NetEvent::ActionOutcome { id, .. }` (a refusal at send
    /// time too, without stopping the rest). An action that is never sent (cancelled, or dropped by an unload) gets
    /// no outcome. `NetEvent::PacedDone` reports the end of the batch. Unloading or reloading the module drops what
    /// is left.
    ///
    /// [`MAX_PACED_QUEUED`]: crate::ctx::MAX_PACED_QUEUED
    pub fn submit_paced(
        &self,
        actions: Vec<Action>,
        per_interval: u32,
        interval: Duration,
    ) -> Result<PacedBatch, SubmitError> {
        if per_interval == 0 || interval < MIN_PACED_INTERVAL {
            return Err(SubmitError::InvalidPacing);
        }
        let actions: Vec<Action> = actions.into_iter().map(Action::sanitised).collect();
        let parts = &self.inner.parts;
        let owns = self.owner();
        for action in &actions {
            scope::check(&parts.instance, &parts.granted, &owns, action)?;
        }
        let id = parts.paced.reserve(actions.len())?;
        // One block of ids for the whole batch: plain submits take theirs from the same counter, so none collide.
        let count = u64::try_from(actions.len()).unwrap_or(u64::MAX);
        let first = parts.action_ids.fetch_add(count, Ordering::Relaxed);
        let ids: Vec<ActionId> = (first..first.saturating_add(count)).map(ActionId).collect();
        let sent = parts.host.try_send(HostRequest::SubmitPaced {
            instance: parts.instance.clone(),
            generation: parts.generation,
            id,
            actions: ids.iter().copied().zip(actions).collect(),
            per_interval,
            interval,
        });
        if let Err(e) = sent {
            parts.paced.release(id);
            return Err(e.into());
        }
        Ok(PacedBatch { id, actions: ids })
    }

    /// Drops the not-yet-sent rest of paced batch `id`; `true` if something was dropped, `false` for an unknown id or
    /// a batch that has already been sent in full or cancelled. `NetEvent::PacedDone { cancelled: true, .. }` follows.
    pub fn cancel_paced(&self, id: PacedId) -> bool {
        self.inner.parts.paced.cancel(id)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, Source};

    use crate::ctx::tests::{OWN, USER, notice, submitted, tiny_host};
    use crate::ctx::{Ctx, HostRequest, SubmitError};
    use crate::scope::{Scope, ScopeError};

    #[test]
    fn unscoped_submit_is_refused_and_not_sent() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::new(), None);
        let err = ctx
            .privmsg(Source::Server, MsgTarget::User(USER), "x")
            .unwrap_err();
        assert_eq!(err.to_string(), "scope: server.notice not granted to dbg");
        let foreign = ctx.submit(Action::Join {
            session: OWN,
            channel: "#c".into(),
        });
        assert!(matches!(
            foreign,
            Err(SubmitError::Scope(ScopeError::NotOwned { .. }))
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn submit_allocates_increasing_ids() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        let a = ctx
            .notice(Source::Server, MsgTarget::User(USER), "a")
            .unwrap();
        let b = ctx
            .clone()
            .notice(Source::Server, MsgTarget::User(USER), "b")
            .unwrap();
        assert!(b > a);
        assert_eq!(submitted(&mut rx).0, a);
        assert_eq!(submitted(&mut rx).0, b);
    }

    #[test]
    fn submit_on_full_host_queue_is_busy() {
        let (ctx, _rx) = tiny_host();
        ctx.notice(Source::Server, MsgTarget::User(USER), "a")
            .unwrap();
        let err = ctx
            .notice(Source::Server, MsgTarget::User(USER), "b")
            .unwrap_err();
        assert_eq!(err, SubmitError::Busy);
        assert_eq!(err.to_string(), "host: request queue full");
    }

    #[test]
    fn submit_on_closed_host_is_gone() {
        let (ctx, rx) = tiny_host();
        drop(rx);
        let err = ctx
            .notice(Source::Server, MsgTarget::User(USER), "a")
            .unwrap_err();
        assert_eq!(err, SubmitError::Gone);
        assert_eq!(err.to_string(), "host: gone");
    }

    #[test]
    fn scope_submit_error_displays_transparently() {
        let err = SubmitError::from(ScopeError::CoreOnly("introduce"));
        assert_eq!(err.to_string(), "action: introduce is core-only");
    }

    #[test]
    fn module_introduce_is_refused_and_not_sent() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::Pseudo]), Some(OWN));
        let err = ctx
            .submit(Action::Introduce(rustworld_mesh::PseudoSpec {
                tls: true,
                session: OWN,
                nick: "X".into(),
                ident: "x".into(),
                host: "h".into(),
                realname: "r".into(),
                umodes: "+i".into(),
                ip: None,
                account: None,
            }))
            .unwrap_err();
        assert_eq!(err, SubmitError::Scope(ScopeError::CoreOnly("introduce")));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn submit_wait_maps_busy_and_gone_to_refused() {
        let (ctx, rx) = tiny_host();
        ctx.notice(Source::Server, MsgTarget::User(USER), "a")
            .unwrap();
        assert_eq!(
            ctx.submit_wait(notice(Source::Server, MsgTarget::User(USER)), None)
                .await,
            Outcome::Refused("host: request queue full".into())
        );
        drop(rx);
        assert_eq!(
            ctx.submit_wait(notice(Source::Server, MsgTarget::User(USER)), None)
                .await,
            Outcome::Refused("host: gone".into())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn submit_wait_times_out() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        let outcome = ctx
            .submit_wait(notice(Source::Server, MsgTarget::User(USER)), None)
            .await;
        assert_eq!(outcome, Outcome::TimedOut);
        // The request (and its reply handle) reached the host, which never answered.
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::Submit { reply: Some(_), .. }
        ));
    }

    /// The action is submitted by the call itself, in call order, before its outcome is awaited; the returned future
    /// only waits.
    #[tokio::test]
    async fn submit_with_outcome_submits_at_once_and_in_order() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        let first = ctx.submit_with_outcome(notice(Source::Server, MsgTarget::User(USER)), None);
        let second = ctx.submit_with_outcome(
            notice(Source::Server, MsgTarget::Broadcast),
            Some(Duration::from_secs(1)),
        );
        let third = ctx.submit_with_outcome(
            Action::Message {
                source: Source::Server,
                target: MsgTarget::User(USER),
                kind: MsgKind::Privmsg,
                text: "second".into(),
            },
            Some(Duration::from_secs(1)),
        );
        // Nothing polled yet: the first and third already reached the host, in order; the second was refused locally.
        let mut texts = Vec::new();
        for _ in 0..2 {
            match rx.try_recv().unwrap() {
                HostRequest::Submit {
                    action: Action::Message { text, .. },
                    reply: Some(reply),
                    ..
                } => {
                    texts.push(text);
                    let _ = reply.send(Outcome::Confirmed);
                }
                _ => panic!("not a submit"),
            }
        }
        assert!(rx.try_recv().is_err());
        assert_eq!(texts[1], "second");
        assert_eq!(first.await, Outcome::Confirmed);
        assert_eq!(
            second.await,
            Outcome::Refused("scope: broadcast not granted to dbg".into())
        );
        assert_eq!(third.await, Outcome::Confirmed);
    }

    #[tokio::test]
    async fn submit_wait_returns_host_outcome_and_local_refusal() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        let host = tokio::spawn(async move {
            if let Some(HostRequest::Submit {
                reply: Some(reply), ..
            }) = rx.recv().await
            {
                let _ = reply.send(Outcome::Confirmed);
            }
        });
        let outcome = ctx
            .submit_wait(
                notice(Source::Server, MsgTarget::User(USER)),
                Some(Duration::from_secs(1)),
            )
            .await;
        assert_eq!(outcome, Outcome::Confirmed);
        host.await.unwrap();

        let refused = ctx
            .submit_wait(notice(Source::Server, MsgTarget::Broadcast), None)
            .await;
        assert_eq!(
            refused,
            Outcome::Refused("scope: broadcast not granted to dbg".into())
        );
    }
}
