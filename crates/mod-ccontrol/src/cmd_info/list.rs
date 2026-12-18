//! LIST: lists of the network (G-lines, servers, channels) and of the module's tables (limit groups, NOMODE channels).

use std::collections::BTreeSet;
use std::time::Duration;

use rustworld_core::{BoxFuture, GlineInfo, NetQuery, ServerInfo};
use rustworld_util::mask::glob_match;
use rustworld_util::text::{columns, sanitize};
use rustworld_util::time::{format_duration, format_time, now_unix_ms, time_and_age};
use tracing::Level as LogLevel;

use super::{MAX_SHOWN, clean, level_of, more_not_shown, unsigned_ms};
use crate::access::Level;
use crate::commands::{CommandCtx, Reply};
use crate::store::{Snapshot, TrackedServer};

/// The mode letters LIST channels modes accepts, besides the signs.
const LIST_MODE_LETTERS: &str = "klimnpstrD";

/// LIST glines|servers|nomodechannels|limits|channels ...: lists of the network and of the module's tables.
pub(crate) fn list_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { list_reply(cx).await })
}

/// The work of LIST.
async fn list_reply(cx: &mut CommandCtx<'_>) -> Reply {
    let net = cx.ctx.net();
    let kind = cx.args.first().map(|k| k.to_ascii_lowercase());
    match kind.as_deref() {
        Some("glines") => list_glines(&net.glines(), now_unix_ms()),
        Some("servers") => match cx.store.servers().await {
            Ok(tracked) => list_servers(&tracked, &net.servers(), now_unix_ms()),
            Err(e) => {
                let text = format!("LIST servers: {e}");
                cx.ctx.log_event(LogLevel::WARN, None, &text);
                vec!["Error while reading the server list".to_owned()]
            }
        },
        Some("badchannels") => vec![
            "Please use LIST nomodechannels to get a list of the channels which are marked as no mode"
                .to_owned(),
        ],
        Some("nomodechannels") => list_nomode(cx.store.snapshot()),
        Some("limits") => list_limits(cx.store.snapshot(), &net),
        Some("channels") => {
            let coder = level_of(cx.oper) == Level::Coder;
            list_channels(&net, &cx.args[1..], cx.rest(2), coder)
        }
        _ => vec!["Unknown list type - see HELP".to_owned()],
    }
}

/// When a G-line expiring at `expire_ms` ends, seen at `now`.
fn expiry(expire_ms: u64, now: u64) -> String {
    // ircu3 marks a G-line that never expires with the largest time.
    if expire_ms == u64::MAX {
        return "never".to_owned();
    }
    format!(
        "{} (in {})",
        format_time(expire_ms),
        format_duration(Duration::from_millis(expire_ms.saturating_sub(now)))
    )
}

/// LIST glines: the active G-lines of the network, user@host and channel ones first, then the realname ones; at most
/// [`MAX_SHOWN`] in all.
pub(crate) fn list_glines(glines: &[GlineInfo], now: u64) -> Reply {
    let live = |realname: bool| {
        glines
            .iter()
            .filter(move |g| g.active && g.expire_ms > now && g.mask.starts_with("$R") == realname)
    };
    let mut out = Vec::new();
    let mut shown = 0;
    let mut hidden = 0;
    for (header, realname) in [
        ("-= Gline List =-", false),
        ("-= RealName Gline List =-", true),
    ] {
        out.push(header.to_owned());
        for g in live(realname) {
            if shown == MAX_SHOWN {
                hidden += 1;
                continue;
            }
            shown += 1;
            out.push(format!(
                "Host: {}, Expires: {}, Added by {}",
                clean(&g.mask),
                expiry(g.expire_ms, now),
                clean(&g.set_by)
            ));
        }
    }
    if hidden > 0 {
        out.push(format!(
            "{hidden} more G-lines are not shown; use SCANGLINE to search them"
        ));
    }
    out.push("-= End Of Gline List =-".to_owned());
    out
}

