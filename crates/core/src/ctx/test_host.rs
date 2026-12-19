//! Test support: contexts on a test host channel, and a host that answers and records what it is sent.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use rustworld_mesh::{
    AccountLookupResult, Action, ActionId, Answer, MsgKind, MsgTarget, Outcome, SessionId, State,
};
use tokio::sync::mpsc;

use crate::host::PacedQueues;
use crate::query::NetCache;
use crate::scope::Scope;
use crate::temp_pseudo::{TempPseudo, TempRequest, TempShared};

use super::{AskReply, ControlRequest, Ctx, CtxParts, HostRequest, PacedId};

/// The answers the host of [`Ctx::new_for_test_answering`] gives to a question ([`HostLog::answer_with`]).
pub type Answers = Arc<dyn Fn(&Action) -> Vec<Answer> + Send + Sync>;

/// The reason of the answers the host gives by default: an `AccountLookup` is `Unavailable` with it, an `XQuery`
/// fails with it.
pub const TEST_HOST_UNANSWERED: &str = "test host: no answer scripted";

/// Capacity of the host channel made by [`Ctx::new_for_test`].
pub const TEST_HOST_CAPACITY: usize = 64;

/// A paced batch as the host of [`Ctx::new_for_test_answering`] received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPaced {
    /// The batch id.
    pub id: PacedId,
    /// The pre-allocated action ids, in sending order (the same as [`PacedBatch::actions`]).
    pub ids: Vec<ActionId>,
    /// The actions, in sending order.
    pub actions: Vec<Action>,
    /// At most this many actions per interval.
    pub per_interval: u32,
    /// The interval.
    pub interval: Duration,
}

/// A temporary pseudo-user request ([`Ctx::send_as_temp`]) as the host of [`Ctx::new_for_test_answering`] received
/// it: checked and sanitised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempCall {
    /// How the user looks.
    pub spec: TempPseudo,
    /// Its lines (target, kind, text), in order.
    pub lines: Vec<(MsgTarget, MsgKind, String)>,
    /// Its quit reason.
    pub quit: String,
}

/// What the host of [`Ctx::new_for_test_answering`] records.
#[derive(Debug, Default)]
struct Recorded {
    actions: Vec<Action>,
    paced: Vec<RecordedPaced>,
    /// Kept whole, so the load stays busy until they are taken.
    temps: Vec<TempRequest>,
    shutdowns: Vec<String>,
    /// Calls of [`Ctx::reload_own_config`].
    config_reloads: u32,
    asks: Vec<Action>,
    answers: Option<Scripted>,
    /// Every question's reply channel, kept open as the core keeps an unanswered one.
    open: Vec<mpsc::Sender<AskReply>>,
}

/// The function of [`HostLog::answer_with`].
#[derive(Clone)]
struct Scripted(Answers);

impl std::fmt::Debug for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scripted")
    }
}

/// What the host of [`Ctx::new_for_test_answering`] has recorded: the submitted actions, the paced batches, the
/// temporary pseudo-user requests and the shutdown requests.
#[derive(Debug, Clone, Default)]
pub struct HostLog {
    recorded: Arc<Mutex<Recorded>>,
}

impl HostLog {
    fn lock(&self) -> std::sync::MutexGuard<'_, Recorded> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Yields to the runtime a few times so the host task can take what is still in its queue: on a current-thread
    /// runtime (`#[tokio::test]`) it runs until its queue is empty before this returns.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    /// The actions submitted (in order) and the paced batches queued since the last call.
    pub async fn take(&self) -> (Vec<Action>, Vec<RecordedPaced>) {
        Self::settle().await;
        let mut recorded = self.lock();
        (
            std::mem::take(&mut recorded.actions),
            std::mem::take(&mut recorded.paced),
        )
    }

    /// The temporary pseudo-user requests received since the last call, in order. Until a request is taken the load
    /// counts it as active (a further [`Ctx::send_as_temp`] is [`TempError::Busy`]), as it does in the real core until
    /// the user is done.
    pub async fn take_temps(&self) -> Vec<TempCall> {
        Self::settle().await;
        std::mem::take(&mut self.lock().temps)
            .into_iter()
            .map(|r| TempCall {
                spec: r.spec,
                lines: r.lines,
                quit: r.quit,
            })
            .collect()
    }

