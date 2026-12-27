//! SUSPEND (SUSPENDCommand.cc 41-343) and UNSUSPEND (UNSUSPENDCommand.cc 41-221): a user's access on a channel
//! suspended or its suspension cancelled; or, by an admin, a user account suspended or unsuspended globally.
//!
//! A first word starting with neither `#` nor `*` names a user account: the global forms (`global_suspend`,
//! `global_unsuspend`), at admin level 750. Otherwise the channel forms (`channel_suspend`, `channel_unsuspend`) at
//! access 100 (600 on `*` to suspend, 800 to unsuspend). The level is changed as GNUWorld
//! changes its cached `sqlLevel` and committed with every column ([`Cservice::commit_level`]); the user row as R7
//! writes it (`flags` and the update columns), read back so that its account flags are pushed (`sendAccountFlags`).

use std::collections::BTreeSet;

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::access::ADMIN_CHANNEL;
use crate::cache::records::{Level, User, channel_flags, user_flags};
use crate::channel::net_channel;
use crate::commands::adduser::{MANAGER_NOTE_BELOW, c_atoi};
use crate::commands::chaninfo::{EV_USER_SUSPEND, EV_USER_UNSUSPEND, NOT_REGISTERED};
use crate::commands::common::modif_by;
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::remuser::DOESNT_HAVE_ACCESS;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::store::users;
use crate::text::{extract_time, is_numeric, is_time_spec, pretty_duration};

/// `level::suspend` (levels.h 67).
pub const LEVEL_SUSPEND: i32 = 100;
/// `adminlevel::suspend` (levels.h 36): SUSPEND on `*`.
pub const ADMIN_LEVEL_SUSPEND: i32 = 600;
/// `level::unsuspend` (levels.h 68).
pub const LEVEL_UNSUSPEND: i32 = 100;
/// `adminlevel::unsuspend` (levels.h 37): UNSUSPEND on `*`.
pub const ADMIN_LEVEL_UNSUSPEND: i32 = 800;
/// `level::globalsuspend` (levels.h 92), an admin level.
pub const LEVEL_GLOBALSUSPEND: i32 = 750;
/// `language::no_longer_auth` (responses.h 110).
pub const NO_LONGER_AUTH: i32 = 74;
/// `language::suspend_access_higher` (responses.h 171).
pub const SUSPEND_ACCESS_HIGHER: i32 = 135;
/// `language::inval_suspend_dur` (responses.h 173).
pub const INVAL_SUSPEND_DUR: i32 = 137;
/// `language::susp_cancelled` (responses.h 174).
pub const SUSP_CANCELLED: i32 = 138;
/// `language::already_susp` (responses.h 175).
pub const ALREADY_SUSP: i32 = 139;
/// `language::susp_set` (responses.h 176).
pub const SUSP_SET: i32 = 140;
/// `language::isnt_suspended` (responses.h 182).
pub const ISNT_SUSPENDED: i32 = 146;
/// `language::acc_susp` (responses.h 221).
pub const ACC_SUSP: i32 = 185;
/// `language::acc_unsusp` (responses.h 222).
pub const ACC_UNSUSP: i32 = 186;
/// `language::reason_must` (responses.h 228).
pub const REASON_MUST: i32 = 192;
/// The longest suspension, in seconds (SUSPENDCommand.cc 229: "Greater than a year?").
pub const MAX_SUSPEND: i64 = 32_140_800;
/// The suspension when no duration is given (SUSPENDCommand.cc 211).
pub const DEFAULT_SUSPEND: i64 = 3 * 3600;
/// The highest suspend level (SUSPENDCommand.cc 308).
pub const MAX_SUSPEND_LEVEL: i32 = 500;
/// A reason's shortest and longest lengths, in bytes (SUSPENDCommand.cc 248, 297; UNSUSPENDCommand.cc 185).
pub const REASON_LEN: (usize, usize) = (2, 300);
/// The reason of a suspension given none (SUSPENDCommand.cc 237).
pub const NO_REASON: &str = "No reason supplied.";
/// The refusal of a suspension set at a level above the sender's (SUSPENDCommand.cc 244-245, UNSUSPENDCommand.cc
/// 178-179).
pub const HIGHER_SUSPEND_LEVEL: &str =
    "Cannot unsuspend a user that was suspended at a higher level than your own access.";