/// LIST servers: the tracked servers with their state on the network, then the network members not tracked.
pub(crate) fn list_servers(tracked: &[TrackedServer], members: &[ServerInfo], now: u64) -> Reply {
    let member = |name: &str| members.iter().find(|m| m.name.eq_ignore_ascii_case(name));
    let mut out = Vec::new();
    for t in tracked {
        let name = sanitize(&t.name);
        out.push(match member(&t.name) {
            None => format!("Name: {name} (not a network member)"),
            Some(m) if m.linked => {
                format!("Name: {name} Role: {} Users: {} (linked)", m.role, m.users)
            }
            Some(m) => {
                let state = if t.report_missing {
                    let since = m
                        .absent_since_ms
                        .or(t.last_split.map(unsigned_ms))
                        .map(|at| format!(" since {}", time_and_age(at, now)))
                        .unwrap_or_default();
                    format!("\u{2}*MISSING*\u{2}{since}")
                } else {
                    "split".to_owned()
                };
                format!("Name: {name} Role: {} ({state})", m.role)
            }
        });
    }
    for m in members {
        if tracked.iter().any(|t| t.name.eq_ignore_ascii_case(&m.name)) {
            continue;
        }
        out.push(format!(
            "Name: {} Role: {} Users: {} ({}, not tracked)",
            sanitize(&m.name),
            m.role,
            m.users,
            if m.linked { "linked" } else { "split" }
        ));
    }
    out.push("End of server list".to_owned());
    out
}

/// LIST nomodechannels: the channels mode commands refuse, at most [`MAX_SHOWN`].
pub(crate) fn list_nomode(store: &Snapshot) -> Reply {
    let mut out = vec!["-= Bad Channels (NOMODE) List =-".to_owned()];
    out.extend(store.nomode.values().take(MAX_SHOWN).map(|c| {
        format!(
            "Channel: {} - Reason: {} - AddedBy: {}",
            sanitize(&c.name),
            clean(&c.reason),
            clean(&c.added_by)
        )
    }));
    if store.nomode.len() > MAX_SHOWN {
        out.push(more_not_shown(store.nomode.len() - MAX_SHOWN, "channels"));
    }
    out.push("-= End of Bad Channels (NOMODE) List =-".to_owned());
    out
}

/// LIST limits: one row per netblock of each limit group, with the users inside the block and in the whole group (each
/// user counted once, however many of the group's blocks hold it); at most [`MAX_SHOWN`] rows.
pub(crate) fn list_limits(store: &Snapshot, net: &NetQuery) -> Reply {
    let mut rows = vec![
        ["IP", "Count", "Limit", "Group count", "Group", "Tags"]
            .map(str::to_owned)
            .to_vec(),
    ];
    for g in store.limit_groups.values() {
        let mut members = BTreeSet::new();
        let blocks: Vec<(String, usize, bool)> = store
            .netblocks
            .iter()
            .filter(|nb| nb.group_id == g.id)
            .map(|nb| {
                let users = net.users_in_cidr(&nb.cidr);
                let count = users.len();
                members.extend(users);
                (nb.cidr.to_string(), count, nb.cidr.addr().is_ipv4())
            })
            .collect();
        let total = members.len();
        let tags: Vec<&str> = [
            (!g.active, "[INACTIVE]"),
            (g.no_gline, "[NO G]"),
            (g.force_count, "[fcount]"),
            (g.gline_unidented, "[glunidented]"),
            (g.is_group, "[group]"),
        ]
        .into_iter()
        .filter_map(|(on, tag)| on.then_some(tag))
        .collect();
        for (cidr, count, v4) in blocks {
            let limit = if g.is_group {
                format!("{} total", g.max_clones)
            } else {
                let bits = if v4 { g.clone_cidr_v4 } else { g.clone_cidr_v6 };
                format!("{} per /{bits}", g.max_clones)
            };
            rows.push(vec![
                cidr,
                count.to_string(),
                limit,
                total.to_string(),
                clean(&g.name),
                tags.join(" "),
            ]);
        }
    }
    // The header row is not counted.
    let hidden = rows.len().saturating_sub(1 + MAX_SHOWN);
    rows.truncate(1 + MAX_SHOWN);
    let mut out = columns(&rows);
    if hidden > 0 {
        out.push(more_not_shown(hidden, "netblocks"));
    }
    out
}

