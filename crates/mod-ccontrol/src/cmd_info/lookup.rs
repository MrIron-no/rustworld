//! The lookups of one user, oper or channel: WHOIS, USERINFO, SCAN and CHANINFO.

use rustworld_core::{BoxFuture, NetQuery};
use rustworld_mesh::{SessionId, State};
use rustworld_util::command::Tokens;
use rustworld_util::irc::{casefold, channel_mode_string};
use rustworld_util::mask::{UserHostMask, glob_match};
use rustworld_util::text::{sanitize, wrap};
use rustworld_util::time::{format_ago, format_time, now_unix_ms, time_and_age};

use super::{
    MAX_MEMBERS, MAX_SHOWN, channel_entries, clean, level_of, more_not_shown, server_name,
    unsigned_ms, user_mask, user_modes,
};
use crate::access::{COMMANDS, Level, has_right, suspended};
use crate::commands::{CommandCtx, Reply};
use crate::gline::CHANNEL_MAX;
use crate::store::{Oper, Snapshot};

/// Longest `On channels:` line of WHOIS, in bytes.
const CHANNELS_LINE_MAX: usize = 400;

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
    let lines = whois_lines(net.state(), nick, now_unix_ms());
    Box::pin(async move { lines })
}

/// The WHOIS reply for `nick` in `state`, ages relative to `now` (unix ms).
pub(crate) fn whois_lines(state: &State, nick: &str, now: u64) -> Reply {
    let found = state
        .nicks
        .get(&casefold(nick))
        .and_then(|s| state.users.get(s).map(|u| (*s, u)));
    let Some((session, u)) = found else {
        return vec![format!("Unable to find nick: {}", sanitize(nick))];
    };
    let n = sanitize(&u.nick);
    let mut out = vec![
        format!("{n} is {} [{}]", user_mask(u), sanitize(&u.ip)),
        format!("Realname: {}", clean(&u.realname)),
    ];
    // ircu3 keeps the connect time across nick changes; 0 means it does not know it.
    out.push(if u.connected_ms == 0 {
        format!("{n}'s connect time is unknown")
    } else {
        format!(
            "{n} has been connected since {}",
            time_and_age(u.connected_ms, now)
        )
    });
    if let Some(account) = &u.account {
        out.push(format!("{n} is authed as [{}]", clean(account)));
        // The flags are numbers the account service gives; ircu3 does not name them.
        if u.account_meta.flags != 0 {
            out.push(format!("   Account flags: 0x{:x}", u.account_meta.flags));
        }
    }
    out.push(format!(
        "UserModes: {}, Server: {}",
        user_modes(u),
        server_name(state, u.owner.server)
    ));
    if u.umodes.tls {
        out.push(format!("{n} is connected using TLS"));
    }
    if let Some(grant) = &u.oper {
        out.push(format!(
            "{n} is an IRC operator (class {})",
            sanitize(grant.class())
        ));
    }
    out.push(match &u.hydra {
        None => "Hydra: none".to_owned(),
        Some(h) => format!(
            "Hydra: primary {} with {} standbys ({} acked)",
            h.primary,
            h.standbys.len(),
            h.standbys.values().filter(|s| s.acked).count()
        ),
    });
    // As GNUWorld, the channels of a service (+k) are not listed.
    if u.umodes.chserv {
        return out;
    }
    let channels = channel_entries(state, session, &u.channels);
    if channels.is_empty() {
        return out;
    }
    out.extend(wrap(
        "On channels:",
        "On channels:",
        &channels,
        CHANNELS_LINE_MAX,
    ));
    out.push("! - Channel is +s or +p".to_owned());
    out
}

/// USERINFO <account|server mask> [-cl]: the opers whose account or server matches, and who is logged in to them.
pub(crate) fn userinfo_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let net = cx.ctx.net();
    let viewer = level_of(cx.oper);
    let lines = userinfo_lines(
        cx.store.snapshot(),
        net.state(),
        cx.args,
        viewer,
        now_unix_ms(),
    );
    Box::pin(async move { lines })
}

