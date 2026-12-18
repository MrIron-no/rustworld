//! NETCONFIG command: one section of the network config, rendered as reply lines by [`netconfig_lines`].
//!
//! The sections rendered from JSON (features, checks, opers/classes and the extra fields of scopes) go through
//! [`redact`] first, so a field that looks like a credential never reaches a reply.

use ircu3_core::netconfig::NetConfig;
use rustworld_mesh::State;
use serde::Serialize;
use serde_json::Value;

use crate::servers::{member_line, user_counts};
use rustworld_util::text::{sanitize, split_lines};

/// The sections, in the order the unknown-section reply lists them.
pub const SECTIONS: [&str; 8] = [
    "summary", "members", "scopes", "features", "checks", "opers", "classes", "jupes",
];

/// Substrings of an object key (lowercased) whose value [`redact`] hides. Deliberately broad: a false positive only
/// hides a harmless value, a miss leaks a credential. `pass` covers `password` and `passphrase`, `pw` covers `pwd`,
/// `cred` covers `credentials`, `auth` covers `authorization` and `oauth`.
const SENSITIVE: [&str; 8] = [
    "pass", "hash", "secret", "key", "token", "cred", "auth", "pw",
];

/// What a redacted value is rendered as.
const REDACTED: &str = "<set>";

/// The NETCONFIG reply for `section` (`summary` when `None`, ASCII case-insensitive). Always ends `End of NETCONFIG`.
pub fn netconfig_lines(state: &State, section: Option<&str>) -> Vec<String> {
    let section = section.map_or_else(|| "summary".to_owned(), str::to_ascii_lowercase);
    let mut out = match (SECTIONS.contains(&section.as_str()), &state.network) {
        (false, _) => vec![format!(
            "Unknown section: {} ({})",
            sanitize(&section),
            SECTIONS.join(" ")
        )],
        (true, None) => vec!["No network config".to_owned()],
        (true, Some(net)) => match section.as_str() {
            "members" => members(state, net),
            "scopes" => scopes(net),
            "features" => features(net),
            "checks" => checks(net),
            "opers" | "classes" => classes(net),
            "jupes" => jupes(state, net),
            _ => summary(state, net),
        },
    };
    out.push("End of NETCONFIG".to_owned());
    split_lines(out)
}

