//! Temporary pseudo-users: a short-lived user that sends a few lines and quits.

use std::sync::atomic::Ordering;

use rustworld_mesh::{MsgKind, MsgTarget};

use crate::temp_pseudo::{self, TempError, TempGuard, TempId, TempPseudo, TempRequest};

use super::{Ctx, HostRequest};

impl Ctx {
    /// Introduces a temporary pseudo-user `spec`, sends `lines` (target, kind, text) from it in order and quits it with
    /// `quit`; see [`crate::temp_pseudo`]. Never blocks. `NetEvent::TempDone` with the returned id reports the end.
    ///
    /// Refused at once, with nothing sent, when the grant lacks `pseudo` or a scope a line needs, the nick matches none
    /// of the globs the manifest declares in `temp_nicks` or is another module's pseudo-user nick or stealth name
    /// ([`TempError::NotAllowed`]),
    /// the nick is in use in the current state ([`TempError::NickInUse`]), another temporary user of this module
    /// is still active ([`TempError::Busy`]), the instance started one less than [`temp_pseudo::TEMP_COOLDOWN`] ago
    /// ([`TempError::RateLimited`]), or the lines (1 to [`temp_pseudo::MAX_TEMP_LINES`]), nick, ident or host are
    /// malformed ([`TempError::Invalid`]). A full or closed host queue is [`TempError::Host`].
    pub fn send_as_temp(
        &self,
        spec: TempPseudo,
        lines: Vec<(MsgTarget, MsgKind, String)>,
        quit: String,
    ) -> Result<TempId, TempError> {
        let parts = &self.inner.parts;
        let (spec, lines, quit) = temp_pseudo::prepare(
            &parts.instance,
            &parts.granted,
            &parts.temp_nicks,
            &parts.temp,
            &self.snapshot(),
            spec,
            lines,
            quit,
        )?;
        // The guard serialises the calls of this load, so the cooldown check and the record below cannot race.
        let guard = TempGuard::acquire(&self.inner.temp_active).ok_or(TempError::Busy)?;
        if let Some(retry_after) = parts.temp.cooldown(&parts.instance) {
            return Err(TempError::RateLimited { retry_after });
        }
        let id = TempId(parts.action_ids.fetch_add(1, Ordering::Relaxed));
        // On failure the request, and with it the guard, is dropped: the module is not left busy.
        parts
            .host
            .try_send(HostRequest::SendAsTemp {
                instance: parts.instance.clone(),
                generation: parts.generation,
                request: TempRequest {
                    id,
                    spec,
                    lines,
                    quit,
                    _guard: guard,
                },
            })
            .map_err(|e| TempError::Host(e.into()))?;
        parts.temp.started(&parts.instance);
        Ok(id)
    }
}
