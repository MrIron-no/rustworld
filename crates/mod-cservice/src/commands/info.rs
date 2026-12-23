//! HELP (HELPCommand.cc), SHOWCOMMANDS (SHOWCOMMANDSCommand.cc; the level-0 view, the per-level view lands in phase 4)
//! and SHOWIGNORE (SHOWIGNORECommand.cc), with GNUWorld's texts.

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

/// SHOWCOMMANDS (SHOWCOMMANDSCommand.cc 58-82): with no channel, or from a client not logged in, the level-0 line,
/// and the operators' line to an IRC operator. Nobody is logged in until phase 2, and the per-channel view (84-143)
/// needs phase 4's access levels.
pub async fn showcommands(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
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