/// The USERINFO reply for `args` over the opers of `store`, the clients logged in taken from `state`, as an oper of
/// level `viewer` sees it: the e-mail addresses only from ADMIN up. A pattern with a wildcard shows at most
/// [`MAX_SHOWN`] opers.
pub(crate) fn userinfo_lines(
    store: &Snapshot,
    state: &State,
    args: &[String],
    viewer: Level,
    now: u64,
) -> Reply {
    let pattern = args.first().map_or("", String::as_str);
    let list_commands = args.get(1).is_some_and(|a| a.eq_ignore_ascii_case("-cl"));
    let limit = if pattern.contains(['*', '?']) {
        MAX_SHOWN
    } else {
        usize::MAX
    };
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let mut out = Vec::new();
    let matching: Vec<&Oper> = store
        .opers
        .values()
        .filter(|o| {
            glob_match(pattern, &o.account)
                || glob_match(pattern, o.server.as_deref().unwrap_or(""))
        })
        .collect();
    for oper in matching.iter().take(limit) {
        oper_info(&mut out, oper, store, state, viewer >= Level::Admin, now);
        if list_commands {
            out.push("Commands available to this user:".to_owned());
            let mut line = String::new();
            for c in COMMANDS {
                if store.commands.get(c.name).is_some_and(|s| s.disabled)
                    || !has_right(oper, c.name, store)
                {
                    continue;
                }
                line.push_str(c.name);
                line.push(' ');
                if line.len() > COMMAND_LINE_MIN {
                    out.push(line.trim_end().to_owned());
                    line.clear();
                }
            }
            if !line.is_empty() {
                out.push(line.trim_end().to_owned());
            }
        }
        out.push(format!(
            "-----===== End of userinfo for {} =====-----",
            clean(&oper.account)
        ));
    }
    if matching.len() > limit {
        out.push(more_not_shown(matching.len() - limit, "opers"));
    }
    out.push("End of userinfo".to_owned());
    out
}

/// The record lines of `oper` for USERINFO: its clients, level (and e-mail with `show_email`), server, suspension,
/// flags and right overrides.
fn oper_info(
    out: &mut Reply,
    oper: &Oper,
    store: &Snapshot,
    state: &State,
    show_email: bool,
    now: i64,
) {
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
    out.push(if show_email {
        format!(
            "Level: {}   E-mail: {}",
            level_of(oper),
            oper.email
                .as_deref()
                .map_or("Not assigned".to_owned(), clean)
        )
    } else {
        format!("Level: {}", level_of(oper))
    });
    out.push(format!(
        "Server: {}",
        oper.server
            .as_deref()
            .map_or("Not assigned".to_owned(), clean)
    ));
    if suspended(oper, now) {
        out.push(format!(
            "User was suspended by: {} until {}",
            clean(oper.suspended_by.as_deref().unwrap_or("unknown")),
            format_time(unsigned_ms(oper.suspended_until.unwrap_or(0)))
        ));
        out.push(format!(
            "Reason: {}",
            clean(oper.suspend_reason.as_deref().unwrap_or(""))
        ));
        if let Some(level) = oper.suspend_level.and_then(Level::from_i16) {
            out.push(format!("Level: {level}"));
        }
    }
    out.push(format!(
        "User Flags: GetLogs {} NeedOp {} AutoOp {} UseNotice {}",
        yes_no(oper.get_logs),
        yes_no(oper.need_op),
        yes_no(oper.auto_op),
        yes_no(oper.use_notice)
    ));
    if let Some(rights) = store.rights.get(&oper.id).filter(|r| !r.is_empty()) {
        let list: Vec<String> = rights
            .values()
            .map(|r| format!("{}{}", if r.granted { '+' } else { '-' }, r.command))
            .collect();
        out.push(format!("Rights: {}", list.join(" ")));
    }
}

/// SCAN -h|-fh <host> | -n <realname> [-v] [-i]: how many users match, optionally listed and with an ident report.
pub(crate) fn scan_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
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

