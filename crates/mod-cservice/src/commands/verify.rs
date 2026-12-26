//! ISREG (ISREGCommand.cc 32-55) and VERIFY (VERIFYCommand.cc 31-203). Neither needs a login.
//!
//! VERIFY's answers, in GNUWorld's order: a nick not on the network (5); a service (`+k`, 159); a client not logged
//! in (147 for an IRC operator, else 148); a user with no admin level (with `verify`, so alumni count) and no coder
//! level (149); an alumnus (183); the admin bands 1-500 (150), 501-949 (151) and 950-1000 (152); then the coder
//! bands. GNUWorld comments the coder answers out (157-200) and sets the coder level to 0 (102); the port has them
//! (D16), with the bands of levels.h's constants (S4): 1-199 Coder-Com Representative (160), 200-399 Contributer
//! (161), 400-498 Developer (162), 499 and above Senior (163). The coder level is the effective level on
//! `coder_channel`, without notices, 0 when the channel is not registered (VERIFYCommand.cc 87-100).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::user_flags;
use crate::commands::common::{is_oper, nick_user_host};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `language::dont_see_them` (responses.h 37).
pub const DONT_SEE_THEM: i32 = 5;
/// `language::is_reg` (responses.h 98).
pub const IS_REG: i32 = 64;
/// `language::is_not_reg` (responses.h 99).
pub const IS_NOT_REG: i32 = 65;
/// `language::is_an_ircop` (responses.h 183).
pub const IS_AN_IRCOP: i32 = 147;
/// `language::is_not_logged_in` (responses.h 184).
pub const IS_NOT_LOGGED_IN: i32 = 148;
/// `language::logged_in_as` (responses.h 185).
pub const LOGGED_IN_AS: i32 = 149;
/// `language::is_cservice_rep` (responses.h 186).
pub const IS_CSERVICE_REP: i32 = 150;
/// `language::is_cservice_admin` (responses.h 187).
pub const IS_CSERVICE_ADMIN: i32 = 151;
/// `language::is_cservice_dev` (responses.h 188).
pub const IS_CSERVICE_DEV: i32 = 152;
/// `language::is_service_bot` (responses.h 195).
pub const IS_SERVICE_BOT: i32 = 159;
/// `language::is_coder_rep` (responses.h 196).
pub const IS_CODER_REP: i32 = 160;
/// `language::is_coder_contrib` (responses.h 197).
pub const IS_CODER_CONTRIB: i32 = 161;
/// `language::is_coder_devel` (responses.h 198).
pub const IS_CODER_DEVEL: i32 = 162;
/// `language::is_coder_senior` (responses.h 199).
pub const IS_CODER_SENIOR: i32 = 163;
/// `language::is_also_an_ircop` (responses.h 200).
pub const IS_ALSO_AN_IRCOP: i32 = 164;
/// `language::is_cservice_alumni` (responses.h 219).
pub const IS_CSERVICE_ALUMNI: i32 = 183;

/// `level::admin::base` (levels.h).
pub const ADMIN_BASE: i32 = 1;
/// `level::admin::helper` (levels.h): the top of the Representatives.
pub const ADMIN_HELPER: i32 = 500;
/// `level::admin::admin` (levels.h): the top of the Administrators.
pub const ADMIN_ADMIN: i32 = 949;
/// `level::admin::coder` (levels.h): the top of the Developers.
pub const ADMIN_CODER: i32 = 1000;
/// `level::coder::base` (levels.h), S4's Representative threshold.
pub const CODER_BASE: i32 = 1;
/// `level::coder::contrib` (levels.h), S4's Contributer threshold.
pub const CODER_CONTRIB: i32 = 200;
/// `level::coder::devel` (levels.h), S4's Developer threshold.
pub const CODER_DEVEL: i32 = 400;
/// `level::coder::senior` (levels.h), S4's Senior threshold.
pub const CODER_SENIOR: i32 = 499;

/// ISREG `<#channel>`: 64 with the registered name, or 65 with the name given; always succeeds.
pub async fn isreg(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let lang = req.language;
    m.touch_channel(name, req.now_db);
    let text = match m.cache.channel_by_name(name) {
        Some(c) => fill(
            &m.texts().response(lang, IS_REG, "%s is registered."),
            &[Arg::Str(&c.record.name)],
        ),
        None => fill(
            &m.texts()
                .response(lang, IS_NOT_REG, "%s is not registered."),
            &[Arg::Str(name)],
        ),
    };
    m.notice(ctx, req.from, &text);
    true
}

