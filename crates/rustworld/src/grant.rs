//! `rustworld grant`: the `[[service]]` grant (and `[[registration.check]]` entries) the network config needs for the
//! enabled modules, as TOML to paste into the network config, or as JSON.
//!
//! The config is loaded as `check-config` loads it (an error exits 1). Each enabled module states its needs in its
//! manifest; [`rustworld_core::grant::merge`] combines them. Every value carries a comment naming the modules that need
//! it and why. What the grant cannot give as a module wants it is warned about on stderr.

use std::path::Path;

use rustworld_core::config;
use rustworld_core::grant::{self, Grant, Item, ModuleNeeds};
use rustworld_log::config::{LogConfig, SinkKind};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::prepare::{check_modules, held_scopes, module_manifests, parse_log_config, registry};

/// Loads the config at `path` and prints the grant its enabled modules need: TOML, or JSON with `json`. Warnings go
/// to stderr.
pub fn run(path: &Path, json: bool) -> anyhow::Result<()> {
    let loaded = config::load(path)?;
    let log = parse_log_config(&loaded.core.logging)?;
    let registry = registry();
    check_modules(&registry, &loaded)?;
    let manifests = module_manifests(&registry, &loaded);
    let held: Vec<_> = loaded
        .modules
        .iter()
        .filter_map(|(entry, _)| {
            let manifest = manifests.get(&entry.instance)?;
            Some((entry, manifest, held_scopes(entry, manifest)))
        })
        .collect();
    let needs: Vec<ModuleNeeds<'_>> = held
        .iter()
        .map(|(entry, manifest, scopes)| ModuleNeeds {
            instance: &entry.instance,
            scopes,
            manifest,
        })
        .collect();
    let member = &loaded.core.member;
    // The highest version the member runs: the network may run a lower one until every server advertises it.
    let mut grant = grant::merge(&member.name, &needs, member.highest_rules_version());
    let enabled: Vec<&str> = loaded
        .modules
        .iter()
        .map(|(e, _)| e.instance.as_str())
        .collect();
    for (why, scope) in log_sink_scopes(&log, &enabled) {
        grant.add_scope(scope, why);
    }
    for warning in &grant.warnings {
        eprintln!("warning: {warning}");
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&to_json(&grant, member.id))?
        );
    } else {
        print!("{}", to_toml(&grant, member.id));
    }
    Ok(())
}

/// The scopes the IRC log sinks need, with why: `server.notice` for each that posts via an enabled module, whose
/// lines go out as server notices while that module has no pseudo-user on the network (always, for a stealth one).
fn log_sink_scopes(log: &LogConfig, enabled: &[&str]) -> Vec<(String, &'static str)> {
    log.sink
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == SinkKind::Irc)
        .filter_map(|(i, s)| {
            let via = s.via.as_deref().filter(|v| enabled.contains(v))?;
            let channel = s.channel.as_deref().unwrap_or("?");
            Some((
                format!("logging.sink[{i}]: log lines to {channel} as server notices while {via} has no pseudo-user"),
                "server.notice",
            ))
        })
        .collect()
}

/// A TOML string literal.
fn quote(s: &str) -> String {
    Value::String(s.to_owned()).to_string()
}

/// The serde name of a unit enum variant (`"dronecheck"`).
fn serde_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

/// Lines of TOML, each with an optional comment; the comments are aligned when rendered.
#[derive(Default)]
struct Lines(Vec<(String, String)>);

impl Lines {
    fn line(&mut self, text: impl Into<String>) {
        self.0.push((text.into(), String::new()));
    }

    fn commented(&mut self, text: impl Into<String>, comment: impl Into<String>) {
        self.0.push((text.into(), comment.into()));
    }

    /// `key = [ ... ]` with one value per line and its reasons; `key = []` and `empty` when there are none.
    fn array(&mut self, key: &str, items: &[Item], empty: &str) {
        if items.is_empty() {
            self.commented(format!("{key} = []"), empty);
            return;
        }
        self.line(format!("{key} = ["));
        for item in items {
            self.commented(format!("    {},", quote(&item.value)), item.why.join("; "));
        }
        self.line("]");
    }

