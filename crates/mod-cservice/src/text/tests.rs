//! The text helpers against GNUWorld's formats.

use super::*;

/// libgnuworld/misc.cc 521-537: 0 is `Never`; one day is singular, two plural, 0 days plural; the fields are padded to
/// two places; a time in the future gives C's negative fields.
#[test]
fn pretty_duration_is_gnuworlds() {
    let now = 1_000_000;
    assert_eq!(pretty_duration(0, now), "Never");
    assert_eq!(pretty_duration(now - 86_400, now), "1 day, 00:00:00");
    assert_eq!(
        pretty_duration(now - 2 * 86_400 - 3_723, now),
        "2 days, 01:02:03"
    );
    assert_eq!(pretty_duration(now - 59, now), "0 days, 00:00:59");
    assert_eq!(pretty_duration(now + 3_725, now), "0 days, -1:-2:-5");
    assert_eq!(pretty_duration(now + 86_400 + 5, now), "-1 days, 00:00:-5");
}

/// C's `ctime` in UTC without the newline (cservice.cc 5928-5930).
#[test]
fn ctime_is_cs_ctime() {
    assert_eq!(ctime(0), "Thu Jan  1 00:00:00 1970");
    assert_eq!(ctime(1_797_338_096), "Tue Dec 15 12:34:56 2026");
    assert_eq!(ctime(951_782_400), "Tue Feb 29 00:00:00 2000");
    assert_eq!(ctime(-5), "Thu Jan  1 00:00:00 1970");
}

/// libgnuworld/match.cc: wildcards, ircu's case folding (`[\]^` and `{|}~` are one; rustworld_util's `glob_match`
/// folds the same classes), `\` escaping only `*` and `?`, empty never matches, a name never matches an address,
/// two addresses part by part, and IP blocks.
#[test]
fn gnuworld_match_cases() {
    assert!(gnuworld_match("*", "alice"));
    assert!(gnuworld_match("AL?CE", "alice"));
    assert!(gnuworld_match("a*e", "alice"));
    assert!(!gnuworld_match("a*x", "alice"));
    assert!(gnuworld_match("x[y]\\^", "X{Y}|~"));
    assert!(gnuworld_match("x{y}|~", "X[Y]\\^"));
    // `\` escapes `*` and `?` only; before another character it is itself (GNUWorld) where `glob_match` drops it.
    assert!(gnuworld_match("a\\*", "a*"));
    assert!(!gnuworld_match("a\\*", "ab"));
    assert!(gnuworld_match("a\\b", "a\\b"));
    assert!(gnuworld_match("a\\b", "a|b"));
    assert!(!gnuworld_match("a\\b", "ab"));
    assert!(rustworld_util::mask::glob_match("a\\b", "ab"));
    // Latin-1 capitals fold, `×` does not.
    assert!(gnuworld_match("\u{c9}", "\u{e9}"));
    assert!(!gnuworld_match("\u{d7}", "\u{f7}"));
    assert!(!gnuworld_match("", "alice"));
    assert!(!gnuworld_match("*", ""));
    assert!(!gnuworld_match("*@*", "alice"));
    assert!(gnuworld_match("*!*@*.example", "n!u@h.example"));
    assert!(!gnuworld_match("*!x@*", "n!u@h"));
    assert!(gnuworld_match("10.0.0.0/8", "10.1.2.3"));
    assert!(!gnuworld_match("10.0.0.0/8", "11.1.2.3"));
}

/// src/Channel.cc 467-526: GNUWorld's letter order, the key in clear with a space after it, the limit last with
/// none, and `"+ "` for no mode.
#[test]
fn the_mode_string_is_gnuworlds() {
    let mut m = ChannelModes::default();
    assert_eq!(mode_string(&m), "+ ");
    m.topic_ops = true;
    m.no_external = true;
    assert_eq!(mode_string(&m), "+tn ");
    m.secret = true;
    m.private = true;
    m.moderated = true;
    m.invite_only = true;
    m.reg_only = true;
    m.registered = true;
    m.del_joins = true;
    m.no_colour = true;
    m.no_ctcp = true;
    m.no_part_msgs = true;
    m.moderate_noreg = true;
    m.tls_only = true;
    assert_eq!(mode_string(&m), "+tnspmirRDcCuMZ ");
    let mut k = ChannelModes {
        key: Some("sesame".into()),
        ..ChannelModes::default()
    };
    assert_eq!(mode_string(&k), "+k sesame ");
    k.limit = Some(10);
    assert_eq!(mode_string(&k), "+kl sesame 10");
    k.key = None;
    assert_eq!(mode_string(&k), "+l 10");
}

