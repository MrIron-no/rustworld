//! MODE (MODECommand.cc 45-319) and CLEARMODE (CLEARMODECommand.cc 45-115): a registered channel's modes changed or
//! cleared by X for a user.
//!
//! `MODE <#channel> <modes> [arguments]` needs a sign first. After the channel preamble (100, the empty notice with
//! the name as typed) the letters are read as GNUWorld reads them ([`parse_modes`]), the change goes as one mode act
//! from X once `xServer::Mode`'s parse and `changeModes`' filter have passed it ([`crate::channel::modes`]: nothing
//! is sent when they leave nothing or refuse it, T23, T40), and the sender is told the channel's modes as the network has them once it has
//! applied the change (T9), the bans set, and, when it asked for `o` or `v`, to use OP and the like. OPLOG names the
//! change as it was typed.
//!
//! `CLEARMODE <#channel>` (400, the empty notice as typed) clears `mstnipklrDcCuMZ` as X, with no check that X is
//! opped (T12).

use std::time::Duration;

use rustworld_core::Ctx;
use rustworld_mesh::{Action, ChannelModes, Outcome, Source, State};
use tracing::Level;

use crate::Cservice;
use crate::channel::modes::{Filtered, change_modes};
use crate::channel::net_channel;
use crate::commands::op::{EmptyName, channel_preamble, notice_channel_ops};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::text::{is_numeric, mode_string, valid_user_mask};

/// `level::mode` (levels.h 69).
pub const LEVEL_MODE: i32 = 100;
/// `level::clearmode` (levels.h 75).
pub const LEVEL_CLEARMODE: i32 = 400;
/// `MAX_KEY_LENGTH` (include/gnuworld_config.h 66).
pub const MAX_KEY_LENGTH: usize = 23;
/// `language::modeclear_done` (responses.h 192).
pub const MODECLEAR_DONE: i32 = 156;
/// `language::mode_opvoice` (responses.h 254).
pub const MODE_OPVOICE: i32 = 220;
/// `language::mode_is` (responses.h 255).
pub const MODE_IS: i32 = 221;
/// `language::mode_banset` (responses.h 256).
pub const MODE_BANSET: i32 = 222;
/// `language::mode_wrongkey` (responses.h 257).
pub const MODE_WRONGKEY: i32 = 223;
/// `language::mode_keylength` (responses.h 258).
pub const MODE_KEYLENGTH: i32 = 224;
/// The letters CLEARMODE clears (CLEARMODECommand.cc 92).
pub const CLEARMODE_LETTERS: &str = "mstnipklrDcCuMZ";
/// How long MODE waits for the network to apply its change before it reads the modes back (T9, as LOGIN's
/// `AccountSet`).
pub const MODE_TIMEOUT: Duration = Duration::from_secs(2);

/// The uplink protocol MODE's `u` and `M` ask for (MODECommand.cc 230-238: P11 has them). RustWorld has no P10
/// uplink: it is a member of the mesh, whose channels know both. GNUWorld on this network links through a gateway
/// that says J10, protocol 10, so its MODE drops them; the port does the same.
pub const UPLINK_PROTOCOL: u32 = 10;

/// What MODE's letters come to ([`parse_modes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// The usage, and the command succeeds: a letter without its argument, or nothing to send.
    Usage,
    /// A `+k` over [`MAX_KEY_LENGTH`] (224); the command fails.
    KeyTooLong,
    /// A `-k` without the channel's key (223); the command fails.
    WrongKey,
    /// The change to send.
    Change(ModeChange),
}

/// A change MODE sends ([`parse_modes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChange {
    /// The letters and signs (`modeString`).
    pub modes: String,
    /// The arguments in order, the limit last when there is one; sent as they are, never split again.
    pub args: Vec<String>,
    /// Whether the last of [`Self::args`] is `+l`'s limit.
    pub limit: bool,
    /// The ban masks, joined by `, ` (`banString`).
    pub bans: String,
    /// Whether `o` or `v` was asked for (`wrongMode`).
    pub wrong_mode: bool,
}

impl ModeChange {
    /// The arguments as GNUWorld writes them (`argString`, for OPLOG): each followed by a space, the limit last
    /// without one.
    pub fn arg_string(&self) -> String {
        let mut out = String::new();
        let last = self.args.len().saturating_sub(1);
        for (i, a) in self.args.iter().enumerate() {
            out.push_str(a);
            if !(self.limit && i == last) {
                out.push(' ');
            }
        }
        out
    }
}