/// The text of LIST channels without a known subcommand.
const LIST_CHANNELS_USAGE: &str = "'list channels' requires 'key', 'modes', 'topic' or 'topicby'";

/// LIST channels key|modes|topic|topicby <pattern>: `args` are the words after `channels`, `rest` the line from the
/// pattern on (a topic pattern may hold spaces). Searching by key is for a `coder` only (GNUWorld lets every level
/// search by key).
pub(crate) fn list_channels(
    net: &NetQuery,
    args: &[String],
    rest: Option<&str>,
    coder: bool,
) -> Reply {
    let Some(sub) = args.first().map(|s| s.to_ascii_lowercase()) else {
        return vec![LIST_CHANNELS_USAGE.to_owned()];
    };
    let pattern = args.get(1).map(String::as_str);
    match sub.as_str() {
        "key" if !coder => vec!["You must be a CODER to list channel keys".to_owned()],
        "key" => {
            let Some(key) = pattern else {
                return vec![
                    "for 'list channels key', you must supply the key to search for!".to_owned(),
                ];
            };
            let found = net
                .channels_where(|_, c| c.modes.key.as_deref().is_some_and(|k| glob_match(key, k)));
            channel_list(
                net,
                &found,
                &format!("a key matching '{key}'"),
                &format!("Channels matching key '{key}'"),
                &format!("'list channels key {key}'"),
            )
        }
        "modes" => {
            let Some(modes) = pattern else {
                return vec![
                    "for 'list channels modes', you must supply the modes to match against!"
                        .to_owned(),
                    "e.g. 'list channels modes +tns-m' to require +tns and require not to have +m"
                        .to_owned(),
                    "(other modes may be set unless explicitly not required as above)".to_owned(),
                ];
            };
            if args.len() > 2 {
                return vec!["You supplied too many arguments.  arguments such as +k or +l here may not contain the key or limit!".to_owned()];
            }
            if !modes.starts_with(['+', '-']) {
                return vec!["The modes must start with + or - (e.g. +tns or -s)".to_owned()];
            }
            if !modes
                .chars()
                .all(|c| c == '+' || c == '-' || LIST_MODE_LETTERS.contains(c))
            {
                return vec![format!(
                    "The modes given are invalid (you supplied '{}', valid modes are {LIST_MODE_LETTERS})",
                    sanitize(modes)
                )];
            }
            let found = net.channels_where(|_, c| {
                let m = &c.modes;
                modes_match(modes, |letter| match letter {
                    'k' => Some(m.key.is_some()),
                    'l' => Some(m.limit.is_some()),
                    'i' => Some(m.invite_only),
                    'm' => Some(m.moderated),
                    'n' => Some(m.no_external),
                    'p' => Some(m.private),
                    's' => Some(m.secret),
                    't' => Some(m.topic_ops),
                    'r' => Some(m.reg_only),
                    'D' => Some(m.del_joins),
                    _ => None,
                })
            });
            channel_list(
                net,
                &found,
                &format!("modes matching '{modes}'"),
                &format!("Channels matching modes '{modes}'"),
                &format!("'list channels modes {modes}'"),
            )
        }
        "topic" => {
            let Some(topic) = rest else {
                return vec![
                    "for 'list channels topic', you must supply the topic to search for!"
                        .to_owned(),
                ];
            };
            let found = net.channels_where(|_, c| {
                glob_match(topic, c.topic.as_ref().map_or("", |t| t.text.as_str()))
            });
            channel_list(
                net,
                &found,
                &format!("a topic matching '{topic}'"),
                &format!("Channels matching topic '{topic}'"),
                &format!("'list channels topic '{topic}'"),
            )
        }
        "topicby" => {
            let Some(given) = pattern else {
                return vec!["for 'list channels topicby', you must supply the nick!user@host mask to search for!".to_owned()];
            };
            let (mask, note) = topicby_mask(given);
            let found = net.channels_where(|_, c| {
                glob_match(&mask, c.topic.as_ref().map_or("", |t| t.set_by.as_str()))
            });
            let mut out: Reply = note.into_iter().collect();
            out.extend(channel_list(
                net,
                &found,
                &format!("a topic matching '{mask}'"),
                &format!("Channels with topics set by '{mask}'"),
                &format!("'list channels topicby '{mask}'"),
            ));
            out
        }
        _ => vec![LIST_CHANNELS_USAGE.to_owned()],
    }
}