/// The coder band of S4 for `level`, if any.
pub fn coder_band(level: i32) -> Option<(i32, &'static str)> {
    match level {
        l if l >= CODER_SENIOR => Some((
            IS_CODER_SENIOR,
            "%s is an Official Coder-Com Senior%s and logged in as %s",
        )),
        l if l >= CODER_DEVEL => Some((
            IS_CODER_DEVEL,
            "%s is an Official Coder-Com Developer%s and logged in as %s",
        )),
        l if l >= CODER_CONTRIB => Some((
            IS_CODER_CONTRIB,
            "%s is an Official Coder-Com Contributer%s and logged in as %s",
        )),
        l if l >= CODER_BASE => Some((
            IS_CODER_REP,
            "%s is an Official Coder-Com Representative%s and logged in as %s",
        )),
        _ => None,
    }
}

/// VERIFY `<nick>`.
pub async fn verify(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let Some(nick) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let lang = req.language;
    let Some((session, target)) = net
        .nicks
        .get(&rustworld_util::irc::casefold(nick))
        .and_then(|s| net.users.get(s).map(|u| (*s, u)))
    else {
        let t = m
            .texts()
            .response(lang, DONT_SEE_THEM, "Sorry, I don't see %s anywhere.");
        m.notice(ctx, req.from, &fill(&t, &[Arg::Str(nick)]));
        return false;
    };
    if target.umodes.chserv {
        let t = m.texts().response(
            lang,
            IS_SERVICE_BOT,
            "%s is an Official Undernet Service Bot.",
        );
        let text = fill(&t, &[Arg::Str(&target.nick)]);
        m.notice(ctx, req.from, &text);
        return false;
    }
    let oper = is_oper(target);
    let extra = if oper {
        m.texts()
            .response(lang, IS_ALSO_AN_IRCOP, " and an IRC operator")
    } else {
        String::new()
    };
    let mask = nick_user_host(net, session).unwrap_or_default();
    let Some(user) = m.authed_user(session) else {
        let (id, default) = if oper {
            (IS_AN_IRCOP, "%s is an IRC operator")
        } else {
            (IS_NOT_LOGGED_IN, "%s is NOT logged in.")
        };
        let t = m.texts().response(lang, id, default);
        m.notice(ctx, req.from, &fill(&t, &[Arg::Str(&mask)]));
        return false;
    };
    let level = m.admin_access_level(Some(ctx), &user, true, req.now_db);
    let coder_channel = m.config.coder_channel.clone();
    m.touch_channel(&coder_channel, req.now_db);
    let coder = m.cache.channel_by_name(&coder_channel).map(|c| c.record.id);
    let c_level = match coder {
        Some(id) => m.effective_access_level(ctx, user.id, id, false, req.now_db),
        None => 0,
    };
    let say = |m: &mut Cservice, id: i32, default: &str, args: [&str; 3]| {
        let t = m.texts().response(lang, id, default);
        let text = fill(&t, &args.map(Arg::Str));
        m.notice(ctx, req.from, &text);
    };
    let name = user.user_name.as_str();
    if level == 0 && c_level == 0 {
        say(
            m,
            LOGGED_IN_AS,
            "%s is logged in as %s%s",
            [&mask, name, &extra],
        );
        return false;
    }
    let band = if level >= ADMIN_BASE && user.has(user_flags::F_ALUMNI) {
        Some((
            IS_CSERVICE_ALUMNI,
            "%s is a member of the CService Alumni%s and logged in as %s",
        ))
    } else if (ADMIN_BASE..=ADMIN_HELPER).contains(&level) {
        Some((
            IS_CSERVICE_REP,
            "%s is an Official CService Representative%s and logged in as %s",
        ))
    } else if level > ADMIN_HELPER && level <= ADMIN_ADMIN {
        Some((
            IS_CSERVICE_ADMIN,
            "%s is an Official CService Administrator%s and logged in as %s",
        ))
    } else if level > ADMIN_ADMIN && level <= ADMIN_CODER {
        Some((
            IS_CSERVICE_DEV,
            "%s is an Official CService Developer%s and logged in as %s",
        ))
    } else {
        coder_band(c_level)
    };
    if let Some((id, default)) = band {
        say(m, id, default, [&mask, &extra, name]);
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
