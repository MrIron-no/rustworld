//! Timers, publishing to other modules and inter-module calls.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use super::{CallEnvelope, Ctx, HostRequest, MAX_TIMER, Payload, SubmitError};

impl Ctx {
    /// Schedules `NetEvent::Timer { id }` after `after` (at most [`MAX_TIMER`]); returns the id. A full host queue is
    /// [`SubmitError::Busy`] and a closed one [`SubmitError::Gone`]: the timer was not set and will never fire.
    pub fn set_timer(&self, after: Duration) -> Result<u64, SubmitError> {
        let after = after.min(MAX_TIMER);
        let id = self.inner.timer_ids.fetch_add(1, Ordering::Relaxed);
        self.inner.parts.host.try_send(HostRequest::SetTimer {
            instance: self.inner.parts.instance.clone(),
            generation: self.inner.parts.generation,
            id,
            after,
        })?;
        Ok(id)
    }

    /// Cancels timer `id`. `false` (and a WARN) if the request could not be queued.
    pub fn cancel_timer(&self, id: u64) -> bool {
        self.send(HostRequest::CancelTimer {
            instance: self.inner.parts.instance.clone(),
            generation: self.inner.parts.generation,
            id,
        })
    }

    /// Broadcasts `NetEvent::Custom { from: <instance>, topic, payload }` to subscribed modules.
    pub fn publish(&self, topic: &str, payload: Payload) {
        self.send(HostRequest::Publish {
            from: self.inner.parts.instance.clone(),
            generation: self.inner.parts.generation,
            topic: topic.to_owned(),
            payload,
        });
    }

    /// Calls module `instance`: it receives `NetEvent::Custom` with an `Arc<CallEnvelope>` payload and answers with
    /// [`CallEnvelope::reply`]. The receiver errors if the call could not be queued or was never answered.
    pub fn call(
        &self,
        instance: &str,
        topic: &str,
        payload: Payload,
    ) -> oneshot::Receiver<Payload> {
        let (tx, rx) = oneshot::channel();
        self.send(HostRequest::Call {
            from: self.inner.parts.instance.clone(),
            generation: self.inner.parts.generation,
            to: instance.to_owned(),
            topic: topic.to_owned(),
            envelope: Arc::new(CallEnvelope {
                payload,
                reply: Mutex::new(Some(tx)),
            }),
        });
        rx
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::ctx::tests::tiny_host;
    use crate::ctx::{Ctx, CtxParts, HostRequest, MAX_TIMER, SubmitError};

    #[test]
    fn set_timer_clamps_to_max_timer() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::new(), None);
        ctx.set_timer(Duration::MAX).unwrap();
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::SetTimer { after, .. } if after == MAX_TIMER
        ));
    }

    #[test]
    fn set_timer_reports_busy_and_gone() {
        let (ctx, rx) = tiny_host();
        assert!(ctx.set_timer(Duration::from_secs(1)).is_ok());
        assert_eq!(
            ctx.set_timer(Duration::from_secs(1)),
            Err(SubmitError::Busy)
        );
        assert!(!ctx.cancel_timer(1));
        drop(rx);
        assert_eq!(
            ctx.set_timer(Duration::from_secs(1)),
            Err(SubmitError::Gone)
        );
    }

    #[test]
    fn timer_ids_start_at_first_timer_id() {
        let (parts, _rx) = CtxParts::for_test("t");
        assert_eq!(parts.first_timer_id, 1);
        let (mut parts, _rx) = CtxParts::for_test("t");
        parts.first_timer_id = 5;
        let ctx = Ctx::new(parts);
        assert_eq!(ctx.set_timer(Duration::from_secs(1)).unwrap(), 5);
        assert_eq!(ctx.set_timer(Duration::from_secs(1)).unwrap(), 6);
    }

    #[test]
    fn timers_publish_and_listen_go_to_host() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::new(), None);
        let t1 = ctx.set_timer(Duration::from_secs(5)).unwrap();
        let t2 = ctx.set_timer(Duration::from_secs(6)).unwrap();
        assert_ne!(t1, t2);
        assert!(ctx.cancel_timer(t1));
        ctx.publish("topic", Arc::new(7u32));
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::SetTimer { id, .. } if id == t1
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::SetTimer { id, .. } if id == t2
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::CancelTimer { id, .. } if id == t1
        ));
        match rx.try_recv().unwrap() {
            HostRequest::Publish {
                from,
                topic,
                payload,
                ..
            } => {
                assert_eq!((from.as_str(), topic.as_str()), ("dbg", "topic"));
                assert_eq!(payload.downcast_ref::<u32>(), Some(&7));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn call_reply_reaches_caller_once() {
        let (ctx, mut rx) = Ctx::new_for_test("a", BTreeSet::new(), None);
        let answer = ctx.call("b", "ping", Arc::new("hi"));
        let HostRequest::Call {
            from, to, envelope, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("expected Call");
        };
        assert_eq!((from.as_str(), to.as_str()), ("a", "b"));
        assert_eq!(envelope.payload.downcast_ref::<&str>(), Some(&"hi"));
        assert!(envelope.reply(Arc::new(42u64)));
        assert!(!envelope.reply(Arc::new(43u64)));
        let got = answer.await.unwrap();
        assert_eq!(got.downcast_ref::<u64>(), Some(&42));
    }

    #[tokio::test]
    async fn dropped_call_envelope_errors_caller() {
        let (ctx, mut rx) = Ctx::new_for_test("a", BTreeSet::new(), None);
        let answer = ctx.call("b", "ping", Arc::new(1u8));
        let req = rx.try_recv().unwrap();
        assert!(matches!(req, HostRequest::Call { .. }));
        drop(req);
        assert!(answer.await.is_err());
    }

    #[tokio::test]
    async fn call_that_cannot_be_queued_errors_caller() {
        let (ctx, _rx) = tiny_host();
        assert!(ctx.set_timer(Duration::from_secs(1)).is_ok());
        let answer = ctx.call("b", "ping", Arc::new(1u8));
        assert!(answer.await.is_err());
    }
}
