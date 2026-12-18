//! Asking the network: an action whose answers come back to the asker ([`Action::AccountLookup`],
//! [`Action::XQuery`]), the building block of [`Ctx::account_id`].

use std::sync::atomic::Ordering;

use rustworld_mesh::{Action, ActionId, Answer, Outcome};
use tokio::sync::mpsc;

use crate::scope;

use super::{Ctx, HostRequest, SubmitError};

/// Room for the replies to one question; a reply that finds it full is dropped (logged at DEBUG).
pub const ASK_REPLIES: usize = 64;

/// A reply to an asked action, in order: its outcome first (`Confirmed`: sent; anything else ends it), then its
/// answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskReply {
    /// The action's outcome.
    Outcome(Outcome),
    /// One answer.
    Answer(Answer),
}

impl Ctx {
    /// Submits the action `make` builds from its id (an [`Action::XQuery`] takes its routing from it) after the local
    /// scope check, and returns the receiver of its replies. Dropping the receiver ends the question: the core closes
    /// an `XQUERY` (`MeshCommand::XQueryDone`) once it sees it gone, within a second.
    pub(super) fn ask(
        &self,
        make: impl FnOnce(ActionId) -> Action,
    ) -> Result<mpsc::Receiver<AskReply>, SubmitError> {
        let parts = &self.inner.parts;
        let id = ActionId(parts.action_ids.fetch_add(1, Ordering::Relaxed));
        let action = make(id).sanitised();
        scope::check(&parts.instance, &parts.granted, &self.owner(), &action)?;
        let (tx, rx) = mpsc::channel(ASK_REPLIES);
        parts.host.try_send(HostRequest::Ask {
            instance: parts.instance.clone(),
            generation: parts.generation,
            id,
            action,
            replies: tx,
        })?;
        Ok(rx)
    }
}
