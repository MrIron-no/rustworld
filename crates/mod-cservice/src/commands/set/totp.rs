//! SET TOTP ON and CONFIRM (SETCommand.cc 349-435, commented out in GNUWorld; V3), behind `allow_irc_totp` and
//! `enable_totp` (task cs7-user). Until then answered `invalid_option`.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::User;
use crate::dispatch::Request;

/// SET TOTP with `value` (word 2, upper case) for `user`, the sender's.
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    _net: &State,
    req: &Request<'_>,
    _user: &User,
    _value: &str,
) -> bool {
    super::invalid_option(m, ctx, req)
}
