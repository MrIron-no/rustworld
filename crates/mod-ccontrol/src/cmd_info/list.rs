//! LIST: lists of the network (G-lines, servers, channels) and of the module's tables (limit groups, NOMODE channels).

use std::collections::BTreeSet;
use std::time::Duration;

use rustworld_core::{BoxFuture, NetQuery, ServerInfo};
use rustworld_mesh::State;
use rustworld_util::mask::glob_match;
use rustworld_util::text::{columns, sanitize};
use rustworld_util::time::{format_duration, now_unix_ms};
use tracing::Level as LogLevel;

use super::translate::member_numeric;
use super::{MAX_SHOWN, clean, more_not_shown};
use crate::commands::{CommandCtx, Reply};
use crate::store::{GlineRecord, Snapshot, TrackedServer};

/// The mode letters LIST channels modes accepts, besides the signs.
const LIST_MODE_LETTERS: &str = "klimnpstrD";

/// LIST glines|servers|nomodechannels|limits|channels ...: lists of the network and of the module's tables.
pub(crate) fn list_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { list_reply(cx).await })
}

/// The work of LIST, as LISTCommand.cc:40-280.
async fn list_reply(cx: &mut CommandCtx<'_>) -> Reply {
    // LISTCommand.cc:57.
    cx.chan_log_command();
    let net = cx.ctx.net();
    let kind = cx.args.first().map(|k| k.to_ascii_lowercase());
    match kind.as_deref() {
        Some("glines") => match cx.store.glines().await {
            Ok(glines) => list_glines(&glines, now_unix_ms()),
            Err(e) => {
                let text = format!("LIST glines: {e}");
                cx.ctx.log_event(LogLevel::WARN, None, &text);
                vec!["Error while reading the G-line list".to_owned()]
            }
        },
        // GNUWorld's `listSuspended` does nothing (ccontrol.cc:4201).
        Some("suspended") => Vec::new(),
        Some("servers") => match cx.store.servers().await {
            Ok(tracked) => list_servers(&tracked, &net.servers(), net.state()),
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
        Some("channels") => list_channels(&net, &cx.args[1..]),
        _ => vec!["Unknown list type - see HELP".to_owned()],
    }
}

/// LIST glines: the stored G-lines that have not expired, as GNUWorld's `listGlines` (ccontrol.cc:4135-4162) shows
/// them: user@host and channel G-lines, then the realname ones (whose lines end in a `.`). A permanent channel G-line
/// (no expiry, GNUWorld's 0) is left out, as there.
pub(crate) fn list_glines(glines: &[GlineRecord], now: u64) -> Reply {
    let now_s = i64::try_from(now / 1000).unwrap_or(i64::MAX);
    let mut out = Vec::new();
    for (header, realname, end) in [
        ("-= Gline List =-", false, ""),
        ("-= RealName Gline List =-", true, "."),
    ] {
        out.push(header.to_owned());
        for g in glines
            .iter()
            .filter(|g| g.mask.starts_with("$R") == realname)
        {
            let Some(expires) = g.expires_at.map(|t| t / 1000).filter(|t| *t > now_s) else {
                continue;
            };
            let added = g.set_at / 1000;
            out.push(format!(
                "Host: {}, Expires: [{expires}] {}, Added by {} at [{added}] {} ago{end}",
                clean(&g.mask),
                duration(expires - now_s),
                clean(&g.set_by),
                duration(now_s - added)
            ));
        }
    }
    out.push("-= End Of Gline List =-".to_owned());
    out
}

/// GNUWorld's `Duration` (ccontrol_generic.cc:29-65) of `secs`.
fn duration(secs: i64) -> String {
    format_duration(Duration::from_secs(u64::try_from(secs).unwrap_or(0)))
}

/// LIST servers: the tracked servers as GNUWorld's `listServers` (ccontrol.cc:4203-4241) shows them: the server's
/// P10 numeric and its value (empty and 0 without a P10 border), its name and version, `*MISSING*` for a missing
/// server whose reports are on. RustWorld polls no versions and pings no servers, so the version is empty and no lag
/// is shown.
pub(crate) fn list_servers(
    tracked: &[TrackedServer],
    members: &[ServerInfo],
    state: &State,
) -> Reply {
    let mut out = Vec::new();
    for t in tracked {
        let name = sanitize(&t.name);
        let member = members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&t.name));
        let (yy, n) = member
            .and_then(|m| member_numeric(state, m.id))
            .unwrap_or_default();
        out.push(match member {
            Some(m) if m.linked => format!("{yy:>3} ({n:4}) Name: {name} Version: "),
            _ if t.report_missing => {
                format!("{yy:>3} ({n:4}) Name: {name} Version:  (\u{2}*MISSING*\u{2})")
            }
            _ => format!("           Name: {name} Version: "),
        });
    }
    out
}

