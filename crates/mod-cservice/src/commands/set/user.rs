//! SET's user options (SETCommand.cc 77-347): INVISIBLE, NOADDUSER, AUTOHIDE, CERTONLY, DISABLEAUTH, NOPURGE, LANG and,
//! with `allow_set_maxlogins`, MAXLOGINS (V12). Every write is V1's ([`crate::writes`]): the flag set or cleared in
//! SQL, `last_updated_by` the sender's mask, the cache following; the reply is GNUWorld's whether or not the write
//! succeeded (U3). Every reply is in the sender's language, except LANG's (in the new one).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::{invalid_option, on_off, syntax_on_off};
use crate::Cservice;
use crate::cache::records::{User, user_flags};
use crate::commands::chaninfo::NOT_REGISTERED;
use crate::commands::responses;
use crate::dispatch::Request;
use crate::store::texts::{Arg, atoi, fill};

/// `language::invis_on` (responses.h 132).
pub const INVIS_ON: i32 = 96;
/// `language::invis_off` (responses.h 133).
pub const INVIS_OFF: i32 = 97;
/// `language::lang_set_to` (responses.h 150).
pub const LANG_SET_TO: i32 = 114;
/// `language::noadduser_on` (responses.h 210).
pub const NOADDUSER_ON: i32 = 174;
/// `language::noadduser_off` (responses.h 211).
pub const NOADDUSER_OFF: i32 = 175;
/// `language::certonly_on` (responses.h 231).
pub const CERTONLY_ON: i32 = 195;
/// `language::certonly_off` (responses.h 232).
pub const CERTONLY_OFF: i32 = 196;
/// `language::autohide_on` (responses.h 233).
pub const AUTOHIDE_ON: i32 = 197;
/// `language::autohide_off` (responses.h 234).
pub const AUTOHIDE_OFF: i32 = 198;
/// `language::no_fingerprints_registered` (responses.h 260).
pub const NO_FINGERPRINTS_REGISTERED: i32 = 225;

