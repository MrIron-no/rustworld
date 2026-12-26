//! ACCESS (ACCESSCommand.cc 61-360): a channel's access list, read from the database as GNUWorld does.
//!
//! `ACCESS <channel> <user pattern> [-min n] [-max n] [-op] [-voice] [-none] [-modif] [-all]`:
//!
//! - The channel is the cached one; an admin may name a channel that is not registered (purged), which is then read
//!   from the database (the history search, 81-94). `*` is shown to admins only (96-108).
//! - Every word of the line is scanned for options (116-212): `-min` and `-max` take the next word that is not an
//!   option, read with `atoi` and compared as unsigned against 1000 (so a negative value is refused); `-modif`, `-op`,
//!   `-voice` and `-none` set the scan type without ever resetting it, so the words after them are ignored; `-all`
//!   (for admins only) lifts the cut at 15.
//! - Only the third word is the pattern (S12): a pattern starting with `-` is `*`; `=nick` is the user that nick is
//!   logged in as (252-273). The pattern is GNUWorld's `match` ([`gnuworld_match`]).
//! - The automode filters (293-307): with `-none`, users with an automode not asked for are left out; with only
//!   `-op` and/or `-voice`, users with no automode or one not asked for.
//! - Each user gets its lines (309-342); the list stops at 15 results unless `-all` (the cut also applies at exactly
//!   15, S12), and ends with GNUWorld's lines (344-357).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::level_flags;
use crate::commands::force::CHAN_NOT_REG;
use crate::dispatch::Request;
use crate::store::reads::{AccessRow, access_rows};
use crate::store::texts::{Arg, Texts, atoi, fill};
use crate::text::{gnuworld_match, pretty_duration};

/// `MAX_ACCESS_RESULTS` (cservice_config.h 37).
pub const MAX_ACCESS_RESULTS: usize = 15;
/// `language::inval_min_lvl` (responses.h 56).
pub const INVAL_MIN_LVL: i32 = 24;
/// `language::inval_max_lvl` (responses.h 57).
pub const INVAL_MAX_LVL: i32 = 25;
/// `language::user_access_is` (responses.h 58).
pub const USER_ACCESS_IS: i32 = 26;
/// `language::channel_automode_is` (responses.h 59).
pub const CHANNEL_AUTOMODE_IS: i32 = 27;
/// `language::last_mod` (responses.h 60).
pub const LAST_MOD: i32 = 28;
/// `language::suspend_expires_in` (responses.h 61).
pub const SUSPEND_EXPIRES_IN: i32 = 29;
/// `language::last_seen` (responses.h 62).
pub const LAST_SEEN: i32 = 30;
/// ACCESS's and INFO's last-seen line for a time of 0 (S12 fixed, the user's decision of 2026-12-26: GNUWorld fills
/// [`LAST_SEEN`] with `prettyDuration`'s `Never`, `LAST SEEN: Never ago.`).
pub const LAST_SEEN_NEVER: &str = "LAST SEEN: Never.";
/// `language::more_than_max` (responses.h 63).
pub const MORE_THAN_MAX: i32 = 31;
/// `language::restrict_query` (responses.h 64).
pub const RESTRICT_QUERY: i32 = 32;
/// `language::end_access_list` (responses.h 65).
pub const END_ACCESS_LIST: i32 = 33;
/// `language::no_match` (responses.h 66).
pub const NO_MATCH: i32 = 34;
/// `language::susp_reason` (responses.h 229).
pub const SUSP_REASON: i32 = 193;
/// `language::unsusp_reason` (responses.h 230).
pub const UNSUSP_REASON: i32 = 194;
/// The history search's header (ACCESSCommand.cc 275).
pub const HISTORY_HEADER: &str = "\u{2}   *** Access history search results ***\u{2}";

/// The options of an ACCESS line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// `-min`.
    pub min: u32,
    /// `-max`.
    pub max: u32,
    /// `-modif`.
    pub modif: bool,
    /// `-all`, taken from an admin only.
    pub show_all: bool,
    /// `-op`.
    pub op: bool,
    /// `-voice`.
    pub voice: bool,
    /// `-none`.
    pub none: bool,
}

/// A refusal of the options: response 24 or 25.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadLevel(pub i32);