fn summary(state: &State, net: &NetConfig) -> Vec<String> {
    let admin: String = net.admin_key[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    vec![
        format!(
            "Network {} config version {}",
            sanitize(&net.name),
            net.version
        ),
        format!("Rules: active {}", state.rules_version),
        format!("Members: {}", net.members.len()),
        format!("Admin key: {admin}\u{2026}"),
        format!("Chain length: {}", state.network_chain.len()),
    ]
}

fn members(state: &State, net: &NetConfig) -> Vec<String> {
    let counts = user_counts(state);
    let mut members: Vec<_> = net.members.iter().collect();
    members.sort_by_key(|m| m.id);
    members
        .into_iter()
        .map(|m| member_line(state, m, &counts))
        .collect()
}

/// One line per service grant: the known fields in a fixed layout, then any other field as `k=v`.
fn scopes(net: &NetConfig) -> Vec<String> {
    if net.services.is_empty() {
        return vec!["Scopes: none".to_owned()];
    }
    const KNOWN: [&str; 7] = [
        "member",
        "scopes",
        "nicks",
        "max_pseudo_users",
        "umodes",
        "gline_max_ms",
        "oper_classes",
    ];
    net.services
        .iter()
        .map(|g| {
            let scopes: Vec<&str> = g.scopes.iter().map(|s| s.name()).collect();
            let mut line = format!(
                "{} scopes {} nicks {} max_pseudo_users {} umodes {} gline_max_ms {} oper_classes {}",
                sanitize(&g.member),
                dash_if_empty(&scopes.join(" ")),
                dash_if_empty(&sanitize(&g.nicks.join(" "))),
                g.max_pseudo_users,
                dash_if_empty(&sanitize(&g.umodes)),
                g.gline_max_ms,
                dash_if_empty(&sanitize(&g.oper_classes.join(" ")))
            );
            for (k, v) in fields(g) {
                if !KNOWN.contains(&k.as_str()) {
                    line.push_str(&format!(" {}={}", sanitize(&k), render(&v)));
                }
            }
            line
        })
        .collect()
}

/// `<field> = <value>` per feature, in key order.
fn features(net: &NetConfig) -> Vec<String> {
    fields(&net.features)
        .into_iter()
        .map(|(k, v)| format!("{} = {}", sanitize(&k), render(&v)))
        .collect()
}

/// One line per registration check: its name, then every other field as `k=v`.
fn checks(net: &NetConfig) -> Vec<String> {
    if net.registration_checks.is_empty() {
        return vec!["Checks: none".to_owned()];
    }
    net.registration_checks
        .iter()
        .map(|c| named_line(&c.name, fields(c)))
        .collect()
}

/// One line per oper class (the config has no separate oper list): its name, every other field as `k=v`, then its
/// privileges by name.
fn classes(net: &NetConfig) -> Vec<String> {
    if net.oper_classes.is_empty() {
        return vec!["Classes: none".to_owned()];
    }
    net.oper_classes
        .iter()
        .map(|c| {
            let rest: Vec<(String, Value)> = fields(c)
                .into_iter()
                .filter(|(k, _)| k != "privs")
                .collect();
            let mut line = named_line(&c.name, rest);
            line.push_str(" privs ");
            line.push_str(dash_if_empty(&c.privs.names()));
            line
        })
        .collect()
}

fn jupes(state: &State, net: &NetConfig) -> Vec<String> {
    let nicks: Vec<String> = net.nick_jupes.iter().map(|n| sanitize(n)).collect();
    let servers: Vec<String> = state.jupes.keys().map(|k| sanitize(k)).collect();
    vec![
        format!("Nick jupes: {}", dash_if_empty(&nicks.join(" "))),
        format!("Server jupes: {}", dash_if_empty(&servers.join(" "))),
    ]
}

/// `name` then each field but `name` as ` k=v`.
fn named_line(name: &str, fields: Vec<(String, Value)>) -> String {
    let mut line = sanitize(name);
    for (k, v) in fields {
        if k != "name" {
            line.push_str(&format!(" {}={}", sanitize(&k), render(&v)));
        }
    }
    line
}

/// The fields of `value` serialized to a JSON object and [`redact`]ed, in key order. A value that does not serialize
/// to an object gives no fields.
fn fields<T: Serialize>(value: &T) -> Vec<(String, Value)> {
    match serde_json::to_value(value) {
        Ok(mut v) => {
            redact(&mut v);
            match v {
                Value::Object(map) => map.into_iter().collect(),
                _ => Vec::new(),
            }
        }
        Err(e) => vec![("error".to_owned(), Value::String(e.to_string()))],
    }
}

/// Replaces, at any depth, the value of every object key whose lowercase name contains `pass`, `hash`, `secret`,
/// `key`, `token`, `cred`, `auth` or `pw` with the string `<set>`.
pub fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let lower = k.to_ascii_lowercase();
                if SENSITIVE.iter().any(|s| lower.contains(s)) {
                    *v = Value::String(REDACTED.to_owned());
                } else {
                    redact(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

/// A JSON value for a reply: a string as itself, null as `-`, anything else as compact JSON; sanitized.
fn render(v: &Value) -> String {
    match v {
        Value::String(s) => sanitize(s),
        Value::Null => "-".to_owned(),
        other => sanitize(&other.to_string()),
    }
}

fn dash_if_empty(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ircu3_core::ids::ServerId;
    use rustworld_mesh::testkit::StateBuilder;
    use serde_json::json;

    use super::*;

    fn base() -> Value {
        json!({
            "version": 9,
            "name": "testnet",
            "admin_key": "0123456789abcdef".repeat(4),
            "members": [
                {
                    "id": 1,
                    "name": "hub.example.net",
                    "role": "hub",
                    "votes": 1,
                    "address": "10.0.0.1:7000",
                    "cert_sha256": "ab".repeat(32),
                },
                {
                    "id": 5,
                    "name": "x.services.org",
                    "role": "service",
                    "votes": 0,
                    "cert_sha256": "cd".repeat(32),
                },
            ],
            "links": [],
        })
    }

    /// `base` plus features, nick jupes, one oper class, one registration check and one service grant.
    fn full() -> Value {
        let mut v = base();
        let o = v.as_object_mut().unwrap();
        o.insert(
            "features".into(),
            json!({ "setname": true, "monitor": true }),
        );
        o.insert("nick_jupes".into(), json!(["X", "Chan\u{1}Serv"]));
        o.insert(
            "oper_classes".into(),
            json!([{ "name": "netop", "privs": 1, "scope": "network" }]),
        );
        o.insert(
            "registration_checks".into(),
            json!([{ "name": "drones", "server": "x.services.org", "kind": "dronecheck" }]),
        );
        o.insert(
            "services".into(),
            json!([{
                "member": "x.services.org",
                "scopes": ["pseudo", "gline"],
                "nicks": ["X", "W*"],
                "max_pseudo_users": 4,
                "umodes": "dik",
                "gline_max_ms": 3_600_000,
                "oper_classes": ["netop", "oper"],
            }]),
        );
        v
    }

    fn state(config: Value) -> State {
        let mut state = StateBuilder::new()
            .user(1, "a", "a", "h", "ip")
            .user(2, "b", "b", "h", "ip")
            .netconfig(serde_json::from_value(config).unwrap())
            .build();
        state.rules_version = 7;
        state.side = Some([ServerId(1)].into());
        state
    }

    #[test]
    fn summary_is_the_default() {
        let lines = vec![
            "Network testnet config version 9",
            "Rules: active 7",
            "Members: 2",
            "Admin key: 0123456789abcdef\u{2026}",
            "Chain length: 0",
            "End of NETCONFIG",
        ];
        assert_eq!(netconfig_lines(&state(base()), None), lines);
        assert_eq!(netconfig_lines(&state(base()), Some("SUMMARY")), lines);
    }

    #[test]
    fn members_are_serverinfo_lines() {
        assert_eq!(
            netconfig_lines(&state(base()), Some("members")),
            vec![
                "hub.example.net id 1 role hub votes 1 address 10.0.0.1:7000 client_address - \
                 cert abababababababab\u{2026} users 2 linked",
                "x.services.org id 5 role service votes 0 address - client_address - \
                 cert cdcdcdcdcdcdcdcd\u{2026} users 0 split",
                "End of NETCONFIG",
            ]
        );
    }

    #[test]
    fn scopes_with_a_service_grant() {
        assert_eq!(
            netconfig_lines(&state(full()), Some("scopes")),
            vec![
                "x.services.org scopes pseudo gline nicks X W* max_pseudo_users 4 umodes dik \
                 gline_max_ms 3600000 oper_classes netop oper",
                "End of NETCONFIG",
            ]
        );
    }

    #[test]
    fn scopes_none() {
        assert_eq!(
            netconfig_lines(&state(base()), Some("scopes")),
            vec!["Scopes: none", "End of NETCONFIG"]
        );
    }

    #[test]
    fn features_one_per_line_in_key_order() {
        assert_eq!(
            netconfig_lines(&state(full()), Some("features")),
            vec![
                "ban_exceptions = false",
                "bot_mode = false",
                "monitor = true",
                "opmode = false",
                "setname = true",
                "standard_replies = false",
                "sts = false",
                "End of NETCONFIG",
            ]
        );
    }

    #[test]
    fn checks_one_per_line() {
        assert_eq!(
            netconfig_lines(&state(full()), Some("checks")),
            vec![
                "drones hold=soft kind=dronecheck on_unreachable=accept query=- server=x.services.org \
                 timeout_ms=5000 wait_for_sasl=true",
                "End of NETCONFIG",
            ]
        );
        assert_eq!(
            netconfig_lines(&state(base()), Some("checks")),
            vec!["Checks: none", "End of NETCONFIG"]
        );
    }

    #[test]
    fn classes_and_opers_with_privileges() {
        let lines = vec!["netop scope=network privs CHAN_LIMIT", "End of NETCONFIG"];
        assert_eq!(netconfig_lines(&state(full()), Some("classes")), lines);
        assert_eq!(netconfig_lines(&state(full()), Some("opers")), lines);
    }

    #[test]
    fn default_classes_when_the_config_sets_none() {
        let lines = netconfig_lines(&state(base()), Some("classes"));
        let names: Vec<&str> = lines.iter().map(|l| l.split(' ').next().unwrap()).collect();
        assert_eq!(names, vec!["admin", "helper", "oper", "End"]);
    }

    #[test]
    fn jupes() {
        let mut s = state(full());
        assert_eq!(
            netconfig_lines(&s, Some("jupes")),
            vec![
                "Nick jupes: X Chan Serv",
                "Server jupes: -",
                "End of NETCONFIG"
            ]
        );
        s.network = Some(serde_json::from_value(base()).unwrap());
        assert_eq!(
            netconfig_lines(&s, Some("jupes")),
            vec!["Nick jupes: -", "Server jupes: -", "End of NETCONFIG"]
        );
    }

    #[test]
    fn unknown_section() {
        assert_eq!(
            netconfig_lines(&state(base()), Some("bogus")),
            vec![
                "Unknown section: bogus (summary members scopes features checks opers classes jupes)",
                "End of NETCONFIG",
            ]
        );
    }

    #[test]
    fn no_config() {
        let state = StateBuilder::new().build();
        for section in [None, Some("members"), Some("jupes")] {
            assert_eq!(
                netconfig_lines(&state, section),
                vec!["No network config", "End of NETCONFIG"]
            );
        }
    }

    #[test]
    fn redaction_walks_nested_values() {
        let mut v = json!({
            "name": "oper",
            "password_hash": "$argon2id$v=19$...",
            "Nested": {
                "client_secret": "hunter2",
                "list": [{ "API_KEY": 42, "visible": "yes" }],
                "keep": { "hashed": { "deep": 1 } },
            },
            "plain": [1, 2],
        });
        redact(&mut v);
        assert_eq!(
            v,
            json!({
                "name": "oper",
                "password_hash": "<set>",
                "Nested": {
                    "client_secret": "<set>",
                    "list": [{ "API_KEY": "<set>", "visible": "yes" }],
                    "keep": { "hashed": "<set>" },
                },
                "plain": [1, 2],
            })
        );
    }

    #[test]
    fn redacted_fields_render_as_set() {
        #[derive(Serialize)]
        struct Class {
            name: &'static str,
            password_hash: &'static str,
            auth: Auth,
        }
        #[derive(Serialize)]
        struct Auth {
            secret: &'static str,
            user: &'static str,
        }
        let c = Class {
            name: "netop",
            password_hash: "$2b$xyz",
            auth: Auth {
                secret: "s3cr3t",
                user: "u",
            },
        };
        assert_eq!(
            named_line(c.name, fields(&c)),
            "netop auth=<set> password_hash=<set>"
        );
    }

    #[test]
    fn widened_keywords_are_redacted() {
        let mut v = json!({
            "name": "svc",
            "passphrase": "p",
            "api_token": "t",
            "Credentials": { "user": "u" },
            "Authorization": "Bearer x",
            "oauth": "o",
            "db_pwd": "d",
            "nested": [{ "x_pass": 1, "visible": "yes" }],
            "server": "x.services.org",
        });
        redact(&mut v);
        assert_eq!(
            v,
            json!({
                "name": "svc",
                "passphrase": "<set>",
                "api_token": "<set>",
                "Credentials": "<set>",
                "Authorization": "<set>",
                "oauth": "<set>",
                "db_pwd": "<set>",
                "nested": [{ "x_pass": "<set>", "visible": "yes" }],
                "server": "x.services.org",
            })
        );
    }

    /// Section-level: an extra credential field in the signed config never reaches a NETCONFIG reply. `ServiceGrant`,
    /// `RegCheck` and the features table all `deny_unknown_fields`, so a config carrying one is refused outright
    /// (asserted here, so a future ircu3 that relaxes this makes the test fail and the redaction path must be
    /// re-checked). `OperClass` ignores unknown fields: the field is dropped at parse and the `classes` section,
    /// rendered through `fields`/`redact`, shows neither the value nor the key.
    #[test]
    fn extra_credential_fields_never_reach_a_section() {
        let with = |path: &[&str], extra: Value| {
            let mut v = full();
            let mut obj = &mut v;
            for p in path {
                obj = match p.parse::<usize>() {
                    Ok(i) => &mut obj[i],
                    Err(_) => &mut obj[*p],
                };
            }
            for (k, val) in extra.as_object().unwrap() {
                obj.as_object_mut().unwrap().insert(k.clone(), val.clone());
            }
            v
        };
        let token = json!({ "api_token": "s3cr3t" });
        for path in [
            &["services", "0"][..],
            &["registration_checks", "0"],
            &["features"],
        ] {
            let v = with(path, token.clone());
            assert!(
                serde_json::from_value::<NetConfig>(v).is_err(),
                "{path:?} accepted an unknown field"
            );
        }
        let v = with(&["oper_classes", "0"], token);
        let lines = netconfig_lines(&state(v), Some("classes"));
        assert_eq!(
            lines,
            vec!["netop scope=network privs CHAN_LIMIT", "End of NETCONFIG"]
        );
        assert!(
            lines
                .iter()
                .all(|l| !l.contains("s3cr3t") && !l.contains("api_token"))
        );
    }

    #[test]
    fn long_lines_are_split() {
        let mut v = full();
        let nicks: Vec<String> = (0..60).map(|i| format!("Service{i:02}*")).collect();
        v["services"][0]["nicks"] = json!(nicks);
        let lines = netconfig_lines(&state(v), Some("scopes"));
        assert!(lines.len() > 2, "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|l| l.len() <= rustworld_util::text::LINE_MAX)
        );
        assert!(lines[0].starts_with("x.services.org scopes pseudo gline nicks Service00* "));
        assert!(lines[1].starts_with("  "));
        assert_eq!(lines.last().unwrap(), "End of NETCONFIG");
    }
}
