//! ADDCOMMENT (ADDCOMMENTCommand.cc 33-73): an admin's comment on a user, a `userlog` row.
//!
//! `ADDCOMMENT <username> <comment>`: logged in, without a notice when not (`isAuthed(theClient, false)`); an admin
//! level below 600 is refused silently (false); the target known (73, false). The comment (the words after the name,
//! empty when there are none) is written as a `userlog` row of event 5 (`EV_COMMENT`), `<comment> (By <user>)`
//! (`sqlUser::writeEvent`), and the sender told `Comment Blanked for <user>.` (1025) or `Done. Added comment to <user>`
//! (1026): responses of RustWorld's own for GNUWorld's hard-coded English ([`crate::commands::responses`], U4h). True.

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::commands::chaninfo::{EV_USER_COMMENT, NOT_REGISTERED};
use crate::commands::responses;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::store::users;

/// `level::addcommentcmd` (levels.h 85), an admin level.
pub const LEVEL_ADDCOMMENT: i32 = 600;

/// ADDCOMMENT `<username> <comment>` (see the module documentation).
pub async fn addcomment(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_user(req.from) else {
        return false;
    };
    if m.admin_access_level(Some(ctx), &user, false, req.now_db) < LEVEL_ADDCOMMENT {
        return false;
    }
    let lang = Some(user.language_id);
    let Some(target) = m
        .cache
        .user_record(req.words[1], net)
        .map(|u| u.record.clone())
    else {
        let text = m.texts().response(lang, NOT_REGISTERED, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return false;
    };
    let comment = req.words.get(2..).map(|w| w.join(" ")).unwrap_or_default();
    if let Some(pool) = m.store.as_ref().map(|s| s.pool().clone())
        && let Err(e) =
            users::insert_userlog(&pool, target.id, EV_USER_COMMENT, &comment, &user.user_name)
                .await
    {
        ctx.log_event(
            LogLevel::WARN,
            None,
            &format!("userlog of {}: {e}", target.user_name),
        );
    }
    let r = if req.words.len() == 2 {
        responses::COMMENT_BLANKED
    } else {
        responses::COMMENT_ADDED
    };
    let text = fill(&m.own_response(lang, r), &[Arg::Str(&target.user_name)]);
    m.notice(ctx, req.from, &text);
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
