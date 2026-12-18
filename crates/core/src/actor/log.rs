//! Posting IRC log lines through a module's pseudo-user, or as server notices when it has none.

use rustworld_mesh::{Action, MeshCommand, MsgKind, MsgTarget, Source};
use tokio::sync::mpsc;

use crate::handle::LogPost;
use crate::module::ModuleState;

use super::{Actor, LOG_TARGET, MAX_LOG_PENDING};

impl Actor {
    /// Posts an IRC log line as `via`'s own pseudo-user. When `via` is a module without one on the network (a stealth
    /// module, one whose pseudo-user is not introduced yet or was taken off by a nick collision, one that is not
    /// running), the line goes out as a `NOTICE` from the member's server instead (ircu3's `server.notice` scope). A
    /// `via` that names no loaded module drops the line with a DEBUG. Only a `Message` to a channel is ever submitted
    /// here: `Privmsg` from `via`'s session, or `Notice` from the server.
    ///
    /// The submission is `try_send` only: a log line never waits for room in the mesh command queue, never spends
    /// the iteration's [`SEND_BUDGET`] and never starts the mesh cooldown. If the queue is full, the line is dropped
    /// with a DEBUG.
    pub(super) fn post_log_line(&mut self, post: LogPost) {
        let Some(module) = self
            .host
            .status()
            .into_iter()
            .find(|s| s.instance == post.via)
        else {
            tracing::debug!(target: LOG_TARGET, via = %post.via, "irc log line dropped: via names no module");
            return;
        };
        let session = module
            .pseudo
            .filter(|_| module.state == ModuleState::Running);
        let (source, kind) = match session {
            Some(session) => (Source::Pseudo(session), MsgKind::Privmsg),
            None => (Source::Server, MsgKind::Notice),
        };
        let id = self.next_id();
        let action = Action::Message {
            source,
            target: MsgTarget::Channel(post.channel),
            kind,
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
