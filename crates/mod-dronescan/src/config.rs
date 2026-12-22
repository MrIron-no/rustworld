//! `modules/dronescan.toml`: the module's own config file.
//!
//! GNUWorld's keys under snake_case names, with the values of its example config as defaults. Unknown keys are errors,
//! so a typo fails `check-config` instead of being ignored. Durations are strings in the
//! [`rustworld_util::time::parse_duration`] format (`"90"`, `"5m"`, `"1h30m"`) and must be longer than zero, except
//! `second_spy_join_interval`, where zero turns the second spy off, and `recalibrate_interval`, where zero turns the
//! periodic recalibration off.
//!
//! Dropped from GNUWorld's file: the SQL keys (the database is the `[core]` table's), `enableHello` and
//! `fakeOperLevel` (access is by account and account ID only), and `jcIgnoreJoinFloodLag`/`jcIgnoreJoinFloodLagTS`
//! (the state has no per-server lag). `consoleLevel` is `level` of the file's `[core.log]` table, which caps what the
//! core posts to the console channel: `console_level` is refused, naming it.

use std::time::Duration;

use rustworld_core::{ALLOWED_UMODES, ChannelJoin, ModuleError, Presence};
use rustworld_util::irc::{valid_account, valid_channel, valid_host, valid_ident, valid_nick};
use rustworld_util::time::parse_duration;
use serde::Deserialize;

/// The file as written, before durations are parsed and the values are checked.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default = "d_nick")]
    nick: String,
    #[serde(default = "d_ident")]
    ident: String,
    #[serde(default = "d_host")]
    host: String,
    #[serde(default = "d_realname")]
    realname: String,
    #[serde(default = "d_umodes")]
    umodes: String,
    #[serde(default = "d_console_channel")]
    console_channel: String,
    #[serde(default = "d_console_channel_modes")]
    console_channel_modes: String,
    /// Removed (see [`check_channels`]): any value is refused.
    #[serde(default)]
    console_level: Option<toml::Value>,
    #[serde(default)]
    bootstrap_user: Option<RawBootstrap>,
    #[serde(default)]
    spy_clients_channel: Option<String>,
    #[serde(default)]
    spy_clients_join_console: bool,
    #[serde(default = "d_spy_client_quit_min")]
    spy_client_quit_min: String,
    #[serde(default = "d_spy_client_quit_max")]
    spy_client_quit_max: String,
    #[serde(default = "d_rand_rejoin_min")]
    rand_rejoin_min: String,
    #[serde(default = "d_rand_rejoin_max")]
    rand_rejoin_max: String,
    #[serde(default = "d_second_spy_join_interval")]
    second_spy_join_interval: String,
    #[serde(default = "d_max_spy_clients")]
    max_spy_clients: u16,
    #[serde(default = "d_channel_margin")]
    channel_margin: f64,
    #[serde(default = "d_nick_margin")]
    nick_margin: f64,
    #[serde(default = "d_channel_cutoff")]
    channel_cutoff: u32,
    #[serde(default = "d_vote_cutoff")]
    vote_cutoff: u32,
    #[serde(default = "d_dc_interval")]
    dc_interval: String,
    #[serde(default = "d_recalibrate_interval")]
    recalibrate_interval: String,
    #[serde(default = "d_jc_interval")]
    jc_interval: String,
    #[serde(default = "d_jc_cutoff")]
    jc_cutoff: u32,
    #[serde(default = "d_jc_min_join_to_gline")]
    jc_min_join_to_gline: u32,
    #[serde(default)]
    jc_gline_enable: bool,
    #[serde(default = "d_jc_min_joins_per_ip_to_gline")]
    jc_min_joins_per_ip_to_gline: u32,
    #[serde(default = "d_jc_joins_per_ip_time")]
    jc_joins_per_ip_time: String,
    #[serde(default = "d_jc_min_join_to_gline_jonly")]
    jc_min_join_to_gline_jonly: u32,
    #[serde(default = "d_jc_min_jf_jonly_size_to_gline")]
    jc_min_jf_jonly_size_to_gline: u32,
    #[serde(default = "d_jc_min_jf_size_to_gline")]
    jc_min_jf_size_to_gline: u32,
    #[serde(default = "d_jc_grace_period_burst_or_split")]
    jc_grace_period_burst_or_split: String,
    #[serde(default = "d_jc_gline_reason")]
    jc_gline_reason: String,
    #[serde(default = "d_jc_gline_length")]
    jc_gline_length: String,
    #[serde(default = "d_nc_interval")]
    nc_interval: String,
    #[serde(default = "d_nc_cutoff")]
    nc_cutoff: u32,
    #[serde(default = "d_gb_count")]
    gb_count: u32,
    #[serde(default = "d_gb_interval")]
    gb_interval: String,
    #[serde(default)]
    tests: RawTests,
}