/// The SCAN reply for `line`, the words after the command, over `net`.
///
/// `-n` takes the rest of the line as the realname, so a realname with spaces can be searched for; `-v` and `-i` must
/// come before it. (GNUWorld takes one word after `-n`.)
pub(crate) fn scan_lines(net: &NetQuery, line: &str) -> Reply {
    let words = Tokens::new(line);
    let mut show_users = false;
    let mut ident_report = false;
    let mut by: Option<ScanBy> = None;
    let mut i = 0;
    while let Some(word) = words.get(i) {
        let option = word.to_ascii_lowercase();
        let make: fn(String) -> ScanBy = match option.as_str() {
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
            "-h" => ScanBy::Host,
            "-fh" => ScanBy::FullHost,
            "-n" => ScanBy::Realname,
            _ => {
                return vec![
                    "SCAN command can only get -h <host>, -fh <host> or -n <real name>".to_owned(),
                ];
            }
        };
        let realname = option == "-n";
        let value = if realname {
            words.rest(i + 1)
        } else {
            words.get(i + 1)
        };
        let Some(value) = value else {
            let what = if realname { "a real name" } else { "a host" };
            return vec![format!("{option} must get {what} to scan for")];
        };
        if by.is_some() {
            return vec!["You can't specify more than one scanning option".to_owned()];
        }
        by = Some(make(value.to_owned()));
        i = if realname { words.len() } else { i + 2 };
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
        for (session, u) in users.clone().take(MAX_SHOWN) {
            let mut line = user_mask(u);
            // As GNUWorld, the channels of a service (+k) are not listed.
            if !u.umodes.chserv {
                for c in channel_entries(state, session, &u.channels) {
                    line.push(' ');
                    line.push_str(&c);
                }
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
    let coder = level_of(cx.oper) == Level::Coder;
    let lines = chaninfo_lines(net.state(), name, coder, now_unix_ms());
    Box::pin(async move { lines })
}

/// The CHANINFO reply for channel `name` in `state`; `coder` shows the member list (at most [`MAX_MEMBERS`]
/// members).
pub(crate) fn chaninfo_lines(state: &State, name: &str, coder: bool, now: u64) -> Reply {
    if name.chars().count() > CHANNEL_MAX {
        return vec![format!(
            "Channel name can't be more than {CHANNEL_MAX} characters"
        )];
    }
    let Some(c) = state.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {}", sanitize(name))];
    };
    let mut out = vec![
        format!(
            "Channel {} is mode {}",
            sanitize(&c.name),
            clean(&channel_mode_string(&c.modes, true))
        ),
        format!("Created at time: {}", time_and_age(c.created.wall_ms, now)),
    ];
    if coder {
        for (session, m) in c.members.iter().take(MAX_MEMBERS) {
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
        if c.members.len() > MAX_MEMBERS {
            out.push(more_not_shown(c.members.len() - MAX_MEMBERS, "members"));
        }
    }
    let ops = c.members.values().filter(|m| m.op).count();
    let voices = c.members.values().filter(|m| m.voice).count();
    out.push(format!(
        "Number of channel users: {} ({ops} ops, {voices} voice)",
        c.members.len()
    ));
    match &c.topic {
        Some(t) => {
            out.push(format!("Topic: {}", clean(&t.text)));
            out.push(format!(
                "Topic set {} ago [{}] by {}",
                format_ago(t.set_at.wall_ms, now),
                format_time(t.set_at.wall_ms),
                clean(&t.set_by)
            ));
        }
        None => out.push("Topic: (none)".to_owned()),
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

    #[test]
    fn whois_shows_everything() {
        assert_eq!(
            whois_lines(&state(), "ALICE", NOW),
            strs(&[
                "alice is alice!al@a.example [10.0.0.1]",
                "Realname: Alice Liddell",
                "alice has been connected since 2026-12-14 10:33:55 UTC (1d2h1m1s ago)",
                "alice is authed as [alice]",
                "   Account flags: 0x1f",
                "UserModes: +owz, Server: hub.example.net",
                "alice is connected using TLS",
                "alice is an IRC operator (class opers)",
                "Hydra: none",
                "On channels: #plain @+#pub !+#Secret",
                "! - Channel is +s or +p",
            ])
        );
    }

    #[test]
    fn whois_of_a_plain_user_and_a_service() {
        assert_eq!(
            whois_lines(&state(), "bob", NOW),
            strs(&[
                "bob is bob!~bob@b.example [10.0.0.2]",
                "Realname: Bob B",
                "bob's connect time is unknown",
                "UserModes: +, Server: hub.example.net",
                "Hydra: none",
                "On channels: #pub",
                "! - Channel is +s or +p",
            ])
        );
        // A service's channels are not listed, as GNUWorld does.
        let svc = whois_lines(&state(), "svc", NOW);
        assert_eq!(svc.last().unwrap(), "Hydra: none");
        assert_eq!(svc[3], "UserModes: +k, Server: hub.example.net");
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
        let lines = whois_lines(&s, "h", NOW);
        assert_eq!(lines[4], "UserModes: +, Server: 9");
        assert_eq!(lines[5], "Hydra: primary 9:7/1 with 2 standbys (1 acked)");
    }

    #[test]
    fn whois_of_an_unknown_nick() {
        assert_eq!(
            whois_lines(&state(), "nobody", NOW),
            ["Unable to find nick: nobody"]
        );
    }

    #[test]
    fn chaninfo_shows_the_key_to_every_level() {
        assert_eq!(
            chaninfo_lines(&state(), "#PUB", false, NOW),
            strs(&[
                "Channel #pub is mode +ntkl sesame 50",
                "Created at time: 2026-12-14 12:34:56 UTC (1d ago)",
                "Number of channel users: 3 (2 ops, 1 voice)",
                "Topic: Welcome all",
                "Topic set 1h ago [2026-12-15 11:34:56 UTC] by carol!c@c.example",
            ])
        );
    }

    #[test]
    fn chaninfo_shows_key_and_members_to_coders() {
        assert_eq!(
            chaninfo_lines(&state(), "#pub", true, NOW),
            strs(&[
                "Channel #pub is mode +ntkl sesame 50",
                "Created at time: 2026-12-14 12:34:56 UTC (1d ago)",
                "+o+v: alice!al@a.example",
                "none: bob!~bob@b.example",
                "+o:   svc!svc@services.example",
                "Number of channel users: 3 (2 ops, 1 voice)",
                "Topic: Welcome all",
                "Topic set 1h ago [2026-12-15 11:34:56 UTC] by carol!c@c.example",
            ])
        );
    }

    #[test]
    fn chaninfo_without_topic_and_unknown() {
        let lines = chaninfo_lines(&state(), "#plain", false, NOW);
        assert_eq!(lines[0], "Channel #plain is mode +");
        assert_eq!(lines.last().unwrap(), "Topic: (none)");
        assert_eq!(
            chaninfo_lines(&state(), "#none", true, NOW),
            ["Unable to find channel #none"]
        );
        let long = format!("#{}", "c".repeat(200));
        assert_eq!(
            chaninfo_lines(&state(), &long, true, NOW),
            ["Channel name can't be more than 200 characters"]
        );
        let at_limit = format!("#{}", "c".repeat(199));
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
            userinfo_lines(&opers(), &state(), &args("ALICE"), Level::Coder, NOW),
            strs(&[
                "User Name: alice   Currently logged in from:",
                "    alice!al@a.example (hub.*)",
                "Level: CODER   E-mail: alice@example.org",
                "Server: hub.example.net",
                "User Flags: GetLogs \u{2}NO\u{2} NeedOp \u{2}YES\u{2} AutoOp \u{2}NO\u{2} UseNotice \u{2}YES\u{2}",
                "-----===== End of userinfo for alice =====-----",
                "End of userinfo",
            ])
        );
    }

    #[test]
    fn userinfo_of_a_suspended_oper_with_rights_and_commands() {
        let lines = userinfo_lines(&opers(), &state(), &args("e* -CL"), Level::Coder, NOW);
        assert_eq!(
            lines[..10],
            strs(&[
                "User Name: erin   Not logged in",
                "Level: UHS   E-mail: Not assigned",
                "Server: Not assigned",
                "User was suspended by: alice until 2026-12-15 13:34:56 UTC",
                "Reason: testing",
                "Level: UHS",
                "User Flags: GetLogs \u{2}NO\u{2} NeedOp \u{2}YES\u{2} AutoOp \u{2}YES\u{2} UseNotice \u{2}YES\u{2}",
                "Rights: -CHANINFO +GLINE",
                "Commands available to this user:",
                lines[9].as_str(),
            ])
        );
        let words: Vec<&str> = lines[9..lines.len() - 2]
            .iter()
            .flat_map(|l| l.split_whitespace())
            .collect();
        assert!(words.contains(&"GLINE") && words.contains(&"HELP"));
        assert!(!words.contains(&"CHANINFO") && !words.contains(&"WHOIS"));
        assert!(lines[9..lines.len() - 2].iter().all(|l| l.len() <= 100));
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
        let lines = userinfo_lines(&opers(), &state(), &args("hub.*"), Level::Coder, NOW);
        assert_eq!(lines[0], "User Name: alice   Currently logged in from:");
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("nobody"), Level::Coder, NOW),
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
        let lines = whois_lines(&formatted(), "x", NOW);
        assert_eq!(lines[0], "x is x!id@h.example [10.0.0.9]");
        assert_eq!(lines[1], "Realname: Real Name");
        assert_eq!(lines[3], "x is authed as [acct]");
    }

    #[test]
    fn chaninfo_strips_formatting_from_topic_and_key() {
        let lines = chaninfo_lines(&formatted(), "#f", true, NOW);
        assert_eq!(lines[0], "Channel #f is mode +k k");
        assert_eq!(lines[2], "none: x!id@h.example");
        assert_eq!(lines[4], "Topic: loud topic");
        assert!(lines[5].ends_with("by x!id@h.example"), "{}", lines[5]);
    }

    #[test]
    fn chaninfo_lists_at_most_50_members() {
        let mut b = StateBuilder::new();
        for i in 0..60u128 {
            b = b.user(i + 1, &format!("n{i:02}"), "u", "h", "10.0.0.1");
            b = b.member("#big", i + 1, false, false);
        }
        let lines = chaninfo_lines(&b.build(), "#big", true, NOW);
        assert_eq!(lines.len(), 2 + 50 + 1 + 1 + 1);
        assert_eq!(lines[51], "none: n49!u@h");
        assert_eq!(lines[52], "10 more members not shown");
        assert_eq!(lines[53], "Number of channel users: 60 (0 ops, 0 voice)");
    }

    #[test]
    fn scan_by_realname_takes_the_rest_of_the_line() {
        let n = net();
        assert_eq!(
            scan_lines(&n, "-v -n Alice Liddell"),
            strs(&[
                "There were 1 users matching this search",
                "alice!al@a.example #plain @+#pub !+#Secret",
            ])
        );
        // Options after -n are part of the realname.
        assert_eq!(
            scan_lines(&n, "-n Bob B -v"),
            ["There were 0 users matching this search"]
        );
    }

    #[test]
    fn userinfo_hides_the_email_below_admin() {
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("alice"), Level::Smt, NOW)[2],
            "Level: CODER   E-mail: alice@example.org"
        );
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("alice"), Level::Admin, NOW)[2],
            "Level: CODER   E-mail: alice@example.org"
        );
        assert_eq!(
            userinfo_lines(&opers(), &state(), &args("alice"), Level::Oper, NOW)[2],
            "Level: CODER"
        );
    }

    #[test]
    fn userinfo_with_a_wildcard_shows_at_most_15_opers() {
        let mut store = Snapshot::default();
        for i in 0..20 {
            let account = format!("op{i:02}");
            store.opers.insert(account.clone(), oper(i, &account, 2));
        }
        let lines = userinfo_lines(&store, &state(), &args("op*"), Level::Coder, NOW);
        let ends = lines.iter().filter(|l| l.starts_with("-----=====")).count();
        assert_eq!(ends, 15);
        assert_eq!(
            lines[lines.len() - 2..],
            strs(&["5 more opers not shown", "End of userinfo"])
        );
        assert!(lines.iter().any(|l| l.contains("op14")));
        assert!(!lines.iter().any(|l| l.contains("op15")));
    }

    #[test]
    fn userinfo_strips_formatting_from_oper_fields() {
        let mut store = opers();
        let erin = store.opers.get_mut("erin").unwrap();
        erin.suspended_by = Some("\x02alice".to_owned());
        erin.suspend_reason = Some("\x034bad\x0f".to_owned());
        let lines = userinfo_lines(&store, &state(), &args("erin"), Level::Coder, NOW);
        assert_eq!(
            lines[3],
            "User was suspended by: alice until 2026-12-15 13:34:56 UTC"
        );
        assert_eq!(lines[4], "Reason: bad");
    }
}
