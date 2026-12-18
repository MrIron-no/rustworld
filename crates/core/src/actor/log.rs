//! Posting IRC log lines through a module's pseudo-user.

use rustworld_mesh::{Action, MeshCommand, MsgKind, MsgTarget, Source};
use tokio::sync::mpsc;

use crate::handle::LogPost;
use crate::module::ModuleState;

use super::{Actor, LOG_TARGET, MAX_LOG_PENDING};

impl Actor {
    /// Posts an IRC log line as `via`'s own pseudo-user; dropped with a DEBUG if it has none. Only
    /// `Message { source: Pseudo(<via's session>), target: Channel(..) }` is ever submitted here.
    ///
    /// The submission is `try_send` only: a log line never waits for room in the mesh command queue, never spends
    /// the iteration's [`SEND_BUDGET`] and never starts the mesh cooldown. If the queue is full, the line is dropped
    /// with a DEBUG.
    pub(super) fn post_log_line(&mut self, post: LogPost) {
        let session = self
            .host
            .status()
            .into_iter()
            .find(|s| s.instance == post.via && s.state == ModuleState::Running)
            .and_then(|s| s.pseudo);
        let Some(session) = session else {
            tracing::debug!(target: LOG_TARGET, via = %post.via, "irc log line dropped: no pseudo-user for via");
            return;
        };
        let id = self.next_id();
        let action = Action::Message {
            source: Source::Pseudo(session),
            target: MsgTarget::Channel(post.channel),
            kind: MsgKind::Privmsg,
            text: post.text,
        };
        match self.commands.try_send(MeshCommand::Submit { id, action }) {
            Ok(()) => {
                self.log_pending.insert(id);
                while self.log_pending.len() > MAX_LOG_PENDING {
                    self.log_pending.pop_first();
                }
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(target: LOG_TARGET, "irc log line dropped: mesh command queue full");
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::debug!(target: LOG_TARGET, "irc log line dropped: mesh command queue closed");
            }
        }
    }
}