/// `[tests]` as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTests {
    #[serde(default = "d_real_cutoff")]
    real_cutoff: u32,
    #[serde(default = "d_max_chans")]
    max_chans: u32,
    #[serde(default = "d_channel_range")]
    channel_range: f64,
}

impl Default for RawTests {
    fn default() -> RawTests {
        RawTests {
            real_cutoff: d_real_cutoff(),
            max_chans: d_max_chans(),
            channel_range: d_channel_range(),
        }
    }
}

fn s(v: &str) -> String {
    v.to_owned()
}
/// `bootstrap_user` as written: the account and its ID, or (refused, with a hint) the account alone.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawBootstrap {
    Pair { account: String, id: i64 },
    Name(String),
}

/// The first user `bootstrap_user` makes: a services account and its account ID (ircu2's `acc_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapUser {
    /// The services account, lowercased.
    pub account: String,
    /// Its account ID, above 0.
    pub id: i64,
}

fn d_nick() -> String {
    s("E")
}
fn d_ident() -> String {
    s("dronescan")
}
fn d_host() -> String {
    s("undernet.org")
}
fn d_realname() -> String {
    s("Drone Scanner")
}
fn d_umodes() -> String {
    s("+idk")
}
fn d_console_channel() -> String {
    s("#ds.console")
}
fn d_console_channel_modes() -> String {
    s("+ntsim")
}
fn d_spy_client_quit_min() -> String {
    s("2h")
}
fn d_spy_client_quit_max() -> String {
    s("8h")
}
fn d_rand_rejoin_min() -> String {
    s("10s")
}
fn d_rand_rejoin_max() -> String {
    s("5m")
}
fn d_second_spy_join_interval() -> String {
    s("1h")
}
fn d_max_spy_clients() -> u16 {
    10
}
fn d_channel_margin() -> f64 {
    0.8
}
fn d_nick_margin() -> f64 {
    0.1
}
fn d_channel_cutoff() -> u32 {
    10
}
fn d_vote_cutoff() -> u32 {
    30
}
fn d_dc_interval() -> String {
    s("10m")
}
fn d_recalibrate_interval() -> String {
    s("30m")
}
fn d_jc_interval() -> String {
    s("10s")
}
fn d_jc_cutoff() -> u32 {
    10
}
fn d_jc_min_join_to_gline() -> u32 {
    1
}
fn d_jc_min_joins_per_ip_to_gline() -> u32 {
    4
}
fn d_jc_joins_per_ip_time() -> String {
    s("4h")
}
fn d_jc_min_join_to_gline_jonly() -> u32 {
    2
}
fn d_jc_min_jf_jonly_size_to_gline() -> u32 {
    25
}
fn d_jc_min_jf_size_to_gline() -> u32 {
    20
}
fn d_jc_grace_period_burst_or_split() -> String {
    s("6s")
}
fn d_jc_gline_reason() -> String {
    s("Flooding is not tolerated on this network")
}
fn d_jc_gline_length() -> String {
    s("1h")
}
fn d_nc_interval() -> String {
    s("10s")
}
fn d_nc_cutoff() -> u32 {
    10
}
fn d_gb_count() -> u32 {
    2
}
fn d_gb_interval() -> String {
    s("1s")
}
fn d_real_cutoff() -> u32 {
    4
}
fn d_max_chans() -> u32 {
    2
}
fn d_channel_range() -> f64 {
    0.2
}

/// The variables of the drone tests (GNUWorld reads them by the names the tests ask for).
#[derive(Debug, Clone, PartialEq)]
pub struct Tests {
    /// COMMONREAL: how many users must share a real name (GNUWorld's `realCutoff`).
    pub real_cutoff: u32,
    /// MAXCHANS: the channel membership below which a client is abnormal (`maxChans`).
    pub max_chans: u32,
    /// RANGE: the score range over which a channel is abnormal (`channelRange`; a fraction, where GNUWorld's `atoi`
    /// read it as 0).
    pub channel_range: f64,
}

