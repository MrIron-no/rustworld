//! `[member]` of `rustworld.toml` → ircu3's `ServiceConfig`.
//!
//! The adapter writes the `service.toml` that says the same as `[member]` (as text, never to disk) and hands it to
//! `ServiceConfig::parse`, so ircu3 validates it exactly as it validates its own file: the member must be a service
//! member with that id in the network config, the admin key 64 hex digits, the rules bound within what ircu3 can run.

use std::path::{Path, PathBuf};

use ircu3_service::ServiceConfig;
use rustworld_core::config::MemberConfig;

use crate::Ircu3Error;

/// The `service.toml` text equivalent to `member`. Paths are kept as written; `ServiceConfig::parse` resolves them
/// against the directory of `rustworld.toml`.
pub fn service_toml(member: &MemberConfig) -> Result<String, Ircu3Error> {
    let path = |p: &Path, key: &str| {
        p.to_str()
            .map(|s| toml::Value::String(s.to_string()))
            .ok_or_else(|| Ircu3Error::Config(format!("[member] {key}: path is not UTF-8")))
    };
    let mut t = toml::Table::new();
    t.insert(
        "server_name".into(),
        toml::Value::String(member.name.clone()),
    );
    t.insert("server_id".into(), toml::Value::Integer(member.id.into()));
    t.insert(
        "network_config".into(),
        path(&member.network_config, "network_config")?,
    );
    t.insert("cert".into(), path(&member.cert, "cert")?);
    t.insert("key".into(), path(&member.key, "key")?);
    if let Some(k) = &member.network_admin_key {
        t.insert("network_admin_key".into(), toml::Value::String(k.clone()));
    }
    if let Some(v) = member.max_rules_version {
        t.insert("max_rules_version".into(), toml::Value::Integer(v.into()));
    }
    t.insert(
        "allow_unreleased_rules".into(),
        toml::Value::Boolean(member.allow_unreleased_rules),
    );
    if !member.peer.is_empty() {
        let peers = member
            .peer
            .iter()
            .map(|p| {
                let mut e = toml::Table::new();
                e.insert("name".into(), toml::Value::String(p.name.clone()));
                e.insert("address".into(), toml::Value::String(p.address.clone()));
                toml::Value::Table(e)
            })
            .collect();
        t.insert("peer".into(), toml::Value::Array(peers));
    }
    toml::to_string(&t).map_err(|e| Ircu3Error::Config(format!("[member]: {e}")))
}

/// The resolved path of `p` (relative to `base_dir` unless absolute).
fn resolve(base_dir: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

/// Builds ircu3's `ServiceConfig` from `[member]`: reads the network config (relative to `base_dir`, the directory
/// of `rustworld.toml`), parses the synthesized `service.toml` with `ServiceConfig::parse`, then:
///
/// - with no `max_rules_version`, takes the highest version ircu3 can run (`NodeConfig::runnable_max_rules`, which
///   counts the unreleased ones only under `allow_unreleased_rules`) and validates again. No rules number is named here.
/// - turns off `audit_own_events`: `NodeConfig::with_defaults` keeps every own event for tests, which a long-running
///   member must not (it grows without bound).
pub fn service_config(member: &MemberConfig, base_dir: &Path) -> Result<ServiceConfig, Ircu3Error> {
    let net_path = resolve(base_dir, &member.network_config);
    let text = std::fs::read_to_string(&net_path)
        .map_err(|e| Ircu3Error::Config(format!("{}: {e}", net_path.display())))?;
    let network = ircu3_service::config::parse_network(&net_path, &text)
        .map_err(|e| Ircu3Error::Config(e.to_string()))?;
    let label = PathBuf::from(format!("[member] in {}", base_dir.display()));
    let mut cfg = ServiceConfig::parse(&label, base_dir, &service_toml(member)?, network)
        .map_err(|e| Ircu3Error::Config(e.to_string()))?;
    if member.max_rules_version.is_none() {
        cfg.node.max_rules_version = cfg.node.runnable_max_rules();
        cfg.node
            .validate()
            .map_err(|e| Ircu3Error::Config(format!("{}: {e}", label.display())))?;
    }
    cfg.node.audit_own_events = false;
    Ok(cfg)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::config::{Backend, PeerConfig};

    use super::*;

    const NETWORK: &str = r#"
[network]
name = "testnet"

[[member]]
name = "hub1"
id = 1
role = "hub"
cert_sha256 = "1111111111111111111111111111111111111111111111111111111111111111"

[[member]]
name = "x.example.net"
id = 900
role = "service"
cert_sha256 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"

[[link]]
a = "x.example.net"
b = "hub1"
"#;

    fn member() -> MemberConfig {
        MemberConfig {
            name: "x.example.net".into(),
            id: 900,
            cert: "certs/x.crt".into(),
            key: "/abs/x.key".into(),
            network_config: "network.toml".into(),
            allow_unreleased_rules: true,
            backend: Backend::Ircu3,
            network_admin_key: Some("07".repeat(32)),
            max_rules_version: None,
            peer: vec![PeerConfig {
                name: "hub1".into(),
                address: "hub1.example.net:7000".into(),
            }],
        }
    }

    fn dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("rw-mesh-ircu3-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("network.toml"), NETWORK).unwrap();
        d
    }

    #[test]
    fn builds_a_service_config() {
        let d = dir("ok");
        let cfg = service_config(&member(), &d).unwrap();
        assert_eq!(cfg.node.server_name, "x.example.net");
        assert_eq!(cfg.node.server_id.0, 900);
        assert_eq!(cfg.node.admin_key, Some([7u8; 32]));
        assert_eq!(cfg.node.max_rules_version, cfg.node.runnable_max_rules());
        assert!(cfg.node.allow_unreleased_rules);
        assert!(!cfg.node.audit_own_events);
        assert_eq!(cfg.cert, d.join("certs/x.crt"));
        assert_eq!(cfg.key, PathBuf::from("/abs/x.key"));
        assert_eq!(cfg.peers["hub1"], "hub1.example.net:7000");
    }

    #[test]
    fn ircu3_validates() {
        let d = dir("bad");
        // Not 64 hex digits.
        let mut m = member();
        m.network_admin_key = Some("zz".into());
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("network_admin_key"), "{e}");
        // Not a service member with that id.
        let mut m = member();
        m.id = 901;
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("not a service member"), "{e}");
        // A rules bound above what ircu3 runs without the unreleased ones.
        let mut m = member();
        m.allow_unreleased_rules = false;
        m.max_rules_version = Some(u16::MAX);
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(e.contains("max_rules_version"), "{e}");
        // The network config is missing: the error names its path.
        let mut m = member();
        m.network_config = "nope.toml".into();
        let e = service_config(&m, &d).unwrap_err().to_string();
        assert!(
            e.contains(&d.join("nope.toml").display().to_string()),
            "{e}"
        );
    }

    #[test]
    fn toml_text_round_trips_odd_strings() {
        let mut m = member();
        m.name = "a\"b".into();
        let text = service_toml(&m).unwrap();
        let back: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(back["server_name"].as_str(), Some("a\"b"));
        assert_eq!(back["peer"][0]["name"].as_str(), Some("hub1"));
    }
}
