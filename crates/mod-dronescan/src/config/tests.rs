use super::*;

fn parse(s: &str) -> Result<Config, ModuleError> {
    Config::parse(&toml::from_str(s).unwrap())
}

fn config_error(s: &str) -> String {
    match parse(s) {
        Err(ModuleError::Config(msg)) => msg,
        other => panic!("expected a config error, got {other:?}"),
    }
}

/// An empty file takes GNUWorld's example values.
#[test]
fn defaults_are_gnuworlds_example() {
    let cfg = parse("").unwrap();
    assert_eq!(
        (
            cfg.nick.as_str(),
            cfg.ident.as_str(),
            cfg.host.as_str(),
            cfg.realname.as_str(),
            cfg.umodes.as_str()
        ),
        ("E", "dronescan", "undernet.org", "Drone Scanner", "+idk")
    );
    assert_eq!(cfg.console_channel, "#ds.console");
    assert_eq!(cfg.console_channel_modes, "+ntsim");
    assert_eq!(cfg.bootstrap_user, None);
    assert_eq!(cfg.spy_clients_channel, None);
    assert!(!cfg.spy_clients_join_console);
    assert_eq!(cfg.spy_client_quit_min, Duration::from_secs(7200));
    assert_eq!(cfg.spy_client_quit_max, Duration::from_secs(28_800));
    assert_eq!(cfg.rand_rejoin_min, Duration::from_secs(10));
    assert_eq!(cfg.rand_rejoin_max, Duration::from_secs(300));
    assert_eq!(cfg.second_spy_join_interval, Duration::from_secs(3600));
    assert_eq!(cfg.max_spy_clients, 10);
    assert!((cfg.channel_margin - 0.8).abs() < f64::EPSILON);
    assert!((cfg.nick_margin - 0.1).abs() < f64::EPSILON);
    assert_eq!((cfg.channel_cutoff, cfg.vote_cutoff), (10, 30));
    assert_eq!(cfg.dc_interval, Duration::from_secs(600));
    assert_eq!(cfg.recalibrate_interval, Duration::from_secs(1800));
    assert_eq!(cfg.jc_interval, Duration::from_secs(10));
    assert_eq!(cfg.jc_cutoff, 10);
    assert_eq!(cfg.jc_min_join_to_gline, 1);
    assert!(!cfg.jc_gline_enable);
    assert_eq!(cfg.jc_min_joins_per_ip_to_gline, 4);
    assert_eq!(cfg.jc_joins_per_ip_time, Duration::from_secs(14_400));
    assert_eq!(cfg.jc_min_join_to_gline_jonly, 2);
    assert_eq!(cfg.jc_min_jf_jonly_size_to_gline, 25);
    assert_eq!(cfg.jc_min_jf_size_to_gline, 20);
    assert_eq!(cfg.jc_grace_period_burst_or_split, Duration::from_secs(6));
    assert_eq!(
        cfg.jc_gline_reason,
        "Flooding is not tolerated on this network"
    );
    assert_eq!(cfg.jc_gline_length, Duration::from_secs(3600));
    assert_eq!(cfg.nc_interval, Duration::from_secs(10));
    assert_eq!(cfg.nc_cutoff, 10);
    assert_eq!((cfg.gb_count, cfg.gb_interval), (2, Duration::from_secs(1)));
    assert_eq!(cfg.tests.real_cutoff, 4);
    assert_eq!(cfg.tests.max_chans, 2);
    assert!((cfg.tests.channel_range - 0.2).abs() < f64::EPSILON);
}

#[test]
fn every_key_is_read() {
    let cfg = parse(
        r##"
nick = "DS"
ident = "ds"
host = "ds.example.net"
realname = "Scanner"
umodes = "+iko"
console_channel = "#console"
console_channel_modes = "+ns"
bootstrap_user = { account = "Admin", id = 7 }
spy_clients_channel = "#spies"
spy_clients_join_console = true
spy_client_quit_min = "1h"
spy_client_quit_max = "2h"
rand_rejoin_min = "1s"
rand_rejoin_max = "2s"
second_spy_join_interval = "0"
max_spy_clients = 3
channel_margin = 0.5
nick_margin = 0.25
channel_cutoff = 5
vote_cutoff = 20
dc_interval = "1m"
recalibrate_interval = "0"
jc_interval = "5s"
jc_cutoff = 7
jc_min_join_to_gline = 3
jc_gline_enable = true
jc_min_joins_per_ip_to_gline = 6
jc_joins_per_ip_time = "1h"
jc_min_join_to_gline_jonly = 4
jc_min_jf_jonly_size_to_gline = 30
jc_min_jf_size_to_gline = 15
jc_grace_period_burst_or_split = "30s"
jc_gline_reason = "No flooding"
jc_gline_length = "2h"
nc_interval = "20s"
nc_cutoff = 12
gb_count = 5
gb_interval = "2s"

[tests]
real_cutoff = 6
max_chans = 3
channel_range = 0.5
"##,
    )
    .unwrap();
    assert_eq!(cfg.nick, "DS");
    assert_eq!(cfg.umodes, "+iko");
    assert_eq!(
        cfg.bootstrap_user,
        Some(BootstrapUser {
            account: "admin".to_owned(),
            id: 7
        })
    );
    assert_eq!(cfg.spy_clients_channel.as_deref(), Some("#spies"));
    assert!(cfg.spy_clients_join_console);
    assert_eq!(cfg.second_spy_join_interval, Duration::ZERO);
    assert_eq!(cfg.max_spy_clients, 3);
    assert_eq!(cfg.recalibrate_interval, Duration::ZERO);
    assert!(cfg.jc_gline_enable);
    assert_eq!(cfg.jc_gline_reason, "No flooding");
    assert_eq!(cfg.gb_count, 5);
    assert_eq!(cfg.tests.real_cutoff, 6);
    assert_eq!(cfg.tests.max_chans, 3);
    assert!((cfg.tests.channel_range - 0.5).abs() < f64::EPSILON);
}

