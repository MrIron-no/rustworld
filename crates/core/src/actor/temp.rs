//! Temporary pseudo-users: starting them, waiting for them to land, and finishing or aborting them.

use std::collections::BTreeSet;
use std::sync::Arc;

use rustworld_mesh::{Action, SessionId};

use crate::event::{Delivery, NetEvent};
use crate::scope::Scope;
use crate::temp_pseudo::{Active, TempId, TempRequest};

use super::{Actor, MESH_TARGET, TARGET};

impl Actor {
    /// Delivers `TempDone` to `instance`. The caller applies the host's effects.
    fn report_temp(&mut self, instance: &str, id: TempId, ok: bool, reason: Option<String>) {
        let d = Delivery {
            event: NetEvent::TempDone { id, ok, reason },
            snapshot: Arc::clone(&self.state),
            seq: None,
        };
        if !self.host.deliver_to(instance, d) {
            tracing::debug!(target: TARGET, instance, id = id.0, "temporary pseudo-user report not delivered");
        }
    }

    /// Ends `a` with `TempDone`. The request (and with it the module's busy flag) is dropped first, so the module may
    /// start the next one as soon as it reads the report.
    fn report_end(&mut self, a: Active, ok: bool, reason: Option<String>) {
        let (instance, id) = (a.instance.clone(), a.request.id);
        drop(a);
        self.report_temp(&instance, id, ok, reason);
    }

    /// Ends `instance`'s temporary pseudo-user, never introduced, with `TempDone { ok: false }`.
    pub(super) fn fail_temp(&mut self, instance: &str, reason: String) {
        if let Some(a) = self.temps.remove(instance) {
            tracing::info!(target: TARGET, instance, nick = %a.request.spec.nick, %reason, "temporary pseudo-user failed");
            self.report_end(a, false, Some(reason));
        }
    }

    /// Starts a temporary pseudo-user: a session, then its `Introduce` as the core. The caller applies the host's
    /// effects (a failure is reported at once).
    pub(super) async fn start_temp(
        &mut self,
        instance: String,
        granted: BTreeSet<Scope>,
        request: TempRequest,
    ) {
        let id = request.id;
        if !self.ready {
            drop(request);
            self.report_temp(&instance, id, false, Some("link not ready".to_owned()));
            return;
        }
        if !self.temps.begin(&instance, granted, request) {
            let reason = "another temporary pseudo-user is still active".to_owned();
            self.report_temp(&instance, id, false, Some(reason));
            return;
        }
        let Some(session) = self.new_session().await else {
            self.fail_temp(&instance, "no session from the mesh".to_owned());
            return;
        };
        let Some(action) = self.temps.assigned(&instance, session) else {
            return;
        };
        let action_id = self.next_id();
        match self.send_submit(action_id, action).await {
            Ok(()) => self.temps.introduce_sent(&instance, action_id),
            Err(outcome) => {
                self.fail_temp(&instance, format!("introduce not submitted: {outcome:?}"))
            }
        }
    }

    /// Submits a `Quit` for a temporary pseudo-user as the core.
    pub(super) async fn quit_temp(&mut self, session: SessionId, reason: String) {
        let id = self.next_id();
        match self.send_submit(id, Action::Quit { session, reason }).await {
            Ok(()) => self.temps.core_action(id),
            Err(outcome) => {
                tracing::warn!(target: MESH_TARGET, session = %session.0, ?outcome, "temporary pseudo-user quit not submitted");
            }
        }
    }

    /// Quits `a` (if it was given a session) and reports `TempDone { ok: false, reason }`. The caller applies the host's
    /// effects.
    pub(super) async fn abort_temp(&mut self, a: Active, reason: Option<String>) {
        if let Some(session) = a.session {
            self.quit_temp(session, a.request.quit.clone()).await;
        }
        tracing::info!(target: TARGET, instance = %a.instance, nick = %a.request.spec.nick, ?reason, "temporary pseudo-user aborted");
        self.report_end(a, false, reason);
    }

    /// `a` is in the state: sends its lines and, right behind them, its quit, then reports how they went. The caller
    /// applies the host's effects.
    pub(super) async fn finish_temp(&mut self, a: Active) {
        let Some(session) = a.session else {
            self.report_end(a, false, Some("no session".to_owned()));
            return;
        };
        let lines = match a.lines(session) {
            Ok(lines) => lines,
            Err(e) => {
                self.abort_temp(a, Some(e.to_string())).await;
                return;
            }
        };
        let quit = Action::Quit {
            session,
            reason: a.request.quit.clone(),
        };
        let last = lines.len();
        // A line that cannot be submitted does not stop the rest or the quit; the first failure is reported.
        let mut failure = None;
        for (i, action) in lines.into_iter().chain([quit]).enumerate() {
            let id = self.next_id();
            match self.send_submit(id, action).await {
                Ok(()) => self.temps.core_action(id),
                Err(outcome) => {
                    tracing::warn!(target: MESH_TARGET, instance = %a.instance, ?outcome, "temporary pseudo-user action not submitted");
                    let what = if i == last {
                        "quit".to_owned()
                    } else {
                        format!("line {}", i + 1)
                    };
                    failure.get_or_insert(format!("{what} not submitted: {outcome:?}"));
                }
            }
        }
        self.report_end(a, failure.is_none(), failure);
    }

    /// Quits every active temporary pseudo-user and reports `reason` to its module (hot upgrade). The caller applies
    /// the host's effects.
    pub(super) async fn abort_all_temps(&mut self, reason: &str) {
        for a in self.temps.drain() {
            self.abort_temp(a, Some(reason.to_owned())).await;
        }
    }
}
