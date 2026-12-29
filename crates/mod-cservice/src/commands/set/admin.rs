//! SET's admin channel flags (SETCommand.cc 477-883, 1632-1659): LOCKED, CAUTION, NOREG, SPECIAL, NEVERREG, NOPURGE,
//! SUSPEND, TEMPMAN, VACATION, NOFORCE, MIA and COMMENT (task cs7-admin). Until then LOCKED falls through to the
//! locked-channel check and every other one is answered `mode_invalid`.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::ChannelSet;
use crate::Cservice;
use crate::dispatch::Request;

/// SET LOCKED (477-505), before the locked-channel check: `Some` with the command's result when it answered, `None`
/// to go on to the check.
pub async fn locked(
    _m: &mut Cservice,
    _ctx: &Ctx,
    _net: &State,
    _req: &Request<'_>,
    _set: &ChannelSet,
) -> Option<bool> {
    None
}

/// Admin channel option `set.option` (one of [`super::ADMIN_OPTIONS`]).
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    _net: &State,
    req: &Request<'_>,
    _set: &ChannelSet,
) -> bool {
    super::mode_invalid(m, ctx, req)
}