/// The `nick!user@host` mask LIST channels topicby searches for `given`, completed as GNUWorld does, and the notice
/// telling the oper when it was rewritten.
fn topicby_mask(given: &str) -> (String, Option<String>) {
    let mask = match (given.find('!'), given.find('@')) {
        (None, _) => format!("{given}!*@*"),
        (Some(bang), at) if at.is_none_or(|at| at < bang) => {
            let star = if bang == given.len() - 1 { "*" } else { "" };
            format!("{given}{star}@*")
        }
        _ => return (given.to_owned(), None),
    };
    let note = format!(
        "Mask was not in nick!user@host format, re-writing mask to '{}'.  This may not be what you want!",
        sanitize(&mask)
    );
    (mask, Some(note))
}

/// Whether a channel matches a LIST channels mode filter such as `+tn-k`: every letter after a `+` set, every letter
/// after a `-` unset (letters before any sign count as `+`). `is_set` tells whether the channel has a mode letter set,
/// `None` for a letter it does not know, which is skipped.
fn modes_match(filter: &str, is_set: impl Fn(char) -> Option<bool>) -> bool {
    let mut wanted = true;
    for ch in filter.chars() {
        if ch == '+' || ch == '-' {
            wanted = ch == '+';
        } else if is_set(ch).is_some_and(|set| set != wanted) {
            return false;
        }
    }
    true
}

