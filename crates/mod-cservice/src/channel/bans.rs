//! `banMatch` (banMatcher.cc 40-55) and `isBannedOnChan` (cservice.cc 5023-5041) over the cached bans (T3), and the
//! ban checks that act on a match, `checkBansOnJoin` (5051-5075) and `doAllBansOnChan` (4707-4737), which land with
//! the bans in phase 8 and are inert until then: their call sites are in place and they report no ban.

use rustworld_core::Ctx;
use rustworld_core::query::{displayed_host, hidden_host};
use rustworld_mesh::{SessionId, State, User};

use crate::Cservice;
use crate::cache::records::Ban;
use crate::text::{gnuworld_match, match_client};

/// `banMatch(banMask, theClient)` (banMatcher.cc 40-55) of `user` in `net`: a mask without `@` matches no one; else
/// GNUWorld's `match(mask, client)` (the nick, the ident, then the real host, the shown host or the IP, a block
/// holding the IP: [`match_client`]); else, for a client with an account (`isModeR`) without `+x`, the mask against
/// the hidden form `nick!ident@<account><hidden-host suffix>`.
pub fn ban_match(mask: &str, net: &State, user: &User) -> bool {
    if !mask.contains('@') {
        return false;
    }
    let shown = displayed_host(net, user);
    if match_client(
        mask,
        &user.nick,
        &user.ident,
        &[&user.host, &shown, &user.ip],
    ) {
        return true;
    }
    if user.account.is_some() && !user.umodes.hidden_host {
        let hidden = format!("{}!{}@{}", user.nick, user.ident, hidden_host(net, user));
        return gnuworld_match(mask, &hidden);
    }
    false
}

impl Cservice {
    /// `isBannedOnChan(theChan, theClient)` (cservice.cc 5023-5041): the first ban of channel `channel_id`, in id order
    /// (`banList`, a `std::map` by id), that [`ban_match`]es `session`. Expiry is not looked at, as in GNUWorld.
    pub fn is_banned_on_chan(
        &self,
        net: &State,
        channel_id: i32,
        session: SessionId,
    ) -> Option<Ban> {
        let user = net.users.get(&session)?;
        self.cache
            .channel_bans(channel_id)
            .find(|b| ban_match(&b.banmask, net, user))
            .cloned()
    }

    /// `doAllBansOnChan(tmpChan)` (cservice.cc 4707-4737): phase 8, inert until then (T3).
    pub(crate) fn do_all_bans_on_chan(&mut self, _ctx: &Ctx, _net: &State, _name: &str) {}
}
