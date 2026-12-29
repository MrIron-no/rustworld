//! SET's channel manager options (SETCommand.cc 885-997, 1304-1630): NOOP, STRICTOP, OPLOG, AUTOTOPIC, AUTOJOIN,
//! USERFLAGS, MODE, DESCRIPTION (DESC) and URL (task cs7-manager). Until then every one is answered `mode_invalid`.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::ChannelSet;
use crate::Cservice;
use crate::dispatch::Request;

/// Channel manager option `set.option` (one of [`super::MANAGER_OPTIONS`]).
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    _net: &State,
    req: &Request<'_>,
    _set: &ChannelSet,
) -> bool {
    super::mode_invalid(m, ctx, req)
}