/// The parsed and validated `modules/dronescan.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Nick of the pseudo-user (GNUWorld's `nickname`).
    pub nick: String,
    /// Its ident (`username`).
    pub ident: String,
    /// Its hostname (`hostname`).
    pub host: String,
    /// Its real name (`userdescription`).
    pub realname: String,
    /// Its user modes (`mode`): empty, or `+` and letters the core allows.
    pub umodes: String,
    /// The console channel (`consoleChannel`), the instance's log channel: the core's irc sink posts its records there
    /// (see [`crate::console`]).
    pub console_channel: String,
    /// The modes the pseudo-user burst-joins the console channel with, opped (`consoleChannelModes`): `+` and channel
    /// flags, no key or limit.
    pub console_channel_modes: String,
    /// The services account and its account ID made the first user (level 1000) at load while the users table is
    /// empty.
    pub bootstrap_user: Option<BootstrapUser>,
    /// The channel spy clients join when introduced (`spyClientsChannel`).
    pub spy_clients_channel: Option<String>,
    /// Whether spy clients also join the console channel (`spyClientsJoinConsole`).
    pub spy_clients_join_console: bool,
    /// Shortest time before a spy client quits and comes back (`spyClientQuitMinSec`).
    pub spy_client_quit_min: Duration,
    /// Longest such time (`spyClientQuitMaxSec`).
    pub spy_client_quit_max: Duration,
    /// Shortest wait before a spy client that left a channel may rejoin it (`randRejoinMinSec`).
    pub rand_rejoin_min: Duration,
    /// Longest such wait (`randRejoinMaxSec`).
    pub rand_rejoin_max: Duration,
    /// How often a second spy may join a covered channel; zero: never (`secondSpyJoinIntervalMin`).
    pub second_spy_join_interval: Duration,
    /// How many spy clients the network's grant makes room for (not a GNUWorld key: the grant's
    /// `max_pseudo_users` must count them, see [`crate::grant`]).
    pub max_spy_clients: u16,
    /// The share of abnormal users that makes ABNORMALS fail (`channelMargin`).
    pub channel_margin: f64,
    /// The margin around the average score within which a nick is normal (`nickMargin`).
    pub nick_margin: f64,
    /// The fewest members a channel needs to be checked (`channelCutoff`).
    pub channel_cutoff: u32,
    /// The failed test weight that makes a channel a drone channel (`voteCutoff`).
    pub vote_cutoff: u32,
    /// How long a reported channel is not reported again (`dcInterval`).
    pub dc_interval: Duration,
    /// How often the nick scores are calibrated again while the network is up; zero: only at `Ready` and `Resync`
    /// (GNUWorld recalibrates only at a burst's end). Not a GNUWorld key.
    pub recalibrate_interval: Duration,
    /// The join counter's window (`jcInterval`).
    pub jc_interval: Duration,
    /// Joins per window above which a channel is join flooded (`jcCutoff`).
    pub jc_cutoff: u32,
    /// `jcMinJoinToGline`.
    pub jc_min_join_to_gline: u32,
    /// Whether join floods may be G-lined (`jcGlineEnable`).
    pub jc_gline_enable: bool,
    /// `jcMinJoinsPerIPToGline`.
    pub jc_min_joins_per_ip_to_gline: u32,
    /// `jcJoinsPerIPTime`.
    pub jc_joins_per_ip_time: Duration,
    /// `jcMinJoinToGlineJOnly`.
    pub jc_min_join_to_gline_jonly: u32,
    /// `jcMinJFJOnlySizeToGline`.
    pub jc_min_jf_jonly_size_to_gline: u32,
    /// `jcMinJFSizeToGline`.
    pub jc_min_jf_size_to_gline: u32,
    /// No G-lines this long after a link or split (`jcGracePeriodBurstOrSplit`).
    pub jc_grace_period_burst_or_split: Duration,
    /// The reason of join-flood G-lines (`jcGlineReason`).
    pub jc_gline_reason: String,
    /// The length of join-flood G-lines (`jcGlineLength`).
    pub jc_gline_length: Duration,
    /// The nick counter's window (`ncInterval`).
    pub nc_interval: Duration,
    /// Nick changes per window above which it is reported (`ncCutoff`).
    pub nc_cutoff: u32,
    /// G-lines sent per `gb_interval` from the queue (`gbCount`).
    pub gb_count: u32,
    /// The G-line queue's interval (`gbInterval`).
    pub gb_interval: Duration,
    /// `[tests]`: the drone tests' variables.
    pub tests: Tests,
}

fn invalid(key: &str, what: impl std::fmt::Display) -> ModuleError {
    ModuleError::Config(format!("{key}: {what}"))
}