    /// Answers every later question (an `AccountLookup` or `XQuery` the policy confirms) with what `answers` returns
    /// for it, in order. Until then an `AccountLookup` is `Unavailable` and an `XQuery` fails, both with
    /// [`TEST_HOST_UNANSWERED`].
    pub fn answer_with(&self, answers: impl Fn(&Action) -> Vec<Answer> + Send + Sync + 'static) {
        self.lock().answers = Some(Scripted(Arc::new(answers)));
    }

    /// The questions asked since the last call, in order.
    pub async fn take_asks(&self) -> Vec<Action> {
        Self::settle().await;
        std::mem::take(&mut self.lock().asks)
    }

    /// The answers to `action`: by [`Self::answer_with`]'s function, else the default.
    fn answers(&self, action: &Action) -> Vec<Answer> {
        let answers = self.lock().answers.clone();
        match answers {
            Some(Scripted(f)) => f(action),
            None => match action {
                Action::AccountLookup { .. } => vec![Answer::Account(
                    AccountLookupResult::Unavailable(TEST_HOST_UNANSWERED.to_owned()),
                )],
                _ => vec![Answer::XQueryFailed {
                    reason: TEST_HOST_UNANSWERED.to_owned(),
                }],
            },
        }
    }

    /// The reasons of the shutdown requests ([`CoreControl::shutdown`]) received since the last call, in order.
    pub async fn take_shutdowns(&self) -> Vec<String> {
        Self::settle().await;
        std::mem::take(&mut self.lock().shutdowns)
    }

    /// How many times [`Ctx::reload_own_config`] was called since the last call.
    pub async fn take_config_reloads(&self) -> u32 {
        Self::settle().await;
        std::mem::take(&mut self.lock().config_reloads)
    }
}

impl CtxParts {
    /// Parts for tests: member `"test.member"`, an empty snapshot, no grant, pseudo-user, logger, database or control.
    /// Returns the receiving end of the host channel (capacity [`TEST_HOST_CAPACITY`]).
    pub fn for_test(instance: &str) -> (CtxParts, mpsc::Receiver<HostRequest>) {
        let (host, rx) = mpsc::channel(TEST_HOST_CAPACITY);
        let parts = CtxParts {
            instance: instance.to_owned(),
            generation: 1,
            member_name: "test.member".to_owned(),
            host,
            snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
            net_cache: Arc::new(NetCache::new()),
            action_ids: Arc::new(AtomicU64::new(1)),
            granted: BTreeSet::new(),
            own_pseudo: Arc::new(RwLock::new(None)),
            logging: None,
            log_subscribe: false,
            log_levels: None,
            db: None,
            databases: BTreeSet::new(),
            database: None,
            control: false,
            audit: None,
            first_timer_id: 1,
            paced: Arc::new(PacedQueues::default()),
            temp_nicks: Vec::new(),
            temp: Arc::new(TempShared::default()),
            pool: Arc::new(crate::pool::PoolShared::default()),
            metrics: crate::metrics::ModuleMetrics::detached(instance, "test"),
            channel_service: None,
        };
        (parts, rx)
    }
}

impl Ctx {
    /// A context for tests ([`CtxParts::for_test`] with `granted` and `own_pseudo`). Returns the receiving end of its
    /// host channel (capacity [`TEST_HOST_CAPACITY`]) for inspection.
    pub fn new_for_test(
        instance: &str,
        granted: BTreeSet<Scope>,
        own_pseudo: Option<SessionId>,
    ) -> (Ctx, mpsc::Receiver<HostRequest>) {
        let (mut parts, rx) = CtxParts::for_test(instance);
        parts.granted = granted;
        parts.own_pseudo = Arc::new(RwLock::new(own_pseudo));
        (Ctx::new(parts), rx)
    }

    /// A context for tests whose host answers: [`CtxParts::for_test`] with `granted`, `own_pseudo` and `state` as the
    /// live state ([`Self::snapshot`], [`Self::net`]), served by a task that
    ///
    /// - answers every `Submit` with `policy`'s outcome for the action (so [`Self::submit_wait`] completes) and
    ///   records the action, replies such as [`Action::Message`] included;
    /// - answers every `Ask` with `policy`'s outcome and, when confirmed, the answers [`HostLog::answer_with`] scripts,
    ///   and records the action ([`HostLog::take_asks`]); its reply channel stays open, so a question without
    ///   answers waits as one the network never answers;
    /// - records every `SubmitPaced` batch as a [`RecordedPaced`], without sending its actions;
    /// - records every `SendAsTemp` request (see [`HostLog::take_temps`]), without introducing anyone;
    /// - records the reason of every control `Shutdown`;
    /// - ignores every other request (timers, publishing, listening, other control requests).
    ///
    /// The returned [`HostLog`] hands out what was recorded. Must be called inside a Tokio runtime; the task ends when
    /// the last clone of the context is dropped.
    pub fn new_for_test_answering(
        instance: &str,
        granted: BTreeSet<Scope>,
        own_pseudo: Option<SessionId>,
        state: Arc<State>,
        policy: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
    ) -> (Ctx, HostLog) {
        Ctx::new_for_test_answering_with(instance, granted, own_pseudo, state, policy, |_| {})
    }

