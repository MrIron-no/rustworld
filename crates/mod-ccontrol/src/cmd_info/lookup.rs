//! The lookups of one user, oper or channel: WHOIS, USERINFO, SCAN and CHANINFO.

use ircu3_core::rules;
use rustworld_core::{BoxFuture, NetQuery};
use rustworld_mesh::{SessionId, State};
use rustworld_util::command::Tokens;
use rustworld_util::irc::{casefold, channel_mode_string};
use rustworld_util::mask::{UserHostMask, glob_match};
use rustworld_util::text::sanitize;
use rustworld_util::time::{format_ago, now_unix_ms};

use super::translate::numeric_of;
use super::{MAX_SHOWN, channel_entries, clean, level_of, server_name, user_mask, user_modes};
use crate::access::{COMMANDS, Level, current_name, has_right, suspended};
use crate::commands::{CommandCtx, Reply};
use crate::gline::CHANNEL_MAX;
use crate::gnutime::asc_time;
use crate::store::{Oper, Snapshot};

/// A command list line of USERINFO `-cl` is ended once it is longer than this, as GNUWorld does.
const COMMAND_LINE_MIN: usize = 80;

/// `YES` or `NO`, bold, for a USERINFO flag.
fn yes_no(on: bool) -> &'static str {
    if on { "\u{2}YES\u{2}" } else { "\u{2}NO\u{2}" }
}

/// WHOIS <nick>: who a user is, where it is connected and on which channels.
pub(crate) fn whois_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let net = cx.ctx.net();
    let nick = cx.args.first().map_or("", String::as_str);
    let ctx = &cx.ctx;
    let lines = whois_lines(net.state(), nick, now_unix_ms(), |s| ctx.tls_fingerprint(s));
    // WHOISCommand.cc:51, once the nick is found.
    let state = net.state();
    let found = state
        .nicks
        .get(&casefold(nick))
        .is_some_and(|s| state.users.contains_key(s));
    if found {
        cx.chan_log_command();
    }
    Box::pin(async move { lines })
}

/// GNUWorld's names of the account flags WHOIS shows (WHOISCommand.cc:76-99, iClient.h:104-110).
fn account_flags(flags: u64) -> String {
    let mut out = String::new();
    let (totp, req_ipr) = (flags & 0x001 != 0, flags & 0x002 != 0);
    if totp || req_ipr {
        out.push_str(if req_ipr { "TOTP_REQ_IPR " } else { "TOTP " });
        let mut disabled = Vec::new();
        if flags & 0x040 != 0 {
            disabled.push("WEB");
        }
        if flags & 0x020 != 0 {
            disabled.push("CERT");
        }
        if !disabled.is_empty() {
            out.push_str(&format!("(DISABLE={}) ", disabled.join(",")));
        }
    }
    for (bit, name) in [
        (0x004, "SUSPENDED "),
        (0x008, "FRAUD "),
        (0x010, "CERTONLY "),
    ] {
        if flags & bit != 0 {
            out.push_str(name);
        }
    }
    out
}

