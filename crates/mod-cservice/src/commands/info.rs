//! HELP (HELPCommand.cc), SHOWCOMMANDS (SHOWCOMMANDSCommand.cc: the level-0 view and, from phase 4, the per-channel
//! view) and SHOWIGNORE (SHOWIGNORECommand.cc), with GNUWorld's texts. SHOWCOMMANDS lists GNUWorld's commands as
//! GNUWorld does, those of later phases included (S12), without MOTD (D19).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `language::ignore_list_start` (responses.h 154).
pub const IGNORE_LIST_START: i32 = 118;
/// `language::ignore_list_empty` (responses.h 155).
pub const IGNORE_LIST_EMPTY: i32 = 119;
/// `language::ignore_list_end` (responses.h 156).
pub const IGNORE_LIST_END: i32 = 120;
/// `language::rpl_ignorelist` (responses.h 206).
pub const RPL_IGNORELIST: i32 = 170;

/// HELP's answer when there is no help (HELPCommand.cc 61).
pub const NO_HELP: &str = "There is no help available for that topic.";

/// SHOWCOMMANDS' level-0 line (SHOWCOMMANDSCommand.cc 49-50), without `motd*` (MOTD is not ported, D19).
pub const LEVEL_0: &str = "\u{2}Level    0\u{2}: access chaninfo info help* lbanlist login newpass showcommands \
                           showignore verify suspendme";

/// SHOWCOMMANDS' line for IRC operators (SHOWCOMMANDSCommand.cc 52-56): GNUWorld's build has no `USE_OPERPARTJOIN`,
/// and OPERJOIN and OPERPART are not ported (D8).
pub const LEVEL_OPER: &str = "\u{2}Level Oper\u{2}: ";

/// HELP (HELPCommand.cc 37-64): the help of the topic (`HELP` when none; the words after HELP, upper case) in the
/// client's language, else its INDEX, else the topic in English, else [`NO_HELP`].
pub async fn help(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
    // HELPCommand.cc 41-44: `st.assemble(1)`, the words after HELP joined by one space.
    let topic = match req.words.get(1..) {
        Some(rest) if !rest.is_empty() => rest.join(" ").to_ascii_uppercase(),
        _ => "HELP".to_owned(),
    };
    let texts = m.texts();
    let mut msg = texts.help(req.language, &topic);
    if msg.is_empty() {
        msg = texts.help(req.language, "INDEX");
    }
    if msg.is_empty() {
        msg = texts.help(None, &topic);
    }
    if msg.is_empty() {
        msg = NO_HELP.to_owned();
    }
    m.notice(ctx, req.from, &msg);
    true
}

/// SHOWCOMMANDS' level lines above 0 (SHOWCOMMANDSCommand.cc 32-49), with the level each needs, in GNUWorld's order.
/// The lines of 450, 50 and 1 take a `+` (`%s`) by level; the line of 42 is for exactly 42.
pub const LEVEL_LINES: [(i32, &str); 14] = [
    (1000, "\u{2}Level 1000\u{2}: anything"),
    (900, "\u{2}Level  900\u{2}: shutdown rehash"),
    (800, "\u{2}Level  800\u{2}: say servnotice"),
    (750, "\u{2}Level  750\u{2}: register purge removeall"),
    (
        600,
        "\u{2}Level  600\u{2}: remignore addcomment scanhost scanuname scanemail",
    ),
    (500, "\u{2}Level  500\u{2}: part"),
    (450, "\u{2}Level  450\u{2}: join set%s*"),
    (
        400,
        "\u{2}Level  400\u{2}: adduser clearmode* modinfo+ remuser",
    ),
    (
        100,
        "\u{2}Level  100\u{2}: op deop mode invite suspend unsuspend",
    ),
    (75, "\u{2}Level   75\u{2}: ban* unban*"),
    (50, "\u{2}Level   50\u{2}: kick%s topic"),
    (42, "\u{2}Level   42\u{2}: PANIC"),
    (25, "\u{2}Level   25\u{2}: voice devoice"),
    (1, "\u{2}Level    1\u{2}: banlist status%s"),
];