/// A failed commit of a suspension's cancellation (SUSPENDCommand.cc 262, UNSUSPENDCommand.cc 198).
pub const UPDATE_FAILED: &str = "Error updating channel status.";
/// The `insuf_access` default of SUSPEND and UNSUSPEND.
const INSUF_DEFAULT: &str = "Sorry, you have insufficient access to perform that command.";

/// Whether `word` names a user account rather than a channel (SUSPENDCommand.cc 60, UNSUSPENDCommand.cc 65).
fn names_account(word: &str) -> bool {
    !word.starts_with('#') && !word.starts_with('*')
}

/// `st.assemble(n)` (libgnuworld/StringTokenizer.cc 182-213): the words from the `n`th joined by a space, empty when
/// there are none.
fn assemble(words: &[&str], n: usize) -> String {
    words.get(n..).map(|w| w.join(" ")).unwrap_or_default()
}

/// SUSPEND (see the module documentation): fewer than three words is the usage (true); logged in.
pub async fn suspend(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    if names_account(req.words[1]) {
        return global_suspend(m, ctx, net, req, &user).await;
    }
    channel_suspend(m, ctx, net, req, &user).await
}

/// UNSUSPEND (see the module documentation): fewer than two words is the usage (true); a client not logged in gets
/// `isAuthed`'s notice and then `no_longer_auth` (74, English: GNUWorld's user is NULL), U4.
pub async fn unsuspend(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        let text = m.texts().response(
            None,
            NO_LONGER_AUTH,
            "Sorry, you are not authorised with me.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    };
    if names_account(req.words[1]) {
        return global_unsuspend(m, ctx, net, req, &user).await;
    }
    channel_unsuspend(m, ctx, net, req, &user).await
}

impl Cservice {
    /// User `user_id`'s `F_GLOBAL_SUSPEND` set (`on`) or cleared and the row written (`sqlUser::commit(theClient)`,
    /// `last_updated_by` the client's `nick!ident@host` `by`; R7), then read back, which pushes its account flags to
    /// its sessions (`sendAccountFlags`, cservice.cc 9082-9090). A failed write is logged; GNUWorld does not check it.
    async fn set_global_suspend(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user: &User,
        on: bool,
        by: &str,
    ) {
        let flags = if on {
            user.flags | user_flags::F_GLOBAL_SUSPEND
        } else {
            user.flags & !user_flags::F_GLOBAL_SUSPEND
        };
        let written = match self.store.as_ref().map(|s| s.pool().clone()) {
            Some(pool) => users::set_flags(&pool, user.id, flags, by)
                .await
                .map_err(|e| e.to_string()),
            None => Err("no database".to_owned()),
        };
        match written {
            Ok(()) => self.reload_user(ctx, net, user.id).await,
            Err(e) => ctx.log_event(
                LogLevel::ERROR,
                None,
                &format!("writing the global suspension of {}: {e}", user.user_name),
            ),
        }
    }

    /// `sqlUser::writeEvent(event, theUser, message)` of user `target` by `by` (sqlUser.cc 286-301); a failed write is
    /// logged (GNUWorld ignores it).
    async fn write_event(&self, ctx: &Ctx, target: &User, event: i32, message: &str, by: &str) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        if let Err(e) = users::insert_userlog(&pool, target.id, event, message, by).await {
            ctx.log_event(
                LogLevel::WARN,
                None,
                &format!("userlog of {}: {e}", target.user_name),
            );
        }
    }
}