/// A WHOIS channel entry with GNUWorld's control-code marking (WHOISCommand.cc:150-167): each byte 2, 3, 15, 22, 28
/// to 32 and 160 becomes `\x16^<signed value>\x16` and the entry gets a leading `*`. Other control characters are
/// replaced, as everywhere a reply echoes a name.
fn mark_control_codes(entry: &str) -> (String, bool) {
    let mut out: Vec<u8> = Vec::new();
    let mut marked = false;
    for &b in entry.as_bytes() {
        if matches!(b, 2 | 3 | 15 | 22 | 28..=32 | 160) {
            marked = true;
            // A C `char` is signed: 160 prints as -96.
            let value = i32::from(i8::from_ne_bytes([b]));
            out.extend_from_slice(format!("\x16^{value}\x16").as_bytes());
        } else {
            out.push(b);
        }
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    let text = text.replace(|c: char| c.is_control() && c != '\x16', " ");
    if marked {
        (format!("*{text}"), true)
    } else {
        (text, false)
    }
}

/// A fingerprint (64 lowercase hex digits) as GNUWorld's `compactToCanonical` (libgnuworld/misc.cc:669-677) shows it:
/// uppercase, each pair of digits separated by `:`.
fn canonical_fingerprint(fp: &str) -> String {
    fp.as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(":")
}

/// The longest `On channels:` list GNUWorld sends before it starts a new line (WHOISCommand.cc:176).
const CHANNELS_MAX: usize = 410;

/// The WHOIS reply for `nick` in `state`, ages relative to `now` (unix ms), as WHOISCommand.cc:40-190 gives it, a TLS
/// user's certificate fingerprint taken from `fingerprint` (`None`: not readable, or none). GNUWorld shows the real
/// host of a `+x` `+r` user too; the state has none. Only a P10 user has the P10 numerics GNUWorld shows: a mesh
/// user's line names its modes and server alone. A user whose connect time ircu3 does not know gets a line saying
/// so; an IRC operator's line names its operator class.
pub(crate) fn whois_lines(
    state: &State,
    nick: &str,
    now: u64,
    fingerprint: impl Fn(SessionId) -> Option<String>,
) -> Reply {
    let found = state
        .nicks
        .get(&casefold(nick))
        .and_then(|s| state.users.get(s).map(|u| (*s, u)));
    let Some((session, u)) = found else {
        return vec![format!("Unable to find nick: {}", sanitize(nick))];
    };
    let n = sanitize(nick);
    let mut out = vec![format!("{n} is {} [{}]", user_mask(u), sanitize(&u.ip))];
    let now_s = now / 1000;
    let connected = u.connected_ms / 1000;
    let nick_ts = u.nick_ts.wall_ms / 1000;
    if u.connected_ms != 0 && nick_ts != 0 && nick_ts != connected {
        out.push(format!(
            "{n} has used its current nickname for {} [since {nick_ts}]",
            format_ago(nick_ts * 1000, now_s * 1000)
        ));
    }
    // ircu3 keeps the connect time across nick changes; 0 means it does not know it.
    out.push(if u.connected_ms == 0 {
        format!("{n}'s connect time is unknown")
    } else {
        format!(
            "{n} has been connected for {} [since {connected}]",
            format_ago(connected * 1000, now_s * 1000)
        )
    });
    if let Some(account) = &u.account {
        // GNUWorld's line names the account only; the user asked for its account ID too (2026-12-20). An ID of 0 is
        // one the network does not know, and is left out.
        let id = u.account_meta.id;
        if id == 0 {
            out.push(format!("{n} is authed as [{}]", clean(account)));
        } else {
            out.push(format!("{n} is authed as [{}] (ID {id})", clean(account)));
        }
        let flags = account_flags(u.account_meta.flags);
        if !flags.is_empty() {
            out.push(format!("   Flags: {flags}"));
        }
    }
    // GNUWorld's line is a P10 user's: its numerics and its P10 server's name. A mesh user's numnick exists only for
    // the P10 side, so the user asked to leave the numerics out for it (2026-12-26).
    let foreign = state.p10.user(session).and_then(|f| {
        let (numeric, server_numeric) = numeric_of(state, session)?;
        let server = state
            .p10
            .servers
            .get(&f.server)
            .map_or_else(|| server_name(state, u.owner.server), |s| sanitize(&s.name));
        Some((numeric, server_numeric, server))
    });
    out.push(match foreign {
        Some((numeric, server_numeric, server)) => format!(
            "Numeric: {numeric}, UserModes: {}, Server Numeric: {server_numeric} ({server})",
            user_modes(u)
        ),
        None => format!(
            "UserModes: {}, Server: {}",
            user_modes(u),
            server_name(state, u.owner.server)
        ),
    });
    if u.umodes.tls {
        out.push(format!("{n} is connected using TLS"));
        // WHOISCommand.cc:115-116, in GNUWorld's `compactToCanonical` form (uppercase, colon-separated).
        if let Some(fp) = fingerprint(session).filter(|f| rules::valid_tls_fingerprint(f)) {
            out.push(format!("   Fingerprint: {}", canonical_fingerprint(&fp)));
        }
    }
    if let Some(grant) = &u.oper {
        // GNUWorld's line has no class; the user asked for it (2026-12-26).
        out.push(format!(
            "{n} is an IRCoperator (class {})",
            sanitize(grant.class())
        ));
    }
    // As GNUWorld, the channels of a service (+k) are not listed.
    if u.umodes.chserv {
        return out;
    }
    let channels: Vec<String> = channel_entries(state, session, &u.channels)
        .into_iter()
        .map(|c| mark_control_codes(&c).0)
        .collect();
    if channels.is_empty() {
        return out;
    }
    let mut names = String::new();
    for (i, channel) in channels.iter().enumerate() {
        if names.len() + channel.len() > CHANNELS_MAX {
            out.push(format!("On channels: {names}"));
            names.clear();
        }
        names.push_str(channel);
        if i + 1 < channels.len() {
            names.push_str(", ");
        }
    }
    out.push(format!("On channels: {names}"));
    out.push("* - Channel contains control codes".to_owned());
    out.push("! - Channel is +s or +p".to_owned());
    out
}

/// USERINFO <account|server mask> [-cl]: the opers whose account or server matches, and who is logged in to them.
pub(crate) fn userinfo_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    // USERINFOCommand.cc:49.
    cx.chan_log_command();
    let net = cx.ctx.net();
    let lines = userinfo_lines(cx.store.snapshot(), net.state(), cx.args, now_unix_ms());
    Box::pin(async move { lines })
}

/// The USERINFO reply for `args` over the opers of `store`, the clients logged in taken from `state`, as
/// USERINFOCommand.cc:40-200 gives it. GNUWorld's GetLag and Single Sign On flags and the password age of `-cl` are
/// left out with the features; the account is the oper's name.
pub(crate) fn userinfo_lines(store: &Snapshot, state: &State, args: &[String], now: u64) -> Reply {
    let pattern = args.first().map_or("", String::as_str);
    let list_commands = args.get(1).is_some_and(|a| a.eq_ignore_ascii_case("-cl"));
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let mut out = Vec::new();
    let matching = store.opers.values().filter(|o| {
        glob_match(pattern, &o.account) || glob_match(pattern, o.server.as_deref().unwrap_or(""))
    });
    for oper in matching {
        oper_info(&mut out, oper, state, now);
        if list_commands {
            // USERINFOCommand.cc:170-186: the commands it holds, by GNUWorld's command map (canonical names), each
            // followed by a space, a line sent once it is longer than 80 characters.
            out.push("Commands available to this user:".to_owned());
            let mut by_key: Vec<_> = COMMANDS.iter().collect();
            by_key.sort_by_key(|c| c.name);
            let mut line = String::new();
            for c in by_key
                .into_iter()
                .filter(|c| has_right(oper, c.name, store))
            {
                line.push_str(current_name(c, store));
                line.push(' ');
                if line.len() > COMMAND_LINE_MIN {
                    out.push(std::mem::take(&mut line));
                }
            }
            if !line.is_empty() {
                out.push(line);
            }
        }
        out.push(format!(
            "-----===== End of userinfo for {} =====-----",
            clean(&oper.account)
        ));
    }
    out.push("End of userinfo".to_owned());
    out
}