    fn render(&self) -> String {
        let width = self
            .0
            .iter()
            .filter(|(_, c)| !c.is_empty())
            .map(|(t, _)| t.chars().count())
            .max()
            .unwrap_or(0);
        let mut out = String::new();
        for (text, comment) in &self.0 {
            if comment.is_empty() {
                out.push_str(text);
            } else {
                let pad = width - text.chars().count();
                out.push_str(&format!("{text}{}  # {comment}", " ".repeat(pad)));
            }
            out.push('\n');
        }
        out
    }
}

/// The grant as TOML for the network config, with a comment on every value.
pub fn to_toml(grant: &Grant, id: u32) -> String {
    let mut l = Lines::default();
    l.line(format!(
        "# RustWorld service member {} (id {id}): the grant its enabled modules need.",
        grant.member
    ));
    l.line(
        "# Generated by `rustworld grant`; add it to the network config and sign the next version.",
    );
    l.line("[[service]]");
    l.line(format!("member = {}", quote(&grant.member)));
    l.array("scopes", &grant.scopes, "no module needs a scope");
    l.array("nicks", &grant.nicks, "no module has a pseudo-user");
    l.commented(
        format!("max_pseudo_users = {}", grant.max_pseudo_users),
        grant.pseudo_users_why.join("; "),
    );
    let umodes_why = match grant.umodes_why.as_slice() {
        [] => "no pseudo-user carries a user mode".to_owned(),
        why => why.join("; "),
    };
    l.commented(format!("umodes = {}", quote(&grant.umodes)), umodes_why);
    if !grant.oper_classes.is_empty() {
        l.array("oper_classes", &grant.oper_classes, "");
    }
    for check in &grant.registration_checks {
        l.line("");
        l.commented("[[registration.check]]", &check.why);
        l.line(format!("name = {}", quote(&check.name)));
        l.line(format!("server = {}", quote(&check.server)));
        l.line(format!("kind = {}", quote(&serde_name(&check.check.kind))));
        l.line(format!("hold = {}", quote(&serde_name(&check.check.hold))));
        l.line(format!("timeout_ms = {}", check.check.timeout_ms));
        l.line(format!(
            "on_unreachable = {}",
            quote(&serde_name(&check.check.on_unreachable))
        ));
    }
    l.render()
}

fn values(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.value.as_str()).collect()
}

fn reasons(items: &[Item]) -> Map<String, Value> {
    items
        .iter()
        .map(|i| (i.value.clone(), json!(i.why)))
        .collect()
}