#[test]
fn bad_values_are_refused() {
    for (text, key) in [
        ("bogus = 1", "bogus"),
        ("[tests]\nbogus = 1", "bogus"),
        ("nick = \"1bad\"", "nick"),
        ("ident = \"a b\"", "ident"),
        ("host = \"bad host\"", "host"),
        ("realname = \"\"", "realname"),
        ("umodes = \"+x\"", "umodes"),
        ("umodes = \"i\"", "umodes"),
        ("console_channel = \"nochan\"", "console_channel"),
        (
            "console_channel_modes = \"+k key\"",
            "console_channel_modes",
        ),
        ("console_channel_modes = \"+l\"", "console_channel_modes"),
        ("console_channel_modes = \"-n\"", "console_channel_modes"),
        (
            "bootstrap_user = { account = \"a b\", id = 1 }",
            "bootstrap_user",
        ),
        ("bootstrap_user = \"alice\"", "needs the account's ID"),
        (
            "bootstrap_user = { account = \"alice\", id = 0 }",
            "above 0",
        ),
        ("spy_clients_channel = \"x\"", "spy_clients_channel"),
        ("max_spy_clients = 65535", "max_spy_clients"),
        ("max_spy_clients = -1", "max_spy_clients"),
        ("jc_gline_reason = \" \"", "jc_gline_reason"),
        ("gb_count = 0", "gb_count"),
        ("dc_interval = \"0\"", "dc_interval"),
        ("recalibrate_interval = \"x\"", "recalibrate_interval"),
        ("gb_interval = \"x\"", "gb_interval"),
        ("spy_client_quit_min = \"9h\"", "spy_client_quit_min"),
        ("rand_rejoin_min = \"1h\"", "rand_rejoin_min"),
        ("channel_margin = 1.5", "channel_margin"),
        ("nick_margin = -0.1", "nick_margin"),
        ("[tests]\nchannel_range = 2.0", "tests.channel_range"),
        ("fake_oper_level = 300", "fake_oper_level"),
        ("jc_ignore_join_flood_lag = 10", "jc_ignore_join_flood_lag"),
    ] {
        let msg = config_error(text);
        assert!(msg.contains(key), "{text}: {msg}");
    }
}

/// `console_level` is gone: the console's lines are capped by `[core.log] level`. A file that still sets it is refused
/// with the replacement named, whatever its value.
#[test]
fn console_level_is_refused_naming_core_log_level() {
    for text in [
        "console_level = 1",
        "console_level = 9",
        "console_level = \"x\"",
    ] {
        let msg = config_error(text);
        assert!(msg.starts_with("console_level: "), "{text}: {msg}");
        assert!(msg.contains("[core.log] level"), "{text}: {msg}");
    }
}

#[test]
fn presence_is_the_pseudo_user_in_the_console_channel() {
    assert_eq!(
        parse("").unwrap().presence(),
        Presence::Pseudo {
            nick: "E".to_owned(),
            ident: "dronescan".to_owned(),
            host: "undernet.org".to_owned(),
            realname: "Drone Scanner".to_owned(),
            umodes: "+idk".to_owned(),
            channels: vec!["#ds.console".to_owned()],
            join: ChannelJoin {
                op: true,
                modes: "+ntsim".to_owned(),
            },
        }
    );
}

#[test]
fn example_module_config_parses() {
    let path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/modules/dronescan.toml"
    ));
    let raw = std::fs::read_to_string(path).unwrap();
    let mut table: toml::Table = toml::from_str(&raw).unwrap();
    // The core takes its reserved table before the module sees the file.
    table.remove("core");
    let cfg = Config::parse(&table).unwrap();
    assert_eq!(cfg, parse("").unwrap());
}
