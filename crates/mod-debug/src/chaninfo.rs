//! CHANINFO command: one channel of the latest live state, rendered as reply lines by [`chaninfo_lines`].

use rustworld_mesh::State;
use rustworld_util::irc::{casefold, channel_mode_string, member_prefix, nick_user_host};
use rustworld_util::text::sanitize;
use rustworld_util::time::{format_time, time_and_age};

use crate::format::NotFound;

/// The CHANINFO reply for `channel` (looked up casefolded in `state.channels`), with ages relative to `now_unix_ms`.
pub fn chaninfo_lines(
    state: &State,
    channel: &str,
    now_unix_ms: u64,
) -> Result<Vec<String>, NotFound> {
    let c = state
        .channels
        .get(&casefold(channel))
        .ok_or_else(|| NotFound::Channel(channel.to_owned()))?;
    let mut out = Vec::new();
    // The key itself is never printed.
    out.push(format!(
        "CHANINFO {} Modes: {}",
        sanitize(&c.name),
        channel_mode_string(&c.modes, false)
    ));
    out.push(format!(
        "Created: {}",
        time_and_age(c.created.wall_ms, now_unix_ms)
    ));
    match &c.topic {
        Some(t) => {
            out.push(format!("Topic: {}", sanitize(&t.text)));
            out.push(format!(
                "Topic set by {} at {}",
                sanitize(&t.set_by),
                format_time(t.set_at.wall_ms)
            ));
        }
        None => out.push("Topic: (none)".to_owned()),
    }
    let ops = c.members.values().filter(|mb| mb.op).count();
    let voices = c.members.values().filter(|mb| mb.voice).count();
    out.push(format!(
        "Members ({}): ops {ops} voices {voices}",
        c.members.len()
    ));
    for (session, mb) in &c.members {
        let prefix = match member_prefix(mb.op, mb.voice) {
            "" => "-",
            p => p,
        };
        let who = state.users.get(session).map_or_else(
            || "(unknown)".to_owned(),
            |u| nick_user_host(&u.nick, &u.ident, &u.host),
        );
        out.push(format!("{prefix} {who} {:032x}", session.0));
    }
    out.push(format!("Bans ({}):", c.bans.len()));
    for ban in c.bans.values() {
        let future = if ban.set_at.wall_ms > now_unix_ms {
            " (future)"
        } else {
            ""
        };
        out.push(format!(
            "{} set by {} at {}{future}",
            sanitize(&ban.mask),
            sanitize(&ban.set_by),
            format_time(ban.set_at.wall_ms)
        ));
    }
    out.push("End of CHANINFO".to_owned());
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::Stamp;
    use rustworld_mesh::testkit::StateBuilder;

    use rustworld_util::irc::KEY_HIDDEN;

    use super::*;

    /// 2026-12-15 12:34:56 UTC.
    const NOW: u64 = 1_797_338_096_000;

    fn at(wall_ms: u64) -> Stamp {
        Stamp {
            wall_ms,
            ..Stamp::ZERO
        }
    }

    fn base() -> StateBuilder {
        StateBuilder::new()
            .user(3, "Carol", "carol", "c.host", "ip3")
            .user(1, "Alice", "alice", "a.host", "ip1")
            .user(2, "Bob", "bob", "b.host", "ip2")
            .user(4, "Dave", "dave", "d.host", "ip4")
    }

    #[test]
    fn channel_with_key_topic_and_bans() {
        let mut state = base()
            .member("#Rust", 3, false, true)
            .member("#Rust", 1, true, true)
            .member("#Rust", 2, true, false)
            .member("#Rust", 4, false, false)
            .topic("#Rust", "Welcome\r\nhome", "Alice")
            .ban("#Rust", "*!*@b.example", "Bob\n")
            .ban("#Rust", "*!*@a.example", "Alice")
            .build();
        let c = state.channels.get_mut("#rust").unwrap();
        c.created = at(NOW - 3_600_000);
        c.modes.no_external = true;
        c.modes.topic_ops = true;
        c.modes.key = Some("hunter2".to_owned());
        c.modes.limit = Some(25);
        c.modes.registered = true;
        c.modes.tls_only = true;
        c.topic.as_mut().unwrap().set_at = at(NOW - 60_000);
        c.bans.get_mut("*!*@b.example").unwrap().set_at = at(NOW + 1000);
        c.bans.get_mut("*!*@a.example").unwrap().set_at = at(NOW);

        let lines = chaninfo_lines(&state, "#RUST", NOW).unwrap();
        assert_eq!(
            lines,
            vec![
                "CHANINFO #Rust Modes: +ntklRZ <key set> 25",
                "Created: 2026-12-15 11:34:56 UTC (1h ago)",
                "Topic: Welcome  home",
                "Topic set by Alice at 2026-12-15 12:33:56 UTC",
                "Members (4): ops 2 voices 2",
                "@+ Alice!alice@a.host 00000000000000000000000000000001",
                "@ Bob!bob@b.host 00000000000000000000000000000002",
                "+ Carol!carol@c.host 00000000000000000000000000000003",
                "- Dave!dave@d.host 00000000000000000000000000000004",
                "Bans (2):",
                "*!*@a.example set by Alice at 2026-12-15 12:34:56 UTC",
                "*!*@b.example set by Bob  at 2026-12-15 12:34:57 UTC (future)",
                "End of CHANINFO",
            ]
        );
        for l in &lines {
            assert!(!l.contains("hunter2"), "key leaked: {l}");
        }
        assert!(lines[0].contains(KEY_HIDDEN));
    }

    #[test]
    fn all_mode_letters_in_order() {
        let mut state = base().channel("#all").build();
        let m = &mut state.channels.get_mut("#all").unwrap().modes;
        m.invite_only = true;
        m.moderated = true;
        m.no_external = true;
        m.topic_ops = true;
        m.secret = true;
        m.private = true;
        m.key = Some("k".to_owned());
        m.limit = Some(1);
        m.reg_only = true;
        m.del_joins = true;
        m.registered = true;
        m.no_colour = true;
        m.no_ctcp = true;
        m.no_part_msgs = true;
        m.moderate_noreg = true;
        m.tls_only = true;
        let lines = chaninfo_lines(&state, "#all", NOW).unwrap();
        assert_eq!(
            lines[0],
            "CHANINFO #all Modes: +imntspklrDRcCuMZ <key set> 1"
        );
    }

    #[test]
    fn empty_channel_without_topic() {
        let state = base().channel("#empty").build();
        assert_eq!(
            chaninfo_lines(&state, "#Empty", NOW).unwrap(),
            vec![
                "CHANINFO #empty Modes: +",
                "Created: 1970-01-01 00:00:00 UTC (20802d12h34m56s ago)",
                "Topic: (none)",
                "Members (0): ops 0 voices 0",
                "Bans (0):",
                "End of CHANINFO",
            ]
        );
    }

    #[test]
    fn member_without_user_is_unknown() {
        let mut state = base()
            .member("#c", 1, true, false)
            .member("#c", 4, false, false)
            .build();
        state.users.retain(|_, u| u.nick != "Dave");
        let lines = chaninfo_lines(&state, "#c", NOW).unwrap();
        assert_eq!(
            lines[3..6],
            [
                "Members (2): ops 1 voices 0",
                "@ Alice!alice@a.host 00000000000000000000000000000001",
                "- (unknown) 00000000000000000000000000000004",
            ]
        );
    }

    #[test]
    fn no_such_channel() {
        let state = base().channel("#x").build();
        let err = chaninfo_lines(&state, "#nope", NOW).unwrap_err();
        assert_eq!(err.to_string(), "No such channel: #nope");
    }
}