/// The global SUSPEND (SUSPENDCommand.cc 60-145): admin level 0 is the usage (true), below 750 refused (3, true); the
/// target unknown (73, true); its admin level at or above the sender's (135, false); already suspended (true). Then
/// GLOBAL_SUSPEND set, the row written and the account flags pushed, the sender told, a `userlog` row (event 1, the
/// words after the name), and for each of the target's sessions: deopped in every registered STRICTOP channel it is
/// opped in (`deopSuspendedOnChan`; GNUWorld also drops the cached level there, U3) and told "Your user account has
/// been globally suspended."; the admin relay line. True.
async fn global_suspend(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
) -> bool {
    let lang = Some(user.language_id);
    let level = m.admin_access_level(Some(ctx), user, false, req.now_db);
    if level == 0 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    if level < LEVEL_GLOBALSUSPEND {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_DEFAULT);
        m.notice(ctx, req.from, &text);
        return true;
    }
    let Some(target) = m
        .cache
        .user_record(req.words[1], net)
        .map(|u| u.record.clone())
    else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "I don't know who %s is");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return true;
    };
    if m.admin_access_level(Some(ctx), &target, false, req.now_db) >= level {
        let text = m.texts().response(
            lang,
            SUSPEND_ACCESS_HIGHER,
            "Cannot suspend a user with equal or higher access than your own.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    if target.has(user_flags::F_GLOBAL_SUSPEND) {
        let text = format!(
            "{} is already suspended, you could always try execution?",
            target.user_name
        );
        m.notice(ctx, req.from, &text);
        return true;
    }
    m.set_global_suspend(ctx, net, &target, true, &req.nick_user_host)
        .await;
    let text = format!(
        "{} has been globally suspended and will have level 0 access in all channels until unsuspended.",
        target.user_name
    );
    m.notice(ctx, req.from, &text);
    m.write_event(
        ctx,
        &target,
        EV_USER_SUSPEND,
        &assemble(&req.words, 2),
        &user.user_name,
    )
    .await;
    let sessions = m
        .cache
        .user(target.id)
        .map(|u| u.rt.sessions.clone())
        .unwrap_or_default();
    // A channel is deopped once: `deopSuspendedOnChan` deops every session of the user there, which GNUWorld's own
    // channel state then shows as deopped for its other sessions.
    let mut deopped: BTreeSet<String> = BTreeSet::new();
    for session in sessions {
        let folded: Vec<String> = net
            .users
            .get(&session)
            .map(|u| u.channels.iter().cloned().collect())
            .unwrap_or_default();
        for key in folded {
            let Some(chan) = net.channels.get(&key) else {
                continue;
            };
            let opped = chan.members.get(&session).is_some_and(|mem| mem.op);
            let Some(id) = m.touch_channel(&chan.name, req.now_db) else {
                continue;
            };
            let strictop = m
                .cache
                .channel(id)
                .is_some_and(|c| c.record.has(channel_flags::F_STRICTOP));
            if strictop && opped && deopped.insert(key.clone()) {
                m.deop_suspended_on_chan(ctx, net, &chan.name, target.id, req.now_db);
            }
        }
        m.notice(
            ctx,
            session,
            "Your user account has been globally suspended.",
        );
    }
    let nick = net
        .users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default();
    let line = format!(
        "{nick} ({}) has globally suspended {}'s user account.",
        user.user_name, target.user_name
    );
    m.log_admin_message(ctx, net, &line);
    true
}

/// The global UNSUSPEND (UNSUSPENDCommand.cc 65-106): an admin level below 750 is the usage (true); the target unknown
/// (73, true); not suspended (true). Then GLOBAL_SUSPEND cleared, the row written and the account flags pushed, the
/// sender told, the target noted "Your user account's global suspension has been cancelled." (saved when it is
/// offline; GNUWorld's `updateUserLevels` reload is not needed, U3), a `userlog` row (event 2, empty), the admin relay
/// line. True.
async fn global_unsuspend(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
) -> bool {
    let lang = Some(user.language_id);
    if m.admin_access_level(Some(ctx), user, false, req.now_db) < LEVEL_GLOBALSUSPEND {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(target) = m
        .cache
        .user_record(req.words[1], net)
        .map(|u| u.record.clone())
    else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "I don't know who %s is");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return true;
    };
    if !target.has(user_flags::F_GLOBAL_SUSPEND) {
        m.notice(
            ctx,
            req.from,
            &format!("{} isn't suspended.", target.user_name),
        );
        return true;
    }
    m.set_global_suspend(ctx, net, &target, false, &req.nick_user_host)
        .await;
    m.notice(
        ctx,
        req.from,
        &format!("{} has been unsuspended.", target.user_name),
    );
    m.note_all_authed_clients(
        ctx,
        target.id,
        "Your user account's global suspension has been cancelled.",
    )
    .await;
    m.write_event(ctx, &target, EV_USER_UNSUSPEND, "", &user.user_name)
        .await;
    let nick = net
        .users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default();
    let line = format!(
        "{nick} ({}) has unsuspended {}'s user account.",
        user.user_name, target.user_name
    );
    m.log_admin_message(ctx, net, &line);
    true
}

