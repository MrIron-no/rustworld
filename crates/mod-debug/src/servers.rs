//! SERVERS and SERVERINFO commands: the members of the network config, rendered as reply lines by [`servers_lines`]
//! and [`serverinfo_lines`].

use std::collections::BTreeMap;

use ircu3_core::ids::ServerId;
use ircu3_core::netconfig::{NetMember, NetRole};
use rustworld_mesh::State;
use rustworld_util::mask::glob_match;
use rustworld_util::text::{sanitize, split_lines};

use crate::format::NotFound;

/// The SERVERS reply: one line per network member in id order, then the totals.
pub fn servers_lines(state: &State) -> Result<Vec<String>, NotFound> {
    let net = state.network.as_ref().ok_or(NotFound::NoConfig)?;
    let counts = user_counts(state);
    let mut members: Vec<&NetMember> = net.members.iter().collect();
    members.sort_by_key(|m| m.id);
    let mut out: Vec<String> = members
        .iter()
        .map(|m| {
            format!(
                "{} id {} role {} votes {} users {} {}",
                sanitize(&m.name),
                m.id.0,
                role_name(m.role),
                m.votes,
                counts.get(&m.id).copied().unwrap_or(0),
                link_state(state, m.id)
            )
        })
        .collect();
    out.push(format!(
        "Total: {} servers, {} users",
        members.len(),
        state.users.len()
    ));
    Ok(split_lines(out))
}

/// The SERVERINFO reply: one [`member_line`] per member whose name matches `pattern` (`*` and `?`, ASCII
/// case-insensitive), in id order.
pub fn serverinfo_lines(state: &State, pattern: &str) -> Result<Vec<String>, NotFound> {
    let net = state.network.as_ref().ok_or(NotFound::NoConfig)?;
    let counts = user_counts(state);
    let mut members: Vec<&NetMember> = net
        .members
        .iter()
        .filter(|m| glob_match(pattern, &m.name))
        .collect();
    if members.is_empty() {
        return Err(NotFound::Server(pattern.to_owned()));
    }
    members.sort_by_key(|m| m.id);
    Ok(split_lines(
        members
            .into_iter()
            .map(|m| member_line(state, m, &counts))
            .collect(),
    ))
}

/// One member in full: `<name> id <id> role <r> votes <v> address <addr|-> client_address <addr|-> cert <pins>
/// [key <pins>] users <n> <linked|split>`, where `<pins>` is the first pin's first 16 hex digits and `…`, then `+<n>`
/// for the others (`cert -` for a member pinned by key only; `key` only when it has key pins).
pub fn member_line(state: &State, m: &NetMember, counts: &BTreeMap<ServerId, usize>) -> String {
    let cert = pins(&m.cert_sha256);
    let key = if m.key_sha256.is_empty() {
        String::new()
    } else {
        format!(" key {}", pins(&m.key_sha256))
    };
    format!(
        "{} id {} role {} votes {} address {} client_address {} cert {}{key} users {} {}",
        sanitize(&m.name),
        m.id.0,
        role_name(m.role),
        m.votes,
        m.address
            .as_deref()
            .map_or_else(|| "-".to_owned(), sanitize),
        m.client_address
            .as_deref()
            .map_or_else(|| "-".to_owned(), sanitize),
        cert,
        counts.get(&m.id).copied().unwrap_or(0),
        link_state(state, m.id)
    )
}

/// A member's pins of one kind for [`member_line`]: the first one's first 16 hex digits and `…`, `+<n>` for the
/// others; `-` for none.
fn pins(list: &[String]) -> String {
    let Some(first) = list.first() else {
        return "-".to_owned();
    };
    let head: String = first.chars().take(16).collect();
    match list.len() {
        1 => format!("{}\u{2026}", sanitize(&head)),
        n => format!("{}\u{2026}+{}", sanitize(&head), n - 1),
    }
}

/// Number of users per owning server.
pub fn user_counts(state: &State) -> BTreeMap<ServerId, usize> {
    let mut counts = BTreeMap::new();
    for u in state.users.values() {
        *counts.entry(u.owner.server).or_insert(0) += 1;
    }
    counts
}

/// `split` when the state has a side (after a partition) that leaves `id` out, else `linked`.
fn link_state(state: &State, id: ServerId) -> &'static str {
    match &state.side {
        Some(side) if !side.contains(&id) => "split",
        _ => "linked",
    }
}