/// The record lines of `oper` for USERINFO (USERINFOCommand.cc:136-168): its clients, level and e-mail, server,
/// suspension, flags and account.
fn oper_info(out: &mut Reply, oper: &Oper, state: &State, now: i64) {
    let clients: Vec<String> = state
        .users
        .values()
        .filter(|u| {
            u.account
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&oper.account))
        })
        .map(|u| {
            // As GNUWorld: the first label of the server's name.
            let server = server_name(state, u.owner.server);
            let label = server.split('.').next().unwrap_or_default();
            format!("    {} ({label}.*)", user_mask(u))
        })
        .collect();
    if clients.is_empty() {
        out.push(format!(
            "User Name: {}   Not logged in",
            clean(&oper.account)
        ));
    } else {
        out.push(format!(
            "User Name: {}   Currently logged in from:",
            clean(&oper.account)
        ));
        out.extend(clients);
    }
    out.push(format!(
        "Level: {}   E-mail: {}",
        level_of(oper),
        oper.email
            .as_deref()
            .filter(|e| !e.is_empty())
            .map_or("Not assigned".to_owned(), clean)
    ));
    out.push(format!(
        "Server: {}",
        oper.server
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or("Not assigned".to_owned(), clean)
    ));
    if suspended(oper, now) {
        out.push(format!(
            "User was suspended by: {} until {}",
            clean(oper.suspended_by.as_deref().unwrap_or("")),
            asc_time(oper.suspended_until.unwrap_or(0) / 1000)
        ));
        out.push(format!(
            "Reason: {}",
            clean(oper.suspend_reason.as_deref().unwrap_or(""))
        ));
        out.push(format!(
            "Level: {}",
            oper.suspend_level
                .and_then(Level::from_i16)
                .map_or("", Level::name)
        ));
    }
    out.push(format!(
        "User Flags: GetLogs {} NeedOp {}",
        yes_no(oper.get_logs),
        yes_no(oper.need_op)
    ));
    out.push(format!("AutoOp: {}", yes_no(oper.auto_op)));
    out.push(format!("Account associated: {}", clean(&oper.account)));
}

/// SCAN -h|-fh <host> | -n <realname> [-v] [-i]: how many users match, optionally listed and with an ident report.
pub(crate) fn scan_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    // SCANCommand.cc:51, before the options are read.
    cx.chan_log_command();
    let lines = scan_lines(&cx.ctx.net(), cx.rest(0).unwrap_or(""));
    Box::pin(async move { lines })
}

/// What SCAN searches by.
enum ScanBy {
    /// `-h`: ident and host.
    Host(String),
    /// `-fh`: ident, and host or IP (as text or a CIDR block).
    FullHost(String),
    /// `-n`: realname.
    Realname(String),
}