/// SUSPEND's and UNSUSPEND's channel preamble: the channel registered (7, false), the sender's effective access at
/// `min` (`admin_min` on `*`; 3, false). The channel's id and name and the sender's access.
fn channel_preamble(
    m: &mut Cservice,
    ctx: &Ctx,
    req: &Request<'_>,
    user: &User,
    min: i32,
    admin_min: i32,
) -> Option<(i32, String, i32)> {
    let lang = Some(user.language_id);
    let Some(chan_id) = m.touch_channel(req.words[1], req.now_db) else {
        let text = m
            .texts()
            .response(lang, CHAN_NOT_REG, "Sorry, %s isn't registered with me.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return None;
    };
    let name = m.cache.channel(chan_id)?.record.name.clone();
    let level = m.effective_access_level(ctx, user.id, chan_id, true, req.now_db);
    if level < min || (req.words[1] == ADMIN_CHANNEL && level < admin_min) {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_DEFAULT);
        m.notice(ctx, req.from, &text);
        return None;
    }
    Some((chan_id, name, level))
}

/// SUSPEND's duration, suspend level and reason (SUSPENDCommand.cc 204-227) from the words of `<#channel> <username>
/// <duration> [level] [reason]`, the sender's access `level` being the suspend level's default: a fourth word that is
/// not a time spec makes the reason the words from it and the duration three hours; else the duration is
/// `extractTime(word, 60)`, and a fifth word that is numeric is the suspend level, any other the reason with what
/// follows; with a suspend level, the reason is the words from the sixth.
pub fn parse_suspension(words: &[&str], level: i32) -> (i64, i32, String) {
    let mut reason = String::new();
    let mut suspend_level = level;
    let duration = if is_time_spec(words[3]) {
        extract_time(words[3], 60)
    } else {
        reason = assemble(words, 3);
        DEFAULT_SUSPEND
    };
    if words.len() > 4 && reason.is_empty() {
        if is_numeric(words[4]) {
            suspend_level = c_atoi(words[4]);
        } else {
            reason = assemble(words, 4);
        }
    }
    if words.len() > 5 && reason.is_empty() {
        reason = assemble(words, 5);
    }
    (duration, suspend_level, reason)
}

/// Whether `reason` is 2 to 300 bytes long; when not, the sender is told `reason_must` (192).
fn reason_ok(
    m: &mut Cservice,
    ctx: &Ctx,
    req: &Request<'_>,
    lang: Option<i32>,
    reason: &str,
) -> bool {
    if (REASON_LEN.0..=REASON_LEN.1).contains(&reason.len()) {
        return true;
    }
    let text = m.texts().response(lang, REASON_MUST, "");
    let args = [Arg::Int(2), Arg::Int(300)];
    m.notice(ctx, req.from, &fill(&text, &args));
    false
}

