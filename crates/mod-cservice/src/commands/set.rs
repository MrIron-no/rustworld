//! SET (SETCommand.cc 58-2034): a user option (word 1 without `#`) or a channel option, in GNUWorld's order:
//!
//! 1. fewer than 3 words: the usage, true (61-64);
//! 2. not logged in: the notice, false (68-71);
//! 3. word 1 not starting with `#` (`*` too): the user options ([`user`], [`totp`]; 77-440), `option` word 1 upper and
//!    `value` word 2 upper; a name no user option takes (MAXLOGINS without `allow_set_maxlogins`, TOTP without
//!    `allow_irc_totp` and `enable_totp`, V12, V3) is `invalid_option` (158), true (437-439);
//! 4. else the channel: unregistered is `chan_not_reg` (7) with word 1 as typed, false (446-454); the sender's
//!    effective level (`getEffectiveAccessLevel(…, false)`, 458), `option` word 2 upper, `value` word 3 upper and
//!    `reason` the words from 4 on (459-471, [`channel_words`]);
//! 5. LOCKED first ([`admin::locked`], 477-505), so an admin can always turn it off;
//! 6. a LOCKED channel refuses an admin below 600 (1038, the registered name), true (511-520);
//! 7. the option by name, to [`admin`] or [`manager`]; any other name (phase 9's, V2; KEYWORDS, NONOTES, NOVOICE,
//!    WELCOME; anything) is `mode_invalid` (117), true (2029-2031).
//!
//! The routing lists every option name of phase 7 ([`USER_OPTIONS`], [`ADMIN_OPTIONS`], [`MANAGER_OPTIONS`]); each
//! module answers its own names. The replies they share are here: [`syntax_on_off`], [`set_status`] and the two gates.

pub mod admin;
pub mod manager;
pub mod totp;
pub mod user;

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::cache::records::{Channel, User, channel_flags};
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::responses;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::{Config, Cservice};

/// `language::set_cmd_status` (responses.h 134).
pub const SET_CMD_STATUS: i32 = 98;
/// `language::set_cmd_syntax_on_off` (responses.h 135).
pub const SET_CMD_SYNTAX_ON_OFF: i32 = 99;
/// `language::mode_invalid` (responses.h 153).
pub const MODE_INVALID: i32 = 117;
/// `language::invalid_option` (responses.h 194).
pub const INVALID_OPTION: i32 = 158;
/// `level::set::locked` (levels.h): LOCKED's admin level, and the level a LOCKED channel's settings need.
pub const LEVEL_LOCKED: i32 = 600;
/// The `insuf_access` default of the channel manager options (SETCommand.cc 889-890 and the others).
pub const NOT_ENOUGH_ACCESS: &str = "You do not have enough access!";

/// The user options of phase 7 besides MAXLOGINS and TOTP, which their switches route ([`user_route`]).
pub const USER_OPTIONS: [&str; 7] = [
    "INVISIBLE",
    "NOADDUSER",
    "AUTOHIDE",
    "CERTONLY",
    "DISABLEAUTH",
    "NOPURGE",
    "LANG",
];
/// The admin channel flags of phase 7 besides LOCKED ([`admin::locked`]).
pub const ADMIN_OPTIONS: [&str; 11] = [
    "CAUTION", "NOREG", "SPECIAL", "NEVERREG", "NOPURGE", "SUSPEND", "TEMPMAN", "VACATION",
    "NOFORCE", "MIA", "COMMENT",
];
/// The channel manager options of phase 7.
pub const MANAGER_OPTIONS: [&str; 10] = [
    "NOOP",
    "STRICTOP",
    "OPLOG",
    "AUTOTOPIC",
    "AUTOJOIN",
    "USERFLAGS",
    "MODE",
    "DESCRIPTION",
    "DESC",
    "URL",
];

/// Where a user option goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRoute {
    /// [`user::run`].
    User,
    /// [`totp::run`].
    Totp,
}

/// The module of user option `option` (upper case) with `config`'s switches; `None`: `invalid_option`.
pub fn user_route(config: &Config, option: &str) -> Option<UserRoute> {
    match option {
        "MAXLOGINS" if config.allow_set_maxlogins => Some(UserRoute::User),
        "TOTP" if config.allow_irc_totp && config.enable_totp => Some(UserRoute::Totp),
        o if USER_OPTIONS.contains(&o) => Some(UserRoute::User),
        _ => None,
    }
}

/// A channel option being set: what SETCommand.cc 442-471 read.
#[derive(Debug, Clone)]
pub struct ChannelSet {
    /// The sender's user.
    pub user: User,
    /// The registered channel, as cached when SET started.
    pub chan: Channel,
    /// The sender's effective level on it (`getEffectiveAccessLevel(theUser, theChan, false)`, 458).
    pub level: i32,
    /// Word 2, upper case.
    pub option: String,
    /// Word 3, upper case; empty with 3 words.
    pub value: String,
    /// The words from 4 on, joined by one space (`st.assemble(4)`); empty with fewer than 5 words.
    pub reason: String,
}

/// `option`, `value` and `reason` of a channel SET's `words` (SETCommand.cc 459-471; ASCII upper case as
/// `string_upper`).
pub fn channel_words(words: &[&str]) -> (String, String, String) {
    let option = words
        .get(2)
        .map_or_else(String::new, |w| w.to_ascii_uppercase());
    let value = words
        .get(3)
        .map_or_else(String::new, |w| w.to_ascii_uppercase());
    let reason = words.get(4..).map(|w| w.join(" ")).unwrap_or_default();
    (option, value, reason)
}