/// libgnuworld/match.cc 59-75 (`match(mask, iClient)`): the nick and the ident as Nemesi's `match`, then the host
/// against the real host, the shown host or the IP (a block holds the IP); a mask without `@` never matches, and an
/// address split the wrong way leaves an empty part that matches nothing but an empty mask part.
#[test]
fn the_client_match_is_gnuworlds() {
    let hosts = ["real.example", "acct.users.undernet.org", "192.0.2.7"];
    let m = |mask: &str| match_client(mask, "Nick", "~id", &hosts);
    assert!(m("*!*@*"));
    assert!(m("nick!~id@REAL.example"));
    assert!(m("n?ck!*@*.users.undernet.org"));
    assert!(m("*!*@192.0.2.7"));
    assert!(m("*!*@192.0.2.0/24"));
    assert!(!m("*!*@192.0.3.0/24"));
    assert!(!m("other!*@*"));
    assert!(!m("*!ident@*"));
    assert!(!m("*!*@elsewhere"));
    assert!(!m("nick"));
    assert!(!m("*@*"));
    assert!(!m("a!b!c@*"));
}

/// `validUserMask` (libgnuworld/misc.cc 300-321): exactly two pieces around `@` and two around `!` before it (empty
/// pieces dropped, as `StringTokenizer` drops them), a host of at most 255 characters.
#[test]
fn the_user_mask_check_is_gnuworlds() {
    assert!(valid_user_mask("*!*@*"));
    assert!(valid_user_mask("nick!user@host.example"));
    assert!(valid_user_mask("a!b@@c"));
    assert!(!valid_user_mask("nick"));
    assert!(!valid_user_mask("*@host"));
    assert!(!valid_user_mask("a!b!c@host"));
    assert!(!valid_user_mask("a!b@c@d"));
    assert!(!valid_user_mask("!b@c"));
    assert!(valid_user_mask(&format!("*!*@{}", "h".repeat(255))));
    assert!(!valid_user_mask(&format!("*!*@{}", "h".repeat(256))));
}

/// `validCIDRLength` (libgnuworld/misc.cc 323-333) over `ipmask_parse` (include/Numeric.h 437-592): a host that does
/// not parse passes; one that does is refused for 1 to 31 bits. An IPv4 block counts 96 more bits, so only an IPv6
/// block (or IPv6 glob) can be refused.
#[test]
fn the_cidr_length_check_is_gnuworlds() {
    assert!(valid_cidr_length("*!*@host.example"));
    assert!(valid_cidr_length("*!*@*"));
    assert!(valid_cidr_length("*!*@10.0.0.0/8"));
    assert!(valid_cidr_length("*!*@10.0.0.0/0"));
    assert!(valid_cidr_length("*!*@10.*"));
    assert!(valid_cidr_length("*!*@192.0.2.1"));
    assert!(valid_cidr_length("*!*@2001:db8::/32"));
    assert!(valid_cidr_length("*!*@2001:db8::/0"));
    assert!(!valid_cidr_length("*!*@2001:db8::/31"));
    assert!(!valid_cidr_length("*!*@2001::/1"));
    assert!(valid_cidr_length("*!*@2001:db8:*"));
    assert!(!valid_cidr_length("*!*@2001:*"));
    assert!(valid_cidr_length("*!*@2001:db8*"));
    assert!(!valid_cidr_length("*!*@2001:0*"));
    assert!(valid_cidr_length("*!*@2001:db8:1*"));
    assert!(valid_cidr_length("nomask"));
}

/// `IsNumeric` (libgnuworld/misc.cc 185-192): every character a digit; the empty string is numeric.
#[test]
fn the_numeric_check_is_gnuworlds() {
    assert!(is_numeric("12"));
    assert!(is_numeric(""));
    assert!(!is_numeric("1a"));
    assert!(!is_numeric("-1"));
}

/// `IsTimeSpec` (libgnuworld/misc.cc 198-219): a digit first, then digits and at most one of `smhd` in any case,
/// anywhere after it; the empty string passes (the loop never runs).
#[test]
fn the_time_spec_check_is_gnuworlds() {
    for yes in ["3d", "90", "1h30", "0", "10M", "1S", "12h", ""] {
        assert!(is_time_spec(yes), "{yes}");
    }
    for no in ["5x", "d5", "1h3m", "-1", " 1", "1 ", "1dd", "é1"] {
        assert!(!is_time_spec(no), "{no}");
    }
}

/// `extractTime` (libgnuworld/misc.cc 225-249): the unit only from the last character (`d`, `h`, `m`, `s` in any
/// case), else `default_units` (0 meaning 1); the rest through `atoi`. `1h30` is `atoi("1h30")` = 1 in minutes. The
/// product is C's `unsigned int`, never negative.
#[test]
fn extract_time_is_gnuworlds() {
    for (spec, units, seconds) in [
        ("3d", 60, 259_200),
        ("90", 60, 5_400),
        ("1h30", 60, 60),
        ("0", 60, 0),
        ("10M", 60, 600),
        ("2H", 60, 7_200),
        ("45s", 60, 45),
        ("7", 0, 7),
        ("7", 1, 7),
        ("5x", 60, 300),
        ("d5", 60, 0),
        ("400d", 60, 34_560_000),
        ("", 60, 0),
        ("5000000000", 1, 705_032_704),
        ("4294967296d", 1, 0),
        ("3000000000", 2, 1_705_032_704),
    ] {
        assert_eq!(extract_time(spec, units), seconds, "{spec} {units}");
    }
}