/// Whether `arg` holds a control character or whitespace (a tab, a non-breaking space): a word of the line, split on
/// spaces only, may hold one. GNUWorld has no rule for it; ircu would cut a key there.
fn unsafe_arg(arg: &str) -> bool {
    arg.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// MODE's letters `letters` with their arguments `args` (MODECommand.cc 89-286) on a channel whose key is `key`, at
/// uplink protocol `protocol`, in order:
/// - `o` and `v` set the hint and take no argument;
/// - `b` needs an argument (else the usage); a mask that is not `nick!user@host`, or that holds a control character
///   or whitespace, is dropped and its argument left for the next letter;
/// - `k` needs an argument (else the usage). `+k` on a keyed channel is dropped with its argument, a key with a
///   control character or whitespace is the usage, a key over 23 bytes refused; `-k` on a channel without a key is dropped with its argument, one that is not the key refused;
/// - `-l` takes no argument; `+l` needs a number (else the usage), the last one given goes at the end, and only when
///   the line ends on `+`;
/// - `i p r s m n t c C D` are kept, and `u` and `M` from protocol 11; any other letter is dropped;
/// - a `+` is written at the start and after a `-`, and again after a `+`; a `-` only when it changes the sign.
///
/// Nothing but a sign, and no limit, is the usage.
pub fn parse_modes(letters: &str, args: &[&str], key: Option<&str>, protocol: u32) -> Parsed {
    let mut next = 0;
    let mut modes = String::new();
    let mut out_args: Vec<String> = Vec::new();
    let mut bans = String::new();
    let mut wrong_mode = false;
    let mut plus = true;
    let mut limit: Option<&str> = None;
    for c in letters.chars() {
        match c {
            'o' | 'v' => wrong_mode = true,
            'b' => {
                let Some(mask) = args.get(next) else {
                    return Parsed::Usage;
                };
                if !valid_user_mask(mask) || unsafe_arg(mask) {
                    continue;
                }
                modes.push(c);
                out_args.push((*mask).to_owned());
                if !bans.is_empty() {
                    bans.push_str(", ");
                }
                bans.push_str(mask);
                next += 1;
            }
            'k' => {
                let Some(given) = args.get(next) else {
                    return Parsed::Usage;
                };
                if plus {
                    if key.is_some() {
                        next += 1;
                        continue;
                    }
                    if unsafe_arg(given) {
                        return Parsed::Usage;
                    }
                    if given.len() > MAX_KEY_LENGTH {
                        return Parsed::KeyTooLong;
                    }
                } else {
                    let Some(key) = key else {
                        next += 1;
                        continue;
                    };
                    if key != *given {
                        return Parsed::WrongKey;
                    }
                }
                modes.push(c);
                out_args.push((*given).to_owned());
                next += 1;
            }
            'l' if !plus => modes.push(c),
            'l' => {
                match args.get(next) {
                    Some(n) if is_numeric(n) => limit = Some(n),
                    _ => return Parsed::Usage,
                }
                next += 1;
            }
            'i' | 'p' | 'r' | 's' | 'm' | 'n' | 't' | 'c' | 'C' | 'D' => modes.push(c),
            'u' | 'M' if protocol >= 11 => modes.push(c),
            '+' => {
                plus = true;
                modes.push(c);
            }
            '-' if plus => {
                plus = false;
                modes.push(c);
            }
            _ => {}
        }
    }
    if modes.len() <= 1 && limit.is_none() {
        return Parsed::Usage;
    }
    let with_limit = limit.filter(|_| plus);
    if let Some(n) = with_limit {
        modes.push('l');
        out_args.push(n.to_owned());
    }
    Parsed::Change(ModeChange {
        modes,
        args: out_args,
        limit: with_limit.is_some(),
        bans,
        wrong_mode,
    })
}

/// MODE `<#channel> <modes> [arguments]`.
pub async fn mode(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 || !req.words[2].starts_with(['+', '-']) {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let name = req.words[1];
    let Some(p) = channel_preamble(m, ctx, net, req, name, LEVEL_MODE, EmptyName::Typed) else {
        return false;
    };
    let lang = Some(p.user.language_id);
    let key = net_channel(net, &p.net_name).and_then(|c| c.modes.key.clone());
    let change = match parse_modes(
        req.words[2],
        &req.words[3..],
        key.as_deref(),
        UPLINK_PROTOCOL,
    ) {
        Parsed::Usage => {
            m.notice(ctx, req.from, &req.command.usage());
            return true;
        }
        Parsed::KeyTooLong => {
            let text = m.texts().response(
                lang,
                MODE_KEYLENGTH,
                "The channel key cannot exceed %i characters.",
            );
            let max = i64::try_from(MAX_KEY_LENGTH).unwrap_or_default();
            m.notice(ctx, req.from, &fill(&text, &[Arg::Int(max)]));
            return false;
        }
        Parsed::WrongKey => {
            let text = m.texts().response(
                lang,
                MODE_WRONGKEY,
                "You need to provide the existing key in order to unset the key.",
            );
            m.notice(ctx, req.from, &text);
            return false;
        }
        Parsed::Change(change) => change,
    };
    // T23, T40: through `xServer::Mode`'s parse and filter (MODECommand.cc 299); nothing left, nothing sent.
    let filtered =
        net_channel(net, &p.net_name).map(|c| change_modes(net, c, &change.modes, &change.args));
    if let (Some(me), Some(Filtered::Send { modes, args })) = (ctx.my_pseudo(), filtered) {
        let action = Action::Mode {
            source: Source::PseudoAct(me),
            channel: p.net_name.clone(),
            modes,
            args,
        };
        // The network may refuse a letter or the whole change (a user's input): the reply shows the result.
        if let Outcome::Refused(why) = ctx.submit_wait(action, Some(MODE_TIMEOUT)).await {
            ctx.log_event(
                Level::DEBUG,
                None,
                &format!("MODE {} {}: refused: {why}", p.net_name, change.modes),
            );
        }
    }
    // T9: the modes as the network has them now, which is what GNUWorld's own tables show right after it sends.
    let live = ctx.snapshot();
    let now = net_channel(&live, &p.net_name)
        .map(|c| mode_string(&c.modes))
        .unwrap_or_else(|| mode_string(&ChannelModes::default()));
    let text = m.texts().response(lang, MODE_IS, "Mode for %s is now: %s");
    m.notice(
        ctx,
        req.from,
        &fill(&text, &[Arg::Str(&p.net_name), Arg::Str(&now)]),
    );
    if !change.bans.is_empty() {
        let text = m
            .texts()
            .response(lang, MODE_BANSET, "Ban-modes set for: %s");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&change.bans)]));
    }
    if p.chan.has(crate::cache::records::channel_flags::F_OPLOG) {
        let text = format!(
            "{} ({}) set mode: {} {}",
            sender_nick(net, req),
            p.user.user_name,
            change.modes,
            change.arg_string()
        );
        notice_channel_ops(m, ctx, &p.net_name, text);
    }
    if change.wrong_mode {
        let text = m.texts().response(
            lang,
            MODE_OPVOICE,
            "Please use the OP, DEOP, VOICE and DEVOICE commands to give or remove ops or voice.",
        );
        m.notice(ctx, req.from, &text);
    }
    true
}

/// CLEARMODE `<#channel>`.
pub async fn clearmode(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(p) = channel_preamble(m, ctx, net, req, name, LEVEL_CLEARMODE, EmptyName::Typed)
    else {
        return false;
    };
    if let Some(me) = ctx.my_pseudo() {
        m.act(
            ctx,
            Action::ClearMode {
                source: Source::PseudoAct(me),
                channel: p.net_name.clone(),
                modes: CLEARMODE_LETTERS.to_owned(),
            },
        );
    }
    let text = m.texts().response(
        Some(p.user.language_id),
        MODECLEAR_DONE,
        "%s: Cleared channel modes.",
    );
    m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&p.chan.name)]));
    if p.chan.has(crate::cache::records::channel_flags::F_OPLOG) {
        let text = format!(
            "{} ({}) cleared channel modes.",
            sender_nick(net, req),
            p.user.user_name
        );
        notice_channel_ops(m, ctx, &p.net_name, text);
    }
    true
}

/// The sender's nick (`theClient->getNickName()`).
pub(crate) fn sender_nick(net: &State, req: &Request<'_>) -> String {
    net.users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