/// `value` as a duration longer than zero (or zero too when `zero_ok`).
fn duration(key: &str, value: &str, zero_ok: bool) -> Result<Duration, ModuleError> {
    let d = parse_duration(value).map_err(|e| invalid(key, e))?;
    if d.is_zero() && !zero_ok {
        return Err(invalid(key, "must be longer than zero"));
    }
    Ok(d)
}

/// Whether `modes` is empty or `+` followed by channel flags a burst join can add without an argument.
fn channel_modes_valid(modes: &str) -> bool {
    modes.is_empty()
        || modes
            .strip_prefix('+')
            .is_some_and(|flags| flags.chars().all(|c| "imntspDRrcCuMZ".contains(c)))
}

/// Whether `umodes` is empty or `+` followed by letters the core lets a pseudo-user have.
fn umodes_valid(umodes: &str) -> bool {
    umodes.is_empty()
        || umodes
            .strip_prefix('+')
            .is_some_and(|l| l.chars().all(|c| ALLOWED_UMODES.contains(&c)))
}

/// `value` checked to be a fraction from 0 to 1.
fn fraction(key: &str, value: f64) -> Result<f64, ModuleError> {
    if (0.0..=1.0).contains(&value) {
        Ok(value)
    } else {
        Err(invalid(key, format!("{value} is not from 0 to 1")))
    }
}

/// Checks the pseudo-user's keys.
fn check_identity(raw: &RawConfig) -> Result<(), ModuleError> {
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
    if !umodes_valid(&raw.umodes) {
        return Err(invalid(
            "umodes",
            format!(
                "{:?}: empty, or `+` followed by letters from i k d w g I o",
                raw.umodes
            ),
        ));
    }
    Ok(())
}

/// Checks the channel and access keys.
fn check_channels(raw: &RawConfig) -> Result<(), ModuleError> {
    if !valid_channel(&raw.console_channel) {
        return Err(invalid(
            "console_channel",
            format!("not a channel name: {:?}", raw.console_channel),
        ));
    }
    if !channel_modes_valid(&raw.console_channel_modes) {
        return Err(invalid(
            "console_channel_modes",
            format!(
                "{:?}: `+` and channel flags only (no key, limit or `-`)",
                raw.console_channel_modes
            ),
        ));
    }
    // GNUWorld's consoleLevel: the core's irc sink posts the console lines, capped by the file's `[core.log] level`.
    if raw.console_level.is_some() {
        return Err(invalid(
            "console_level",
            "removed: set `level` in the file's [core.log] table instead ([core.log] level, \"info\" for consoleLevel 1)",
        ));
    }
    match &raw.bootstrap_user {
        None => {}
        Some(RawBootstrap::Name(account)) => {
            return Err(invalid(
                "bootstrap_user",
                format!(
                    "needs the account's ID as well: bootstrap_user = {{ account = {account:?}, id = <account ID> }}"
                ),
            ));
        }
        Some(RawBootstrap::Pair { account, id }) => {
            if !valid_account(account) {
                return Err(invalid(
                    "bootstrap_user",
                    format!("not a services account name: {account:?}"),
                ));
            }
            if *id <= 0 {
                return Err(invalid(
                    "bootstrap_user",
                    format!("the account ID must be above 0, not {id}"),
                ));
            }
        }
    }
    if let Some(channel) = &raw.spy_clients_channel
        && !valid_channel(channel)
    {
        return Err(invalid(
            "spy_clients_channel",
            format!("not a channel name: {channel:?}"),
        ));
    }
    if raw.jc_gline_reason.trim().is_empty() || raw.jc_gline_reason.chars().any(char::is_control) {
        return Err(invalid(
            "jc_gline_reason",
            "must be non-empty and free of control characters",
        ));
    }
    if raw.gb_count == 0 {
        return Err(invalid("gb_count", "must be at least 1"));
    }
    if raw.max_spy_clients == u16::MAX {
        return Err(invalid(
            "max_spy_clients",
            format!("must be below {}", u16::MAX),
        ));
    }
    Ok(())
}

/// `min` and `max` parsed, `min` no longer than `max`.
fn range(
    (min_key, min): (&str, &str),
    (max_key, max): (&str, &str),
) -> Result<(Duration, Duration), ModuleError> {
    let (min, max) = (
        duration(min_key, min, false)?,
        duration(max_key, max, false)?,
    );
    if min > max {
        return Err(invalid(
            min_key,
            format!("must not be longer than {max_key}"),
        ));
    }
    Ok((min, max))
}