fn role_name(role: NetRole) -> &'static str {
    match role {
        NetRole::Hub => "hub",
        NetRole::Leaf => "leaf",
        NetRole::Service => "service",
        NetRole::Gateway => "gateway",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use ircu3_core::netconfig::NetConfig;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    /// Three members: hub 1 (both addresses), leaf 2 (none), service 3.
    fn three_members() -> NetConfig {
        serde_json::from_value(serde_json::json!({
            "version": 7,
            "name": "testnet",
            "admin_key": "0123456789abcdef".repeat(4),
            "members": [
                {
                    "id": 1,
                    "name": "hub1.example.net",
                    "role": "hub",
                    "votes": 2,
                    "address": "10.0.0.1:7000",
                    "client_address": "irc.example.net:6697",
                    "cert_sha256": "ab".repeat(32),
                },
                {
                    "id": 2,
                    "name": "Leaf.Example.NET",
                    "role": "leaf",
                    "votes": 1,
                    "cert_sha256": "cd".repeat(32),
                },
                {
                    "id": 3,
                    "name": "x.services.org",
                    "role": "service",
                    "votes": 0,
                    "cert_sha256": "ef".repeat(32),
                },
            ],
            "links": [],
        }))
        .unwrap()
    }

    /// Users 1 and 2 on server 1, user 3 on server 2, none on server 3.
    fn state(side: Option<&[u32]>) -> State {
        let mut state = StateBuilder::new()
            .user(1, "a", "a", "h", "ip")
            .user(2, "b", "b", "h", "ip")
            .user(3, "c", "c", "h", "ip")
            .netconfig(three_members())
            .build();
        for u in state.users.values_mut() {
            u.owner.server = ServerId(if u.nick == "c" { 2 } else { 1 });
        }
        state.side = side.map(|s| s.iter().copied().map(ServerId).collect::<BTreeSet<_>>());
        state
    }

    #[test]
    fn servers_marks_the_member_outside_side_split() {
        assert_eq!(
            servers_lines(&state(Some(&[1, 3]))).unwrap(),
            vec![
                "hub1.example.net id 1 role hub votes 2 users 2 linked",
                "Leaf.Example.NET id 2 role leaf votes 1 users 1 split",
                "x.services.org id 3 role service votes 0 users 0 linked",
                "Total: 3 servers, 3 users",
            ]
        );
    }

    #[test]
    fn servers_without_side_are_all_linked() {
        let lines = servers_lines(&state(None)).unwrap();
        assert!(
            lines[..3].iter().all(|l| l.ends_with(" linked")),
            "{lines:?}"
        );
    }

    #[test]
    fn no_config() {
        let state = StateBuilder::new().build();
        assert_eq!(servers_lines(&state), Err(NotFound::NoConfig));
        assert_eq!(serverinfo_lines(&state, "*"), Err(NotFound::NoConfig));
    }

    #[test]
    fn serverinfo_glob_suffix_case_insensitive() {
        assert_eq!(
            serverinfo_lines(&state(Some(&[1, 3])), "*.NET").unwrap(),
            vec![
                "hub1.example.net id 1 role hub votes 2 address 10.0.0.1:7000 client_address irc.example.net:6697 \
                 cert abababababababab\u{2026} users 2 linked",
                "Leaf.Example.NET id 2 role leaf votes 1 address - client_address - cert cdcdcdcdcdcdcdcd\u{2026} \
                 users 1 split",
            ]
        );
    }

    #[test]
    fn serverinfo_question_mark_and_exact() {
        let s = state(None);
        let one = serverinfo_lines(&s, "HUB?.example.net").unwrap();
        assert_eq!(one.len(), 1);
        assert!(one[0].starts_with("hub1.example.net id 1 "), "{one:?}");
        let svc = serverinfo_lines(&s, "x.services.org").unwrap();
        assert_eq!(
            svc,
            vec![
                "x.services.org id 3 role service votes 0 address - client_address - cert efefefefefefefef\u{2026} \
                 users 0 linked"
            ]
        );
    }

    #[test]
    fn serverinfo_no_match() {
        let err = serverinfo_lines(&state(None), "hub?").unwrap_err();
        assert_eq!(err.to_string(), "No such server: hub?");
    }

    #[test]
    fn pins_show_the_first_and_count_the_rest() {
        assert_eq!(pins(&[]), "-");
        assert_eq!(pins(&["ab".repeat(32)]), "abababababababab\u{2026}");
        assert_eq!(
            pins(&["cd".repeat(32), "ef".repeat(32), "01".repeat(32)]),
            "cdcdcdcdcdcdcdcd\u{2026}+2"
        );
    }
}
