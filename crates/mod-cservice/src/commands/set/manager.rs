//! SET's channel manager options (SETCommand.cc 885-997, 1304-1630): NOOP, STRICTOP, OPLOG, AUTOTOPIC, AUTOJOIN,
//! USERFLAGS, MODE, DESCRIPTION (DESC) and URL. Each checks the sender's effective level on the channel
//! (`getEffectiveAccessLevel(theUser, theChan, false)`, [`ChannelSet::level`]) against its level (levels.h 111-131);
//! below it `insuf_access` (3), true (USERFLAGS' false). The flags take ON or OFF (another value, none included, is
//! the syntax line, true), are written on the channel row (V1, [`crate::writes`]) and answered `set_cmd_status` with
//! the flag as GNUWorld's in-memory record would show it, whether or not the write succeeded (U3).
//!
//! The effects GNUWorld runs before its commit (NOOP's and STRICTOP's deops, AUTOTOPIC's topic, AUTOJOIN's join) run
//! after the port's write, before the reply, so the wire sees GNUWorld's order. X's own write reloads the row with
//! `Origin::Own`, so the web's auto-topic (T4) never adds a second topic to SET's.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::{ChannelSet, on_off, set_status, status_text, syntax_on_off};
use crate::Cservice;
use crate::cache::records::channel_flags;
use crate::channel::{net_channel, strip_modes};
use crate::commands::status::LEVEL_SET_OPLOG;
use crate::dispatch::Request;
use crate::store::channels::ChannelColumn;
use crate::store::texts::{Arg, atoi, fill};
use crate::text::{is_numeric, mode_string};

/// `level::set::noop` (levels.h 124).
pub const LEVEL_NOOP: i32 = 500;
/// `level::set::strictop` (levels.h 126).
pub const LEVEL_STRICTOP: i32 = 500;
/// `level::set::autojoin` (levels.h 131).
pub const LEVEL_AUTOJOIN: i32 = 500;
/// `level::set::autotopic` (levels.h 112).
pub const LEVEL_AUTOTOPIC: i32 = 450;
/// `level::set::userflag` (levels.h 111).
pub const LEVEL_USERFLAG: i32 = 450;
/// `level::set::mode` (levels.h 120).
pub const LEVEL_MODE: i32 = 450;
/// `level::set::desc` (levels.h 119).
pub const LEVEL_DESC: i32 = 450;
/// `level::set::url` (levels.h 113).
pub const LEVEL_URL: i32 = 450;

/// `language::userflags_syntax` (responses.h 136).
pub const USERFLAGS_SYNTAX: i32 = 100;
/// `language::userflags_status` (responses.h 137).
pub const USERFLAGS_STATUS: i32 = 101;
/// `language::desc_max_len` (responses.h 142).
pub const DESC_MAX_LEN: i32 = 106;
/// `language::desc_cleared` (responses.h 143).
pub const DESC_CLEARED: i32 = 107;
/// `language::desc_status` (responses.h 144).
pub const DESC_STATUS: i32 = 108;
/// `language::url_max_len` (responses.h 145).
pub const URL_MAX_LEN: i32 = 109;
/// `language::url_cleared` (responses.h 146).
pub const URL_CLEARED: i32 = 110;
/// `language::url_status` (responses.h 147).
pub const URL_STATUS: i32 = 111;
/// `language::no_such_chan` (responses.h 152).
pub const NO_SUCH_CHAN: i32 = 116;

/// The longest DESCRIPTION GNUWorld takes, in bytes (`strlen`, SETCommand.cc 1466).
pub const DESC_MAX_BYTES: usize = 380;
/// The longest DESCRIPTION `channels.description` (`VARCHAR(300)`) holds, in characters (V9, CS-71).
pub const DESC_MAX_CHARS: usize = 300;
/// The longest URL, in bytes (SETCommand.cc 1505; `channels.url` is `VARCHAR(128)`).
pub const URL_MAX: usize = 128;

/// Channel manager option `set.option` (one of [`super::MANAGER_OPTIONS`]).
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    match set.option.as_str() {
        "OPLOG" => flag(m, ctx, net, req, set, Flag::Oplog).await,
        "NOOP" => flag(m, ctx, net, req, set, Flag::Noop).await,
        "STRICTOP" => flag(m, ctx, net, req, set, Flag::Strictop).await,
        "AUTOTOPIC" => flag(m, ctx, net, req, set, Flag::Autotopic).await,
        "AUTOJOIN" => flag(m, ctx, net, req, set, Flag::Autojoin).await,
        "USERFLAGS" => userflags(m, ctx, net, req, set).await,
        "DESCRIPTION" | "DESC" => description(m, ctx, net, req, set).await,
        "URL" => url(m, ctx, net, req, set).await,
        "MODE" => mode(m, ctx, net, req, set).await,
        _ => super::mode_invalid(m, ctx, req),
    }
}

