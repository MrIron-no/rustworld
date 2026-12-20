//! `modules/cloner.toml`: the settings of a mod.cloner instance, under GNUWorld's key names.
//!
//! The module's own pseudo-user is `nick`, `ident`, `host`, `realname` and `umodes`. Who may use it is `permit_user`
//! and `allow_opers`. The clones take their idents from `fakeuser`, their hosts from `fakehost`, the accounts `-r`
//! logs them in to from `fakeaccount`, their real name from `clonedescription` and their user modes from `clonemode`;
//! their nicks are random, `minnicklength` to `maxnicklength` characters long. `cloneburstcount` clones are introduced
//! per burst, and the instance never has more than `max_clones`.
//!
//! GNUWorld's `fakeservername` and `fakeserverdescription` are refused: GNUWorld put the clones on a server of their
//! own, RustWorld introduces them on its own member.

use rustworld_core::{ALLOWED_UMODES, ModuleError};
use rustworld_util::command::AccountGate;
use rustworld_util::irc::{self, NICK_MAX};
use serde::Deserialize;

/// Default nick of the module's pseudo-user.
pub const DEFAULT_NICK: &str = "Cloner";
/// Default ident of the module's pseudo-user (GNUWorld's example `username`).
pub const DEFAULT_IDENT: &str = "Cloner";
/// Default host of the module's pseudo-user (GNUWorld's example `hostname`).
pub const DEFAULT_HOST: &str = "undernet.org";
/// Default real name of the module's pseudo-user (GNUWorld's example `userdescription`).
pub const DEFAULT_REALNAME: &str = "I am the clone man!";
/// Default user modes of the module's pseudo-user.
pub const DEFAULT_UMODES: &str = "+idk";
/// Default real name of the clones (GNUWorld's example `clonedescription`).
pub const DEFAULT_CLONEDESCRIPTION: &str = "This is a clone, this is only a clone...";
/// Default user modes of the clones.
pub const DEFAULT_CLONEMODE: &str = "+d";
/// Default shortest clone nick.
pub const DEFAULT_MINNICKLENGTH: usize = 5;
/// Default longest clone nick.
pub const DEFAULT_MAXNICKLENGTH: usize = 9;
/// Default number of clones introduced per burst.
pub const DEFAULT_CLONEBURSTCOUNT: usize = 35;
/// Default most clones an instance has at once.
pub const DEFAULT_MAX_CLONES: u16 = 100;
/// The highest `max_clones` accepted.
pub const MAX_CLONES_LIMIT: u16 = 4096;

/// User modes the clones may get besides `clonemode`: LOADCLONES's `-k` (network service), `-x` (hidden host) and
/// `-o` (IRC operator).
pub const FLAG_UMODES: [char; 3] = ['k', 'x', 'o'];

/// The file as written, before validation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default = "default_nick")]
    nick: String,
    #[serde(default = "default_ident")]
    ident: String,
    #[serde(default = "default_host")]
    host: String,
    #[serde(default = "default_realname")]
    realname: String,
    #[serde(default = "default_umodes")]
    umodes: String,
    #[serde(default)]
    permit_user: Vec<String>,
    #[serde(default = "default_true")]
    allow_opers: bool,
    #[serde(default)]
    fakehost: Vec<String>,
    #[serde(default)]
    fakeuser: Vec<String>,
    #[serde(default)]
    fakeaccount: Vec<String>,
    #[serde(default = "default_clonedescription")]
    clonedescription: String,
    #[serde(default = "default_clonemode")]
    clonemode: String,
    #[serde(default = "default_minnicklength")]
    minnicklength: i64,
    #[serde(default = "default_maxnicklength")]
    maxnicklength: i64,
    #[serde(default = "default_cloneburstcount")]
    cloneburstcount: i64,
    #[serde(default = "default_max_clones")]
    max_clones: i64,
    fakeservername: Option<toml::Value>,
    fakeserverdescription: Option<toml::Value>,
}