/// An ON/OFF flag option: its flag and its two replies (id and GNUWorld's default).
struct FlagOption {
    flag: u32,
    on: (i32, &'static str),
    off: (i32, &'static str),
}

/// INVISIBLE (82-107), NOADDUSER (109-134), AUTOHIDE (136-161) and CERTONLY (163-197).
fn flag_option(option: &str) -> Option<FlagOption> {
    let (flag, on, off) = match option {
        "INVISIBLE" => (
            user_flags::F_INVIS,
            (INVIS_ON, "Your INVISIBLE setting is now ON."),
            (INVIS_OFF, "Your INVISIBLE setting is now OFF."),
        ),
        "NOADDUSER" => (
            user_flags::F_NOADDUSER,
            (NOADDUSER_ON, "Your NOADDUSER setting is now ON."),
            (NOADDUSER_OFF, "Your NOADDUSER setting is now OFF."),
        ),
        "AUTOHIDE" => (
            user_flags::F_AUTOHIDE,
            (AUTOHIDE_ON, "Your AUTOHIDE setting is now ON."),
            (AUTOHIDE_OFF, "Your AUTOHIDE setting is now OFF."),
        ),
        "CERTONLY" => (
            user_flags::F_CERTONLY,
            (CERTONLY_ON, "Your CERTONLY setting is now ON."),
            (CERTONLY_OFF, "Your CERTONLY setting is now OFF."),
        ),
        _ => return None,
    };
    Some(FlagOption { flag, on, off })
}

/// User option `option` (upper case, one [`super::user_route`] sends here) with `value` (word 2, upper case) for
/// `user`, the sender's.
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    option: &str,
    value: &str,
) -> bool {
    if let Some(f) = flag_option(option) {
        return flag(m, ctx, net, req, user, option, value, &f).await;
    }
    match option {
        "DISABLEAUTH" => disableauth(m, ctx, net, req, user, value).await,
        "NOPURGE" => nopurge(m, ctx, net, req, user, value).await,
        "MAXLOGINS" => maxlogins(m, ctx, net, req, user, value).await,
        "LANG" => lang(m, ctx, net, req, user, value).await,
        _ => invalid_option(m, ctx, req),
    }
}

/// Response `id` (default `text`) to the sender in its language.
fn reply(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, id: i32, text: &str) {
    let text = m.texts().response(req.language, id, text);
    m.notice(ctx, req.from, &text);
}

/// RustWorld's response `r` (V11) to the sender in its language, its `%` conversions filled with `args`.
fn own(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, r: responses::Response, args: &[Arg<'_>]) {
    let text = m.own_response(req.language, r);
    m.notice(ctx, req.from, &fill(&text, args));
}

/// The sender's nick (`theClient->getNickName()`).
fn nick(net: &State, req: &Request<'_>) -> String {
    net.users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default()
}

/// INVISIBLE, NOADDUSER, AUTOHIDE and CERTONLY (SETCommand.cc 82-197): ON sets the flag, OFF clears it, each with its
/// reply; another value is the syntax line; all true. CERTONLY ON needs a fingerprint (V5: GNUWorld's `hasFP` always
/// finds one, CS-65); its account flag is pushed by the reload of the row (V6, CS-68). AUTOHIDE is read at login
/// only (R21).
#[allow(clippy::too_many_arguments)]
async fn flag(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    option: &str,
    value: &str,
    f: &FlagOption,
) -> bool {
    let Some(on) = on_off(value) else {
        syntax_on_off(m, ctx, req, option);
        return true;
    };
    if on && f.flag == user_flags::F_CERTONLY && m.cache.fingerprint_count(user.id) == 0 {
        reply(
            m,
            ctx,
            req,
            NO_FINGERPRINTS_REGISTERED,
            "You currently don't have any fingerprints added to your account. For more information, use '/msg X \
             help cert'",
        );
        return true;
    }
    let (set, clear, (id, text)) = if on {
        (f.flag, 0, f.on)
    } else {
        (0, f.flag, f.off)
    };
    m.write_user_flags(ctx, net, user.id, set, clear, &req.nick_user_host)
        .await;
    reply(m, ctx, req, id, text);
    true
}

/// DISABLEAUTH (SETCommand.cc 223-265): ON by an admin (admin level above 0) sets `F_NOADMIN`, 1030 and the relay
/// line, and sets `admin_log_anyway` when the flag was written, so the row is logged as the admin it was (V13g,
/// CS-74); OFF with the flag clears it, 1031 and the relay line; else `invalid_option`; another value the syntax line.
/// All true.
async fn disableauth(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    value: &str,
) -> bool {
    match on_off(value) {
        Some(true) => {
            if m.admin_access_level(Some(ctx), user, false, req.now_db) <= 0 {
                return invalid_option(m, ctx, req);
            }
            let written = m
                .write_user_flags(
                    ctx,
                    net,
                    user.id,
                    user_flags::F_NOADMIN,
                    0,
                    &req.nick_user_host,
                )
                .await;
            if written.ok() {
                m.admin_log_anyway = true;
            }
            own(m, ctx, req, responses::DISABLEAUTH_ON, &[]);
            let line = format!(
                "{} ({}) set DISABLEAUTH on!",
                nick(net, req),
                user.user_name
            );
            m.log_admin_message(ctx, net, &line);
        }
        Some(false) => {
            if !user.has(user_flags::F_NOADMIN) {
                return invalid_option(m, ctx, req);
            }
            m.write_user_flags(
                ctx,
                net,
                user.id,
                0,
                user_flags::F_NOADMIN,
                &req.nick_user_host,
            )
            .await;
            own(m, ctx, req, responses::DISABLEAUTH_OFF, &[]);
            let line = format!(
                "{} ({}) set DISABLEAUTH off!",
                nick(net, req),
                user.user_name
            );
            m.log_admin_message(ctx, net, &line);
        }
        None => syntax_on_off(m, ctx, req, "DISABLEAUTH"),
    }
    true
}

/// NOPURGE (SETCommand.cc 267-313, V13a): an admin (any level above 0) sets or clears `F_NOPURGE` of itself (ON/OFF)
/// or of the user named by word 2 (`=nick` too) with word 3 as the value; an unknown user is `not_registered` (73)
/// with word 2 as typed; a user without a value the syntax 1032, **false**; another value the syntax line.
async fn nopurge(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    value: &str,
) -> bool {
    if m.admin_access_level(Some(ctx), user, false, req.now_db) == 0 {
        return invalid_option(m, ctx, req);
    }
    let mut target = user.clone();
    let mut value = value.to_owned();
    if on_off(&value).is_none() {
        let name = req.words[2];
        let Some(found) = m.cache.user_record(name, net).map(|u| u.record.clone()) else {
            let text = m.texts().response(
                req.language,
                NOT_REGISTERED,
                "The user %s doesn't appear to be registered.",
            );
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
            return true;
        };
        let Some(word) = req.words.get(3) else {
            own(m, ctx, req, responses::NOPURGE_SYNTAX, &[]);
            return false;
        };
        target = found;
        value = word.to_ascii_uppercase();
    }
    let Some(on) = on_off(&value) else {
        syntax_on_off(m, ctx, req, "NOPURGE");
        return true;
    };
    let (set, clear, r) = if on {
        (user_flags::F_NOPURGE, 0, responses::NOPURGE_ON)
    } else {
        (0, user_flags::F_NOPURGE, responses::NOPURGE_OFF)
    };
    m.write_user_flags(ctx, net, target.id, set, clear, &req.nick_user_host)
        .await;
    own(m, ctx, req, r, &[Arg::Str(&target.user_name)]);
    true
}

/// MAXLOGINS (SETCommand.cc 315-329, `USE_SETMAXLOGINS`; V12): `atoi` of the value as an `unsigned int` (`atoi`'s
/// `int` converted as C converts it: `-1` is huge); 0 or above 3 is 1035, **false**; else `maxlogins` written, 1036.
async fn maxlogins(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    value: &str,
) -> bool {
    // glibc's `atoi` is `(int) strtol`: the saturated `long` narrowed to `int`, then to `unsigned int`.
    let n = atoi(value) as i32 as u32;
    if n > 3 || n == 0 {
        own(m, ctx, req, responses::MAXLOGINS_RANGE, &[]);
        return false;
    }
    let n = n as i32;
    m.write_user_maxlogins(ctx, net, user.id, n, &req.nick_user_host)
        .await;
    own(m, ctx, req, responses::MAXLOGINS_SET, &[Arg::Int(n.into())]);
    true
}

/// LANG (SETCommand.cc 331-347): the language whose code is the value (`languageTable`, case-sensitive; the value is
/// upper case) written to `language_id`, then `lang_set_to` (114) in the new language (GNUWorld sets it before
/// `getResponse`) with its name; none is 1037. True.
async fn lang(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    value: &str,
) -> bool {
    let Some(language) = m.texts().language(value).cloned() else {
        own(m, ctx, req, responses::INVALID_LANGUAGE, &[]);
        return true;
    };
    m.write_user_language(ctx, net, user.id, language.id, &req.nick_user_host)
        .await;
    let text = m
        .texts()
        .response(Some(language.id), LANG_SET_TO, "Language is set to %s.");
    m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&language.name)]));
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tests;