/// The SCAN reply for `line`, the words after the command, over `net`, as SCANCommand.cc:54-200 gives it: every
/// option takes one word; giving one of `-h`, `-fh` and `-n` after another is refused, the same one twice takes the
/// last.
pub(crate) fn scan_lines(net: &NetQuery, line: &str) -> Reply {
    let words = Tokens::new(line);
    let mut show_users = false;
    let mut ident_report = false;
    let mut by: Option<ScanBy> = None;
    let mut i = 0;
    while let Some(word) = words.get(i) {
        let option = word.to_ascii_lowercase();
        let (make, kind): (fn(String) -> ScanBy, u8) = match option.as_str() {
            "-v" => {
                show_users = true;
                i += 1;
                continue;
            }
            "-i" => {
                ident_report = true;
                i += 1;
                continue;
            }
            "-h" => (ScanBy::Host, 0),
            "-fh" => (ScanBy::FullHost, 1),
            "-n" => (ScanBy::Realname, 2),
            _ => {
                return vec![
                    "SCAN command can only get -h <host>, -fh <host> or -n <real name>".to_owned(),
                ];
            }
        };
        let Some(value) = words.get(i + 1) else {
            let what = if kind == 2 { "a real name" } else { "a host" };
            return vec![format!("{option} must get {what} to scan for")];
        };
        let other = match &by {
            Some(ScanBy::Host(_)) => kind != 0,
            Some(ScanBy::FullHost(_)) => kind != 1,
            Some(ScanBy::Realname(_)) => kind != 2,
            None => false,
        };
        if other {
            return vec!["You can't specify more than one scanning option".to_owned()];
        }
        by = Some(make(value.to_owned()));
        i += 2;
    }
    let with_user = |host: String| {
        if host.contains('@') {
            host
        } else {
            format!("*@{host}")
        }
    };
    let state = net.state();
    let found: Vec<SessionId> = match by {
        None => {
            return vec![
                "You didn't specify a search type (-h/-fh/-n) - please try again".to_owned(),
            ];
        }
        Some(ScanBy::Host(host)) => {
            let mask = with_user(host);
            let (user, host) = mask.rsplit_once('@').unwrap_or(("*", &mask));
            state
                .users
                .iter()
                .filter(|(_, u)| glob_match(user, &u.ident) && glob_match(host, &u.host))
                .map(|(s, _)| *s)
                .collect()
        }
        Some(ScanBy::FullHost(host)) => {
            let mask = with_user(host);
            match UserHostMask::parse(&mask) {
                Ok(m) => net.users_matching(&m),
                Err(_) => return vec![format!("Invalid host mask {}", sanitize(&mask))],
            }
        }
        Some(ScanBy::Realname(name)) => net.users_by_realname(&name),
    };
    let mut out = vec![if show_users && found.len() > MAX_SHOWN {
        format!(
            "There were {} users matching this search, only {MAX_SHOWN} will be shown",
            found.len()
        )
    } else {
        format!("There were {} users matching this search", found.len())
    }];
    let users = found
        .iter()
        .filter_map(|s| state.users.get(s).map(|u| (*s, u)));
    if show_users {
        // SCANCommand.cc:150-174: a service (+k) is shown without its channels and not counted towards the 15.
        let mut shown = 0;
        for (session, u) in users.clone() {
            if shown >= MAX_SHOWN {
                break;
            }
            let mut line = user_mask(u);
            if !u.umodes.chserv {
                for c in channel_entries(state, session, &u.channels) {
                    line.push(' ');
                    line.push_str(&sanitize(&c));
                }
                shown += 1;
            }
            out.push(line);
        }
    }
    if ident_report {
        let mut unidented = 0;
        let mut idents = std::collections::BTreeSet::new();
        for (_, u) in users {
            if u.ident.starts_with('~') {
                unidented += 1;
            } else {
                idents.insert(u.ident.as_str());
            }
        }
        out.push(format!(
            "Ident report: {unidented} unidented clients, {} unique idents",
            idents.len()
        ));
    }
    out
}

/// CHANINFO <#channel>: a channel's modes (the key included, as GNUWorld shows it to every level), age, member counts
/// and topic; CODERs also see the members.
pub(crate) fn chaninfo_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let net = cx.ctx.net();
    let name = cx.args.first().map_or("", String::as_str);
    // CHANINFOCommand.cc:56, after the length check.
    if name.len() <= CHANNEL_MAX {
        cx.chan_log(&format!("CHANINFO {name}"));
    }
    let coder = level_of(cx.oper) == Level::Coder;
    let lines = chaninfo_lines(net.state(), name, coder, now_unix_ms());
    Box::pin(async move { lines })
}

