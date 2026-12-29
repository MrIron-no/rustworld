//! SET's user options (SETCommand.cc 77-347): INVISIBLE, NOADDUSER, AUTOHIDE, CERTONLY, DISABLEAUTH, NOPURGE, LANG and,
//! with `allow_set_maxlogins`, MAXLOGINS (task cs7-user). Until then every one is answered `invalid_option`.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::User;
use crate::dispatch::Request;

/// User option `option` (upper case, one [`super::user_route`] sends here) with `value` (word 2, upper case) for
/// `user`, the sender's.
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    _net: &State,
    req: &Request<'_>,
    _user: &User,
    _option: &str,
    _value: &str,
) -> bool {
    super::invalid_option(m, ctx, req)
}