/// The reply listing the channels `found` (casefolded names) of a LIST channels search: the first [`MAX_SHOWN`] with
/// their member counts, between a header and a footer; `none` completes the "no channels have ..." line.
fn channel_list(net: &NetQuery, found: &[String], none: &str, header: &str, footer: &str) -> Reply {
    if found.is_empty() {
        return vec![sanitize(&format!("I'm sorry, no channels have {none}"))];
    }
    let more = if found.len() > MAX_SHOWN {
        format!("- showing first {MAX_SHOWN} only")
    } else {
        String::new()
    };
    let mut out = vec![sanitize(&format!("--==[ {header} {more}]==--"))];
    let state = net.state();
    out.extend(
        found
            .iter()
            .filter_map(|key| state.channels.get(key))
            .take(MAX_SHOWN)
            .map(|c| format!("Channel: [{:4}] {}", c.members.len(), sanitize(&c.name))),
    );
    out.push(sanitize(&format!(
        "--==[ End of {footer} - {} found ]==--",
        found.len()
    )));
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_util::ip::Cidr;

    use super::super::test_support::{NOW, args, net, strs};
    use super::*;
    use crate::commands::tests::Fixture;
    use crate::store::{LimitGroup, Netblock, NomodeChannel, Settings};

    fn gline(mask: &str, expire_ms: u64, active: bool) -> GlineInfo {
        GlineInfo {
            mask: mask.to_owned(),
            reason: "r".to_owned(),
            set_by: "oper".to_owned(),
            expire_ms,
            lifetime_ms: expire_ms,
            active,
        }
    }

    #[test]
    fn list_glines_skips_inactive_and_expired() {
        let glines = [
            gline("*@a.example", NOW + 3_600_000, true),
            gline("$Rbad*", u64::MAX, true),
            gline("*@old.example", NOW - 1, true),
            gline("*@off.example", NOW + 1000, false),
        ];
        assert_eq!(
            list_glines(&glines, NOW),
            strs(&[
                "-= Gline List =-",
                "Host: *@a.example, Expires: 2026-12-15 13:34:56 UTC (in 1h), Added by oper",
                "-= RealName Gline List =-",
                "Host: $Rbad*, Expires: never, Added by oper",
                "-= End Of Gline List =-",
            ])
        );
    }

    #[test]
    fn list_glines_shows_15() {
        let glines: Vec<GlineInfo> = (0..20)
            .map(|i| gline(&format!("*@h{i:02}.example"), u64::MAX, true))
            .chain([gline("$Rx", u64::MAX, true)])
            .collect();
        let lines = list_glines(&glines, NOW);
        assert_eq!(lines.len(), 1 + 15 + 1 + 1 + 1);
        assert_eq!(
            lines[15],
            "Host: *@h14.example, Expires: never, Added by oper"
        );
        assert_eq!(lines[16], "-= RealName Gline List =-");
        assert_eq!(
            lines[17],
            "6 more G-lines are not shown; use SCANGLINE to search them"
        );
        assert_eq!(lines[18], "-= End Of Gline List =-");
    }

    fn tracked(name: &str, report_missing: bool) -> TrackedServer {
        TrackedServer {
            name: name.to_owned(),
            report_missing,
            last_linked: None,
            last_split: None,
            added_at: 0,
        }
    }

    fn member(name: &str, id: u32, linked: bool, absent: Option<u64>, users: usize) -> ServerInfo {
        ServerInfo {
            name: name.to_owned(),
            id: rustworld_mesh::ServerId(id),
            role: "leaf".to_owned(),
            linked,
            absent_since_ms: absent,
            users,
        }
    }

    #[test]
    fn list_servers_merges_tracked_and_members() {
        let members = [
            member("hub.example.net", 1, true, None, 12),
            member("leaf.example.net", 2, false, Some(NOW - 60_000), 0),
            member("quiet.example.net", 3, false, None, 0),
            member("new.example.net", 4, true, None, 3),
        ];
        let tracked = [
            tracked("Hub.example.net", true),
            tracked("leaf.example.net", true),
            tracked("quiet.example.net", false),
            tracked("gone.example.net", true),
        ];
        assert_eq!(
            list_servers(&tracked, &members, NOW),
            strs(&[
                "Name: Hub.example.net Role: leaf Users: 12 (linked)",
                "Name: leaf.example.net Role: leaf (\u{2}*MISSING*\u{2} since 2026-12-15 12:33:56 UTC (1m ago))",
                "Name: quiet.example.net Role: leaf (split)",
                "Name: gone.example.net (not a network member)",
                "Name: new.example.net Role: leaf Users: 3 (linked, not tracked)",
                "End of server list",
            ])
        );
    }

    #[test]
    fn list_nomode_channels() {
        let mut s = Snapshot::default();
        s.nomode.insert(
            "#x".to_owned(),
            NomodeChannel {
                name: "#X".to_owned(),
                reason: "abuse".to_owned(),
                added_by: "alice".to_owned(),
                added_at: None,
            },
        );
        assert_eq!(
            list_nomode(&s),
            strs(&[
                "-= Bad Channels (NOMODE) List =-",
                "Channel: #X - Reason: abuse - AddedBy: alice",
                "-= End of Bad Channels (NOMODE) List =-",
            ])
        );
    }

    fn group(id: i32, name: &str, max: i32, is_group: bool) -> LimitGroup {
        LimitGroup {
            id,
            name: name.to_owned(),
            email: None,
            clone_cidr_v4: 32,
            clone_cidr_v6: 64,
            max_clones: max,
            max_ident: 3,
            force_count: false,
            gline_unidented: false,
            active: true,
            no_gline: is_group,
            is_group,
            added_by: None,
            added_at: None,
            modified_by: None,
            modified_at: None,
        }
    }

    fn netblock(cidr: &str, group_id: i32) -> Netblock {
        Netblock {
            cidr: Cidr::parse(cidr).unwrap(),
            group_id,
            added_by: None,
            added_at: None,
        }
    }

    #[test]
    fn list_limits_summarises_groups() {
        let s = Snapshot {
            limit_groups: BTreeMap::from([
                (1, group(1, "default32", 5, false)),
                (2, group(2, "isp", 50, true)),
            ]),
            netblocks: vec![
                netblock("10.0.0.0/24", 2),
                netblock("10.0.9.0/24", 2),
                netblock("0.0.0.0/0", 1),
                netblock("::/0", 1),
            ],
            settings: Settings::default(),
            ..Snapshot::default()
        };
        assert_eq!(
            list_limits(&s, &net()),
            strs(&[
                "IP           Count  Limit      Group count  Group      Tags",
                "0.0.0.0/0    3      5 per /32  3            default32",
                // IPv4 users count inside ::/0 too (as IPv4-mapped addresses), but once in the group.
                "::/0         3      5 per /64  3            default32",
                "10.0.0.0/24  2      50 total   3            isp        [NO G] [group]",
                "10.0.9.0/24  1      50 total   3            isp        [NO G] [group]",
            ])
        );
    }

    #[test]
    fn list_channels_errors() {
        let n = net();
        for (line, reply) in [
            (
                "",
                "'list channels' requires 'key', 'modes', 'topic' or 'topicby'",
            ),
            (
                "bogus x",
                "'list channels' requires 'key', 'modes', 'topic' or 'topicby'",
            ),
            (
                "key",
                "for 'list channels key', you must supply the key to search for!",
            ),
            (
                "topic",
                "for 'list channels topic', you must supply the topic to search for!",
            ),
            (
                "modes +n +t",
                "You supplied too many arguments.  arguments such as +k or +l here may not contain the key or limit!",
            ),
            (
                "modes nt",
                "The modes must start with + or - (e.g. +tns or -s)",
            ),
            (
                "modes +ntQ",
                "The modes given are invalid (you supplied '+ntQ', valid modes are klimnpstrD)",
            ),
            (
                "key nomatch*",
                "I'm sorry, no channels have a key matching 'nomatch*'",
            ),
        ] {
            let a = args(line);
            assert_eq!(
                list_channels(&n, &a, a.get(1).map(String::as_str), true),
                [reply],
                "{line}"
            );
        }
        let lines = list_channels(&n, &args("modes"), None, true);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            list_channels(&n, &args("topicby"), None, true),
            ["for 'list channels topicby', you must supply the nick!user@host mask to search for!"]
        );
    }

    #[test]
    fn list_channels_matches() {
        let n = net();
        assert_eq!(
            list_channels(&n, &args("key ses*"), Some("ses*"), true),
            strs(&[
                "--==[ Channels matching key 'ses*' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels key ses*' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("modes -k"), Some("-k"), true),
            strs(&[
                "--==[ Channels matching modes '-k' ]==--",
                "Channel: [   1] #plain",
                "Channel: [   1] #Secret",
                "--==[ End of 'list channels modes -k' - 2 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topic *all"), Some("*all"), true),
            strs(&[
                "--==[ Channels matching topic '*all' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels topic '*all' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topicby carol"), Some("carol"), true),
            strs(&[
                "Mask was not in nick!user@host format, re-writing mask to 'carol!*@*'.  This may not be what you want!",
                "--==[ Channels with topics set by 'carol!*@*' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels topicby 'carol!*@*' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topicby carol!"), Some("carol!"), true)[0],
            "Mask was not in nick!user@host format, re-writing mask to 'carol!*@*'.  This may not be what you want!"
        );
    }

    #[test]
    fn list_channels_shows_15() {
        let mut b = StateBuilder::new().user(1, "u", "u", "h", "10.0.0.1");
        for i in 0..20 {
            b = b.member(&format!("#c{i:02}"), 1, false, false);
        }
        let n = NetQuery::new(Arc::new(b.build()));
        let lines = list_channels(&n, &args("modes +"), Some("+"), true);
        assert_eq!(lines.len(), 1 + 15 + 1);
        assert_eq!(
            lines[0],
            "--==[ Channels matching modes '+' - showing first 15 only]==--"
        );
        assert_eq!(lines[15], "Channel: [   1] #c14");
        assert_eq!(
            lines[16],
            "--==[ End of 'list channels modes +' - 20 found ]==--"
        );
    }

    #[tokio::test]
    async fn list_through_dispatch() {
        let Some(mut f) = Fixture::new("list_through_dispatch").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "LIST bogus").await,
            ["Unknown list type - see HELP"]
        );
        assert_eq!(
            f.notices(1, "LIST badchannels").await,
            [
                "Please use LIST nomodechannels to get a list of the channels which are marked as no mode"
            ]
        );
        assert_eq!(f.notices(1, "LIST servers").await, ["End of server list"]);
        assert_eq!(
            f.notices(1, "LIST glines").await,
            [
                "-= Gline List =-",
                "-= RealName Gline List =-",
                "-= End Of Gline List =-"
            ]
        );
    }

    #[test]
    fn list_channels_key_needs_a_coder() {
        let n = net();
        for line in ["key ses*", "key"] {
            let a = args(line);
            assert_eq!(
                list_channels(&n, &a, a.get(1).map(String::as_str), false),
                ["You must be a CODER to list channel keys"],
                "{line}"
            );
        }
        // Other searches are open to every oper.
        assert_eq!(
            list_channels(&n, &args("topic *all"), Some("*all"), false).len(),
            3
        );
    }

    fn nomode(name: &str, reason: &str) -> NomodeChannel {
        NomodeChannel {
            name: name.to_owned(),
            reason: reason.to_owned(),
            added_by: "alice".to_owned(),
            added_at: None,
        }
    }

    #[test]
    fn list_nomode_shows_15_and_strips_formatting() {
        let mut s = Snapshot::default();
        for i in 0..20 {
            let name = format!("#c{i:02}");
            s.nomode
                .insert(name.clone(), nomode(&name, "\x02abuse\x02"));
        }
        let lines = list_nomode(&s);
        assert_eq!(lines.len(), 1 + 15 + 1 + 1);
        assert_eq!(lines[1], "Channel: #c00 - Reason: abuse - AddedBy: alice");
        assert_eq!(lines[16], "5 more channels not shown");
        assert_eq!(lines[17], "-= End of Bad Channels (NOMODE) List =-");
    }

    #[test]
    fn list_limits_shows_15_netblocks() {
        let s = Snapshot {
            limit_groups: BTreeMap::from([(1, group(1, "many", 5, false))]),
            netblocks: (0..20)
                .map(|i| netblock(&format!("10.{i}.0.0/16"), 1))
                .collect(),
            ..Snapshot::default()
        };
        let lines = list_limits(&s, &net());
        assert_eq!(lines.len(), 1 + 15 + 1);
        assert!(lines[15].starts_with("10.14.0.0/16"), "{}", lines[15]);
        assert_eq!(lines[16], "5 more netblocks not shown");
    }

    #[tokio::test]
    async fn list_channels_key_through_dispatch() {
        let Some(mut f) = Fixture::new("list_channels_key_through_dispatch").await else {
            return;
        };
        // dave is an IRC operator; make him an SMT oper (alice is a CODER).
        f.notices(1, "ADDUSER dave smt").await;
        assert_eq!(
            f.notices(4, "LIST channels key *").await,
            ["You must be a CODER to list channel keys"]
        );
        assert_eq!(
            f.notices(1, "LIST channels key *").await,
            ["I'm sorry, no channels have a key matching '*'"]
        );
    }
}