/// The option scan of ACCESSCommand.cc 116-212 over every word (the command and the channel too); `admin` takes
/// `-all`.
pub fn options(words: &[&str], admin: bool) -> Result<Options, BadLevel> {
    let mut o = Options::default();
    let mut kind = 0u8;
    for word in words {
        match word.to_ascii_lowercase().as_str() {
            "-min" => kind = 1,
            "-max" => kind = 2,
            "-modif" => {
                kind = 3;
                o.modif = true;
            }
            "-op" => {
                kind = 4;
                o.op = true;
            }
            "-voice" => {
                kind = 5;
                o.voice = true;
            }
            "-none" => {
                kind = 6;
                o.none = true;
            }
            "-all" => o.show_all |= admin,
            _ => {
                // `unsigned int = atoi(...)`: a negative value wraps above 1000.
                let value = atoi(word) as i32 as u32;
                match kind {
                    1 if value > 1000 => return Err(BadLevel(INVAL_MIN_LVL)),
                    1 => (o.min, kind) = (value, 0),
                    2 if value > 1000 => return Err(BadLevel(INVAL_MAX_LVL)),
                    2 => (o.max, kind) = (value, 0),
                    _ => {}
                }
            }
        }
    }
    Ok(o)
}

/// The automode filter of ACCESSCommand.cc 293-307: whether a level with `flags` is shown.
pub fn automode_shown(o: &Options, flags: u32) -> bool {
    let (op, voice) = (
        flags & level_flags::F_AUTOOP != 0,
        flags & level_flags::F_AUTOVOICE != 0,
    );
    if !(o.op || o.voice || o.none) {
        return true;
    }
    if o.none {
        return !((!o.voice && voice) || (!o.op && op));
    }
    (voice || op) && !(!o.voice && voice) && !(!o.op && op)
}

/// ACCESS.
pub async fn access(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let (Some(chan_word), Some(pattern)) = (req.words.get(1).copied(), req.words.get(2).copied())
    else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    let admin = m.admin_access_level(Some(ctx), &user, false, req.now_db) != 0;
    let not_reg = |m: &Cservice| {
        let t = m.texts().response(lang, CHAN_NOT_REG, "");
        fill(&t, &[Arg::Str(chan_word)])
    };
    m.touch_channel(chan_word, req.now_db);
    let cached = m
        .cache
        .channel_by_name(chan_word)
        .map(|c| (c.record.id, c.record.name.clone()));
    let mut history = false;
    let (chan_id, chan_name) = match cached {
        Some(c) => c,
        None if !admin => {
            let text = not_reg(m);
            m.notice(ctx, req.from, &text);
            return false;
        }
        None => {
            let found = match &m.store {
                Some(s) => crate::store::logs::channel_by_name(s.pool(), chan_word)
                    .await
                    .unwrap_or_default(),
                None => None,
            };
            let Some(found) = found else {
                let text = not_reg(m);
                m.notice(ctx, req.from, &text);
                return false;
            };
            history = true;
            found
        }
    };
    if chan_name == "*" && !admin {
        let text = not_reg(m);
        m.notice(ctx, req.from, &text);
        return false;
    }
    let opts = match options(&req.words, admin) {
        Ok(o) => o,
        Err(BadLevel(id)) => {
            let text = m.texts().response(lang, id, "");
            m.notice(ctx, req.from, &text);
            return false;
        }
    };
    let rows = match &m.store {
        Some(s) => access_rows(s.pool(), chan_id, opts.min, opts.max).await,
        None => Ok(Vec::new()),
    };
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            ctx.log_event(
                tracing::Level::WARN,
                None,
                &format!("ACCESS query failed: {e}"),
            );
            return false;
        }
    };
    let mut wanted = pattern.to_owned();
    if wanted.starts_with('-') {
        wanted = "*".to_owned();
    }
    if let Some(nick) = wanted.strip_prefix('=')
        && let Some(u) = net
            .nicks
            .get(&rustworld_util::irc::casefold(nick))
            .and_then(|s| m.authed_user(*s))
    {
        wanted = u.user_name;
    }
    if history {
        m.notice(ctx, req.from, HISTORY_HEADER);
    }
    // S12 fixed (the user's decision of 2026-12-26): "more than 15" only when a 16th entry matches; GNUWorld tells it
    // at exactly 15 (ACCESSCommand.cc 344-353).
    let mut results = 0usize;
    let mut more = false;
    for row in &rows {
        if gnuworld_match(&wanted, &row.user_name) && automode_shown(&opts, row.flags) {
            if results >= MAX_ACCESS_RESULTS && !opts.show_all {
                more = true;
                break;
            }
            results += 1;
            m.access_entry(ctx, req, lang, row, opts.modif);
        }
    }
    let texts = m.texts();
    let lines = if more {
        let more = texts.response(lang, MORE_THAN_MAX, "");
        vec![
            fill(&more, &[Arg::Int(MAX_ACCESS_RESULTS as i64)]),
            texts.response(lang, RESTRICT_QUERY, ""),
        ]
    } else if results > 0 {
        vec![texts.response(lang, END_ACCESS_LIST, "")]
    } else {
        vec![texts.response(lang, NO_MATCH, "")]
    };
    for line in lines {
        m.notice(ctx, req.from, &line);
    }
    true
}

