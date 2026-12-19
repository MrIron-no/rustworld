//! `modules/ccontrol.toml`: the module's own config file.
//!
//! Unknown keys are errors, so a typo fails `check-config` instead of being ignored. Durations are strings in the
//! [`rustworld_util::time::parse_duration`] format (`"90"`, `"5m"`, `"1h30m"`) and must be longer than zero.
//!
//! `[oper_classes]` maps an oper level (`uhs`, `oper`, `admin`, `smt`, `coder`, any case) to the IRC operator class
//! `auto_op` gives an oper of that level (see "Remote oper" in the crate documentation). A level without an entry
//! gets [`FALLBACK_OPER_CLASS`], which the grant then lists first, as its default. The class names are not checked against the network here (the
//! network refuses a class the grant does not list); they only have to be one word of at most [`MAX_CLASS_NAME`]
//! characters.

use std::collections::BTreeMap;
use std::time::Duration;

use rustworld_core::{ChannelJoin, ModuleError, Presence};
use rustworld_util::irc::{
    casefold_eq, valid_account, valid_channel, valid_host, valid_ident, valid_nick,
};
use rustworld_util::time::parse_duration;
use serde::Deserialize;

use crate::access::Level;

/// The longest class name `[oper_classes]` takes (as long as the network's operator class names may be).
pub const MAX_CLASS_NAME: usize = 32;

/// The file as written, before durations are parsed and the values are checked.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    nick: String,
    ident: String,
    host: String,
    realname: String,
    #[serde(default = "default_umodes")]
    umodes: String,
    #[serde(default)]
    channels: Vec<String>,
    #[serde(default = "default_oper_channel_modes")]
    oper_channel_modes: String,
    msgchan: String,
    #[serde(default)]
    limitschan: String,
    #[serde(default)]
    database: Option<String>,
    #[serde(default = "default_operchanreason")]
    operchanreason: String,
    #[serde(default = "default_announce_nick")]
    announce_nick: String,
    #[serde(default = "default_gline")]
    default_gline: String,
    #[serde(default = "default_maintenance_interval")]
    maintenance_interval: String,
    #[serde(default = "default_excess_report_interval")]
    excess_report_interval: String,
    #[serde(default)]
    show_changline_ips: bool,
    #[serde(default)]
    url_excessive_conn: String,
    #[serde(default)]
    bootstrap_coder: Option<RawBootstrap>,
    #[serde(default)]
    oper_classes: BTreeMap<String, String>,
}

/// `bootstrap_coder` as written: the account and its ID, or (refused, with a hint) the account alone.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawBootstrap {
    Pair { account: String, id: i64 },
    Name(String),
}

/// The first oper `bootstrap_coder` makes: a services account and its account ID (ircu2's `acc_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapCoder {
    /// The services account.
    pub account: String,
    /// Its account ID, non-zero.
    pub id: i64,
}

fn default_umodes() -> String {
    "+iodkw".to_owned()
}

fn default_oper_channel_modes() -> String {
    "+isn".to_owned()
}

fn default_operchanreason() -> String {
    "This is now an IRC Operator only channel".to_owned()
}

fn default_announce_nick() -> String {
    "A".to_owned()
}

fn default_gline() -> String {
    "1h".to_owned()
}

fn default_maintenance_interval() -> String {
    "60s".to_owned()
}

fn default_excess_report_interval() -> String {
    "8h".to_owned()
}

/// Whether `modes` is empty or `+` followed by channel flags a burst join can add without an argument.
fn oper_channel_modes_valid(modes: &str) -> bool {
    modes.is_empty()
        || modes
            .strip_prefix('+')
            .is_some_and(|flags| flags.chars().all(|c| "imntspDRrcCuMZ".contains(c)))
}