/// The grant as JSON: `service` and `registration_checks` hold the values, `why` the reasons, `warnings` what the
/// grant cannot give as the modules want it.
pub fn to_json(grant: &Grant, id: u32) -> Value {
    let mut service = json!({
        "member": grant.member,
        "scopes": values(&grant.scopes),
        "nicks": values(&grant.nicks),
        "max_pseudo_users": grant.max_pseudo_users,
        "umodes": grant.umodes,
    });
    let mut why = json!({
        "scopes": reasons(&grant.scopes),
        "nicks": reasons(&grant.nicks),
        "max_pseudo_users": grant.pseudo_users_why,
        "umodes": grant.umodes_why,
        "registration_checks": grant
            .registration_checks
            .iter()
            .map(|c| (c.name.clone(), json!(c.why)))
            .collect::<Map<_, _>>(),
    });
    if !grant.oper_classes.is_empty() {
        service["oper_classes"] = json!(values(&grant.oper_classes));
        why["oper_classes"] = Value::Object(reasons(&grant.oper_classes));
    }
    let checks: Vec<Value> = grant
        .registration_checks
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "server": c.server,
                "kind": serde_name(&c.check.kind),
                "hold": serde_name(&c.check.hold),
                "timeout_ms": c.check.timeout_ms,
                "on_unreachable": serde_name(&c.check.on_unreachable),
            })
        })
        .collect();
    json!({
        "member": grant.member,
        "id": id,
        "service": service,
        "registration_checks": checks,
        "why": why,
        "warnings": grant.warnings,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::grant::{GrantCheck, RegistrationCheck};

    use super::*;

    fn item(value: &str, why: &[&str]) -> Item {
        Item {
            value: value.to_owned(),
            why: why.iter().map(|w| (*w).to_owned()).collect(),
        }
    }

    fn sample() -> Grant {
        Grant {
            member: "svc.example".to_owned(),
            scopes: vec![
                item("gline", &["cc: GLINE"]),
                item("pseudo", &["cc: its pseudo-user", "dbg"]),
            ],
            nicks: vec![
                item("A", &["cc: its temporary user"]),
                item("UWorld", &["cc: its pseudo-user"]),
            ],
            max_pseudo_users: 2,
            pseudo_users_why: vec!["cc: 1 pseudo-user + 1 temporary user".to_owned()],
            umodes: "idk".to_owned(),
            umodes_why: vec!["cc: +idk on its pseudo-user".to_owned()],
            oper_classes: vec![
                item("oper", &["cc: auto_op"]),
                item("admin", &["cc: auto_op"]),
            ],
            registration_checks: vec![GrantCheck {
                name: "rustworld-cc".to_owned(),
                server: "svc.example".to_owned(),
                check: RegistrationCheck::dronecheck("limits"),
                why: "cc: limits".to_owned(),
            }],
            warnings: vec!["w".to_owned()],
        }
    }

    #[test]
    fn toml_parses_to_the_grant_and_the_check() {
        let text = to_toml(&sample(), 900);
        assert!(
            text.starts_with("# RustWorld service member svc.example (id 900)"),
            "{text}"
        );
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        let service = &parsed["service"].as_array().unwrap()[0];
        assert_eq!(service["member"].as_str(), Some("svc.example"));
        assert_eq!(service["scopes"].as_array().unwrap().len(), 2);
        assert_eq!(
            service["nicks"].as_array().unwrap()[1].as_str(),
            Some("UWorld")
        );
        assert_eq!(service["max_pseudo_users"].as_integer(), Some(2));
        assert_eq!(service["umodes"].as_str(), Some("idk"));
        assert_eq!(
            service["oper_classes"].as_array().unwrap()[0].as_str(),
            Some("oper")
        );
        let check = &parsed["registration"]["check"].as_array().unwrap()[0];
        assert_eq!(check["name"].as_str(), Some("rustworld-cc"));
        assert_eq!(check["kind"].as_str(), Some("dronecheck"));
        assert_eq!(check["hold"].as_str(), Some("soft"));
        assert_eq!(check["timeout_ms"].as_integer(), Some(5000));
        assert_eq!(check["on_unreachable"].as_str(), Some("accept"));
    }

    #[test]
    fn toml_comments_say_why_and_are_aligned() {
        let text = to_toml(&sample(), 900);
        assert!(
            text.lines()
                .any(|l| l.starts_with("    \"pseudo\",")
                    && l.ends_with("  # cc: its pseudo-user; dbg")),
            "{text}"
        );
        let columns: Vec<usize> = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.find("  # "))
            .collect();
        assert!(columns.len() > 5);
        assert!(columns.iter().all(|c| *c == columns[0]), "{text}");
    }

    #[test]
    fn empty_values_say_why_and_no_oper_classes_or_check_without_need() {
        let grant = Grant {
            scopes: Vec::new(),
            nicks: Vec::new(),
            umodes: String::new(),
            umodes_why: Vec::new(),
            oper_classes: Vec::new(),
            registration_checks: Vec::new(),
            ..sample()
        };
        let text = to_toml(&grant, 1);
        assert!(text.contains("nicks = []"), "{text}");
        assert!(text.contains("no module has a pseudo-user"), "{text}");
        assert!(text.contains("umodes = \"\""), "{text}");
        assert!(!text.contains("oper_classes"), "{text}");
        assert!(!text.contains("registration"), "{text}");
        toml::from_str::<toml::Table>(&text).unwrap();
    }

    #[test]
    fn json_holds_the_values_the_reasons_and_the_warnings() {
        let v = to_json(&sample(), 900);
        assert_eq!(v["id"], 900);
        assert_eq!(v["service"]["scopes"], json!(["gline", "pseudo"]));
        assert_eq!(v["service"]["oper_classes"], json!(["oper", "admin"]));
        assert_eq!(v["registration_checks"][0]["kind"], "dronecheck");
        assert_eq!(
            v["why"]["scopes"]["pseudo"],
            json!(["cc: its pseudo-user", "dbg"])
        );
        assert_eq!(
            v["why"]["registration_checks"]["rustworld-cc"],
            "cc: limits"
        );
        assert_eq!(v["warnings"], json!(["w"]));
        let none = to_json(
            &Grant {
                oper_classes: Vec::new(),
                ..sample()
            },
            1,
        );
        assert!(none["service"].get("oper_classes").is_none());
    }
}
