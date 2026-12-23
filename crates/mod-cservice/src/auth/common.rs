//! `doCommonAuth` (cservice.cc 8379-8817): what a successful login does.

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};

use crate::Cservice;

impl Cservice {
    /// `doCommonAuth` for `session` and user `user_id` at local time `now` and database time `now_db`: the binding.
    pub(crate) async fn do_common_auth(
        &mut self,
        _ctx: &Ctx,
        _net: &State,
        session: SessionId,
        user_id: i32,
        now: i64,
        _now_db: i64,
    ) {
        self.cache.bind(session, user_id, now);
    }
}