/// The parsed and validated `modules/ccontrol.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Nick of the module's pseudo-user (the presence is always a pseudo-user).
    pub nick: String,
    /// Ident of the pseudo-user.
    pub ident: String,
    /// Hostname of the pseudo-user.
    pub host: String,
    /// Real name of the pseudo-user.
    pub realname: String,
    /// User modes of the pseudo-user; `+iodkw` by default, GNUWorld's (invisible, shown as an IRC operator, deaf to
    /// channel messages, a network service, wallops).
    pub umodes: String,
    /// Oper channels the pseudo-user joins (GNUWorld's `operchan`).
    pub channels: Vec<String>,
    /// Channel modes the pseudo-user burst-joins the oper channels with, opped (GNUWorld's `operchanmodes`, its
    /// example's `+isn` by default): `+` and channel flags, no key or limit.
    pub oper_channel_modes: String,
    /// The log channel, added to `channels` when it is not one of them (ccontrol.cc:206-211). The module declares it
    /// as a log channel for its records (`module::<instance>` and below, except the limits reports).
    pub msgchan: String,
    /// Channel for connection-limit refusal reports (log target `module::<instance>::limits`), added to `channels`
    /// when it is not one of them; empty to turn them off. The module declares it as a log channel for those reports.
    pub limitschan: String,
    /// GNUWorld's `operchanreason`, the reason for kicking a non-oper from an oper channel. As in GNUWorld, whose only
    /// user of it (`addOperChan`) no command reaches (ccontrol.cc:290-320), nobody is kicked with it.
    pub operchanreason: String,
    /// Old key: the name of a `[database.*]` pool listed in the old `databases` key of the instance's entry. The
    /// module's database now goes in the reserved `[core]` table of its file; without this key the module uses that.
    pub database: Option<String>,
    /// Nick of the temporary user ANNOUNCE speaks as.
    pub announce_nick: String,
    /// Length of a G-line set without an explicit duration.
    pub default_gline: Duration,
    /// Interval of the expiry timer.
    pub maintenance_interval: Duration,
    /// Shortest interval between two reports of the same excess (by group and mask) that is not G-lined: a `no_gline`
    /// group's, an unidented client's, or one of a user that is not a new connection.
    pub excess_report_interval: Duration,
    /// Whether the IPs G-lined by a channel G-line are logged.
    pub show_changline_ips: bool,
    /// Appended to the reason of automatic G-lines for excessive connections.
    pub url_excessive_conn: String,
    /// The services account and its account ID made a CODER while no oper has an account ID, so a fresh install has
    /// someone to run ADDUSER. Ignored once one has.
    pub bootstrap_coder: Option<BootstrapCoder>,
    /// The IRC operator class `auto_op` gives an oper, by level; a level without an entry gets
    /// [`FALLBACK_OPER_CLASS`].
    pub oper_classes: BTreeMap<Level, String>,
}

/// The class `auto_op` gives an oper whose level has no `[oper_classes]` entry: ircu3's default operator class. The
/// grant lists it first (its default) whenever some level has no entry.
pub const FALLBACK_OPER_CLASS: &str = "oper";

fn invalid(key: &str, what: impl std::fmt::Display) -> ModuleError {
    ModuleError::Config(format!("{key}: {what}"))
}

fn duration(key: &str, value: &str) -> Result<Duration, ModuleError> {
    let d = parse_duration(value).map_err(|e| invalid(key, e))?;
    if d.is_zero() {
        return Err(invalid(key, "must be longer than zero"));
    }
    Ok(d)
}

/// `[oper_classes]` checked: every key a level (named once), every value one word of 1 to [`MAX_CLASS_NAME`]
/// characters.
fn oper_classes(raw: BTreeMap<String, String>) -> Result<BTreeMap<Level, String>, ModuleError> {
    let mut out = BTreeMap::new();
    for (key, class) in raw {
        let Some(level) = Level::parse(&key) else {
            return Err(invalid(
                "oper_classes",
                format!("{key:?} is not a level (uhs, oper, admin, smt, coder)"),
            ));
        };
        if class.is_empty()
            || class.chars().count() > MAX_CLASS_NAME
            || class.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid(
                "oper_classes",
                format!(
                    "{key}: {class:?} is not a class name (one word of 1 to {MAX_CLASS_NAME} characters)"
                ),
            ));
        }
        if out.insert(level, class).is_some() {
            return Err(invalid(
                "oper_classes",
                format!("{key}: the level is named twice"),
            ));
        }
    }
    Ok(out)
}

impl Config {
    /// The class `auto_op` gives an oper of `level`: its `[oper_classes]` entry, or [`FALLBACK_OPER_CLASS`].
    pub fn oper_class(&self, level: Level) -> &str {
        self.oper_classes
            .get(&level)
            .map_or(FALLBACK_OPER_CLASS, String::as_str)
    }