/// `ON` → true, `OFF` → false, anything else none (the value is upper case already).
pub fn on_off(value: &str) -> Option<bool> {
    match value {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    }
}

/// `set_cmd_syntax_on_off` (99, "value of %s must be ON or OFF") with `option` upper, to the sender in its language.
pub fn syntax_on_off(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, option: &str) {
    let text = m.texts().response(
        req.language,
        SET_CMD_SYNTAX_ON_OFF,
        "value of %s must be ON or OFF",
    );
    let text = fill(&text, &[Arg::Str(&option.to_ascii_uppercase())]);
    m.notice(ctx, req.from, &text);
}

/// `set_cmd_status` (98, "%s for %s is %s") in `language`: `option` upper, the channel's registered name `channel` and
/// `value` (`ON`, `OFF`, or MODE's modes).
pub fn status_text(
    m: &Cservice,
    language: Option<i32>,
    option: &str,
    channel: &str,
    value: &str,
) -> String {
    let text = m
        .texts()
        .response(language, SET_CMD_STATUS, "%s for %s is %s");
    fill(
        &text,
        &[
            Arg::Str(&option.to_ascii_uppercase()),
            Arg::Str(channel),
            Arg::Str(value),
        ],
    )
}

/// [`status_text`] to the sender in its language, with `ON` or `OFF`.
pub fn set_status(
    m: &mut Cservice,
    ctx: &Ctx,
    req: &Request<'_>,
    option: &str,
    channel: &str,
    on: bool,
) {
    let text = status_text(
        m,
        req.language,
        option,
        channel,
        if on { "ON" } else { "OFF" },
    );
    m.notice(ctx, req.from, &text);
}

/// Whether `user`'s admin level (`getAdminAccessLevel(theUser)`, verify false) is at least `needed`; when it is not,
/// the usage line is sent ("No need to tell users about admin commands", SETCommand.cc 480-484 and the like).
pub fn admin_gate(
    m: &mut Cservice,
    ctx: &Ctx,
    req: &Request<'_>,
    user: &User,
    needed: i32,
) -> bool {
    if m.admin_access_level(Some(ctx), user, false, req.now_db) < needed {
        m.notice(ctx, req.from, &req.command.usage());
        return false;
    }
    true
}

/// Whether the sender's effective `level` is at least `needed`; when it is not, `insuf_access` (3, "You do not have
/// enough access!") is sent (SETCommand.cc 888-891 and the like).
pub fn level_gate(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, level: i32, needed: i32) -> bool {
    if level < needed {
        let text = m
            .texts()
            .response(req.language, INSUF_ACCESS, NOT_ENOUGH_ACCESS);
        m.notice(ctx, req.from, &text);
        return false;
    }
    true
}

/// `invalid_option` (158, "Invalid option.") to the sender; true (SETCommand.cc 437-439).
pub fn invalid_option(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>) -> bool {
    let text = m
        .texts()
        .response(req.language, INVALID_OPTION, "Invalid option.");
    m.notice(ctx, req.from, &text);
    true
}

/// `mode_invalid` (117, "ERROR: Invalid channel setting.") to the sender; true (SETCommand.cc 2029-2031).
pub fn mode_invalid(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>) -> bool {
    let text = m.texts().response(
        req.language,
        MODE_INVALID,
        "ERROR: Invalid channel setting.",
    );
    m.notice(ctx, req.from, &text);
    true
}

/// SET (see the module documentation).
pub async fn set(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    if !req.words[1].starts_with('#') {
        let option = req.words[1].to_ascii_uppercase();
        let value = req.words[2].to_ascii_uppercase();
        return match user_route(&m.config, &option) {
            Some(UserRoute::User) => user::run(m, ctx, net, req, &user, &option, &value).await,
            Some(UserRoute::Totp) => totp::run(m, ctx, net, req, &user, &value).await,
            None => invalid_option(m, ctx, req),
        };
    }
    let Some(chan_id) = m.touch_channel(req.words[1], req.now_db) else {
        let text = m.texts().response(
            req.language,
            CHAN_NOT_REG,
            "Sorry, %s isn't registered with me.",
        );
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return false;
    };
    let Some(chan) = m.cache.channel(chan_id).map(|c| c.record.clone()) else {
        return false;
    };
    let level = m.effective_access_level(ctx, user.id, chan_id, false, req.now_db);
    let (option, value, reason) = channel_words(&req.words);
    let set = ChannelSet {
        user,
        chan,
        level,
        option,
        value,
        reason,
    };
    if set.option == "LOCKED"
        && let Some(done) = admin::locked(m, ctx, net, req, &set).await
    {
        return done;
    }
    if set.chan.has(channel_flags::F_LOCKED)
        && m.admin_access_level(Some(ctx), &set.user, false, req.now_db) < LEVEL_LOCKED
    {
        let text = m.own_response(req.language, responses::CHANNEL_LOCKED);
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&set.chan.name)]));
        return true;
    }
    if ADMIN_OPTIONS.contains(&set.option.as_str()) {
        return admin::run(m, ctx, net, req, &set).await;
    }
    if MANAGER_OPTIONS.contains(&set.option.as_str()) {
        return manager::run(m, ctx, net, req, &set).await;
    }
    mode_invalid(m, ctx, req)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
