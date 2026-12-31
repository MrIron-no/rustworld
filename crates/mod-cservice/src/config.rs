//! `modules/cservice.toml`: the module's own config file.
//!
//! GNUWorld's keys (`mod.cservice/cservice_confvars.h`, read by `cservice::loadConfigVariables`, cservice.cc
//! 6937-6990) under their own names, with the values of its example config (`bin/cservice.example.conf`) as defaults:
//! GNUWorld `Require`s every key and has no default of its own. Unknown keys are errors, so a typo fails
//! `check-config`. Durations are strings in the [`rustworld_util::time::parse_duration`] format (`"30"`, `"5m"`,
//! `"1h30m"`); zero is accepted wherever GNUWorld accepts it.
//!
//! The pseudo-user's keys are RustWorld's (`nick`, `ident`, `host`, `realname`, `umodes`, as the other modules), for
//! GNUWorld's `nickname`, `username`, `hostname`, `userdescription` and `mode`. GNUWorld's compile switches that the
//! port keeps are config keys, off by default as in GNUWorld's build: `enable_totp`, `allow_hello`,
//! `allow_set_maxlogins` and `allow_irc_totp`.
//!
//! GNUWorld keys of features that are not ported, and keys nothing reads in RustWorld, are refused naming the key and
//! why ([`REFUSED`]); the database is the `[core.database]` pool of the module's file, required at load
//! ([`crate::Cservice`]).

use std::time::Duration;

use rustworld_core::{ALLOWED_UMODES, ChannelJoin, ModuleError, Presence};
use rustworld_util::irc::{valid_channel, valid_host, valid_ident, valid_nick};
use rustworld_util::time::parse_duration;
use serde::Deserialize;