/// SHOWCOMMANDS' line for admins (SHOWCOMMANDSCommand.cc 48), at admin level `level::force` (1).
pub const LEVEL_ADMIN: &str = "\u{2}Level    *\u{2}: force unforce stats";

/// The level lines a client with effective level `level` and admin level `admin` gets on a channel
/// (SHOWCOMMANDSCommand.cc 104-133), the IRC operator's `+` on the level-1 line included (`oper`).
pub fn level_lines(level: i32, admin: i32, oper: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (needs, line) in LEVEL_LINES {
        let shown = if needs == 42 {
            level == 42
        } else {
            level >= needs
        };
        if !shown {
            continue;
        }
        let plus = match needs {
            450 => level >= 500,
            50 => level >= 200,
            1 => level >= 200 || admin > 0 || oper,
            _ => false,
        };
        out.push(line.replace("%s", if plus { "+" } else { "" }));
    }
    if admin >= crate::commands::force::LEVEL_FORCE {
        out.push(LEVEL_ADMIN.to_owned());
    }
    out
}

/// SHOWCOMMANDS (SHOWCOMMANDSCommand.cc 58-143): with no channel, or from a client not logged in, the level-0 line,
/// and the operators' line to an IRC operator. Otherwise the channel must be registered (7, failing); the lines of the
/// effective level on it ([`Cservice::effective_access_level`], with its notices) and of the admin level, then the
/// level-0 and operators' lines.
pub async fn showcommands(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
    let user = req.words.get(1).and_then(|_| m.authed_user(req.from));
    let (Some(name), Some(user)) = (req.words.get(1).copied(), user) else {
        m.notice(ctx, req.from, LEVEL_0);
        if req.is_oper {
            m.notice(ctx, req.from, LEVEL_OPER);
        }
        return true;
    };
    let lang = Some(user.language_id);
    let Some(chan) = m.cache.channel_by_name(name).map(|c| c.record.id) else {
        let t = m
            .texts()
            .response(lang, crate::commands::force::CHAN_NOT_REG, "");
        m.notice(ctx, req.from, &fill(&t, &[Arg::Str(name)]));
        return false;
    };
    let level = m.effective_access_level(ctx, user.id, chan, true, req.now_db);
    let admin = m.admin_access_level(Some(ctx), &user, false, req.now_db);
    for line in level_lines(level, admin, req.is_oper) {
        m.notice(ctx, req.from, &line);
    }
    m.notice(ctx, req.from, LEVEL_0);
    if req.is_oper {
        m.notice(ctx, req.from, LEVEL_OPER);
    }
    true
}

/// SHOWIGNORE (SHOWIGNORECommand.cc 32-64): the ignores, each with the minutes left as GNUWorld counts them
/// (`((expires - currentTime()) / 60) % 60`).
pub async fn showignore(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
    let texts = m.texts();
    let lang = req.language;
    if m.flood().ignores().is_empty() {
        let text = texts.response(lang, IGNORE_LIST_EMPTY, "Ignore list is empty");
        m.notice(ctx, req.from, &text);
        return true;
    }
    let mut lines = vec![texts.response(lang, IGNORE_LIST_START, "Ignore list:")];
    let row = texts.response(lang, RPL_IGNORELIST, "%s for %i minutes");
    for (mask, ignore) in m.flood().ignores() {
        let minutes = ((ignore.expires - req.now_db) / 60) % 60;
        lines.push(fill(&row, &[Arg::Str(mask), Arg::Int(minutes)]));
    }
    lines.push(texts.response(lang, IGNORE_LIST_END, "-- End of Ignore List"));
    for line in lines {
        m.notice(ctx, req.from, &line);
    }
    true
}