/// The CHANINFO reply for channel `name` in `state` (CHANINFOCommand.cc:39-107); `coder` shows every member.
pub(crate) fn chaninfo_lines(state: &State, name: &str, coder: bool, now: u64) -> Reply {
    if name.len() > CHANNEL_MAX {
        return vec![format!(
            "Channel name can't be more than {CHANNEL_MAX} characters"
        )];
    }
    let Some(c) = state.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {}", sanitize(name))];
    };
    let created = c.created.wall_ms / 1000;
    let mut out = vec![
        format!(
            "Channel {} is mode {}",
            sanitize(name),
            clean(&channel_mode_string(&c.modes, true))
        ),
        format!(
            "Created at time: {created} ({} ago)",
            format_ago(created * 1000, now / 1000 * 1000)
        ),
    ];
    if coder {
        for (session, m) in &c.members {
            let modes = match (m.op, m.voice) {
                (true, true) => "+o+v: ",
                (true, false) => "+o:   ",
                (false, true) => "+v:   ",
                (false, false) => "none: ",
            };
            let who = state
                .users
                .get(session)
                .map_or_else(|| format!("{:032x}", session.0), user_mask);
            out.push(format!("{modes}{who}"));
        }
    }
    let ops = c.members.values().filter(|m| m.op).count();
    let voices = c.members.values().filter(|m| m.voice).count();
    out.push(format!(
        "Number of channel users: {} ({ops} ops, {voices} voice)",
        c.members.len()
    ));
    // TOPIC_TRACK (gnuworld_config.h:100): the topic, empty when there is none, and who set it when.
    out.push(format!(
        "Topic: {}",
        c.topic
            .as_ref()
            .map_or_else(String::new, |t| clean(&t.text))
    ));
    if let Some(t) = c.topic.as_ref().filter(|t| t.set_at.wall_ms / 1000 != 0) {
        let set = t.set_at.wall_ms / 1000;
        out.push(format!(
            "Topic set {} ago [{set}] by {}",
            format_ago(set * 1000, now / 1000 * 1000),
            clean(&t.set_by)
        ));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rustworld_mesh::testkit::StateBuilder;

    use super::super::test_support::{NOW, args, net, state, strs};
    use super::*;
    use crate::store::OperRight;

    /// alice's TLS certificate fingerprint, as the state carries it.
    const ALICE_FP: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    /// [`whois_lines`] with alice's fingerprint [`ALICE_FP`] readable.
    fn whois(state: &State, nick: &str) -> Reply {
        whois_lines(state, nick, NOW, |s| {
            (s == SessionId(1)).then(|| ALICE_FP.to_owned())
        })
    }

    /// WHOISCommand.cc:58-190: the nick as typed, `has been connected for <age> [since <unix time>]`, the account and
    /// GNUWorld's account flag names, the modes and server (no numerics for a mesh user), TLS with the fingerprint,
    /// `is an IRCoperator` with the class, the channels split past 410 characters with both footers.
    #[test]
    fn whois_shows_everything() {
        let connected = (NOW - 93_661_000) / 1000;
        assert_eq!(
            whois(&state(), "ALICE"),
            [
                "ALICE is alice!al@a.example [10.0.0.1]".to_owned(),
                format!("ALICE has been connected for 1d2h1m1s [since {connected}]"),
                "ALICE is authed as [alice] (ID 7)".to_owned(),
                "   Flags: TOTP_REQ_IPR SUSPENDED FRAUD CERTONLY ".to_owned(),
                "UserModes: +owz, Server: hub.example.net".to_owned(),
                "ALICE is connected using TLS".to_owned(),
                "   Fingerprint: 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF"
                    .to_owned(),
                "ALICE is an IRCoperator (class opers)".to_owned(),
                "On channels: #plain, @+#pub, !+#Secret".to_owned(),
                "* - Channel contains control codes".to_owned(),
                "! - Channel is +s or +p".to_owned(),
            ]
        );
    }

    #[test]
    fn whois_of_a_plain_user_and_a_service() {
        assert_eq!(
            whois(&state(), "bob"),
            strs(&[
                "bob is bob!~bob@b.example [10.0.0.2]",
                "bob's connect time is unknown",
                "UserModes: +, Server: hub.example.net",
                "On channels: #pub",
                "* - Channel contains control codes",
                "! - Channel is +s or +p",
            ])
        );
        // A service's channels are not listed (WHOISCommand.cc:121-123).
        let svc = whois(&state(), "svc");
        assert_eq!(
            svc.last().unwrap(),
            "UserModes: +k, Server: hub.example.net"
        );
    }

    /// Without `user.tls.fingerprint` (nothing readable) a TLS user's WHOIS has no `Fingerprint:` line; a fingerprint
    /// of a user without `+z` is not shown either, as GNUWorld shows it only under the TLS line.
    #[test]
    fn whois_without_a_readable_fingerprint() {
        let lines = whois_lines(&state(), "alice", NOW, |_| None);
        assert!(
            lines.iter().all(|l| !l.contains("Fingerprint")),
            "{lines:?}"
        );
        assert!(lines.contains(&"alice is connected using TLS".to_owned()));
        let bob = whois_lines(&state(), "bob", NOW, |_| Some(ALICE_FP.to_owned()));
        assert!(bob.iter().all(|l| !l.contains("Fingerprint")), "{bob:?}");
    }

    /// WHOIS reads the fingerprint through the module's grant: with `user.tls.fingerprint` (the manifest declares it)
    /// the `Fingerprint:` line is there, without it the reply simply has none.
    #[tokio::test]
    async fn whois_shows_the_fingerprint_only_with_the_scope() {
        use crate::commands::tests::Fixture;
        let mut s = StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .umodes(1, "+z")
            .build();
        s.tls_fingerprints.insert(SessionId(1), ALICE_FP.to_owned());
        let Some(f) = Fixture::new("whois_shows_the_fingerprint_only_with_the_scope").await else {
            return;
        };
        let mut f = f.with_net(s);
        let canonical = format!("   Fingerprint: {}", canonical_fingerprint(ALICE_FP));
        assert!(f.notices(1, "WHOIS alice").await.contains(&canonical));
        let mut granted = crate::manifest(&f.module_mut().config).scopes;
        assert!(granted.remove(&rustworld_core::Scope::UserTlsFingerprint));
        let mut f = f.with_scopes(granted);
        let lines = f.notices(1, "WHOIS alice").await;
        assert!(
            lines.contains(&"alice is connected using TLS".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.iter().all(|l| !l.contains("Fingerprint")),
            "{lines:?}"
        );
    }

    /// WHOISCommand.cc:105-108: a P10 user shows its numeric and its P10 server's numeric and name, as GNUWorld; a
    /// mesh user next to it, which has a numnick only for the P10 side, shows neither.
    #[test]
    fn whois_shows_numerics_of_p10_users_only() {
        use ircu3_core::numnick::{NumnickHome, Numnicks};
        use ircu3_core::p10::{
            ClientNumeric, ForeignServer, ForeignUser, P10Config, ServerFlags, ServerNumeric,
        };
        let mut s = state();
        s.network.as_mut().unwrap().p10 = Some(Box::new(P10Config {
            name: "mesh.example.net".to_owned(),
            numeric: ServerNumeric(10),
            description: "mesh".to_owned(),
            gateway: "hub.example.net".to_owned(),
            oper_class: "oper".to_owned(),
            uworld: Vec::new(),
            servers: Vec::new(),
            uplinks: Vec::new(),
            network_features: false,
            network_time: false,
        }));
        s.numnicks = Numnicks::default();
        s.numnicks.sync(
            SessionId(1),
            NumnickHome::Member(rustworld_mesh::ServerId(1)),
        );
        s.p10.servers.insert(
            ServerNumeric(5),
            ForeignServer {
                name: "irc.p10.example".to_owned(),
                uplink: ServerNumeric(10),
                hops: 1,
                start_ts: 0,
                link_ts: 0,
                protocol: 10,
                bursting: false,
                flags: ServerFlags::default(),
                description: "P10".to_owned(),
            },
        );
        s.p10.users.insert(
            SessionId(2),
            ForeignUser {
                server: ServerNumeric(5),
                numeric: ClientNumeric(7),
            },
        );
        assert_eq!(
            whois(&s, "bob")[2],
            "Numeric: AFAAH, UserModes: +, Server Numeric: AF (irc.p10.example)"
        );
        assert_eq!(
            whois(&s, "alice")[4],
            "UserModes: +owz, Server: hub.example.net"
        );
    }

    /// WHOISCommand.cc:150-167: control codes in a channel name are shown as `^<value>` between \x16 and the entry is
    /// marked with `*`; 160 is a negative C char.
    #[test]
    fn whois_marks_channels_with_control_codes() {
        assert_eq!(
            mark_control_codes("#a\u{2}b"),
            ("*#a\u{16}^2\u{16}b".to_owned(), true)
        );
        assert_eq!(
            mark_control_codes("#a\u{a0}"),
            // U+00A0 is the bytes 0xC2 0xA0: only 0xA0 is marked, the lone 0xC2 is no longer UTF-8.
            ("*#a\u{fffd}\u{16}^-96\u{16}".to_owned(), true)
        );
        assert_eq!(mark_control_codes("@#plain"), ("@#plain".to_owned(), false));
        assert_eq!(account_flags(0x1 | 0x20 | 0x40), "TOTP (DISABLE=WEB,CERT) ");
        assert_eq!(account_flags(0), "");
    }

    #[test]
    fn whois_hydra_and_unknown_server() {
        let s = StateBuilder::new()
            .user(5, "h", "h", "h.example", "10.0.0.5")
            .account(5, "h", 0, 0)
            .hydra(
                5,
                "9:7/1".parse().unwrap(),
                &[
                    ("3:9/4".parse().unwrap(), true),
                    ("4:1/2".parse().unwrap(), false),
                ],
            )
            .build();
        let lines = whois(&s, "h");
        assert_eq!(lines[3], "UserModes: +, Server: 9");
    }

    #[test]
    fn whois_of_an_unknown_nick() {
        assert_eq!(whois(&state(), "nobody"), ["Unable to find nick: nobody"]);
    }

    /// CHANINFOCommand.cc:63-105: the name as typed, `Created at time: <unix time> (<age> ago)`, the topic and `Topic set
    /// <age> ago [<unix time>] by <who>`.
    #[test]
    fn chaninfo_shows_the_key_to_every_level() {
        let created = (NOW - 86_400_000) / 1000;
        let topic = (NOW - 3_600_000) / 1000;
        assert_eq!(
            chaninfo_lines(&state(), "#PUB", false, NOW),
            [
                "Channel #PUB is mode +ntkl sesame 50".to_owned(),
                format!("Created at time: {created} (1d ago)"),
                "Number of channel users: 3 (2 ops, 1 voice)".to_owned(),
                "Topic: Welcome all".to_owned(),
                format!("Topic set 1h ago [{topic}] by carol!c@c.example"),
            ]
        );
    }

    #[test]
    fn chaninfo_shows_key_and_members_to_coders() {
        let lines = chaninfo_lines(&state(), "#pub", true, NOW);
        assert_eq!(
            lines[2..5],
            strs(&[
                "+o+v: alice!al@a.example",
                "none: bob!~bob@b.example",
                "+o:   svc!svc@services.example",
            ])
        );
        assert_eq!(lines.len(), 8);
    }

    #[test]
    fn chaninfo_without_topic_and_unknown() {
        let lines = chaninfo_lines(&state(), "#plain", false, NOW);
        assert_eq!(lines[0], "Channel #plain is mode +");
        // TOPIC_TRACK: an empty topic, and no `Topic set` line.
        assert_eq!(lines.last().unwrap(), "Topic: ");
        assert_eq!(
            chaninfo_lines(&state(), "#none", true, NOW),
            ["Unable to find channel #none"]
        );
        let long = format!("#{}", "c".repeat(300));
        assert_eq!(
            chaninfo_lines(&state(), &long, true, NOW),
            ["Channel name can't be more than 300 characters"]
        );
        let at_limit = format!("#{}", "c".repeat(299));
        assert_eq!(
            chaninfo_lines(&state(), &at_limit, true, NOW),
            [format!("Unable to find channel {at_limit}")]
        );
    }

    #[test]
    fn scan_option_errors() {
        let n = net();
        for (line, reply) in [
            ("-h", "-h must get a host to scan for"),
            ("-fh", "-fh must get a host to scan for"),
            ("-n", "-n must get a real name to scan for"),
            (
                "-h a -n b",
                "You can't specify more than one scanning option",
            ),
            (
                "-fh b -h a",
                "You can't specify more than one scanning option",
            ),
            (
                "-x",
                "SCAN command can only get -h <host>, -fh <host> or -n <real name>",
            ),
            (
                "-v -i",
                "You didn't specify a search type (-h/-fh/-n) - please try again",
            ),
        ] {
            assert_eq!(scan_lines(&n, line), [reply], "{line}");
        }
    }

    #[test]
    fn scan_by_host_ip_and_realname() {
        let n = net();
        assert_eq!(
            scan_lines(&n, "-h ?.example -v"),
            strs(&[
                "There were 2 users matching this search",
                "alice!al@a.example #plain @+#pub !+#Secret",
                "bob!~bob@b.example #pub",
            ])
        );
        // -h looks at the host only, -fh at the IP too.
        assert_eq!(
            scan_lines(&n, "-h 10.0.0.*"),
            ["There were 0 users matching this search"]
        );
        assert_eq!(
            scan_lines(&n, "-fh ~*@10.0.0.0/24 -v"),
            strs(&[
                "There were 1 users matching this search",
                "bob!~bob@b.example #pub",
            ])
        );
        // A +k user is listed without its channels.
        assert_eq!(
            scan_lines(&n, "-fh svc@* -v"),
            strs(&[
                "There were 1 users matching this search",
                "svc!svc@services.example",
            ])
        );
        assert_eq!(
            scan_lines(&n, "-n alice*"),
            ["There were 1 users matching this search"]
        );
        assert_eq!(
            scan_lines(&n, "-fh bad!mask"),
            ["Invalid host mask *@bad!mask"]
        );
    }

    #[test]
    fn scan_shows_at_most_15_and_reports_idents() {
        let mut b = StateBuilder::new();
        for i in 0..20u128 {
            let ident = if i % 4 == 0 {
                "~x".to_owned()
            } else {
                format!("id{}", i % 3)
            };
            b = b.user(
                i + 1,
                &format!("n{i:02}"),
                &ident,
                "many.example",
                "10.1.0.1",
            );
        }
        let n = NetQuery::new(Arc::new(b.build()));
        let lines = scan_lines(&n, "-v -h many.example -i");
        assert_eq!(
            lines[0],
            "There were 20 users matching this search, only 15 will be shown"
        );
        assert_eq!(lines.len(), 1 + 15 + 1);
        assert_eq!(lines[1], "n00!~x@many.example");
        assert_eq!(
            lines[16],
            "Ident report: 5 unidented clients, 3 unique idents"
        );
        // Without -v the count has no "shown" part.
        assert_eq!(
            scan_lines(&n, "-h many.example"),
            ["There were 20 users matching this search"]
        );
    }

    fn oper(id: i32, account: &str, level: i16) -> Oper {
        Oper {
            id,
            account: account.to_owned(),
            account_id: Some(i64::from(id)),
            level,
            server: None,
            need_op: true,
            auto_op: false,
            get_logs: false,
            use_notice: true,
            email: None,
            suspended_until: None,
            suspend_level: None,
            suspended_by: None,
            suspend_reason: None,
            created_at: 0,
            updated_at: 0,
            updated_by: None,
        }
    }

    fn opers() -> Snapshot {
        let mut alice = oper(1, "alice", 5);
        alice.email = Some("alice@example.org".to_owned());
        alice.server = Some("hub.example.net".to_owned());
        let mut erin = oper(2, "erin", 1);
        erin.suspended_until = Some(i64::try_from(NOW).unwrap() + 3_600_000);
        erin.suspend_level = Some(1);
        erin.suspended_by = Some("alice".to_owned());
        erin.suspend_reason = Some("testing".to_owned());
        erin.auto_op = true;
        let right = |id, command: &str, granted| OperRight {
            oper_id: id,
            command: command.to_owned(),
            granted,
        };
        Snapshot {
            opers: BTreeMap::from([("alice".to_owned(), alice), ("erin".to_owned(), erin)]),
            rights: BTreeMap::from([(
                2,
                BTreeMap::from([
                    ("CHANINFO".to_owned(), right(2, "CHANINFO", false)),
                    ("GLINE".to_owned(), right(2, "GLINE", true)),
                ]),
            )]),
            ..Snapshot::default()
        }
    }

    #[test]
    fn userinfo_of_a_logged_in_oper() {
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("ALICE"), NOW),
            strs(&[
                "User Name: alice   Currently logged in from:",
                "    alice!al@a.example (hub.*)",
                "Level: CODER   E-mail: alice@example.org",
                "Server: hub.example.net",
                // USERINFOCommand.cc:157-166 without GetLag and Single Sign On, which are not ported.
                "User Flags: GetLogs \u{2}NO\u{2} NeedOp \u{2}YES\u{2}",
                "AutoOp: \u{2}NO\u{2}",
                "Account associated: alice",
                "-----===== End of userinfo for alice =====-----",
                "End of userinfo",
            ])
        );
    }

    #[test]
    fn userinfo_of_a_suspended_oper_with_rights_and_commands() {
        let lines = userinfo_lines(&opers(), &state(), &args("e* -CL"), NOW);
        assert_eq!(
            lines[..10],
            strs(&[
                "User Name: erin   Not logged in",
                "Level: UHS   E-mail: Not assigned",
                "Server: Not assigned",
                // USERINFOCommand.cc:150-153: convertToAscTime.
                "User was suspended by: alice until Tue Dec 15 13:34:56 2026",
                "Reason: testing",
                "Level: UHS",
                "User Flags: GetLogs \u{2}NO\u{2} NeedOp \u{2}YES\u{2}",
                "AutoOp: \u{2}YES\u{2}",
                "Account associated: erin",
                "Commands available to this user:",
            ])
        );
        // USERINFOCommand.cc:170-186: each name followed by a space, by the command map's order.
        assert_eq!(lines[10], "ANNOUNCE GLINE HELP ");
        assert_eq!(
            lines[lines.len() - 2..],
            strs(&[
                "-----===== End of userinfo for erin =====-----",
                "End of userinfo"
            ])
        );
    }

    #[test]
    fn userinfo_matches_the_server_too() {
        let lines = userinfo_lines(&opers(), &state(), &args("hub.*"), NOW);
        assert_eq!(lines[0], "User Name: alice   Currently logged in from:");
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("nobody"), NOW),
            ["End of userinfo"]
        );
    }

    /// A state whose user `x` has formatting codes in every field it controls.
    fn formatted() -> rustworld_mesh::State {
        let mut s = StateBuilder::new()
            .user(9, "x", "\x02id", "\x1fh.example", "10.0.0.9")
            .account(9, "\x034acct", 0, 0)
            .member("#f", 9, false, false)
            .topic("#f", "\x02loud\x0f topic", "x!\x02id@h.example")
            .build();
        s.users.get_mut(&SessionId(9)).unwrap().realname = "\x0304,12Real\x03 Name\x1d".to_owned();
        s.channels.get_mut("#f").unwrap().modes.key = Some("\x02k".to_owned());
        s
    }

    #[test]
    fn whois_strips_formatting_from_user_fields() {
        let lines = whois(&formatted(), "x");
        assert_eq!(lines[0], "x is x!id@h.example [10.0.0.9]");
        assert_eq!(lines[2], "x is authed as [acct]");
    }

    #[test]
    fn chaninfo_strips_formatting_from_topic_and_key() {
        let lines = chaninfo_lines(&formatted(), "#f", true, NOW);
        assert_eq!(lines[0], "Channel #f is mode +k k");
        assert_eq!(lines[2], "none: x!id@h.example");
        assert_eq!(lines[4], "Topic: loud topic");
        // CHANINFOCommand.cc:101: no `Topic set` line for a topic without a time.
        assert_eq!(lines.len(), 5);
    }

    /// CHANINFOCommand.cc:74-93: every member, without a cap.
    #[test]
    fn chaninfo_lists_every_member() {
        let mut b = StateBuilder::new();
        for i in 0..60u128 {
            b = b.user(i + 1, &format!("n{i:02}"), "u", "h", "10.0.0.1");
            b = b.member("#big", i + 1, false, false);
        }
        let lines = chaninfo_lines(&b.build(), "#big", true, NOW);
        assert_eq!(lines.len(), 2 + 60 + 1 + 1);
        assert_eq!(lines[61], "none: n59!u@h");
        assert_eq!(lines[62], "Number of channel users: 60 (0 ops, 0 voice)");
    }

    /// SCANCommand.cc:107-118: `-n` takes one word; later options are read as options.
    #[test]
    fn scan_by_realname_takes_one_word() {
        let n = net();
        assert_eq!(
            scan_lines(&n, "-v -n Alice*"),
            strs(&[
                "There were 1 users matching this search",
                "alice!al@a.example #plain @+#pub !+#Secret",
            ])
        );
        assert_eq!(
            scan_lines(&n, "-n Bob B"),
            ["SCAN command can only get -h <host>, -fh <host> or -n <real name>"]
        );
        // The same option twice takes the last; another one is refused.
        assert_eq!(
            scan_lines(&n, "-n x -n Alice*"),
            ["There were 1 users matching this search"]
        );
        assert_eq!(
            scan_lines(&n, "-n x -h y"),
            ["You can't specify more than one scanning option"]
        );
    }

    /// USERINFOCommand.cc:154: the e-mail address is shown to every level.
    #[test]
    fn userinfo_shows_the_email_to_every_level() {
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("alice"), NOW)[2],
            "Level: CODER   E-mail: alice@example.org"
        );
    }

    /// USERINFOCommand.cc:69-195: every oper a pattern matches, without a cap.
    #[test]
    fn userinfo_with_a_wildcard_shows_every_oper() {
        let mut store = Snapshot::default();
        for i in 0..20 {
            let account = format!("op{i:02}");
            store.opers.insert(account.clone(), oper(i, &account, 2));
        }
        let lines = userinfo_lines(&store, &state(), &args("op*"), NOW);
        let ends = lines.iter().filter(|l| l.starts_with("-----=====")).count();
        assert_eq!(ends, 20);
        assert_eq!(lines.last().unwrap(), "End of userinfo");
    }

    #[test]
    fn userinfo_strips_formatting_from_oper_fields() {
        let mut store = opers();
        let erin = store.opers.get_mut("erin").unwrap();
        erin.suspended_by = Some("\x02alice".to_owned());
        erin.suspend_reason = Some("\x034bad\x0f".to_owned());
        let lines = userinfo_lines(&store, &state(), &args("erin"), NOW);
        assert_eq!(
            lines[3],
            "User was suspended by: alice until Tue Dec 15 13:34:56 2026"
        );
        assert_eq!(lines[4], "Reason: bad");
    }
}