/// LIST nomodechannels: the channels mode commands refuse (ccontrol.cc:4243-4252).
pub(crate) fn list_nomode(store: &Snapshot) -> Reply {
    let mut out = vec!["-= Bad Channels (NOMODE) List =-".to_owned()];
    out.extend(store.nomode.values().map(|c| {
        format!(
            "Channel: {} - Reason: {} - AddedBy: {}",
            sanitize(&c.name),
            clean(&c.reason),
            clean(&c.added_by)
        )
    }));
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

/// LIST channels key|modes|topic|topicby <pattern>: `args` are the words after `channels`, as LISTCommand.cc:74-269
/// takes them (every level may search, each pattern is one word).
pub(crate) fn list_channels(net: &NetQuery, args: &[String]) -> Reply {
    let Some(sub) = args.first().map(|s| s.to_ascii_lowercase()) else {
        return vec![LIST_CHANNELS_USAGE.to_owned()];
    };
    let pattern = args.get(1).map(String::as_str);
    match sub.as_str() {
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
                MAX_SHOWN,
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
                // LISTCommand.cc:156: GNUWorld's loop runs while `count < 16`.
                MAX_SHOWN + 1,
            )
        }
        "topic" => {
            let Some(topic) = pattern else {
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
                MAX_SHOWN,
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
                MAX_SHOWN,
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

/// The reply listing the channels `found` (casefolded names) of a LIST channels search: the first `shown` with their
/// member counts, between a header and a footer; `none` completes the "no channels have ..." line.
fn channel_list(
    net: &NetQuery,
    found: &[String],
    none: &str,
    header: &str,
    footer: &str,
    shown: usize,
) -> Reply {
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
            .take(shown)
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

    fn gline(mask: &str, expires_at: Option<i64>, set_at: i64) -> GlineRecord {
        GlineRecord {
            id: 1,
            mask: mask.to_owned(),
            reason: "r".to_owned(),
            set_by: "oper".to_owned(),
            set_at,
            expires_at,
            tracking_id: String::new(),
            updated_at: set_at,
        }
    }

    /// ccontrol.cc:4135-4162: the stored G-lines, expiry `[<unix time>] <left>` and `Added by <who> at [<unix time>]
    /// <age> ago`, the realname ones ending with `.`; expired and permanent (expiry 0) ones left out; no cap.
    #[test]
    fn list_glines_lists_the_stored_glines() {
        let now = i64::try_from(NOW).unwrap();
        let glines: Vec<GlineRecord> = vec![
            gline("*@a.example", Some(now + 3_600_000), now - 60_000),
            gline("$Rbad*", Some(now + 7_200_000), now - 120_000),
            gline("*@old.example", Some(now - 1), now - 120_000),
            gline("#perm", None, now - 120_000),
        ]
        .into_iter()
        .chain((0..20).map(|i| gline(&format!("*@h{i:02}.example"), Some(now + 1000), now)))
        .collect();
        let lines = list_glines(&glines, NOW);
        let exp = (now + 3_600_000) / 1000;
        let set = (now - 60_000) / 1000;
        assert_eq!(lines[0], "-= Gline List =-");
        assert_eq!(
            lines[1],
            format!("Host: *@a.example, Expires: [{exp}] 1h, Added by oper at [{set}] 1m ago")
        );
        assert_eq!(lines.len(), 1 + 21 + 1 + 1 + 1);
        assert_eq!(lines[22], "-= RealName Gline List =-");
        assert_eq!(
            lines[23],
            format!(
                "Host: $Rbad*, Expires: [{}] 2h, Added by oper at [{}] 2m ago.",
                (now + 7_200_000) / 1000,
                (now - 120_000) / 1000
            )
        );
        assert_eq!(lines[24], "-= End Of Gline List =-");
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
        // ccontrol.cc:4203-4241: tracked servers only; without a P10 border the numeric is empty and 0.
        assert_eq!(
            list_servers(&tracked, &members, &rustworld_mesh::State::default()),
            strs(&[
                "    (   0) Name: Hub.example.net Version: ",
                "    (   0) Name: leaf.example.net Version:  (\u{2}*MISSING*\u{2})",
                "           Name: quiet.example.net Version: ",
                "    (   0) Name: gone.example.net Version:  (\u{2}*MISSING*\u{2})",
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
            assert_eq!(list_channels(&n, &a), [reply], "{line}");
        }
        let lines = list_channels(&n, &args("modes"));
        assert_eq!(lines.len(), 3);
        assert_eq!(
            list_channels(&n, &args("topicby")),
            ["for 'list channels topicby', you must supply the nick!user@host mask to search for!"]
        );
    }

    #[test]
    fn list_channels_matches() {
        let n = net();
        assert_eq!(
            list_channels(&n, &args("key ses*")),
            strs(&[
                "--==[ Channels matching key 'ses*' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels key ses*' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("modes -k")),
            strs(&[
                "--==[ Channels matching modes '-k' ]==--",
                "Channel: [   1] #plain",
                "Channel: [   1] #Secret",
                "--==[ End of 'list channels modes -k' - 2 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topic *all")),
            strs(&[
                "--==[ Channels matching topic '*all' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels topic '*all' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topicby carol")),
            strs(&[
                "Mask was not in nick!user@host format, re-writing mask to 'carol!*@*'.  This may not be what you want!",
                "--==[ Channels with topics set by 'carol!*@*' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels topicby 'carol!*@*' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("topicby carol!"))[0],
            "Mask was not in nick!user@host format, re-writing mask to 'carol!*@*'.  This may not be what you want!"
        );
    }

    #[test]
    fn list_channels_shows_15_or_16_for_modes() {
        let mut b = StateBuilder::new().user(1, "u", "u", "h", "10.0.0.1");
        for i in 0..20 {
            b = b.member(&format!("#c{i:02}"), 1, false, false);
        }
        let n = NetQuery::new(Arc::new(b.build()));
        // LISTCommand.cc:156: the modes search runs while `count < 16`, so 16 are shown.
        let lines = list_channels(&n, &args("modes +"));
        assert_eq!(lines.len(), 1 + 16 + 1);
        assert_eq!(
            lines[0],
            "--==[ Channels matching modes '+' - showing first 15 only]==--"
        );
        assert_eq!(lines[16], "Channel: [   1] #c15");
        assert_eq!(
            lines[17],
            "--==[ End of 'list channels modes +' - 20 found ]==--"
        );
        let lines = list_channels(&n, &args("topic *"));
        assert!(lines.len() <= 1 + 15 + 1, "{lines:?}");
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
        // No tracked server: nothing (ccontrol.cc:4203-4241); LIST suspended does nothing (ccontrol.cc:4201).
        assert!(f.notices(1, "LIST servers").await.is_empty());
        assert!(f.notices(1, "LIST suspended").await.is_empty());
        // LISTCommand.cc:57.
        assert!(f.take_logs().1.contains(&"LIST suspended".to_owned()));
        assert_eq!(
            f.notices(1, "LIST glines").await,
            [
                "-= Gline List =-",
                "-= RealName Gline List =-",
                "-= End Of Gline List =-"
            ]
        );
    }

    /// LISTCommand.cc:84-110: every level may search by key.
    #[test]
    fn list_channels_key_is_for_every_level() {
        let n = net();
        assert_eq!(
            list_channels(&n, &args("key ses*")),
            strs(&[
                "--==[ Channels matching key 'ses*' ]==--",
                "Channel: [   3] #pub",
                "--==[ End of 'list channels key ses*' - 1 found ]==--",
            ])
        );
        assert_eq!(
            list_channels(&n, &args("key")),
            ["for 'list channels key', you must supply the key to search for!"]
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
    fn list_nomode_shows_every_channel_and_strips_formatting() {
        let mut s = Snapshot::default();
        for i in 0..20 {
            let name = format!("#c{i:02}");
            s.nomode
                .insert(name.clone(), nomode(&name, "\x02abuse\x02"));
        }
        // ccontrol.cc:4243-4252: every entry.
        let lines = list_nomode(&s);
        assert_eq!(lines.len(), 1 + 20 + 1);
        assert_eq!(lines[1], "Channel: #c00 - Reason: abuse - AddedBy: alice");
        assert_eq!(lines[21], "-= End of Bad Channels (NOMODE) List =-");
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
            ["I'm sorry, no channels have a key matching '*'"]
        );
        assert_eq!(
            f.notices(1, "LIST channels key *").await,
            ["I'm sorry, no channels have a key matching '*'"]
        );
    }
}
