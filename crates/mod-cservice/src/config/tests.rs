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

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// An empty file takes the values of GNUWorld's `bin/cservice.example.conf` (the line of each in the comment).
#[test]
fn defaults_are_gnuworlds_example() {
    let c = parse("").unwrap();
    assert_eq!(
        (
            c.nick.as_str(),
            c.ident.as_str(),
            c.host.as_str(),
            c.realname.as_str(),
            c.umodes.as_str()
        ),
        // 23-28
        (
            "X",
            "cservice",
            "undernet.org",
            "For help type: /msg X help",
            "+idk"
        )
    );
    assert!(c.log_commands); // 34
    assert_eq!(
        c.pending_page_url,
        "http://www.yoursite.com/live/view_app.php"
    ); // 40
    for chan in [
        &c.relay_channel,
        &c.priv_relay_channel,
        &c.debug_channel,
        &c.coder_channel,
    ] {
        assert_eq!(chan, "#coder-com"); // 42, 49, 56, 63
    }
    assert_eq!(c.flood_duration, secs(30)); // 75
    assert_eq!(c.input_flood, 30); // 83
    assert_eq!(c.output_flood, 20480); // 91
    assert_eq!(c.channels_flood_period, secs(30)); // 97
    assert_eq!(c.floodpro_relaxtime, secs(300)); // 103
    assert_eq!(c.topic_duration, secs(1800)); // 116
    assert_eq!(c.expire_interval, secs(3600)); // 122
    assert_eq!(c.pending_duration, secs(180)); // 135
    assert_eq!(c.pending_notif_duration, secs(1800)); // 141
    assert_eq!(c.limit_check, secs(30)); // 164
    assert_eq!((c.limitjoin_max_lowest, c.limitjoin_max_highest), (2, 10)); // 171-172
    assert_eq!((c.limitjoin_secs_lowest, c.limitjoin_secs_highest), (1, 60)); // 178-179
    assert_eq!(c.limitjoin_allowedmodes, "DbcCikmMPrs"); // 186
    assert_eq!(c.limitjoin_period_highest, 600); // 191
    assert_eq!(c.login_delay, secs(360)); // 200
    assert_eq!(c.hello_block_period, secs(3600)); // 239
    assert_eq!(c.part_idle_chan, secs(172_800)); // 259
    assert_eq!(
        c.welcome_newchan_message,
        "Congratulations! Channel %s has been registered!"
    ); // 270
    assert_eq!(
        c.welcome_newchan_topic,
        "*** Congratulations! Your channel application has been accepted! ***"
    ); // 276
    assert_eq!(c.neverloggedin_users_expiretime, secs(21_600)); // 280
    assert_eq!(c.users_expire_days, 60); // 285
    assert_eq!(c.day_seconds, secs(86_400)); // 289
    assert_eq!(c.required_supporters, 5); // 297
    assert_eq!(c.judge_day_seconds, secs(3600)); // 301
    assert_eq!(c.noreg_days_on_nosupport, 1); // 306
    assert!(c.require_review); // 316
    assert!(c.decide_on_object); // 321
    assert!(!c.decide_on_complete); // 326
    assert_eq!(c.reviews_expire_time, 100); // 331
    assert_eq!(c.pendings_expire_time, 30); // 336
    assert_eq!(c.max_days, 2); // 340
    assert_eq!(c.unique_joins, 3); // 344
    assert_eq!(c.joins, 5); // 348
    assert_eq!(c.min_supporters, 3); // 353
    assert_eq!(c.min_supporters_joins, 1); // 358
    assert_eq!(c.notify_days, 1); // 362
    assert_eq!(c.support_days, 1); // 366
    assert_eq!(c.reviewer_id, 1); // 370
    assert!(c.log_to_admin_console); // 375
    // 378 names gnuworld6.undernet.org; no default here, so OPLIST is inert unless set (spec decision 5).
    assert_eq!(c.chanfix_servername, None);
    assert_eq!(c.update_interval, secs(180)); // 69
    assert_eq!(c.connection_check_frequency, secs(10)); // 148
    assert_eq!(c.cache_interval, secs(3600)); // 129
    assert_eq!(c.max_fingerprints, 10); // 382
    assert_eq!(c.sasl_timeout, secs(30)); // 385
}

/// The four switches are off by default, as in GNUWorld's build (cservice_config.h; `enable_totp = 0`, example 265).
#[test]
fn every_switch_defaults_off() {
    let c = parse("").unwrap();
    assert!(!c.enable_totp);
    assert!(!c.allow_hello);
    assert!(!c.allow_set_maxlogins);
    assert!(!c.allow_irc_totp);
    assert_eq!(c.totp_qr_url, None);
    let on = parse(
        "enable_totp = true\nallow_hello = true\nallow_set_maxlogins = true\nallow_irc_totp = true",
    )
    .unwrap();
    assert!(on.enable_totp && on.allow_hello && on.allow_set_maxlogins && on.allow_irc_totp);
}

/// Every key of a feature not ported (and every key nothing reads) is refused, naming it.
#[test]
fn unported_keys_are_refused_naming_them() {
    for key in [
        "w_server",
        "w_nick",
        "loc_message",
        "note_duration",
        "note_limit",
        "admin_logfile",
        "command_logfile",
    ] {
        let msg = config_error(&format!("{key} = \"x\""));
        assert!(msg.starts_with(&format!("{key}: not supported")), "{msg}");
    }
    for (key, _) in REFUSED {
        let msg = config_error(&format!("{key} = 1"));
        assert!(msg.starts_with(&format!("{key}: ")), "{msg}");
    }
    // A key GNUWorld never had is refused as unknown.
    assert!(config_error("motd_file = \"x\"").contains("motd_file"));
}