/// GNUWorld's keys that are refused, with the reason given.
pub const REFUSED: &[(&str, &str)] = &[
    (
        "sql_host",
        "the database is the [core.database] pool of the module's file",
    ),
    (
        "sql_port",
        "the database is the [core.database] pool of the module's file",
    ),
    (
        "sql_db",
        "the database is the [core.database] pool of the module's file",
    ),
    (
        "sql_user",
        "the database is the [core.database] pool of the module's file",
    ),
    (
        "sql_pass",
        "the database is the [core.database] pool of the module's file",
    ),
    ("nickname", "use `nick`"),
    ("username", "use `ident`"),
    ("hostname", "use `host`"),
    ("userdescription", "use `realname`"),
    ("mode", "use `umodes`"),
    ("w_server", "W (The Return) is not ported"),
    ("w_nick", "W (The Return) is not ported"),
    ("loc_message", "login-on-connect is not ported"),
    ("note_duration", "NOTE is not ported"),
    ("note_limit", "NOTE is not ported"),
    ("admin_logfile", "the file-based admin log is not ported"),
    (
        "command_logfile",
        "the file-based command log is not ported; `log_commands` logs commands",
    ),
    (
        "webrelay_interval",
        "web notices are relayed by LISTEN/NOTIFY, not polled",
    ),
    ("preload_user_days", "every account is cached at load"),
    (
        "connection_retry_total",
        "the core's pool reconnects to the database",
    ),
    ("reject_app_on_userfraud", "GNUWorld reads it nowhere"),
    (
        "prometheus_enable",
        "metrics are served by the core's metrics listener",
    ),
    (
        "prometheus_ip",
        "metrics are served by the core's metrics listener",
    ),
    (
        "prometheus_port",
        "metrics are served by the core's metrics listener",
    ),
];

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
    #[serde(default = "yes")]
    log_commands: bool,
    #[serde(default = "d_pending_page_url")]
    pending_page_url: String,
    #[serde(default = "d_coder_com")]
    relay_channel: String,
    #[serde(default = "d_coder_com")]
    priv_relay_channel: String,
    #[serde(default = "d_coder_com")]
    debug_channel: String,
    #[serde(default = "d_coder_com")]
    coder_channel: String,
    #[serde(default = "d_30")]
    flood_duration: String,
    #[serde(default = "d_input_flood")]
    input_flood: u32,
    #[serde(default = "d_output_flood")]
    output_flood: u32,
    #[serde(default = "d_30")]
    channels_flood_period: String,
    #[serde(default = "d_300")]
    floodpro_relaxtime: String,
    #[serde(default = "d_1800")]
    topic_duration: String,
    #[serde(default = "d_3600")]
    expire_interval: String,
    #[serde(default = "d_180")]
    pending_duration: String,
    #[serde(default = "d_1800")]
    pending_notif_duration: String,
    #[serde(default = "d_30")]
    limit_check: String,
    #[serde(default = "d_2")]
    limitjoin_max_lowest: u32,
    #[serde(default = "d_10")]
    limitjoin_max_highest: u32,
    #[serde(default = "d_1")]
    limitjoin_secs_lowest: u32,
    #[serde(default = "d_60")]
    limitjoin_secs_highest: u32,
    #[serde(default = "d_limitjoin_allowedmodes")]
    limitjoin_allowedmodes: String,
    #[serde(default = "d_600")]
    limitjoin_period_highest: u32,
    #[serde(default = "d_360")]
    login_delay: String,
    #[serde(default = "d_3600")]
    hello_block_period: String,
    #[serde(default = "d_172800")]
    part_idle_chan: String,
    #[serde(default)]
    enable_totp: bool,
    #[serde(default)]
    allow_hello: bool,
    #[serde(default)]
    allow_set_maxlogins: bool,
    #[serde(default)]
    allow_irc_totp: bool,
    #[serde(default)]
    totp_qr_url: String,
    #[serde(default = "d_welcome_newchan_message")]
    welcome_newchan_message: String,
    #[serde(default = "d_welcome_newchan_topic")]
    welcome_newchan_topic: String,
    #[serde(default = "d_21600")]
    neverloggedin_users_expiretime: String,
    #[serde(default = "d_users_expire_days")]
    users_expire_days: u32,
    #[serde(default = "d_86400")]
    day_seconds: String,
    #[serde(default = "d_5")]
    required_supporters: u32,
    #[serde(default = "d_3600")]
    judge_day_seconds: String,
    #[serde(default = "d_1")]
    noreg_days_on_nosupport: u32,
    #[serde(default = "yes")]
    require_review: bool,
    #[serde(default = "yes")]
    decide_on_object: bool,
    #[serde(default)]
    decide_on_complete: bool,
    #[serde(default = "d_100")]
    reviews_expire_time: u32,
    #[serde(default = "d_30u")]
    pendings_expire_time: u32,
    #[serde(default = "d_2")]
    max_days: u32,
    #[serde(default = "d_3")]
    unique_joins: u32,
    #[serde(default = "d_5")]
    joins: u32,
    #[serde(default = "d_3")]
    min_supporters: u32,
    #[serde(default = "d_1")]
    min_supporters_joins: u32,
    #[serde(default = "d_1")]
    notify_days: u32,
    #[serde(default = "d_1")]
    support_days: u32,
    #[serde(default = "d_1")]
    reviewer_id: u32,
    #[serde(default = "yes")]
    log_to_admin_console: bool,
    #[serde(default)]
    chanfix_servername: String,
    #[serde(default = "d_180")]
    update_interval: String,
    #[serde(default = "d_10s")]
    connection_check_frequency: String,
    #[serde(default = "d_3600")]
    cache_interval: String,
    #[serde(default = "d_10")]
    max_fingerprints: u32,
    #[serde(default = "d_7")]
    max_notes: u32,
    #[serde(default = "d_30")]
    sasl_timeout: String,
}

fn s(v: &str) -> String {
    v.to_owned()
}
fn yes() -> bool {
    true
}
fn d_nick() -> String {
    s("X")
}
fn d_ident() -> String {
    s("cservice")
}
fn d_host() -> String {
    s("undernet.org")
}
fn d_realname() -> String {
    s("For help type: /msg X help")
}
fn d_umodes() -> String {
    s("+idk")
}
fn d_pending_page_url() -> String {
    s("http://www.yoursite.com/live/view_app.php")
}
fn d_coder_com() -> String {
    s("#coder-com")
}
fn d_limitjoin_allowedmodes() -> String {
    s("DbcCikmMPrs")
}
fn d_welcome_newchan_message() -> String {
    s("Congratulations! Channel %s has been registered!")
}
fn d_welcome_newchan_topic() -> String {
    s("*** Congratulations! Your channel application has been accepted! ***")
}
fn d_10s() -> String {
    s("10")
}
fn d_30() -> String {
    s("30")
}
fn d_180() -> String {
    s("180")
}
fn d_300() -> String {
    s("300")
}
fn d_360() -> String {
    s("360")
}
fn d_1800() -> String {
    s("1800")
}
fn d_3600() -> String {
    s("3600")
}
fn d_21600() -> String {
    s("21600")
}
fn d_86400() -> String {
    s("86400")
}
fn d_172800() -> String {
    s("172800")
}
fn d_input_flood() -> u32 {
    30
}
fn d_output_flood() -> u32 {
    20480
}
fn d_users_expire_days() -> u32 {
    60
}
fn d_1() -> u32 {
    1
}
fn d_2() -> u32 {
    2
}
fn d_3() -> u32 {
    3
}
fn d_5() -> u32 {
    5
}
fn d_7() -> u32 {
    7
}
fn d_10() -> u32 {
    10
}
fn d_30u() -> u32 {
    30
}
fn d_60() -> u32 {
    60
}
fn d_100() -> u32 {
    100
}
fn d_600() -> u32 {
    600
}