    /// Parses and validates a config table.
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        let raw: RawConfig = table
            .clone()
            .try_into()
            // The full message names the offending key on a line of its own (`in `key``); keep it on one line.
            .map_err(|e: toml::de::Error| {
                ModuleError::Config(e.to_string().trim_end().replace('\n', " "))
            })?;
        if !valid_nick(&raw.nick) {
            return Err(invalid("nick", format!("not a valid nick: {:?}", raw.nick)));
        }
        if !valid_ident(&raw.ident) {
            return Err(invalid(
                "ident",
                format!("not a valid ident: {:?}", raw.ident),
            ));
        }
        if !valid_host(&raw.host) {
            return Err(invalid(
                "host",
                format!("not a valid hostname: {:?}", raw.host),
            ));
        }
        if raw.realname.is_empty() || raw.realname.chars().any(char::is_control) {
            return Err(invalid(
                "realname",
                "must be non-empty and free of control characters",
            ));
        }
        if let Some(bad) = raw.channels.iter().find(|c| !valid_channel(c)) {
            return Err(invalid("channels", format!("not a channel name: {bad:?}")));
        }
        if !oper_channel_modes_valid(&raw.oper_channel_modes) {
            return Err(invalid(
                "oper_channel_modes",
                format!(
                    "{:?}: `+` and channel flags only (no key, limit or `-`)",
                    raw.oper_channel_modes
                ),
            ));
        }
        if !valid_channel(&raw.msgchan) {
            return Err(invalid(
                "msgchan",
                format!("not a channel name: {:?}", raw.msgchan),
            ));
        }
        if !raw.limitschan.is_empty() && !valid_channel(&raw.limitschan) {
            return Err(invalid(
                "limitschan",
                format!("not a channel name: {:?}", raw.limitschan),
            ));
        }
        // ccontrol.cc:196-211: limitschan, then msgchan, are added to the oper channels when they are not in them.
        let mut channels = raw.channels;
        for extra in [&raw.limitschan, &raw.msgchan] {
            if !extra.is_empty() && !channels.iter().any(|c| casefold_eq(c, extra)) {
                channels.push(extra.clone());
            }
        }
        if raw.database.as_deref() == Some("") {
            return Err(invalid("database", "must name a database pool"));
        }
        if !valid_nick(&raw.announce_nick) {
            return Err(invalid(
                "announce_nick",
                format!("not a valid nick: {:?}", raw.announce_nick),
            ));
        }
        let bootstrap_coder = match raw.bootstrap_coder {
            None => None,
            Some(RawBootstrap::Name(account)) => {
                return Err(invalid(
                    "bootstrap_coder",
                    format!(
                        "needs the account's ID as well: bootstrap_coder = {{ account = {account:?}, id = <account ID> }}"
                    ),
                ));
            }
            Some(RawBootstrap::Pair { account, id }) => {
                if !valid_account(&account) {
                    return Err(invalid(
                        "bootstrap_coder",
                        format!("not a services account name: {account:?}"),
                    ));
                }
                if id <= 0 {
                    return Err(invalid(
                        "bootstrap_coder",
                        format!("the account ID must be above 0, not {id}"),
                    ));
                }
                Some(BootstrapCoder { account, id })
            }
        };
        let classes = oper_classes(raw.oper_classes)?;
        Ok(Config {
            oper_classes: classes,
            default_gline: duration("default_gline", &raw.default_gline)?,
            maintenance_interval: duration("maintenance_interval", &raw.maintenance_interval)?,
            excess_report_interval: duration(
                "excess_report_interval",
                &raw.excess_report_interval,
            )?,
            nick: raw.nick,
            ident: raw.ident,
            host: raw.host,
            realname: raw.realname,
            umodes: raw.umodes,
            channels,
            oper_channel_modes: raw.oper_channel_modes,
            operchanreason: raw.operchanreason,
            msgchan: raw.msgchan,
            limitschan: raw.limitschan,
            database: raw.database,
            announce_nick: raw.announce_nick,
            show_changline_ips: raw.show_changline_ips,
            url_excessive_conn: raw.url_excessive_conn,
            bootstrap_coder,
        })
    }

    /// The pseudo-user this config declares.
    pub fn presence(&self) -> Presence {
        Presence::Pseudo {
            nick: self.nick.clone(),
            ident: self.ident.clone(),
            host: self.host.clone(),
            realname: self.realname.clone(),
            umodes: self.umodes.clone(),
            channels: self.channels.clone(),
            join: ChannelJoin {
                op: true,
                modes: self.oper_channel_modes.clone(),
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const MINIMAL: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    fn table(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    fn parse(s: &str) -> Result<Config, ModuleError> {
        Config::parse(&table(s))
    }

    /// The minimal config with `key` removed.
    fn without(key: &str) -> String {
        MINIMAL
            .lines()
            .filter(|l| !l.starts_with(&format!("{key} =")))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The minimal config with `line` appended (a key the minimal config does not set).
    fn with(line: &str) -> String {
        format!("{MINIMAL}\n{line}")
    }

    /// The minimal config with `key` replaced by `line`.
    fn replaced(key: &str, line: &str) -> String {
        format!("{}\n{line}", without(key))
    }

    fn config_error(s: &str) -> String {
        match parse(s) {
            Err(ModuleError::Config(msg)) => msg,
            other => panic!("expected a config error, got {other:?}"),
        }
    }

    #[test]
    fn defaults_apply() {
        let cfg = parse(MINIMAL).unwrap();
        assert_eq!(cfg.nick, "uworld");
        assert_eq!(cfg.ident, "uworld");
        assert_eq!(cfg.host, "uworld.example.net");
        assert_eq!(cfg.realname, "Oper services");
        assert_eq!(cfg.umodes, "+iodkw");
        assert_eq!(cfg.channels, vec!["#opers".to_owned()]);
        assert_eq!(cfg.msgchan, "#opers");
        assert_eq!(cfg.limitschan, "");
        assert_eq!(cfg.database, None);
        assert_eq!(cfg.announce_nick, "A");
        assert_eq!(cfg.default_gline, Duration::from_secs(3600));
        assert_eq!(cfg.maintenance_interval, Duration::from_secs(60));
        assert_eq!(cfg.excess_report_interval, Duration::from_secs(28_800));
        assert!(!cfg.show_changline_ips);
        assert_eq!(cfg.url_excessive_conn, "");
        assert_eq!(cfg.bootstrap_coder, None);
    }

    #[test]
    fn every_key_is_read() {
        let cfg = parse(
            r##"
nick = "UWorld"
ident = "uw"
host = "uworld.example.net"
realname = "Oper services"
umodes = "+iko"
channels = ["#opers", "#limits", "#Log"]
msgchan = "#log"
limitschan = "#limits"
database = "main"
announce_nick = "Announce"
default_gline = "2h"
maintenance_interval = "30s"
excess_report_interval = "10m"
show_changline_ips = true
url_excessive_conn = " https://example.net/clones"
bootstrap_coder = { account = "Alice", id = 42 }
"##,
        )
        .unwrap();
        assert_eq!(cfg.umodes, "+iko");
        assert_eq!(cfg.channels.len(), 3);
        assert_eq!(cfg.msgchan, "#log");
        assert_eq!(cfg.limitschan, "#limits");
        assert_eq!(cfg.database.as_deref(), Some("main"));
        assert_eq!(cfg.announce_nick, "Announce");
        assert_eq!(cfg.default_gline, Duration::from_secs(7200));
        assert_eq!(cfg.maintenance_interval, Duration::from_secs(30));
        assert_eq!(cfg.excess_report_interval, Duration::from_secs(600));
        assert!(cfg.show_changline_ips);
        assert_eq!(cfg.url_excessive_conn, " https://example.net/clones");
        assert_eq!(
            cfg.bootstrap_coder,
            Some(BootstrapCoder {
                account: "Alice".to_owned(),
                id: 42
            })
        );
    }

    #[test]
    fn bootstrap_coder_must_be_an_account() {
        // The account rules themselves are tested in `rustworld_util::irc`; here, that the key is checked.
        for bad in ["", "a b", "\u{e9}r", &"a".repeat(65)] {
            let line = format!("bootstrap_coder = {{ account = \"{bad}\", id = 1 }}");
            let msg = config_error(&with(&line));
            assert!(msg.contains("bootstrap_coder"), "{bad:?}: {msg}");
        }
        // The account alone is refused, saying what is missing; so is an ID that is not above 0.
        let msg = config_error(&with("bootstrap_coder = \"alice\""));
        assert!(msg.contains("needs the account's ID"), "{msg}");
        let msg = config_error(&with("bootstrap_coder = { account = \"alice\", id = 0 }"));
        assert!(msg.contains("above 0"), "{msg}");
    }

    #[test]
    fn unknown_keys_are_errors() {
        for key in [
            "bogus",
            "presence",
            "stealth_names",
            "operchan",
            "permit_user",
            "Nick",
            // GNUWorld's text for G-lines of unidented clients; those are only reported here.
            "url_install_identd",
        ] {
            let msg = config_error(&with(&format!("{key} = \"x\"")));
            assert!(msg.contains(key), "{key}: {msg}");
        }
    }

    #[test]
    fn missing_required_keys_are_errors() {
        for key in ["nick", "ident", "host", "realname", "msgchan"] {
            let msg = config_error(&without(key));
            assert!(msg.contains(key), "{key}: {msg}");
        }
    }

    #[test]
    fn empty_required_keys_are_errors() {
        for key in ["nick", "ident", "host", "realname"] {
            let msg = config_error(&replaced(key, &format!("{key} = \"\"")));
            assert!(msg.contains(key), "{key}: {msg}");
        }
        let msg = config_error(&with("database = \"\""));
        assert!(msg.contains("database"), "{msg}");
    }

    /// ccontrol.cc:196-211: msgchan is added to the oper channels when it is not one of them.
    #[test]
    fn msgchan_is_added_to_the_channels() {
        let cfg = parse(&replaced("msgchan", "msgchan = \"#elsewhere\"")).unwrap();
        assert_eq!(cfg.channels, ["#opers", "#elsewhere"]);
        // Channel names compare case-insensitively (rfc1459).
        let cfg = parse(&replaced("msgchan", "msgchan = \"#OPERS\"")).unwrap();
        assert_eq!(cfg.msgchan, "#OPERS");
        assert_eq!(cfg.channels, ["#opers"]);
        let cfg = parse(&replaced("channels", "channels = []")).unwrap();
        assert_eq!(cfg.channels, ["#opers"]);
        let msg = config_error(&replaced("msgchan", "msgchan = \"opers\""));
        assert!(msg.contains("msgchan"), "{msg}");
    }

    #[test]
    fn oper_channels_are_burst_joined_opped_with_the_oper_channel_modes() {
        let cfg = parse(MINIMAL).unwrap();
        assert_eq!(cfg.oper_channel_modes, "+isn");
        let Presence::Pseudo { join, .. } = cfg.presence() else {
            panic!("a pseudo-user");
        };
        assert_eq!(
            join,
            ChannelJoin {
                op: true,
                modes: "+isn".to_owned()
            }
        );
        let cfg = parse(&format!("{MINIMAL}oper_channel_modes = \"+ns\"\n")).unwrap();
        assert_eq!(cfg.oper_channel_modes, "+ns");
        for bad in ["+k", "+l", "-n", "ns", "+o"] {
            let err = config_error(&format!("{MINIMAL}oper_channel_modes = \"{bad}\"\n"));
            assert!(err.contains("oper_channel_modes"), "{bad}: {err}");
        }
    }

    #[test]
    fn channels_must_be_channel_names() {
        // The name rules themselves are tested in `rustworld_util::irc`.
        for bad in ["opers", "#a b", "&local"] {
            let msg = config_error(&replaced(
                "channels",
                &format!("channels = [\"#opers\", \"{bad}\"]"),
            ));
            assert!(msg.contains("channels"), "{bad:?}: {msg}");
        }
    }

    /// ccontrol.cc:196-204: limitschan is added to the oper channels when it is not one of them.
    #[test]
    fn limitschan_is_added_to_the_channels() {
        let msg = config_error(&with("limitschan = \"limits\""));
        assert!(msg.contains("limitschan"), "{msg}");
        let cfg = parse(&with("limitschan = \"#limits\"")).unwrap();
        assert_eq!(cfg.channels, ["#opers", "#limits"]);
        let both = replaced("channels", "channels = [\"#opers\", \"#Limits\"]");
        let cfg = parse(&format!("{both}\nlimitschan = \"#limits\"")).unwrap();
        assert_eq!(cfg.limitschan, "#limits");
        assert_eq!(cfg.channels, ["#opers", "#Limits"]);
        assert_eq!(parse(&with("limitschan = \"\"")).unwrap().limitschan, "");
    }

    #[test]
    fn bad_durations_are_errors() {
        for key in [
            "default_gline",
            "maintenance_interval",
            "excess_report_interval",
        ] {
            for bad in ["", "soon", "1x", "d", "0", "0s", "99999d"] {
                let msg = config_error(&with(&format!("{key} = \"{bad}\"")));
                assert!(msg.contains(key), "{key} = {bad:?}: {msg}");
            }
            // A duration is a string, not a number.
            let msg = config_error(&with(&format!("{key} = 60")));
            assert!(msg.contains(key), "{key}: {msg}");
        }
    }

    #[test]
    fn bare_seconds_are_a_duration() {
        let cfg = parse(&with("maintenance_interval = \"90\"")).unwrap();
        assert_eq!(cfg.maintenance_interval, Duration::from_secs(90));
    }

    #[test]
    fn nick_ident_and_host_must_be_sane() {
        // The name rules themselves are tested in `rustworld_util::irc`; here, that each key is checked.
        for (key, bad) in [
            ("nick", "1abc"),
            ("ident", ":x"),
            ("host", "a!b"),
            ("realname", "line\nbreak"),
            ("announce_nick", "9"),
        ] {
            let line = format!("{key} = \"{}\"", bad.replace('\n', "\\n"));
            let msg = config_error(&replaced(key, &line));
            assert!(msg.contains(key), "{key} = {bad:?}: {msg}");
        }
        assert!(parse(&replaced("nick", "nick = \"[UWorld]-2\"")).is_ok());
    }

    #[test]
    fn oper_classes_map_levels_to_classes() {
        assert!(parse(MINIMAL).unwrap().oper_classes.is_empty());
        let cfg = parse(&with(
            "[oper_classes]\noper = \"oper\"\nADMIN = \"admin\"\nsmt = \"admin\"\ncoder = \"net-admin\"",
        ))
        .unwrap();
        assert_eq!(
            cfg.oper_classes,
            BTreeMap::from([
                (Level::Oper, "oper".to_owned()),
                (Level::Admin, "admin".to_owned()),
                (Level::Smt, "admin".to_owned()),
                (Level::Coder, "net-admin".to_owned()),
            ])
        );
        assert_eq!(cfg.oper_class(Level::Coder), "net-admin");
        // A level without an entry takes the fallback class.
        assert_eq!(cfg.oper_class(Level::Uhs), FALLBACK_OPER_CLASS);
    }

    #[test]
    fn oper_classes_keys_are_levels_and_values_class_names() {
        for (line, what) in [
            ("[oper_classes]\nsuperuser = \"admin\"", "superuser"),
            ("[oper_classes]\noper = \"\"", "oper"),
            ("[oper_classes]\noper = \"two words\"", "oper"),
            ("[oper_classes]\noper = \"tab\\there\"", "oper"),
            ("[oper_classes]\noper = \"oper\"\nOPER = \"admin\"", "twice"),
            ("[oper_classes]\noper = 1", "oper_classes"),
            ("oper_classes = \"admin\"", "oper_classes"),
        ] {
            let msg = config_error(&with(line));
            assert!(msg.contains("oper_classes"), "{line:?}: {msg}");
            assert!(msg.contains(what), "{line:?}: {msg}");
        }
        let long = "c".repeat(MAX_CLASS_NAME + 1);
        let msg = config_error(&with(&format!("[oper_classes]\noper = \"{long}\"")));
        assert!(msg.contains("oper_classes"), "{msg}");
    }

    #[test]
    fn presence_is_pseudo_from_config() {
        let cfg = parse(&with("umodes = \"+iko\"")).unwrap();
        assert_eq!(
            cfg.presence(),
            Presence::Pseudo {
                nick: "uworld".to_owned(),
                ident: "uworld".to_owned(),
                host: "uworld.example.net".to_owned(),
                realname: "Oper services".to_owned(),
                umodes: "+iko".to_owned(),
                channels: vec!["#opers".to_owned()],
                join: rustworld_core::ChannelJoin {
                    op: true,
                    modes: "+isn".to_owned(),
                },
            }
        );
    }
}