/// `max_notes` (cservice_confvars.h 54, example 109): 7 by default, and 0 read as 7 (cservice.cc 6976-6977); the
/// trim of the offline notices reads it (6605-6612).
#[test]
fn max_notes_defaults_to_seven_and_zero_means_seven() {
    assert_eq!(parse("").unwrap().max_notes, 7);
    assert_eq!(parse("max_notes = 3").unwrap().max_notes, 3);
    assert_eq!(parse("max_notes = 0").unwrap().max_notes, 7);
    assert!(config_error("max_notes = \"x\"").contains("max_notes"));
}

/// cservice.cc 6973-6974 and 6987-6988: `min_supporters` at most `required_supporters`; a day at least a second.
#[test]
fn gnuworlds_clamps_apply() {
    let c = parse("min_supporters = 9\nrequired_supporters = 4\nday_seconds = \"0\"").unwrap();
    assert_eq!(c.min_supporters, 4);
    assert_eq!(c.day_seconds, secs(1));
}

#[test]
fn durations_are_strings_and_bad_values_name_their_key() {
    assert_eq!(
        parse("flood_duration = \"1m\"").unwrap().flood_duration,
        secs(60)
    );
    assert!(config_error("flood_duration = \"soon\"").starts_with("flood_duration: "));
    assert!(config_error("flood_duration = 30").contains("flood_duration"));
    assert!(config_error("nick = \"1x\"").starts_with("nick: "));
    assert!(config_error("umodes = \"+z\"").starts_with("umodes: "));
    assert!(config_error("relay_channel = \"nochan\"").starts_with("relay_channel: "));
    assert_eq!(
        parse("chanfix_servername = \"chanfix.undernet.org\"")
            .unwrap()
            .chanfix_servername
            .as_deref(),
        Some("chanfix.undernet.org")
    );
}

#[test]
fn the_presence_is_the_pseudo_user_in_no_channel() {
    let c = parse("nick = \"X2\"").unwrap();
    assert!(matches!(
        c.presence(),
        Presence::Pseudo { nick, ident, channels, .. }
            if nick == "X2" && ident == "cservice" && channels.is_empty()
    ));
}

/// `examples/modules/cservice.toml` parses, to the defaults: every value it writes is the default.
#[test]
fn the_example_file_is_the_defaults() {
    let example = include_str!("../../../../examples/modules/cservice.toml");
    assert_eq!(parse(example).unwrap(), parse("").unwrap());
    // With the commented chanfix_servername turned on it still parses; an empty one is none.
    let on = example.replace("# chanfix_servername", "chanfix_servername");
    assert_eq!(
        parse(&on).unwrap().chanfix_servername.as_deref(),
        Some("gnuworld6.undernet.org")
    );
    // So does the commented totp_qr_url, GNUWorld's URL (SETCommand.cc 384-385).
    let qr = example.replace("# totp_qr_url", "totp_qr_url");
    assert_eq!(
        parse(&qr).unwrap().totp_qr_url.as_deref(),
        Some("https://cservice.undernet.org/genqr.php?code=%s&name=UnderNet")
    );
    assert_eq!(
        parse("chanfix_servername = \"\"")
            .unwrap()
            .chanfix_servername,
        None
    );
}

/// V3: `allow_set_totp` is renamed `allow_irc_totp` with no alias, so the old key is an unknown key.
#[test]
fn allow_set_totp_is_an_unknown_key() {
    let e = config_error("allow_set_totp = true");
    assert!(e.contains("allow_set_totp"), "{e}");
    assert!(e.contains("unknown field"), "{e}");
}

/// V3: `totp_qr_url` (SETCommand.cc 384-385's URL) holds exactly one `%s` and no other `%`; `""` is unset.
#[test]
fn totp_qr_url_needs_one_percent_s() {
    let url = "https://cservice.undernet.org/genqr.php?code=%s&name=UnderNet";
    assert_eq!(
        parse(&format!("totp_qr_url = \"{url}\""))
            .unwrap()
            .totp_qr_url
            .as_deref(),
        Some(url)
    );
    assert_eq!(parse("totp_qr_url = \"\"").unwrap().totp_qr_url, None);
    for bad in [
        "https://example.test/qr",
        "https://example.test/qr?a=%s&b=%s",
        "https://example.test/qr?a=%d",
        "https://example.test/qr?a=%s&b=%d",
        "https://example.test/qr?a=%s&b=100%",
    ] {
        let e = config_error(&format!("totp_qr_url = \"{bad}\""));
        assert!(e.starts_with("totp_qr_url: "), "{bad}: {e}");
    }
}

/// V3: with `allow_irc_totp` on and `enable_totp` off, the load logs one WARN that SET TOTP is not available; with
/// both on, or `allow_irc_totp` off, none.
#[tokio::test]
async fn the_irc_totp_switch_warns_without_enable_totp() {
    use crate::testkit::{logged, module};
    let warning = "allow_irc_totp is on but enable_totp is off: SET TOTP is not available";
    for (config, warns) in [
        ("allow_irc_totp = true", true),
        ("allow_irc_totp = true\nenable_totp = true", false),
        ("", false),
        ("enable_totp = true", false),
    ] {
        assert_eq!(
            parse(config).unwrap().irc_totp_warning(),
            warns.then_some(warning),
            "{config}"
        );
        let (mut m, ctx, _log, _net) = module(config);
        let _ = logged();
        m.loaded(&ctx, 1_700_000_000_000);
        let n = logged().iter().filter(|(_, t)| t == warning).count();
        assert_eq!(n, usize::from(warns), "{config}");
    }
}