/// The parsed and validated `modules/cservice.toml`. Each field names its GNUWorld key and the line of
/// `bin/cservice.example.conf` that sets it.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Nick of the pseudo-user (GNUWorld's `nickname`, example 23).
    pub nick: String,
    /// Its ident (`username`, 24).
    pub ident: String,
    /// Its hostname (`hostname`, 25).
    pub host: String,
    /// Its real name (`userdescription`, 26).
    pub realname: String,
    /// Its user modes (`mode`, 28): empty, or `+` and letters the core allows.
    pub umodes: String,
    /// Whether each command run is logged (`log_commands`, 34): GNUWorld's command log record (cservice.cc 883-904).
    pub log_commands: bool,
    /// The web page of a channel application (`pending_page_url`, 40).
    pub pending_page_url: String,
    /// The channel of flood warnings and exceptions (`relay_channel`, 42).
    pub relay_channel: String,
    /// The privileged users' relay channel (`priv_relay_channel`, 49).
    pub priv_relay_channel: String,
    /// The debug relay channel (`debug_channel`, 56).
    pub debug_channel: String,
    /// The coder channel, whose levels give the coder access (`coder_channel`, 63).
    pub coder_channel: String,
    /// The flood sampling window (`flood_duration`, 75; cservice.cc 580, 685).
    pub flood_duration: Duration,
    /// The input flood points allowed within `flood_duration` (`input_flood`, 83; cservice.cc 591).
    pub input_flood: u32,
    /// The bytes sent to a client allowed within `flood_duration` (`output_flood`, 91; cservice.cc 698).
    pub output_flood: u32,
    /// How often the channel flood counters are sampled (`channels_flood_period`, 97).
    pub channels_flood_period: Duration,
    /// Quiet time after which a channel's FLOODNET value is reduced (`floodpro_relaxtime`, 103).
    pub floodpro_relaxtime: Duration,
    /// The shortest time between topics set in a channel that is not idle (`topic_duration`, 116).
    pub topic_duration: Duration,
    /// How often expired bans, suspensions, ignores, G-lines and whitelist entries are removed (`expire_interval`,
    /// 122; `scheduleExpireCheck`, cservice.cc 2944-2953). Phase 1 lifts the ignores.
    pub expire_interval: Duration,
    /// How often changes to pending channels are committed (`pending_duration`, 135).
    pub pending_duration: Duration,
    /// How often changes to pending channels are notified (`pending_notif_duration`, 141).
    pub pending_notif_duration: Duration,
    /// How often floating limits are checked (`limit_check`, 164).
    pub limit_check: Duration,
    /// The lowest SET JOINMAX joins (`limitjoin_max_lowest`, 171).
    pub limitjoin_max_lowest: u32,
    /// The highest SET JOINMAX joins (`limitjoin_max_highest`, 172).
    pub limitjoin_max_highest: u32,
    /// The lowest SET JOINMAX seconds (`limitjoin_secs_lowest`, 178).
    pub limitjoin_secs_lowest: u32,
    /// The highest SET JOINMAX seconds (`limitjoin_secs_highest`, 179).
    pub limitjoin_secs_highest: u32,
    /// The modes SET JOINMODE may pick from (`limitjoin_allowedmodes`, 186).
    pub limitjoin_allowedmodes: String,
    /// The longest SET JOINPERIOD, in seconds (`limitjoin_period_highest`, 191).
    pub limitjoin_period_highest: u32,
    /// How long after start logins are refused (`login_delay`, 200).
    pub login_delay: Duration,
    /// How long HELLO floods are blocked (`hello_block_period`, 239; read only with `allow_hello`, cservice.cc
    /// 6979-6981).
    pub hello_block_period: Duration,
    /// How long X stays in an idle channel (`part_idle_chan`, 259).
    pub part_idle_chan: Duration,
    /// TOTP logins (`enable_totp`, 265; GNUWorld's `TOTP_AUTH_ENABLED` build switch and runtime key).
    pub enable_totp: bool,
    /// The HELLO command (GNUWorld's `ALLOW_HELLO` build switch, cservice_config.h; off in its build).
    pub allow_hello: bool,
    /// SET MAXLOGINS (GNUWorld's `USE_SETMAXLOGINS` build switch, SETCommand.cc 315-329; off in its build).
    pub allow_set_maxlogins: bool,
    /// SET TOTP ON and CONFIRM (commented out in GNUWorld, SETCommand.cc 349-435); needs `enable_totp`
    /// (specs/cservice-deviations.md V3, D15).
    pub allow_irc_totp: bool,
    /// The URL of SET TOTP ON's QR line, the base32 key in place of its one `%s` (GNUWorld's commented-out block
    /// hard-codes `https://cservice.undernet.org/genqr.php?code=%s&name=UnderNet`, SETCommand.cc 384-385); unset (or
    /// `""`): no QR line (V3).
    pub totp_qr_url: Option<String>,
    /// The notice to a newly accepted channel; empty: none (`welcome_newchan_message`, 270).
    pub welcome_newchan_message: String,
    /// The topic of a newly accepted channel; empty: none (`welcome_newchan_topic`, 276).
    pub welcome_newchan_topic: String,
    /// How long a never logged in account lives (`neverloggedin_users_expiretime`, 280).
    pub neverloggedin_users_expiretime: Duration,
    /// Days of absence after which an account expires; 0: never (`users_expire_days`, 285).
    pub users_expire_days: u32,
    /// The length of a day for account expiry (`day_seconds`, 289); at least one second (cservice.cc 6987-6988).
    pub day_seconds: Duration,
    /// Supporters an application needs (`required_supporters`, 297).
    pub required_supporters: u32,
    /// The length of the judge's day (`judge_day_seconds`, 301).
    pub judge_day_seconds: Duration,
    /// Judge days a channel is NOREG after a NO support (`noreg_days_on_nosupport`, 306).
    pub noreg_days_on_nosupport: u32,
    /// Every application needs an admin's review (`require_review`, 316).
    pub require_review: bool,
    /// An application with objections waits for an admin's decision (`decide_on_object`, 321).
    pub decide_on_object: bool,
    /// No automatic accepts: a completed application waits for an admin (`decide_on_complete`, 326).
    pub decide_on_complete: bool,
    /// Judge days after which an undecided review is rejected; 0: never (`reviews_expire_time`, 331).
    pub reviews_expire_time: u32,
    /// Judge days after which decided applications are cleaned up; 0: never (`pendings_expire_time`, 336).
    pub pendings_expire_time: u32,
    /// Judge days of traffic checking (`max_days`, 340).
    pub max_days: u32,
    /// Unique IPs needed in traffic checking (`unique_joins`, 344).
    pub unique_joins: u32,
    /// Joins needed in traffic checking (`joins`, 348).
    pub joins: u32,
    /// Supporters that must have joined in traffic checking (`min_supporters`, 353); at most `required_supporters`
    /// (cservice.cc 6973-6974).
    pub min_supporters: u32,
    /// The joins each such supporter needs (`min_supporters_joins`, 358).
    pub min_supporters_joins: u32,
    /// Judge days of notification (`notify_days`, 362).
    pub notify_days: u32,
    /// Judge days to wait for supporters (`support_days`, 366).
    pub support_days: u32,
    /// The reviewer's user id (`reviewer_id`, 370).
    pub reviewer_id: u32,
    /// The judge logs to the admin channel, else the debug channel (`log_to_admin_console`, 375).
    pub log_to_admin_console: bool,
    /// The chanfix server for OPLIST requests; unset (or `""`): none, OPLIST inert (`chanfix_servername`, 378; no
    /// default, by spec decision 5, where GNUWorld's example names `gnuworld6.undernet.org`).
    pub chanfix_servername: Option<String>,
    /// How often the judge's traffic pass and the chanfix OPLIST requests run (`update_interval`, 69): GNUWorld's
    /// `processDBUpdates` (cservice.cc 2622-2632, booked at 2937-2941; the comment at 2974) runs `checkTrafficPass` and
    /// `UpdatePendingOpLists` besides its polling, which RustWorld replaces by LISTEN/NOTIFY (phase 12).
    pub update_interval: Duration,
    /// How often the reop pass runs (`connection_check_frequency`, 148): GNUWorld's timer (cservice.cc 2928-2935)
    /// runs `performReops` (2489-2502) besides its database check, which is the core pool's here (phase 5).
    pub connection_check_frequency: Duration,
    /// How often the `users_lastseen` rows of users logged in for over 24 hours are refreshed (`cache_interval`,
    /// 129): GNUWorld's cache timer (cservice.cc 2955-2960) runs `cacheExpireUsers` (2373-2438), whose idle eviction
    /// is gone with the full cache (D1); its 24-hour refresh is kept (phase 2).
    pub cache_interval: Duration,
    /// Fingerprints per account (`max_fingerprints`, 382).
    pub max_fingerprints: u32,
    /// The SASL session timeout (`sasl_timeout`, 385).
    pub sasl_timeout: Duration,
    /// The saved notices kept per user (`max_notes`, 109; `MAXnotes`, cservice_confvars.h 54): before a notice is
    /// saved for a user not logged in, its oldest is deleted when it has this many (cservice.cc 6605-6612). 0 is read
    /// as 7 (6976-6977).
    pub max_notes: u32,
}