/// The ON/OFF options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    /// OPLOG (885-910).
    Oplog,
    /// NOOP (912-939): ON deops every op.
    Noop,
    /// STRICTOP (970-997): ON deops the ops without access.
    Strictop,
    /// AUTOTOPIC (1304-1330): ON sets the auto-topic.
    Autotopic,
    /// AUTOJOIN (1332-1371): ON joins, OFF parts.
    Autojoin,
}

impl Flag {
    /// The flag and its level.
    fn bits_and_level(self) -> (u32, i32) {
        match self {
            Flag::Oplog => (channel_flags::F_OPLOG, LEVEL_SET_OPLOG),
            Flag::Noop => (channel_flags::F_NOOP, LEVEL_NOOP),
            Flag::Strictop => (channel_flags::F_STRICTOP, LEVEL_STRICTOP),
            Flag::Autotopic => (channel_flags::F_AUTOTOPIC, LEVEL_AUTOTOPIC),
            Flag::Autojoin => (channel_flags::F_AUTOJOIN, LEVEL_AUTOJOIN),
        }
    }
}

/// An ON/OFF option: the level, the value, the write, then its effect and the status in GNUWorld's order. True.
async fn flag(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
    which: Flag,
) -> bool {
    let (f, needed) = which.bits_and_level();
    if !super::level_gate(m, ctx, req, set.level, needed) {
        return true;
    }
    let Some(on) = on_off(&set.value) else {
        syntax_on_off(m, ctx, req, &set.option);
        return true;
    };
    let (s, c) = if on { (f, 0) } else { (0, f) };
    m.write_channel_flags(ctx, net, set.chan.id, s, c).await;
    let id = set.chan.id;
    match (which, on) {
        // `if (tmpChan) deopAllOnChan(tmpChan)` (921-922): the deop's own guards cover a channel not on the network.
        (Flag::Noop, true) => m.deop_all_on_chan(ctx, net, &set.chan.name, req.now_db),
        (Flag::Strictop, true) => {
            m.deop_all_unauthed_on_chan(ctx, net, &set.chan.name, req.now_db);
        }
        (Flag::Autotopic, true) => m.do_auto_topic(ctx, net, id, req.now_db),
        // V8: the join is counted only when X was out, and not sent when X is a member already
        // (`join_registered_channel`).
        (Flag::Autojoin, true) => m.join_registered_channel(ctx, net, id),
        (Flag::Autojoin, false) => {
            set_status(m, ctx, req, &set.option, &set.chan.name, on);
            // V8 (CS-70): GNUWorld parts and counts down whether or not X is in the channel (1357-1360).
            if m.cache.channel(id).is_some_and(|c| c.rt.in_chan) {
                m.part_registered_channel(ctx, id, "");
            }
            return true;
        }
        _ => {}
    }
    set_status(m, ctx, req, &set.option, &set.chan.name, on);
    true
}

/// SET USERFLAGS (1373-1429): below 450 `insuf_access`, **false**. No value shows the current setting; else `NONE`,
/// `OP`, `VOICE` or a number (`IsNumeric`, then `atoi` as an `int`), any other word the dummy 3; outside 0-2 is
/// `userflags_syntax` (100), **false**; else written. `userflags_status` (101) with the name (none for a stored value
/// outside 0-2), true.
async fn userflags(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    if !super::level_gate(m, ctx, req, set.level, LEVEL_USERFLAG) {
        return false;
    }
    let setting = if set.value.is_empty() {
        set.chan.userflags
    } else {
        let setting = if is_numeric(&set.value) {
            // `atoi` is `(int)strtol(…)`: the low 32 bits.
            atoi(&set.value) as i32
        } else {
            match set.value.as_str() {
                "NONE" => 0,
                "OP" => 1,
                "VOICE" => 2,
                _ => 3,
            }
        };
        let Ok(stored @ 0..=2) = i16::try_from(setting) else {
            let text = m.texts().response(
                req.language,
                USERFLAGS_SYNTAX,
                "Invalid USERFLAGS setting. Correct values are NONE, OP or VOICE.",
            );
            m.notice(ctx, req.from, &text);
            return false;
        };
        m.write_channel_column(ctx, net, set.chan.id, ChannelColumn::Userflags(stored))
            .await;
        setting
    };
    let shown = match setting {
        0 => "NONE",
        1 => "OP",
        2 => "VOICE",
        _ => set.value.as_str(),
    };
    let text = m
        .texts()
        .response(req.language, USERFLAGS_STATUS, "USERFLAGS for %s is %s");
    let text = fill(&text, &[Arg::Str(&set.chan.name), Arg::Str(shown)]);
    m.notice(ctx, req.from, &text);
    true
}