/// The channel SUSPEND (SUSPENDCommand.cc 147-342): fewer than four words is the usage (true); the channel preamble;
/// the target unknown (73, true), without a level (75, true), at or above the sender's access (135, false). The
/// duration, suspend level and reason as [`parse_suspension`] reads them; a duration over a year is refused (137,
/// true); an empty reason is "No reason supplied.". A duration of 0 cancels the suspension ([`cancel_suspension`],
/// U4). Otherwise: a level suspended now (139, false); a reason not 2-300 bytes (192, false); a suspend level outside
/// 1..min(access, 500) is the sender's access. The level gets the expiry (now plus the duration), the suspender
/// (`nick!ident@host`), the suspend level, the reason and the last change, and is committed; under STRICTOP the
/// target's sessions are deopped; the sender is told when it expires (140); the target and, below 500, the managers
/// are noted when the target is not the sender. True.
async fn channel_suspend(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
) -> bool {
    if req.words.len() < 4 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let lang = Some(user.language_id);
    let Some((chan_id, chan_name, level)) =
        channel_preamble(m, ctx, req, user, LEVEL_SUSPEND, ADMIN_LEVEL_SUSPEND)
    else {
        return false;
    };
    let Some(target) = m
        .cache
        .user_record(req.words[2], net)
        .map(|u| u.record.clone())
    else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "I don't know who %s is");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[2])]));
        return true;
    };
    let usr_level = m.access_level(target.id, chan_id);
    if usr_level == 0 {
        let text = m.texts().response(
            lang,
            DOESNT_HAVE_ACCESS,
            "%s doesn't appear to have access in %s.",
        );
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan_name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return true;
    }
    if level <= usr_level {
        let text = m.texts().response(
            lang,
            SUSPEND_ACCESS_HIGHER,
            "Cannot suspend a user with equal or higher access than your own.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let (duration, mut suspend_level, mut reason) = parse_suspension(&req.words, level);
    if !(0..=MAX_SUSPEND).contains(&duration) {
        let text = m
            .texts()
            .response(lang, INVAL_SUSPEND_DUR, "Invalid suspend duration.");
        m.notice(ctx, req.from, &text);
        return true;
    }
    let Some(mut rec) = m.cache.level(target.id, chan_id).map(|l| l.record.clone()) else {
        return true;
    };
    if reason.is_empty() {
        NO_REASON.clone_into(&mut reason);
    }
    let found = Target {
        user,
        chan_id,
        chan_name: &chan_name,
        level,
        target: &target,
    };
    if duration == 0 {
        return cancel_suspension(m, ctx, net, req, &found, rec, &reason).await;
    }
    if rec.suspend_expires > req.now_db {
        let text = m
            .texts()
            .response(lang, ALREADY_SUSP, "%s is already suspended on %s");
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan_name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return false;
    }
    if !reason_ok(m, ctx, req, lang, &reason) {
        return false;
    }
    if suspend_level > level || suspend_level > MAX_SUSPEND_LEVEL || suspend_level <= 0 {
        suspend_level = level;
    }
    rec.suspend_expires = duration + req.now_db;
    rec.suspend_by.clone_from(&req.nick_user_host);
    rec.suspend_level = suspend_level;
    rec.suspend_reason = reason;
    rec.last_modif = req.now_db;
    rec.last_modif_by = modif_by(user, &req.nick_user_host);
    m.commit_level(ctx, net, &rec).await;
    let strictop = m
        .cache
        .channel(chan_id)
        .is_some_and(|c| c.record.has(channel_flags::F_STRICTOP));
    if net_channel(net, &chan_name).is_some() && strictop {
        m.deop_suspended_on_chan(ctx, net, &chan_name, target.id, req.now_db);
    }
    let text = m
        .texts()
        .response(lang, SUSP_SET, "SUSPENSION for %s will expire in %s");
    let left = pretty_duration(req.now_db - duration, req.now);
    let args = [Arg::Str(&target.user_name), Arg::Str(&left)];
    m.notice(ctx, req.from, &fill(&text, &args));
    if target.id != user.id {
        note_target_and_managers(m, ctx, &found, ACC_SUSP, "suspended").await;
    }
    true
}

/// Who a channel suspension or its cancellation is about.
struct Target<'a> {
    /// The sender's user.
    user: &'a User,
    /// The channel's id.
    chan_id: i32,
    /// The channel's name.
    chan_name: &'a str,
    /// The sender's effective access on it.
    level: i32,
    /// The target user.
    target: &'a User,
}

/// The target noted `id` (185 or 186, in its language, with the channel) and, below 500, the managers noted `%s
/// <verb> %s's access on channel %s` (SUSPENDCommand.cc 272-283, 330-340; UNSUSPENDCommand.cc 208-218).
async fn note_target_and_managers(
    m: &mut Cservice,
    ctx: &Ctx,
    t: &Target<'_>,
    id: i32,
    verb: &str,
) {
    let text = m.texts().response(Some(t.target.language_id), id, "");
    m.note_all_authed_clients(ctx, t.target.id, &fill(&text, &[Arg::Str(t.chan_name)]))
        .await;
    if t.level < MANAGER_NOTE_BELOW {
        let text = format!(
            "{} {verb} {}'s access on channel {}",
            t.user.user_name, t.target.user_name, t.chan_name
        );
        m.note_channel_manager(ctx, t.chan_id, &text).await;
    }
}