    /// [`Self::new_for_test_answering`] with `configure` applied to the parts first, for instance to set
    /// [`CtxParts::temp_nicks`] or grant [`CtxParts::control`].
    pub fn new_for_test_answering_with(
        instance: &str,
        granted: BTreeSet<Scope>,
        own_pseudo: Option<SessionId>,
        state: Arc<State>,
        policy: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
        configure: impl FnOnce(&mut CtxParts),
    ) -> (Ctx, HostLog) {
        let (mut parts, mut rx) = CtxParts::for_test(instance);
        parts.granted = granted;
        parts.own_pseudo = Arc::new(RwLock::new(own_pseudo));
        parts.snapshot = Arc::new(RwLock::new(state));
        configure(&mut parts);
        let log = HostLog::default();
        let recorded = log.clone();
        tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                match req {
                    HostRequest::Submit { action, reply, .. } => {
                        let outcome = policy(&action);
                        recorded.lock().actions.push(action);
                        if let Some(reply) = reply {
                            let _ = reply.send(outcome);
                        }
                    }
                    HostRequest::Ask {
                        action, replies, ..
                    } => {
                        let outcome = policy(&action);
                        let confirmed = outcome == Outcome::Confirmed;
                        let _ = replies.try_send(AskReply::Outcome(outcome));
                        if confirmed {
                            for answer in recorded.answers(&action) {
                                let _ = replies.try_send(AskReply::Answer(answer));
                            }
                        }
                        let mut recorded = recorded.lock();
                        recorded.asks.push(action);
                        recorded.open.push(replies);
                    }
                    HostRequest::SubmitPaced {
                        id,
                        actions,
                        per_interval,
                        interval,
                        ..
                    } => {
                        let (ids, actions) = actions.into_iter().unzip();
                        recorded.lock().paced.push(RecordedPaced {
                            id,
                            ids,
                            actions,
                            per_interval,
                            interval,
                        });
                    }
                    HostRequest::SendAsTemp { request, .. } => {
                        recorded.lock().temps.push(request);
                    }
                    HostRequest::Control {
                        request: ControlRequest::Shutdown { reason },
                        ..
                    } => recorded.lock().shutdowns.push(reason),
                    HostRequest::Control {
                        request: ControlRequest::ReloadOwnConfig,
                        ..
                    } => recorded.lock().config_reloads += 1,
                    _ => {}
                }
            }
        });
        (Ctx::new(parts), log)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{RecordedPaced, TempCall};

    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, Source, State};

    use crate::ctx::Ctx;
    use crate::ctx::tests::{OWN, USER, notice};
    use crate::scope::Scope;
    use crate::temp_pseudo::{TempError, TempPseudo};

    #[tokio::test]
    async fn answering_host_answers_records_and_shows_the_state() {
        let state = rustworld_mesh::testkit::StateBuilder::new()
            .user(0x20, "user", "u", "u.example", "10.0.0.1")
            .build();
        let policy = |a: &Action| match a {
            Action::Message { text, .. } if text == "no" => Outcome::Refused("nope".into()),
            _ => Outcome::Confirmed,
        };
        let (ctx, log) = Ctx::new_for_test_answering(
            "dbg",
            BTreeSet::from([Scope::ServerNotice, Scope::Pseudo]),
            Some(OWN),
            Arc::new(state),
            policy,
        );
        assert_eq!(ctx.my_pseudo(), Some(OWN));
        assert_eq!(ctx.snapshot().users[&USER].nick, "user");
        assert_eq!(ctx.net().users_by_ip("10.0.0.1".parse().unwrap()), [USER]);
        let ok = notice(Source::Server, MsgTarget::User(USER));
        assert_eq!(
            ctx.submit_wait(ok.clone(), Some(Duration::from_secs(1)))
                .await,
            Outcome::Confirmed
        );
        let mut no = notice(Source::Pseudo(OWN), MsgTarget::User(USER));
        if let Action::Message { text, .. } = &mut no {
            *text = "no".into();
        }
        assert_eq!(
            ctx.submit_wait(no.clone(), Some(Duration::from_secs(1)))
                .await,
            Outcome::Refused("nope".into())
        );
        // A plain submit (no reply wanted) and a paced batch are recorded too.
        ctx.submit(ok.clone()).unwrap();
        let batch = ctx
            .submit_paced(vec![ok.clone(), ok.clone()], 2, Duration::from_secs(3))
            .unwrap();
        let (actions, paced) = log.take().await;
        assert_eq!(actions, [ok.clone(), no, ok.clone()]);
        assert_eq!(
            paced,
            [RecordedPaced {
                id: batch.id,
                ids: batch.actions,
                actions: vec![ok.clone(), ok],
                per_interval: 2,
                interval: Duration::from_secs(3),
            }]
        );
        // Taken means cleared.
        assert_eq!(log.take().await, (vec![], vec![]));
    }

    #[tokio::test]
    async fn submitted_text_reaches_the_host_without_cr_lf_or_nul() {
        let (ctx, log) = Ctx::new_for_test_answering(
            "dbg",
            BTreeSet::from([Scope::ServerNotice, Scope::Wallops]),
            None,
            Arc::new(State::new()),
            |_: &Action| Outcome::Confirmed,
        );
        let with = |text: &str| Action::Message {
            source: Source::Server,
            target: MsgTarget::User(USER),
            kind: MsgKind::Notice,
            text: text.into(),
        };
        let dirty = with("hi\r\nPRIVMSG #x :pwn\0");
        let clean = with("hi  PRIVMSG #x :pwn ");
        ctx.submit(dirty.clone()).unwrap();
        assert_eq!(
            ctx.submit_wait(dirty.clone(), Some(Duration::from_secs(1)))
                .await,
            Outcome::Confirmed
        );
        let wallops = Action::Wallops {
            source: Source::Server,
            text: "a\nb".into(),
        };
        ctx.submit_paced(vec![dirty, wallops], 2, Duration::from_secs(3))
            .unwrap();
        let (actions, paced) = log.take().await;
        assert_eq!(actions, [clean.clone(), clean.clone()]);
        assert_eq!(
            paced[0].actions,
            [
                clean,
                Action::Wallops {
                    source: Source::Server,
                    text: "a b".into(),
                }
            ]
        );
    }

    #[tokio::test]
    async fn answering_host_records_temporary_users_and_shutdowns() {
        let (ctx, log) = Ctx::new_for_test_answering_with(
            "dbg",
            BTreeSet::from([Scope::Pseudo, Scope::Broadcast]),
            Some(OWN),
            Arc::new(State::new()),
            |_: &Action| Outcome::Confirmed,
            |parts| {
                parts.temp_nicks = vec!["A".into()];
                parts.control = true;
            },
        );
        let spec = TempPseudo {
            nick: "A".into(),
            ident: "a".into(),
            host: "a.example".into(),
            realname: "Announcer".into(),
        };
        let lines = vec![(MsgTarget::Broadcast, MsgKind::Notice, "hello".to_owned())];
        ctx.send_as_temp(spec.clone(), lines.clone(), "bye".into())
            .unwrap();
        // The recorded request keeps the load busy until it is taken, as the core does until the user is done.
        assert_eq!(
            ctx.send_as_temp(spec.clone(), lines.clone(), "bye".into()),
            Err(TempError::Busy)
        );
        assert_eq!(
            log.take_temps().await,
            [TempCall {
                spec: spec.clone(),
                lines: lines.clone(),
                quit: "bye".into(),
            }]
        );
        assert!(matches!(
            ctx.send_as_temp(spec, lines, "bye".into()),
            Err(TempError::RateLimited { .. })
        ));
        assert_eq!(log.take_temps().await, []);
        ctx.control().unwrap().shutdown("maintenance").unwrap();
        assert_eq!(log.take_shutdowns().await, ["maintenance"]);
        ctx.reload_own_config().unwrap();
        ctx.reload_own_config().unwrap();
        assert_eq!(log.take_config_reloads().await, 2);
        assert_eq!(log.take_config_reloads().await, 0);
        assert!(log.take_shutdowns().await.is_empty());
    }
}