impl Cservice {
    /// `userStatusFlags(user)` (cservice.cc 4104-4118): `L` for a user in GNUWorld's user cache. Every user is cached
    /// (D1), so the port gives `L` for a user logged in now (S2).
    pub fn user_status_flags(&self, user_name: &str) -> &'static str {
        match self.cache.user_by_name(user_name) {
            Some(u) if !u.rt.sessions.is_empty() => "L",
            _ => "",
        }
    }

    /// The lines of one user in ACCESS (ACCESSCommand.cc 309-342).
    fn access_entry(
        &mut self,
        ctx: &Ctx,
        req: &Request<'_>,
        lang: Option<i32>,
        row: &AccessRow,
        modif: bool,
    ) {
        let texts = self.texts();
        let automode = if row.flags & level_flags::F_AUTOVOICE != 0 {
            "VOICE"
        } else if row.flags & level_flags::F_AUTOOP != 0 {
            "OP"
        } else {
            "None"
        };
        let access = row.access.to_string();
        let mut lines = vec![
            fill(
                &texts.response(lang, USER_ACCESS_IS, ""),
                &[
                    Arg::Str(&row.user_name),
                    Arg::Str(&access),
                    Arg::Str(self.user_status_flags(&row.user_name)),
                ],
            ),
            fill(
                &texts.response(lang, CHANNEL_AUTOMODE_IS, ""),
                &[Arg::Str(&row.channel), Arg::Str(automode)],
            ),
        ];
        if row.suspend_expires > req.now_db {
            // S10(a): the time left, `suspend_expires - currentTime()`, exactly.
            let left = pretty_duration(req.now_db - (row.suspend_expires - req.now_db), req.now_db);
            lines.push(fill(
                &texts.response(lang, SUSPEND_EXPIRES_IN, ""),
                &[Arg::Str(&left), Arg::Int(i64::from(row.suspend_level))],
            ));
            lines.push(fill(
                &texts.response(lang, SUSP_REASON, "Reason: %s"),
                &[Arg::Str(&row.suspend_reason)],
            ));
        } else if !row.suspend_reason.is_empty() && row.suspend_expires == 0 {
            lines.push(fill(
                &texts.response(lang, UNSUSP_REASON, "UNSUSPENDED - %s"),
                &[Arg::Str(&row.suspend_reason)],
            ));
        }
        lines.push(last_seen_line(texts, lang, "", row.last_seen, req.now));
        if modif {
            lines.push(fill(
                &texts.response(lang, LAST_MOD, ""),
                &[
                    Arg::Str(&row.last_modif_by),
                    Arg::Str(&pretty_duration(row.last_modif, req.now)),
                ],
            ));
        }
        for line in lines {
            self.notice(ctx, req.from, &line);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

/// The last-seen line of ACCESS and INFO for `ts` at local time `now`: [`LAST_SEEN`] in language `lang` (`default`
/// when no language has it), or [`LAST_SEEN_NEVER`] for 0.
pub fn last_seen_line(
    texts: &Texts,
    lang: Option<i32>,
    default: &str,
    ts: i64,
    now: i64,
) -> String {
    if ts == 0 {
        return LAST_SEEN_NEVER.to_owned();
    }
    fill(
        &texts.response(lang, LAST_SEEN, default),
        &[Arg::Str(&pretty_duration(ts, now))],
    )
}