/// A suspension's cancellation, committed: expiry 0, no suspender, no reason, the last change set (the suspend level
/// kept); a failed commit is "Error updating channel status." with an ERROR log line (false). Told by 138; the target
/// and, below 500, the managers noted when the target is not the sender. True.
async fn commit_cancellation(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    t: &Target<'_>,
    mut rec: Level,
) -> bool {
    rec.suspend_expires = 0;
    rec.suspend_by.clear();
    rec.suspend_reason.clear();
    rec.last_modif = req.now_db;
    rec.last_modif_by = modif_by(t.user, &req.nick_user_host);
    if !m.commit_level(ctx, net, &rec).await.ok() {
        m.notice(ctx, req.from, UPDATE_FAILED);
        ctx.log_event(LogLevel::ERROR, None, "Failed to commit sqlLevel record");
        return false;
    }
    let text = m.texts().response(
        Some(t.user.language_id),
        SUSP_CANCELLED,
        "SUSPENSION for %s is cancelled",
    );
    m.notice(
        ctx,
        req.from,
        &fill(&text, &[Arg::Str(&t.target.user_name)]),
    );
    if t.target.id != t.user.id {
        note_target_and_managers(m, ctx, t, ACC_UNSUSP, "unsuspended").await;
    }
    true
}

/// SUSPEND with a duration of 0 (SUSPENDCommand.cc 239-286, U4): a suspension set at a level above the sender's
/// access is refused (false); the reason (not stored) must be 2-300 bytes (192, false); then the cancellation is
/// committed ([`commit_cancellation`]).
async fn cancel_suspension(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    t: &Target<'_>,
    rec: Level,
    reason: &str,
) -> bool {
    if rec.suspend_level > t.level {
        m.notice(ctx, req.from, HIGHER_SUSPEND_LEVEL);
        return false;
    }
    if !reason_ok(m, ctx, req, Some(t.user.language_id), reason) {
        return false;
    }
    commit_cancellation(m, ctx, net, req, t, rec).await
}

/// The channel UNSUSPEND (UNSUSPENDCommand.cc 108-220): fewer than three words is the usage (true); the channel
/// preamble; the target unknown ("I don't know who %s is", true); without a level (73 with the target's name, U4,
/// true); not suspended (146, false); its access at or above the sender's (false); suspended at a level above the
/// sender's access (false); a reason, given, must be 2-300 bytes (192, false; not stored, U4). Then the cancellation
/// is committed ([`commit_cancellation`]).
async fn channel_unsuspend(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let lang = Some(user.language_id);
    let Some((chan_id, chan_name, level)) =
        channel_preamble(m, ctx, req, user, LEVEL_UNSUSPEND, ADMIN_LEVEL_UNSUSPEND)
    else {
        return false;
    };
    let Some(target) = m
        .cache
        .user_record(req.words[2], net)
        .map(|u| u.record.clone())
    else {
        m.notice(
            ctx,
            req.from,
            &format!("I don't know who {} is", req.words[2]),
        );
        return true;
    };
    let Some(rec) = m.cache.level(target.id, chan_id).map(|l| l.record.clone()) else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "I don't know who %s is");
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan_name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return true;
    };
    if rec.suspend_expires == 0 {
        let text = m
            .texts()
            .response(lang, ISNT_SUSPENDED, "%s isn't suspended on %s");
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan_name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return false;
    }
    if rec.access >= level {
        m.notice(
            ctx,
            req.from,
            "Cannot unsuspend a user with equal or higher access than your own.",
        );
        return false;
    }
    if rec.suspend_level > level {
        m.notice(ctx, req.from, HIGHER_SUSPEND_LEVEL);
        return false;
    }
    if req.words.len() >= 4 && !reason_ok(m, ctx, req, lang, &assemble(&req.words, 3)) {
        return false;
    }
    let found = Target {
        user,
        chan_id,
        chan_name: &chan_name,
        level,
        target: &target,
    };
    commit_cancellation(m, ctx, net, req, &found, rec).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
