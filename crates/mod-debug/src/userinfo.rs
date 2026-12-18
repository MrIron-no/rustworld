//! USERINFO command: one user of the latest live state, rendered as reply lines by [`userinfo_lines`].

use rustworld_mesh::State;
use rustworld_util::irc::{casefold, member_prefix, nick_user_host, user_mode_string};
use rustworld_util::text::{sanitize, wrap};
use rustworld_util::time::time_and_age;

use crate::format::NotFound;

/// Longest `Channels` line, in bytes.
pub const CHANNELS_LINE_MAX: usize = 400;

/// The USERINFO reply for `nick` (looked up casefolded in `state.nicks`), with ages relative to `now_unix_ms`.
pub fn userinfo_lines(
    state: &State,
    nick: &str,
    now_unix_ms: u64,
) -> Result<Vec<String>, NotFound> {
    let not_found = || NotFound::Nick(nick.to_owned());
    let session = *state.nicks.get(&casefold(nick)).ok_or_else(not_found)?;
    let u = state.users.get(&session).ok_or_else(not_found)?;

    let mut out = Vec::new();
    out.push(format!(
        "USERINFO {} [{}]",
        nick_user_host(&u.nick, &u.ident, &u.host),
        sanitize(&u.ip)
    ));
    let owner = state
        .network
        .as_ref()
        .and_then(|n| n.members.iter().find(|m| m.id == u.owner.server))
        .map_or_else(|| u.owner.server.0.to_string(), |m| sanitize(&m.name));
    out.push(format!("Session: {:032x} Owner: {owner}", session.0));
    out.push(format!("Realname: {}", sanitize(&u.realname)));
    out.push(format!(
        "Account: {} Id: {} Flags: 0x{:x}",
        u.account
            .as_deref()
            .map_or_else(|| "(none)".to_owned(), sanitize),
        u.account_meta.id,
        u.account_meta.flags
    ));
    out.push(format!(
        "Modes: {} Oper: {} Bot: {}",
        // The oper grant is shown on its own; `o` marks only a pseudo-user introduced with `+o`.
        user_mode_string(&u.umodes, u.invisible, u.umodes.pseudo_oper),
        u.oper
            .as_ref()
            .map_or_else(|| "no".to_owned(), |g| sanitize(g.class())),
        if u.bot { "yes" } else { "no" }
    ));
    // ircu3 keeps the connect time across nick changes; 0 means it does not know it.
    out.push(if u.connected_ms == 0 {
        "Connected: unknown".to_owned()
    } else {
        format!("Connected: {}", time_and_age(u.connected_ms, now_unix_ms))
    });
    out.push(format!(
        "Nick since: {}",
        time_and_age(u.nick_ts.wall_ms, now_unix_ms)
    ));
    out.push(format!(
        "Away: {}",
        u.away
            .as_deref()
            .map_or_else(|| "(not away)".to_owned(), sanitize)
    ));
    out.push(match &u.hydra {
        None => "Hydra: none".to_owned(),
        Some(h) => {
            let mut line = format!(
                "Hydra: primary {} ip {}; standbys {}:",
                h.primary,
                sanitize(&h.ip),
                h.standbys.len()
            );
            for (a, s) in &h.standbys {
                let acked = if s.acked { "acked" } else { "unacked" };
                line.push_str(&format!(" {a}({acked})"));
            }
            line
        }
    });
    out.push(
        if u.resume.is_some() {
            "Resume: active"
        } else {
            "Resume: none"
        }
        .to_owned(),
    );

    // `u.channels` holds casefolded names, so it is already in casefolded order.
    let chans: Vec<String> = u
        .channels
        .iter()
        .map(|key| match state.channels.get(key) {
            Some(c) => {
                let prefix = c
                    .members
                    .get(&session)
                    .map_or("", |mb| member_prefix(mb.op, mb.voice));
                format!("{prefix}{}", sanitize(&c.name))
            }
            None => sanitize(key),
        })
        .collect();
    out.extend(wrap(
        &format!("Channels ({}):", chans.len()),
        "Channels (cont):",
        &chans,
        CHANNELS_LINE_MAX,
    ));
    out.push("End of USERINFO".to_owned());
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::Stamp;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    /// 2026-12-15 12:34:56 UTC.
    const NOW: u64 = 1_797_338_096_000;

    fn net_with_hub() -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "name": "net",
            "admin_key": "00".repeat(32),
            "members": [{
                "id": 2,
                "name": "hub.example.net",
                "role": "hub",
                "votes": 1,
                "cert_sha256": "00".repeat(32),
            }],
            "links": [],
        })
    }

    #[test]
    fn user_with_hydra() {
        let mut state = StateBuilder::new()
            .user(0xabc, "Alice", "alice", "alice.host", "192.0.2.1")
            .account(0xabc, "alice", 42, 0x1f)
            .hydra(
                0xabc,
                "2:7/1".parse().unwrap(),
                &[
                    ("3:9/4".parse().unwrap(), true),
                    ("4:1/2".parse().unwrap(), false),
                ],
            )
            .netconfig(serde_json::from_value(net_with_hub()).unwrap())
            .member("#b", 0xabc, false, true)
            .member("#A", 0xabc, true, false)
            .build();
        let u = state.users.values_mut().next().unwrap();
        u.realname = "Alice Liddell".to_owned();
        u.nick_ts = Stamp {
            wall_ms: NOW - 90_061_000,
            ..Stamp::ZERO
        };
        u.connected_ms = NOW - 93_661_000;
        let lines = userinfo_lines(&state, "ALICE", NOW).unwrap();
        assert_eq!(
            lines,
            vec![
                "USERINFO Alice!alice@alice.host [192.0.2.1]",
                "Session: 00000000000000000000000000000abc Owner: hub.example.net",
                "Realname: Alice Liddell",
                "Account: alice Id: 42 Flags: 0x1f",
                "Modes: + Oper: no Bot: no",
                "Connected: 2026-12-14 10:33:55 UTC (1d2h1m1s ago)",
                "Nick since: 2026-12-14 11:33:55 UTC (1d1h1m1s ago)",
                "Away: (not away)",
                "Hydra: primary 2:7/1 ip 192.0.2.1; standbys 2: 3:9/4(acked) 4:1/2(unacked)",
                "Resume: none",
                "Channels (2): @#A +#b",
                "End of USERINFO",
            ]
        );
    }

    #[test]
    fn user_without_hydra() {
        let mut state = StateBuilder::new()
            .user(7, "Bob[x]", "bob", "bob.host", "198.51.100.9")
            .account(7, "bobacct", 9, 0)
            .umodes(7, "+cwxIgzRkd")
            .oper(7, "netadmin")
            .member("#both", 7, true, true)
            .member("#plain", 7, false, false)
            .build();
        let u = state.users.values_mut().next().unwrap();
        u.invisible = true;
        u.bot = true;
        u.away = Some("gone\r\nfishing".to_owned());
        u.realname = "Bob\0 B".to_owned();
        let lines = userinfo_lines(&state, "bob{X}", NOW).unwrap();
        assert_eq!(
            lines,
            vec![
                "USERINFO Bob[x]!bob@bob.host [198.51.100.9]",
                // DEFAULT_OWNER's server, no network config to name it.
                "Session: 00000000000000000000000000000007 Owner: 1",
                "Realname: Bob  B",
                "Account: bobacct Id: 9 Flags: 0x0",
                "Modes: +iwdkgRxzIc Oper: netadmin Bot: yes",
                // A connect time of 0 is unknown to ircu3.
                "Connected: unknown",
                "Nick since: 1970-01-01 00:00:00 UTC (20802d12h34m56s ago)",
                "Away: gone  fishing",
                "Hydra: none",
                "Resume: none",
                "Channels (2): @+#both #plain",
                "End of USERINFO",
            ]
        );
    }

    #[test]
    fn no_account_no_channels() {
        let state = StateBuilder::new().user(1, "n", "i", "h", "ip").build();
        let lines = userinfo_lines(&state, "n", NOW).unwrap();
        assert_eq!(lines[3], "Account: (none) Id: 0 Flags: 0x0");
        assert_eq!(lines[10], "Channels (0):");
    }

    #[test]
    fn channel_missing_from_state_prints_its_key() {
        let mut state = StateBuilder::new()
            .user(1, "n", "i", "h", "ip")
            .member("#Gone", 1, true, false)
            .member("#here", 1, false, true)
            .build();
        state.channels.remove("#gone");
        let lines = userinfo_lines(&state, "n", NOW).unwrap();
        assert_eq!(lines[10], "Channels (2): #gone +#here");
    }

    #[test]
    fn channel_list_wraps_at_400_bytes() {
        let mut b = StateBuilder::new().user(1, "n", "i", "h", "ip");
        let names: Vec<String> = (0..60).map(|i| format!("#channel-number-{i:02}")).collect();
        for (i, name) in names.iter().enumerate() {
            b = b.member(name, 1, i % 3 == 0, i % 2 == 0);
        }
        let lines = userinfo_lines(&b.build(), "n", NOW).unwrap();
        let chan_lines: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with("Channels ("))
            .collect();
        assert!(chan_lines.len() > 1, "{chan_lines:?}");
        assert!(chan_lines[0].starts_with("Channels (60): "));
        for l in &chan_lines[1..] {
            assert!(l.starts_with("Channels (cont): "), "{l}");
        }
        for l in &lines {
            assert!(l.len() <= CHANNELS_LINE_MAX, "{} bytes: {l}", l.len());
        }
        let listed: Vec<&str> = chan_lines
            .iter()
            .flat_map(|l| l.split_once("): ").unwrap().1.split(' '))
            .map(|c| c.trim_start_matches(['@', '+']))
            .collect();
        assert_eq!(listed, names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(lines.last().unwrap(), "End of USERINFO");
    }

    #[test]
    fn no_such_nick() {
        let state = StateBuilder::new().user(1, "n", "i", "h", "ip").build();
        let err = userinfo_lines(&state, "ghost", NOW).unwrap_err();
        assert_eq!(err.to_string(), "No such nick: ghost");
    }
}