/// The words from 3 on, as typed (`st.assemble(3)`).
fn assemble3(req: &Request<'_>) -> String {
    req.words.get(3..).map(|w| w.join(" ")).unwrap_or_default()
}

/// SET DESCRIPTION or DESC (1459-1496): below 450 `insuf_access`; over 380 bytes `desc_max_len` (106) with 380, over
/// 300 characters the same with 300 (V9, CS-71); else written, `desc_cleared` (107) or `desc_status` (108), then with
/// AUTOTOPIC the auto-topic. True.
async fn description(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    let desc = assemble3(req);
    if !super::level_gate(m, ctx, req, set.level, LEVEL_DESC) {
        return true;
    }
    let too_long = if desc.len() > DESC_MAX_BYTES {
        Some(DESC_MAX_BYTES)
    } else if desc.chars().count() > DESC_MAX_CHARS {
        Some(DESC_MAX_CHARS)
    } else {
        None
    };
    if let Some(max) = too_long {
        let text = m.texts().response(
            req.language,
            DESC_MAX_LEN,
            "The DESCRIPTION can be a maximum of %i chars!",
        );
        let n = i64::try_from(max).unwrap_or(i64::MAX);
        m.notice(ctx, req.from, &fill(&text, &[Arg::Int(n)]));
        return true;
    }
    m.write_channel_column(ctx, net, set.chan.id, ChannelColumn::Description(&desc))
        .await;
    let text = if desc.is_empty() {
        let t = m
            .texts()
            .response(req.language, DESC_CLEARED, "DESCRIPTION for %s is cleared.");
        fill(&t, &[Arg::Str(&set.chan.name)])
    } else {
        let t = m
            .texts()
            .response(req.language, DESC_STATUS, "DESCRIPTION for %s is: %s");
        fill(&t, &[Arg::Str(&set.chan.name), Arg::Str(&desc)])
    };
    m.notice(ctx, req.from, &text);
    // `if (theChan->getFlag(F_AUTOTOPIC)) doAutoTopic(theChan)`: `do_auto_topic` tests the cached flag itself.
    m.do_auto_topic(ctx, net, set.chan.id, req.now_db);
    true
}

/// SET URL (1498-1535): below 450 `insuf_access`; over 128 bytes `url_max_len` (109) with 128; else written,
/// `url_cleared` (110) or `url_status` (111), then with AUTOTOPIC the auto-topic. True.
async fn url(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    let url = assemble3(req);
    if !super::level_gate(m, ctx, req, set.level, LEVEL_URL) {
        return true;
    }
    if url.len() > URL_MAX {
        let text = m.texts().response(
            req.language,
            URL_MAX_LEN,
            "The URL can be a maximum of %i chars!",
        );
        let n = i64::try_from(URL_MAX).unwrap_or(i64::MAX);
        m.notice(ctx, req.from, &fill(&text, &[Arg::Int(n)]));
        return true;
    }
    m.write_channel_column(ctx, net, set.chan.id, ChannelColumn::Url(&url))
        .await;
    let text = if url.is_empty() {
        let t = m
            .texts()
            .response(req.language, URL_CLEARED, "URL for %s is cleared.");
        fill(&t, &[Arg::Str(&set.chan.name)])
    } else {
        let t = m
            .texts()
            .response(req.language, URL_STATUS, "URL for %s is: %s");
        fill(&t, &[Arg::Str(&set.chan.name), Arg::Str(&url)])
    };
    m.notice(ctx, req.from, &text);
    m.do_auto_topic(ctx, net, set.chan.id, req.now_db);
    true
}

/// SET MODE (1602-1630, V13c, V10): below 450 `insuf_access`; the channel not on the network `no_such_chan` (116)
/// with word 1 as typed, **false**; else the network channel's modes (`getModeString`), without `l` and its argument
/// under FLOATLIM (`stripModes`), written to `channel_mode` and shown in `set_cmd_status`. True.
async fn mode(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    if !super::level_gate(m, ctx, req, set.level, LEVEL_MODE) {
        return true;
    }
    let Some(chan) = net_channel(net, req.words[1]) else {
        let text = m.texts().response(
            req.language,
            NO_SUCH_CHAN,
            "Can't locate channel %s on the network!",
        );
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return false;
    };
    let mut modes = mode_string(&chan.modes);
    if set.chan.has(channel_flags::F_FLOATLIM) {
        modes = strip_modes(&modes, "l");
    }
    m.write_channel_column(ctx, net, set.chan.id, ChannelColumn::ChannelMode(&modes))
        .await;
    let text = status_text(m, req.language, &set.option, &set.chan.name, &modes);
    m.notice(ctx, req.from, &text);
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