fn invalid(key: &str, what: impl std::fmt::Display) -> ModuleError {
    ModuleError::Config(format!("{key}: {what}"))
}

/// `value` as a duration (zero accepted).
fn duration(key: &str, value: &str) -> Result<Duration, ModuleError> {
    parse_duration(value).map_err(|e| invalid(key, e))
}

/// Whether `umodes` is empty or `+` followed by letters the core lets a pseudo-user have.
fn umodes_valid(umodes: &str) -> bool {
    umodes.is_empty()
        || umodes
            .strip_prefix('+')
            .is_some_and(|l| l.chars().all(|c| ALLOWED_UMODES.contains(&c)))
}

/// Refuses the first key of `table` in [`REFUSED`], naming it and why.
fn check_refused(table: &toml::Table) -> Result<(), ModuleError> {
    for (key, why) in REFUSED {
        if table.contains_key(*key) {
            return Err(invalid(key, format!("not supported: {why}")));
        }
    }
    Ok(())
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

/// Checks the channel keys.
fn check_channels(raw: &RawConfig) -> Result<(), ModuleError> {
    for (key, value) in [
        ("relay_channel", &raw.relay_channel),
        ("priv_relay_channel", &raw.priv_relay_channel),
        ("debug_channel", &raw.debug_channel),
        ("coder_channel", &raw.coder_channel),
    ] {
        if !valid_channel(value) {
            return Err(invalid(key, format!("not a channel name: {value:?}")));
        }
    }
    Ok(())
}

/// `totp_qr_url` checked: `""` is unset; else exactly one `%s` and no other `%`.
fn totp_qr_url(url: String) -> Result<Option<String>, ModuleError> {
    if url.is_empty() {
        return Ok(None);
    }
    if url.matches('%').count() != 1 || url.matches("%s").count() != 1 {
        return Err(invalid(
            "totp_qr_url",
            "must contain exactly one %s (the key) and no other %",
        ));
    }
    Ok(Some(url))
}

impl Config {
    /// The load's warning about the SET TOTP switch (V3): `allow_irc_totp` on while `enable_totp` is off.
    pub fn irc_totp_warning(&self) -> Option<&'static str> {
        (self.allow_irc_totp && !self.enable_totp)
            .then_some("allow_irc_totp is on but enable_totp is off: SET TOTP is not available")
    }

    /// Parses and validates a config table.
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        check_refused(table)?;
        let raw: RawConfig = table
            .clone()
            .try_into()
            // The key and the expected type, never the value, which may be a secret in the wrong key.
            .map_err(|e: toml::de::Error| {
                ModuleError::Config(rustworld_core::config::toml_error_message(&e))
            })?;
        check_identity(&raw)?;
        check_channels(&raw)?;
        let day_seconds = duration("day_seconds", &raw.day_seconds)?;
        Ok(Config {
            flood_duration: duration("flood_duration", &raw.flood_duration)?,
            channels_flood_period: duration("channels_flood_period", &raw.channels_flood_period)?,
            floodpro_relaxtime: duration("floodpro_relaxtime", &raw.floodpro_relaxtime)?,
            topic_duration: duration("topic_duration", &raw.topic_duration)?,
            expire_interval: duration("expire_interval", &raw.expire_interval)?,
            update_interval: duration("update_interval", &raw.update_interval)?,
            connection_check_frequency: duration(
                "connection_check_frequency",
                &raw.connection_check_frequency,
            )?,
            cache_interval: duration("cache_interval", &raw.cache_interval)?,
            pending_duration: duration("pending_duration", &raw.pending_duration)?,
            pending_notif_duration: duration(
                "pending_notif_duration",
                &raw.pending_notif_duration,
            )?,
            limit_check: duration("limit_check", &raw.limit_check)?,
            login_delay: duration("login_delay", &raw.login_delay)?,
            hello_block_period: duration("hello_block_period", &raw.hello_block_period)?,
            part_idle_chan: duration("part_idle_chan", &raw.part_idle_chan)?,
            neverloggedin_users_expiretime: duration(
                "neverloggedin_users_expiretime",
                &raw.neverloggedin_users_expiretime,
            )?,
            // cservice.cc 6987-6988: a day is at least one second.
            day_seconds: day_seconds.max(Duration::from_secs(1)),
            judge_day_seconds: duration("judge_day_seconds", &raw.judge_day_seconds)?,
            sasl_timeout: duration("sasl_timeout", &raw.sasl_timeout)?,
            // cservice.cc 6973-6974.
            min_supporters: raw.min_supporters.min(raw.required_supporters),
            chanfix_servername: Some(raw.chanfix_servername).filter(|s| !s.is_empty()),
            nick: raw.nick,
            ident: raw.ident,
            host: raw.host,
            realname: raw.realname,
            umodes: raw.umodes,
            log_commands: raw.log_commands,
            pending_page_url: raw.pending_page_url,
            relay_channel: raw.relay_channel,
            priv_relay_channel: raw.priv_relay_channel,
            debug_channel: raw.debug_channel,
            coder_channel: raw.coder_channel,
            input_flood: raw.input_flood,
            output_flood: raw.output_flood,
            limitjoin_max_lowest: raw.limitjoin_max_lowest,
            limitjoin_max_highest: raw.limitjoin_max_highest,
            limitjoin_secs_lowest: raw.limitjoin_secs_lowest,
            limitjoin_secs_highest: raw.limitjoin_secs_highest,
            limitjoin_allowedmodes: raw.limitjoin_allowedmodes,
            limitjoin_period_highest: raw.limitjoin_period_highest,
            enable_totp: raw.enable_totp,
            allow_hello: raw.allow_hello,
            allow_set_maxlogins: raw.allow_set_maxlogins,
            allow_irc_totp: raw.allow_irc_totp,
            totp_qr_url: totp_qr_url(raw.totp_qr_url)?,
            welcome_newchan_message: raw.welcome_newchan_message,
            welcome_newchan_topic: raw.welcome_newchan_topic,
            users_expire_days: raw.users_expire_days,
            required_supporters: raw.required_supporters,
            noreg_days_on_nosupport: raw.noreg_days_on_nosupport,
            require_review: raw.require_review,
            decide_on_object: raw.decide_on_object,
            decide_on_complete: raw.decide_on_complete,
            reviews_expire_time: raw.reviews_expire_time,
            pendings_expire_time: raw.pendings_expire_time,
            max_days: raw.max_days,
            unique_joins: raw.unique_joins,
            joins: raw.joins,
            min_supporters_joins: raw.min_supporters_joins,
            notify_days: raw.notify_days,
            support_days: raw.support_days,
            reviewer_id: raw.reviewer_id,
            log_to_admin_console: raw.log_to_admin_console,
            max_fingerprints: raw.max_fingerprints,
            // cservice.cc 6976-6977.
            max_notes: if raw.max_notes == 0 { 7 } else { raw.max_notes },
        })
    }

    /// The pseudo-user this config declares. It joins no channel yet (GNUWorld's `BurstChannels`, cservice.cc 414,
    /// lands in phase 5).
    pub fn presence(&self) -> Presence {
        Presence::Pseudo {
            nick: self.nick.clone(),
            ident: self.ident.clone(),
            host: self.host.clone(),
            realname: self.realname.clone(),
            umodes: self.umodes.clone(),
            channels: Vec::new(),
            join: ChannelJoin::default(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