impl Config {
    /// Parses and validates a config table.
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        let raw: RawConfig = table
            .clone()
            .try_into()
            // The key and the expected type, never the value, which may be a secret in the wrong key.
            .map_err(|e: toml::de::Error| {
                ModuleError::Config(rustworld_core::config::toml_error_message(&e))
            })?;
        check_identity(&raw)?;
        check_channels(&raw)?;
        let (spy_client_quit_min, spy_client_quit_max) = range(
            ("spy_client_quit_min", &raw.spy_client_quit_min),
            ("spy_client_quit_max", &raw.spy_client_quit_max),
        )?;
        let (rand_rejoin_min, rand_rejoin_max) = range(
            ("rand_rejoin_min", &raw.rand_rejoin_min),
            ("rand_rejoin_max", &raw.rand_rejoin_max),
        )?;
        let channel_range = fraction("tests.channel_range", raw.tests.channel_range)?;
        Ok(Config {
            spy_client_quit_min,
            spy_client_quit_max,
            rand_rejoin_min,
            rand_rejoin_max,
            second_spy_join_interval: duration(
                "second_spy_join_interval",
                &raw.second_spy_join_interval,
                true,
            )?,
            channel_margin: fraction("channel_margin", raw.channel_margin)?,
            nick_margin: fraction("nick_margin", raw.nick_margin)?,
            dc_interval: duration("dc_interval", &raw.dc_interval, false)?,
            recalibrate_interval: duration(
                "recalibrate_interval",
                &raw.recalibrate_interval,
                true,
            )?,
            jc_interval: duration("jc_interval", &raw.jc_interval, false)?,
            jc_joins_per_ip_time: duration(
                "jc_joins_per_ip_time",
                &raw.jc_joins_per_ip_time,
                false,
            )?,
            jc_grace_period_burst_or_split: duration(
                "jc_grace_period_burst_or_split",
                &raw.jc_grace_period_burst_or_split,
                false,
            )?,
            jc_gline_length: duration("jc_gline_length", &raw.jc_gline_length, false)?,
            nc_interval: duration("nc_interval", &raw.nc_interval, false)?,
            gb_interval: duration("gb_interval", &raw.gb_interval, false)?,
            tests: Tests {
                real_cutoff: raw.tests.real_cutoff,
                max_chans: raw.tests.max_chans,
                channel_range,
            },
            nick: raw.nick,
            ident: raw.ident,
            host: raw.host,
            realname: raw.realname,
            umodes: raw.umodes,
            console_channel: raw.console_channel,
            console_channel_modes: raw.console_channel_modes,
            bootstrap_user: match raw.bootstrap_user {
                Some(RawBootstrap::Pair { account, id }) => Some(BootstrapUser {
                    account: account.to_ascii_lowercase(),
                    id,
                }),
                Some(RawBootstrap::Name(_)) | None => None,
            },
            spy_clients_channel: raw.spy_clients_channel,
            spy_clients_join_console: raw.spy_clients_join_console,
            max_spy_clients: raw.max_spy_clients,
            channel_cutoff: raw.channel_cutoff,
            vote_cutoff: raw.vote_cutoff,
            jc_cutoff: raw.jc_cutoff,
            jc_min_join_to_gline: raw.jc_min_join_to_gline,
            jc_gline_enable: raw.jc_gline_enable,
            jc_min_joins_per_ip_to_gline: raw.jc_min_joins_per_ip_to_gline,
            jc_min_join_to_gline_jonly: raw.jc_min_join_to_gline_jonly,
            jc_min_jf_jonly_size_to_gline: raw.jc_min_jf_jonly_size_to_gline,
            jc_min_jf_size_to_gline: raw.jc_min_jf_size_to_gline,
            jc_gline_reason: raw.jc_gline_reason,
            nc_cutoff: raw.nc_cutoff,
            gb_count: raw.gb_count,
        })
    }

    /// The pseudo-user this config declares: in the console channel, opped, adding `console_channel_modes`.
    pub fn presence(&self) -> Presence {
        Presence::Pseudo {
            nick: self.nick.clone(),
            ident: self.ident.clone(),
            host: self.host.clone(),
            realname: self.realname.clone(),
            umodes: self.umodes.clone(),
            channels: vec![self.console_channel.clone()],
            join: ChannelJoin {
                op: true,
                modes: self.console_channel_modes.clone(),
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
