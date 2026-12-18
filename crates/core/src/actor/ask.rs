//! Questions to the network ([`HostEffect::Ask`](crate::host::HostEffect::Ask)): their outcome and answers go back
//! to the asking `Ctx`, and an `XQUERY` is closed (`MeshCommand::XQueryDone`) once its asker is gone.

use rustworld_mesh::{Action, ActionId, Answer, MeshCommand, Outcome};
use tokio::sync::mpsc;

use crate::ctx::AskReply;

use super::{Actor, MAX_PENDING, MESH_TARGET};

/// An open question.
pub(super) struct Asker {
    replies: mpsc::Sender<AskReply>,
    /// An `XQUERY`, closed with `XQueryDone` when it ends.
    xquery: bool,
}

impl Actor {
    /// Submits question `action` as `id`; its outcome and answers go to `replies`.
    pub(super) async fn start_ask(
        &mut self,
        id: ActionId,
        action: Action,
        replies: mpsc::Sender<AskReply>,
    ) {
        let xquery = matches!(action, Action::XQuery { .. });
        match self.send_submit(id, action).await {
            Ok(()) => {
                self.askers.insert(id, Asker { replies, xquery });
                while self.askers.len() > MAX_PENDING {
                    if let Some((old, asker)) = self.askers.pop_first() {
                        self.close_ask(old, &asker).await;
                    }
                }
            }
            Err(outcome) => {
                let _ = replies.try_send(AskReply::Outcome(outcome));
            }
        }
    }

    /// Hands the outcome of question `id` to its asker; `false` when `id` is no open question. A question that was
    /// not sent ends here.
    pub(super) fn ask_outcome(&mut self, id: ActionId, outcome: &Outcome) -> bool {
        let Some(asker) = self.askers.get(&id) else {
            return false;
        };
        let _ = asker.replies.try_send(AskReply::Outcome(outcome.clone()));
        if *outcome != Outcome::Confirmed {
            self.askers.remove(&id);
        }
        true
    }

    /// Hands an answer to question `id` to its asker. A lookup's answer and a failed `XQUERY` end the question; an
    /// asker that is gone ends it too.
    pub(super) async fn on_answer(&mut self, id: ActionId, answer: Answer) {
        let Some(asker) = self.askers.get(&id) else {
            tracing::debug!(target: MESH_TARGET, id = id.0, "answer to a closed question dropped");
            return;
        };
        let last = matches!(answer, Answer::Account(_) | Answer::XQueryFailed { .. });
        match asker.replies.try_send(AskReply::Answer(answer)) {
            Ok(()) if last => {
                self.askers.remove(&id);
            }
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(target: MESH_TARGET, id = id.0, "answer dropped: the asker's queue is full");
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                if let Some(asker) = self.askers.remove(&id) {
                    self.close_ask(id, &asker).await;
                }
            }
        }
    }

    /// Ends the questions whose asker is gone (on every tick).
    pub(super) async fn close_gone_asks(&mut self) {
        let gone: Vec<ActionId> = self
            .askers
            .iter()
            .filter(|(_, a)| a.replies.is_closed())
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            if let Some(asker) = self.askers.remove(&id) {
                self.close_ask(id, &asker).await;
            }
        }
    }

    /// Closes the `XQUERY` of an ended question.
    async fn close_ask(&mut self, id: ActionId, asker: &Asker) {
        if asker.xquery
            && let Err(e) = self.send_command(MeshCommand::XQueryDone { id }).await
        {
            tracing::debug!(target: MESH_TARGET, id = id.0, "XQUERY not closed: {e}");
        }
    }
}
