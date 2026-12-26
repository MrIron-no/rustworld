//! What an instance needs in the network's grant beyond its presence, scopes and ANNOUNCE nick: why it needs each
//! scope, the operator classes remote oper gives, and the registration check of the connection limits
//! ([`NetworkNeeds`], shown by `rustworld grant`).

use std::collections::BTreeMap;

use rustworld_core::Scope;
use rustworld_core::grant::{NetworkNeeds, RegistrationCheck};

use crate::access::Level;
use crate::config::{Config, FALLBACK_OPER_CLASS};

/// Why the module needs each scope it asks for.
const SCOPE_NOTES: [(Scope, &str); 16] = [
    (
        Scope::Pseudo,
        "its pseudo-user and ANNOUNCE's temporary user",
    ),
    (Scope::ServerNotice, "SAY -s and DO -s, sent by the server"),
    (
        Scope::ChannelMode,
        "MODE, OP, DEOP, MODERATE, UNMODERATE and opping IRC operators in the oper channels",
    ),
    (Scope::ChannelOpmode, "REOP"),
    (Scope::ChannelClearmode, "CLEARCHAN and REOP"),
    (Scope::ChannelKick, "KICK and CLEARCHAN -d"),
    (Scope::ChannelTopic, "TOPIC by the server"),
    (Scope::ChannelInvite, "INVITE"),
    (
        Scope::Gline,
        "GLINE, FORCEGLINE, REMGLINE, channel G-lines and the connection limits' automatic G-lines",
    ),
    (Scope::Jupe, "JUPE and UNJUPE"),
    (Scope::Broadcast, "ANNOUNCE's notice to every user"),
    (
        Scope::QueryAnswer,
        "answers the registration checks (connection limits)",
    ),
    (Scope::UserOpmode, "remote oper (auto_op)"),
    (
        Scope::AccountLookup,
        "ADDUSER of an account nobody is logged in to: its ID from the policy backend",
    ),
    (
        Scope::QueryXquery,
        "ADDUSER of an account nobody is logged in to: its ID from the channel service (XQUERY ISUSER)",
    ),
    (
        Scope::UserTlsFingerprint,
        "WHOIS shows TLS certificate fingerprints (optional: without it WHOIS leaves them out)",
    ),
];

/// The network needs of an instance with `config`.
pub fn network_needs(config: &Config) -> NetworkNeeds {
    NetworkNeeds {
        scope_notes: SCOPE_NOTES
            .iter()
            .map(|(scope, note)| (*scope, (*note).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        temp_note: "ANNOUNCE speaks as it".to_owned(),
        oper_classes: oper_classes(config),
        oper_classes_note: oper_classes_note(config).to_owned(),
        registration_check: Some(RegistrationCheck::dronecheck(
            "connection limits; fails open",
        )),
        ..NetworkNeeds::default()
    }
}

/// The classes `auto_op` asks for, distinct: [`FALLBACK_OPER_CLASS`] first (the grant's default) when some level
/// has no `[oper_classes]` entry, then the entries' classes, the lowest level's first.
fn oper_classes(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if Level::ALL
        .into_iter()
        .any(|l| !config.oper_classes.contains_key(&l))
    {
        out.push(FALLBACK_OPER_CLASS.to_owned());
    }
    for level in Level::ALL {
        let class = config.oper_class(level);
        if !out.iter().any(|c| c == class) {
            out.push(class.to_owned());
        }
    }
    out
}

fn oper_classes_note(config: &Config) -> &'static str {
    if !config.oper_classes.is_empty() {
        "auto_op, the classes of [oper_classes]"
    } else {
        "auto_op; [oper_classes] names none, so every oper gets this default class"
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const BASE: &str = r##"
nick = "UWorld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    fn config(extra: &str) -> Config {
        Config::parse(&toml::from_str(&format!("{BASE}{extra}")).unwrap()).unwrap()
    }

    #[test]
    fn every_scope_of_the_manifest_has_a_note() {
        let cfg = config("");
        let manifest = crate::manifest(&cfg);
        for scope in &manifest.scopes {
            assert!(
                manifest.network.scope_notes.contains_key(scope),
                "{scope} has no note"
            );
        }
        assert_eq!(manifest.network.scope_notes.len(), manifest.scopes.len());
    }

    #[test]
    fn it_answers_a_dronecheck() {
        let needs = network_needs(&config(""));
        let check = needs.registration_check.unwrap();
        assert_eq!(check.kind, ircu3_core::regcheck::CheckKind::Dronecheck);
        assert_eq!(check.timeout_ms, 5000);
    }

    #[test]
    fn oper_classes_are_distinct_lowest_level_first() {
        let cfg = config(
            "[oper_classes]\ncoder = \"net-admin\"\nadmin = \"admin\"\nsmt = \"admin\"\noper = \"oper\"\n",
        );
        assert_eq!(oper_classes(&cfg), ["oper", "admin", "net-admin"]);
    }

    #[test]
    fn a_partial_oper_classes_puts_the_fallback_class_first() {
        // Only CODER has a class: every other level gets the fallback, which must be the grant's default.
        let cfg = config("[oper_classes]\ncoder = \"net-admin\"\n");
        assert_eq!(oper_classes(&cfg), [FALLBACK_OPER_CLASS, "net-admin"]);
        // The lowest level's class is not the fallback: the fallback still goes first.
        let cfg = config("[oper_classes]\nuhs = \"helper\"\nadmin = \"admin\"\n");
        assert_eq!(oper_classes(&cfg), [FALLBACK_OPER_CLASS, "helper", "admin"]);
        // Every level has a class: no fallback.
        let cfg = config(
            "[oper_classes]\nuhs = \"helper\"\noper = \"local\"\nadmin = \"admin\"\nsmt = \"admin\"\ncoder = \"admin\"\n",
        );
        assert_eq!(oper_classes(&cfg), ["helper", "local", "admin"]);
    }

    #[test]
    fn without_oper_classes_it_asks_for_ircu3s_default_class() {
        let needs = network_needs(&config(""));
        assert_eq!(needs.oper_classes, [FALLBACK_OPER_CLASS]);
        assert!(needs.oper_classes_note.contains("names none"));
    }
}