fn default_nick() -> String {
    DEFAULT_NICK.to_owned()
}
fn default_ident() -> String {
    DEFAULT_IDENT.to_owned()
}
fn default_host() -> String {
    DEFAULT_HOST.to_owned()
}
fn default_realname() -> String {
    DEFAULT_REALNAME.to_owned()
}
fn default_umodes() -> String {
    DEFAULT_UMODES.to_owned()
}
fn default_true() -> bool {
    true
}
fn default_clonedescription() -> String {
    DEFAULT_CLONEDESCRIPTION.to_owned()
}
fn default_clonemode() -> String {
    DEFAULT_CLONEMODE.to_owned()
}
fn default_minnicklength() -> i64 {
    DEFAULT_MINNICKLENGTH as i64
}
fn default_maxnicklength() -> i64 {
    DEFAULT_MAXNICKLENGTH as i64
}
fn default_cloneburstcount() -> i64 {
    DEFAULT_CLONEBURSTCOUNT as i64
}
fn default_max_clones() -> i64 {
    i64::from(DEFAULT_MAX_CLONES)
}

/// A validated `modules/cloner.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Nick of the module's pseudo-user, which receives the commands.
    pub nick: String,
    /// Ident of the pseudo-user.
    pub ident: String,
    /// Host of the pseudo-user.
    pub host: String,
    /// Real name of the pseudo-user.
    pub realname: String,
    /// User modes of the pseudo-user.
    pub umodes: String,
    /// Accounts allowed to use the module, compared ASCII case-insensitively.
    pub permit_user: Vec<String>,
    /// Whether IRC operators may use the module too.
    pub allow_opers: bool,
    /// Hosts the clones take, at least one.
    pub fakehost: Vec<String>,
    /// Idents the clones take, at least one.
    pub fakeuser: Vec<String>,
    /// Accounts `-r` logs clones in to, at least one; each one ircu3 accepts and none in `permit_user`.
    pub fakeaccount: Vec<String>,
    /// Real name of the clones.
    pub clonedescription: String,
    /// User modes of the clones.
    pub clonemode: String,
    /// Shortest clone nick, at least 1.
    pub minnicklength: usize,
    /// Longest clone nick, more than `minnicklength`.
    pub maxnicklength: usize,
    /// Clones introduced per burst, at least 1.
    pub cloneburstcount: usize,
    /// Most clones the instance has at once, 1 to [`MAX_CLONES_LIMIT`].
    pub max_clones: u16,
}

fn err(msg: String) -> ModuleError {
    ModuleError::Config(msg)
}

/// `key` must hold at least one value, each accepted by `valid` (described as `what`).
fn check_list(
    key: &str,
    values: &[String],
    valid: fn(&str) -> bool,
    what: &str,
) -> Result<(), ModuleError> {
    if values.is_empty() {
        return Err(err(format!("{key}: at least one is required")));
    }
    match values.iter().find(|v| !valid(v)) {
        Some(bad) => Err(err(format!("{key}: not a valid {what}: {bad:?}"))),
        None => Ok(()),
    }
}

/// Whether `umodes` is empty or `+` followed only by letters of the module pseudo-user allow-list.
fn pseudo_umodes_ok(umodes: &str) -> bool {
    umodes.is_empty()
        || umodes
            .strip_prefix('+')
            .is_some_and(|rest| rest.chars().all(|c| ALLOWED_UMODES.contains(&c)))
}

/// Whether `modes` is empty or `+` followed only by ASCII letters.
fn clonemode_ok(modes: &str) -> bool {
    modes.is_empty()
        || modes
            .strip_prefix('+')
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_alphabetic()))
}

impl Config {
    /// Parses and validates a config table; every problem is a [`ModuleError::Config`].
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        let raw: Raw = table
            .clone()
            .try_into()
            .map_err(|e: toml::de::Error| err(rustworld_core::config::toml_error_message(&e)))?;
        for (key, value) in [
            ("fakeservername", &raw.fakeservername),
            ("fakeserverdescription", &raw.fakeserverdescription),
        ] {
            if value.is_some() {
                return Err(err(format!(
                    "{key} is not used: clones are users of RustWorld's own server"
                )));
            }
        }
        if !irc::valid_nick(&raw.nick) {
            return Err(err(format!("nick: not a valid nick: {:?}", raw.nick)));
        }
        if !irc::valid_ident(&raw.ident) {
            return Err(err(format!("ident: not a valid ident: {:?}", raw.ident)));
        }
        if !irc::valid_host(&raw.host) {
            return Err(err(format!("host: not a valid hostname: {:?}", raw.host)));
        }
        if !pseudo_umodes_ok(&raw.umodes) {
            return Err(err(format!(
                "umodes: {:?} not allowed (empty, or \"+\" followed by any of i k d w g I o)",
                raw.umodes
            )));
        }
        check_list("fakehost", &raw.fakehost, irc::valid_host, "hostname")?;
        check_list("fakeuser", &raw.fakeuser, irc::valid_ident, "ident")?;
        // A clone logs in to its account at introduce: the name must be one ircu3 accepts (`ACCOUNTLEN`).
        check_list(
            "fakeaccount",
            &raw.fakeaccount,
            ircu3_core::rules::valid_account,
            "account name",
        )?;
        if let Some(bad) = raw.permit_user.iter().find(|a| !irc::valid_account(a)) {
            return Err(err(format!(
                "permit_user: not a valid account name: {bad:?}"
            )));
        }
        // A clone logged in to a permitted account could use the module, and every service that trusts accounts
        // would take it for that account's owner.
        if let Some(clash) = raw
            .fakeaccount
            .iter()
            .find(|f| raw.permit_user.iter().any(|p| p.eq_ignore_ascii_case(f)))
        {
            return Err(err(format!(
                "fakeaccount: {clash:?} is in permit_user; clones must not log in to a permitted account"
            )));
        }
        if !clonemode_ok(&raw.clonemode) {
            return Err(err(format!(
                "clonemode: {:?} not allowed (empty, or \"+\" followed by user mode letters)",
                raw.clonemode
            )));
        }
        let minnicklength = usize::try_from(raw.minnicklength)
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| err("minnicklength: must be at least 1".to_owned()))?;
        let maxnicklength = usize::try_from(raw.maxnicklength)
            .ok()
            .filter(|n| *n > minnicklength)
            .ok_or_else(|| {
                err(format!(
                    "maxnicklength: must be greater than minnicklength ({minnicklength})"
                ))
            })?;
        if maxnicklength > NICK_MAX {
            return Err(err(format!("maxnicklength: must be at most {NICK_MAX}")));
        }
        let cloneburstcount = usize::try_from(raw.cloneburstcount)
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| err("cloneburstcount: must be at least 1".to_owned()))?;
        let max_clones = u16::try_from(raw.max_clones)
            .ok()
            .filter(|n| (1..=MAX_CLONES_LIMIT).contains(n))
            .ok_or_else(|| {
                err(format!(
                    "max_clones: must be between 1 and {MAX_CLONES_LIMIT}"
                ))
            })?;
        Ok(Config {
            nick: raw.nick,
            ident: raw.ident,
            host: raw.host,
            realname: raw.realname,
            umodes: raw.umodes,
            permit_user: raw.permit_user,
            allow_opers: raw.allow_opers,
            fakehost: raw.fakehost,
            fakeuser: raw.fakeuser,
            fakeaccount: raw.fakeaccount,
            clonedescription: raw.clonedescription,
            clonemode: raw.clonemode,
            minnicklength,
            maxnicklength,
            cloneburstcount,
            max_clones,
        })
    }

    /// The gate built from `permit_user`.
    pub fn permitted(&self) -> AccountGate {
        AccountGate::new(&self.permit_user)
    }

    /// Every user mode a clone may carry: the letters of `clonemode`, then those of [`FLAG_UMODES`] it lacks, after
    /// a `+`.
    pub fn clone_umodes(&self) -> String {
        let mut letters: Vec<char> = Vec::new();
        for c in self
            .clonemode
            .chars()
            .filter(char::is_ascii_alphabetic)
            .chain(FLAG_UMODES)
        {
            if !letters.contains(&c) {
                letters.push(c);
            }
        }
        std::iter::once('+').chain(letters).collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;

    use super::*;

    /// The keys without a default, enough for a valid file.
    const LISTS: &str =
        "fakehost = [\"clone.example\"]\nfakeuser = [\"bill\"]\nfakeaccount = [\"rwclone1\"]\n";

    fn table(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    fn parse(extra: &str) -> Result<Config, ModuleError> {
        Config::parse(&table(&format!("{LISTS}{extra}")))
    }

    fn error(extra: &str) -> String {
        match parse(extra) {
            Err(ModuleError::Config(msg)) => msg,
            other => panic!("expected a config error for {extra:?}, got {other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let cfg = parse("").unwrap();
        assert_eq!(cfg.nick, "Cloner");
        assert_eq!(cfg.ident, "Cloner");
        assert_eq!(cfg.host, "undernet.org");
        assert_eq!(cfg.realname, "I am the clone man!");
        assert_eq!(cfg.umodes, "+idk");
        assert!(cfg.permit_user.is_empty());
        assert!(cfg.allow_opers);
        assert_eq!(
            cfg.clonedescription,
            "This is a clone, this is only a clone..."
        );
        assert_eq!(cfg.clonemode, "+d");
        assert_eq!(cfg.minnicklength, 5);
        assert_eq!(cfg.maxnicklength, 9);
        assert_eq!(cfg.cloneburstcount, 35);
        assert_eq!(cfg.max_clones, 100);
        assert_eq!(cfg.fakehost, vec!["clone.example".to_owned()]);
        assert_eq!(cfg.fakeuser, vec!["bill".to_owned()]);
        assert_eq!(cfg.fakeaccount, vec!["rwclone1".to_owned()]);
    }

    #[test]
    fn every_key_is_read() {
        let cfg = parse(
            "nick = \"Clony\"\nident = \"clony\"\nhost = \"clones.example\"\nrealname = \"r\"\numodes = \"+i\"\n\
             permit_user = [\"MrIron\"]\nallow_opers = false\nclonedescription = \"d\"\nclonemode = \"\"\n\
             minnicklength = 1\nmaxnicklength = 15\ncloneburstcount = 1\nmax_clones = 4096\n",
        )
        .unwrap();
        assert_eq!(
            (
                cfg.nick.as_str(),
                cfg.ident.as_str(),
                cfg.host.as_str(),
                cfg.realname.as_str()
            ),
            ("Clony", "clony", "clones.example", "r")
        );
        assert_eq!(cfg.umodes, "+i");
        assert_eq!(cfg.permit_user, vec!["MrIron".to_owned()]);
        assert!(!cfg.allow_opers);
        assert_eq!(
            (cfg.clonedescription.as_str(), cfg.clonemode.as_str()),
            ("d", "")
        );
        assert_eq!((cfg.minnicklength, cfg.maxnicklength), (1, 15));
        assert_eq!((cfg.cloneburstcount, cfg.max_clones), (1, 4096));
    }

    #[test]
    fn lists_need_at_least_one_value() {
        for key in ["fakehost", "fakeuser", "fakeaccount"] {
            let text: String = LISTS
                .lines()
                .filter(|l| !l.starts_with(key))
                .map(|l| format!("{l}\n"))
                .collect();
            for file in [text.clone(), format!("{text}{key} = []\n")] {
                match Config::parse(&table(&file)) {
                    Err(ModuleError::Config(msg)) => {
                        assert_eq!(msg, format!("{key}: at least one is required"), "{file}");
                    }
                    other => panic!("{file}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn list_values_are_checked() {
        let replace = |key: &str, value: &str| {
            let file: String = LISTS
                .lines()
                .map(|l| {
                    if l.starts_with(key) {
                        format!("{key} = [{value:?}]\n")
                    } else {
                        format!("{l}\n")
                    }
                })
                .collect();
            match Config::parse(&table(&file)) {
                Err(ModuleError::Config(msg)) => msg,
                other => panic!("{key} = {value:?}: {other:?}"),
            }
        };
        assert_eq!(
            replace("fakehost", "a b"),
            "fakehost: not a valid hostname: \"a b\""
        );
        assert_eq!(
            replace("fakeuser", "x@y"),
            "fakeuser: not a valid ident: \"x@y\""
        );
        assert_eq!(
            replace("fakeaccount", "buchanan 1001"),
            "fakeaccount: not a valid account name: \"buchanan 1001\""
        );
    }

    #[test]
    fn fakeaccount_must_fit_ircu3s_accountlen() {
        let file = |accounts: &str| {
            format!(
                "fakehost = [\"clone.example\"]\nfakeuser = [\"bill\"]\nfakeaccount = [{accounts}]\n"
            )
        };
        assert!(Config::parse(&table(&file("\"rwclone12345\""))).is_ok());
        match Config::parse(&table(&file("\"rwclone123456\""))) {
            Err(ModuleError::Config(msg)) => assert_eq!(
                msg,
                "fakeaccount: not a valid account name: \"rwclone123456\""
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn permit_user_entries_are_checked() {
        assert_eq!(
            error("permit_user = [\"a b\"]"),
            "permit_user: not a valid account name: \"a b\""
        );
        assert_eq!(
            error("permit_user = [\"\"]"),
            "permit_user: not a valid account name: \"\""
        );
        assert!(parse("permit_user = []").is_ok());
    }

    /// A clone logged in to a permitted account could use the module, and every service trusting that account would
    /// take it for its owner.
    #[test]
    fn fakeaccount_may_not_be_a_permitted_account() {
        assert_eq!(
            error("permit_user = [\"MrIron\", \"RWCLONE1\"]"),
            "fakeaccount: \"rwclone1\" is in permit_user; clones must not log in to a permitted account"
        );
    }

    #[test]
    fn pseudo_user_names_are_checked() {
        assert_eq!(error("nick = \"1abc\""), "nick: not a valid nick: \"1abc\"");
        assert_eq!(error("ident = \"\""), "ident: not a valid ident: \"\"");
        assert_eq!(error("host = \":x\""), "host: not a valid hostname: \":x\"");
        assert!(error("umodes = \"+x\"").starts_with("umodes: \"+x\" not allowed"));
        assert!(error("umodes = \"i\"").starts_with("umodes: \"i\" not allowed"));
        assert!(parse("umodes = \"\"").is_ok());
        assert!(parse("umodes = \"+ikdwgIo\"").is_ok());
    }

    #[test]
    fn clonemode_is_checked() {
        assert!(error("clonemode = \"d\"").starts_with("clonemode: \"d\" not allowed"));
        assert!(error("clonemode = \"+d-i\"").starts_with("clonemode: \"+d-i\" not allowed"));
        assert!(parse("clonemode = \"+diw\"").is_ok());
    }

    #[test]
    fn numbers_are_checked() {
        for (extra, msg) in [
            ("minnicklength = 0", "minnicklength: must be at least 1"),
            ("minnicklength = -1", "minnicklength: must be at least 1"),
            (
                "maxnicklength = 5",
                "maxnicklength: must be greater than minnicklength (5)",
            ),
            (
                "minnicklength = 7\nmaxnicklength = 6",
                "maxnicklength: must be greater than minnicklength (7)",
            ),
            ("maxnicklength = 16", "maxnicklength: must be at most 15"),
            ("cloneburstcount = 0", "cloneburstcount: must be at least 1"),
            ("max_clones = 0", "max_clones: must be between 1 and 4096"),
            (
                "max_clones = 4097",
                "max_clones: must be between 1 and 4096",
            ),
            ("max_clones = -5", "max_clones: must be between 1 and 4096"),
        ] {
            assert_eq!(error(extra), msg, "{extra}");
        }
        assert_eq!(parse("max_clones = 1").unwrap().max_clones, 1);
    }

    #[test]
    fn fake_server_keys_are_refused() {
        assert_eq!(
            error("fakeservername = \"spawn.undernet.org\""),
            "fakeservername is not used: clones are users of RustWorld's own server"
        );
        assert_eq!(
            error("fakeserverdescription = \"Clones really are my bag baby!\""),
            "fakeserverdescription is not used: clones are users of RustWorld's own server"
        );
    }

    #[test]
    fn unknown_keys_and_wrong_types_are_errors() {
        assert!(error("nickname = \"Cloner\"").contains("nickname"));
        assert!(!error("allow_opers = \"yes\"").is_empty());
        assert!(!error("max_clones = \"many\"").is_empty());
    }

    #[test]
    fn clone_umodes_add_the_flag_modes() {
        assert_eq!(parse("").unwrap().clone_umodes(), "+dkxo");
        assert_eq!(
            parse("clonemode = \"+ix\"").unwrap().clone_umodes(),
            "+ixko"
        );
        assert_eq!(parse("clonemode = \"\"").unwrap().clone_umodes(), "+kxo");
    }

    #[test]
    fn permit_user_gate_is_case_insensitive() {
        let gate = parse("permit_user = [\"MrIron\"]").unwrap().permitted();
        assert!(gate.allows(Some("mriron")));
        assert!(gate.allows(Some("MRIRON")));
        assert!(!gate.allows(Some("other")));
        assert!(!gate.allows(None));
    }

    #[test]
    fn example_module_config_parses() {
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/modules/cloner.toml"
        ));
        let raw = std::fs::read_to_string(path).unwrap();
        let cfg = Config::parse(&table(&raw)).unwrap();
        assert_eq!(cfg.nick, "Cloner");
        assert_eq!(cfg.permit_user, vec!["mriron".to_owned()]);
        assert!(cfg.allow_opers);
        assert!(cfg.fakehost.len() > 1);
        assert!(cfg.fakeuser.len() > 1);
        assert!(cfg.fakeaccount.len() > 1);
        assert_eq!(cfg.clonemode, "+d");
        assert_eq!(cfg.max_clones, 100);
    }
}
