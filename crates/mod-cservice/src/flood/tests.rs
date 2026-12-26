//! Flood points, output flood and ignores, against cservice.cc 503-760 and 2236-2263.

use super::*;

const LIMITS: Limits = Limits {
    input_flood: 30,
    output_flood: 20480,
    flood_duration: 30,
};

fn alice() -> Sender<'static> {
    Sender {
        session: SessionId(1),
        nick_user_host: "alice!~al@host.example",
        ip: Some("192.0.2.1"),
        admin_level: 0,
    }
}

fn bob() -> Sender<'static> {
    Sender {
        session: SessionId(2),
        nick_user_host: "bob!bob@other.example",
        ip: Some("192.0.2.1"),
        admin_level: 0,
    }
}

#[test]
fn ban_masks_are_create_ban_mask() {
    assert_eq!(ban_mask("alice!~al@host.example"), "*!~*@host.example");
    assert_eq!(ban_mask("bob!bob@1.2.3.4"), "*!bob@1.2.3.4");
    assert_eq!(
        ban_mask("v6!v6@2001:db8:1:2:3:4:5:6"),
        "*!v6@2001:db8:1:2::/64"
    );
}

#[test]
fn ipv6_points_are_kept_per_64() {
    assert_eq!(ip_key("2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::/64");
    assert_eq!(ip_key("192.0.2.1"), "192.0.2.1");
    let mut f = Flood::default();
    f.charge(SessionId(1), Some("2001:db8:1:2::1"), 4, 0);
    assert_eq!(f.ip_points("2001:db8:1:2::ffff"), 4);
}

/// The first message opens the window (580-589); points within it are charged and do not trip until a message finds
/// the client above `input_flood` (591): the message that went above it still runs.
#[test]
fn a_client_over_input_flood_is_ignored_with_gnuworlds_notice() {
    let mut f = Flood::default();
    let a = alice();
    assert_eq!(f.has_flooded(&a, "HELP", LIMITS, 1000, 1000), None);
    f.charge(a.session, a.ip, 30, 0);
    // 30 is not above 30.
    assert_eq!(f.has_flooded(&a, "HELP", LIMITS, 1001, 1001), None);
    f.charge(a.session, a.ip, 4, 0);
    let trip = f
        .has_flooded(&a, "HELP me now", LIMITS, 1002, 1002)
        .unwrap();
    assert_eq!(
        trip.notice,
        "Flood me will you? I'm not going to listen to you anymore."
    );
    assert_eq!(trip.log, "MSG-FLOOD from alice!~al@host.example (HELP me)");
    // 604-606: points cleared, the window restarted; the mask ignored for an hour of database time (620).
    let data = f.client(a.session);
    assert_eq!(
        (data.points, data.window_start, data.ignored),
        (0, 1002, true)
    );
    assert_eq!(
        f.ignores().get("*!~*@host.example"),
        Some(&Ignore {
            expires: 1002 + 3600,
            session: a.session
        })
    );
    assert!(f.is_ignored(a.session, a.nick_user_host));
    // Another client matching the mask is dropped too (GNUWorld's SILENCE).
    assert!(f.is_ignored(SessionId(9), "alice2!~x@host.example"));
    assert!(!f.is_ignored(bob().session, bob().nick_user_host));
}

/// The ignore is lifted by the expiry timer once it has ended (2240), not before; the client is let through after.
#[test]
fn the_ignore_is_lifted_by_the_expiry_after_an_hour() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, a.ip, 31, 0);
    assert!(f.has_flooded(&a, "X", LIMITS, 1, 1).is_some());
    f.expire(3601);
    assert!(f.is_ignored(a.session, a.nick_user_host));
    f.expire(3602);
    assert!(!f.is_ignored(a.session, a.nick_user_host));
    assert!(f.ignores().is_empty());
    // A new window from the next message.
    assert_eq!(f.has_flooded(&a, "X", LIMITS, 4000, 4000), None);
    assert_eq!(f.client(a.session).points, 0);
}

/// Points left over expire with the window (580): `flood_duration` after its start, the points, the output and the
/// IP's points are cleared.
#[test]
fn the_window_resets_after_flood_duration() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 100, 100);
    f.charge(a.session, a.ip, 31, 0);
    f.sent(a.session, 500);
    assert_eq!(f.has_flooded(&a, "X", LIMITS, 130, 130), None);
    let data = f.client(a.session);
    assert_eq!((data.points, data.output, data.window_start), (0, 0, 130));
    assert_eq!(f.ip_points(a.ip.unwrap()), 0);
}

/// Above five times `input_flood` on one IP (640), any client of that IP is ignored, with GNUWorld's other notice.
#[test]
fn per_ip_flood_ignores_the_clients_friends() {
    let mut f = Flood::default();
    let (a, b) = (alice(), bob());
    f.has_flooded(&b, "X", LIMITS, 10, 10);
    for _ in 0..6 {
        f.has_flooded(&a, "X", LIMITS, 10, 10);
        f.charge(a.session, a.ip, 26, 0);
        // Alice is reset by her own trips; keep her under her own limit.
        f.clients.get_mut(&a.session).unwrap().points = 0;
    }
    assert_eq!(f.ip_points(a.ip.unwrap()), 156);
    let trip = f.has_flooded(&b, "PRIVMSG", LIMITS, 11, 11).unwrap();
    assert_eq!(
        trip.notice,
        "Flood me will you? I'm not going to listen to you or your friends anymore."
    );
    assert_eq!(trip.log, "IP-FLOOD from bob!bob@other.example (PRIVMSG)");
    assert!(f.is_ignored(b.session, b.nick_user_host));
    assert!(f.ignores().contains_key("*!bob@other.example"));
}

/// Output flood by bytes (698): above `output_flood` bytes sent in the window, the client is ignored.
#[test]
fn output_flood_by_bytes() {
    let mut f = Flood::default();
    let a = alice();
    assert_eq!(f.has_output_flooded(&a, LIMITS, 50, 50), None);
    f.sent(a.session, 20480);
    assert_eq!(f.has_output_flooded(&a, LIMITS, 51, 51), None);
    f.sent(a.session, 1);
    let trip = f.has_output_flooded(&a, LIMITS, 52, 52).unwrap();
    assert_eq!(
        trip.notice,
        "I think I've sent you a little too much data, I'm going to ignore you for a while."
    );
    assert_eq!(trip.log, "OUTPUT-FLOOD from alice!~al@host.example");
    assert_eq!(f.client(a.session).output, 0);
    assert!(f.client(a.session).ignored);
}

/// An admin is never ignored (595-598, 707-710).
#[test]
fn an_admin_is_exempt() {
    let mut f = Flood::default();
    let admin = Sender {
        admin_level: 800,
        ..alice()
    };
    f.has_flooded(&admin, "X", LIMITS, 0, 0);
    f.charge(admin.session, admin.ip, 100, 0);
    f.sent(admin.session, 100_000);
    assert_eq!(f.has_flooded(&admin, "X", LIMITS, 1, 1), None);
    assert_eq!(f.has_output_flooded(&admin, LIMITS, 1, 1), None);
    assert!(!f.client(admin.session).ignored);
}

/// A second trip on the same mask keeps the first ignore's end (`std::map::insert`).
#[test]
fn an_existing_ignore_keeps_its_end() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, a.ip, 31, 0);
    f.has_flooded(&a, "X", LIMITS, 1, 1).unwrap();
    f.charge(a.session, a.ip, 31, 0);
    f.has_flooded(&a, "X", LIMITS, 2, 2).unwrap();
    assert_eq!(f.ignores()["*!~*@host.example"].expires, 3601);
}

/// An IPv6 ignore mask is a /64 block: a client of that /64 matches it (ircu's SILENCE does); globs as before.
#[test]
fn ignore_masks_match_ipv6_blocks() {
    assert!(mask_matches(
        "*!v6@2001:db8:1:2::/64",
        "x!v6@2001:db8:1:2:3:4:5:6"
    ));
    assert!(!mask_matches(
        "*!v6@2001:db8:1:2::/64",
        "x!v6@2001:db8:1:3::1"
    ));
    assert!(!mask_matches(
        "*!v6@2001:db8:1:2::/64",
        "x!other@2001:db8:1:2::1"
    ));
    assert!(mask_matches("*!~*@host.example", "alice!~al@host.example"));
    assert!(!mask_matches("*!~*@host.example", "alice!al@host.example"));
    let mut f = Flood::default();
    let v6 = Sender {
        session: SessionId(5),
        nick_user_host: "v6!v6@2001:db8:1:2:3:4:5:6",
        ip: Some("2001:db8:1:2:3:4:5:6"),
        admin_level: 0,
    };
    f.has_flooded(&v6, "X", LIMITS, 0, 0);
    f.charge(v6.session, v6.ip, 31, 0);
    f.has_flooded(&v6, "X", LIMITS, 1, 1).unwrap();
    assert!(f.is_ignored(SessionId(6), "w!v6@2001:db8:1:2::99"));
}

/// The IP points of an address charged `flood_duration` or more ago are dropped; newer ones are kept.
#[test]
fn stale_ip_points_are_pruned() {
    let mut f = Flood::default();
    f.charge(SessionId(1), Some("192.0.2.1"), 4, 100);
    f.charge(SessionId(2), Some("192.0.2.2"), 4, 120);
    f.prune_ip_points(130, 30);
    assert_eq!(f.ip_points("192.0.2.1"), 0);
    assert_eq!(f.ip_points("192.0.2.2"), 4);
    f.charge(SessionId(3), None, 4, 130);
    assert_eq!(f.client(SessionId(3)).points, 4);
}

/// P13 (the user's decision of 2026-12-26): when an ignore expires, every client ignored by its mask is freed, not
/// only the one it was set for (GNUWorld clears that one's flag alone, 2251-2254).
#[test]
fn every_client_ignored_by_an_expired_mask_is_freed() {
    let mut f = Flood::default();
    let a = alice();
    let a2 = Sender {
        session: SessionId(9),
        nick_user_host: "alice2!~x@host.example",
        ..alice()
    };
    for s in [&a, &a2] {
        f.has_flooded(s, "X", LIMITS, 0, 0);
        f.charge(s.session, None, 31, 0);
        f.has_flooded(s, "X", LIMITS, 1, 1).unwrap();
    }
    assert_eq!(f.ignores().len(), 1, "one mask");
    f.expire(3602);
    assert!(!f.client(a.session).ignored);
    assert!(!f.client(a2.session).ignored);
    assert!(!f.is_ignored(a2.session, a2.nick_user_host));
    assert!(f.ignored_by.is_empty());
}

/// P13: a client also ignored by another mask still live stays ignored when the first expires, and is freed when
/// the last one does.
#[test]
fn a_client_another_live_ignore_covers_stays_ignored() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, None, 31, 0);
    f.has_flooded(&a, "X", LIMITS, 1, 1).unwrap();
    // The same client, now known by another host, ignored again later under its new mask.
    let hidden = Sender {
        nick_user_host: "alice!~al@alice.users.undernet.org",
        ..a
    };
    f.charge(a.session, None, 31, 2);
    f.has_flooded(&hidden, "X", LIMITS, 3, 100).unwrap();
    assert_eq!(f.ignores().len(), 2);
    f.expire(3602);
    assert_eq!(f.ignores().len(), 1);
    assert!(
        f.client(a.session).ignored,
        "the later ignore still covers it"
    );
    f.expire(3702);
    assert!(!f.client(a.session).ignored);
    assert!(f.ignores().is_empty());
}

/// The masks a client was ignored by go with it when it leaves.
#[test]
fn the_ignoring_masks_go_with_the_client() {
    let mut f = Flood::default();
    let a = alice();
    let b = Sender {
        session: SessionId(2),
        ..alice()
    };
    for s in [&a, &b] {
        f.has_flooded(s, "X", LIMITS, 0, 0);
        f.charge(s.session, None, 31, 0);
        f.has_flooded(s, "X", LIMITS, 1, 1).unwrap();
    }
    f.forget(a.session);
    f.retain_sessions(|s| *s != b.session);
    assert!(f.ignored_by.is_empty());
}

/// R9: the relay line of a flood names only the command word of LOGIN, NEWPASS and SUSPENDME (GNUWorld's comment,
/// cservice.cc 626-633, would carry the password's first word); other commands keep GNUWorld's two words.
#[test]
fn the_flood_comment_of_a_secret_command_is_its_word_alone() {
    assert_eq!(comment("SUSPENDME secret"), "SUSPENDME");
    assert_eq!(comment("newpass my secret phrase"), "newpass");
    assert_eq!(comment("login alice secret"), "login");
    assert_eq!(comment("ACCESS #chan bob"), "ACCESS #chan");
    assert_eq!(comment("PRIVMSG"), "PRIVMSG");
    let mut f = Flood::default();
    let limits = Limits {
        input_flood: 10,
        output_flood: 1000,
        flood_duration: 30,
    };
    let s = alice();
    f.has_flooded(&s, "SUSPENDME secret", limits, 100, 100);
    f.charge(s.session, s.ip, 15, 100);
    let trip = f
        .has_flooded(&s, "SUSPENDME secret", limits, 101, 101)
        .unwrap();
    assert!(!trip.log.contains("secret"), "{}", trip.log);
    assert!(trip.log.ends_with("(SUSPENDME)"), "{}", trip.log);
}

/// The login fields of a client are dropped with its flood fields when it leaves.
#[test]
fn the_login_fields_go_with_the_client() {
    let mut f = Flood::default();
    f.auth_mut(alice().session).failed_logins = 3;
    f.auth_mut(alice().session).ipr_ts = 7;
    assert_eq!(f.auth(alice().session).failed_logins, 3);
    f.forget(alice().session);
    assert_eq!(f.auth(alice().session), SessionAuth::default());
}

/// L7: after a `Resync`, the fields of sessions the snapshot no longer has are dropped.
#[test]
fn fields_of_vanished_sessions_are_dropped() {
    let mut f = Flood::default();
    f.charge(alice().session, None, 3, 100);
    f.charge(bob().session, None, 3, 100);
    f.auth_mut(bob().session).failed_logins = 2;
    f.retain_sessions(|s| *s == alice().session);
    assert_eq!(f.client(alice().session).points, 3);
    assert_eq!(f.client(bob().session), ClientData::default());
    assert_eq!(f.auth(bob().session), SessionAuth::default());
}

/// P3 withdrawn: each trip names the mask GNUWorld SILENCEs (`createBanMask`, 616-618, 645-647, 740-742), an IPv6
/// host by its /64.
#[test]
fn a_trip_names_the_mask_to_silence() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, a.ip, 31, 0);
    assert_eq!(
        f.has_flooded(&a, "X", LIMITS, 1, 1).unwrap().mask,
        "*!~*@host.example"
    );
    let v6 = Sender {
        session: SessionId(5),
        nick_user_host: "v6!v6@2001:db8:1:2:3:4:5:6",
        ip: Some("2001:db8:1:2:3:4:5:6"),
        admin_level: 0,
    };
    f.has_output_flooded(&v6, LIMITS, 0, 0);
    f.sent(v6.session, 20481);
    assert_eq!(
        f.has_output_flooded(&v6, LIMITS, 1, 1).unwrap().mask,
        "*!v6@2001:db8:1:2::/64"
    );
    // The IP rule's trip too (645-647).
    let b = bob();
    f.has_flooded(&b, "X", LIMITS, 0, 0);
    f.charge(a.session, a.ip, 120, 0);
    assert_eq!(
        f.has_flooded(&b, "X", LIMITS, 1, 1).unwrap().mask,
        "*!bob@other.example"
    );
}

/// `expireSilence` UnSilences each mask it lifts (2243-2244): the expiry gives them.
#[test]
fn the_expiry_gives_the_masks_it_lifts() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, a.ip, 31, 0);
    f.has_flooded(&a, "X", LIMITS, 1, 1).unwrap();
    assert!(f.expire(3601).is_empty());
    assert_eq!(f.expire(3602), ["*!~*@host.example"]);
    assert!(f.expire(3603).is_empty());
}

/// After a restart or a `Resync` X's SILENCE list on the network is made the ignores' masks: an entry no ignore has
/// goes, an ignore's mask the list lacks is added. An addition an entry already covers is no change, so none is
/// asked for.
#[test]
fn the_silence_list_is_reconciled_with_the_ignores() {
    let mut f = Flood::default();
    let a = alice();
    f.has_flooded(&a, "X", LIMITS, 0, 0);
    f.charge(a.session, None, 31, 0);
    f.has_flooded(&a, "X", LIMITS, 1, 1).unwrap();
    let b = bob();
    f.has_flooded(&b, "X", LIMITS, 0, 0);
    f.charge(b.session, None, 31, 0);
    f.has_flooded(&b, "X", LIMITS, 1, 1).unwrap();
    let list = [
        "*!*@stale.example".to_owned(),
        "*!bob@other.example".to_owned(),
    ];
    let (removals, additions) = f.silence_changes(&list);
    assert_eq!(removals, ["*!*@stale.example"]);
    assert_eq!(additions, ["*!~*@host.example"]);
    // In step: nothing to do.
    let list = [
        "*!~*@host.example".to_owned(),
        "*!bob@other.example".to_owned(),
    ];
    assert_eq!(f.silence_changes(&list), (vec![], vec![]));
    // A wider entry covers alice's mask, and is not an ignore's: it goes, and alice's is added.
    let list = ["*!*@*.example".to_owned()];
    let (removals, additions) = f.silence_changes(&list);
    assert_eq!(removals, ["*!*@*.example"]);
    assert_eq!(additions, ["*!bob@other.example", "*!~*@host.example"]);
    // Two ignores, one covering the other: the list holds the wider one only (ircu's `apply_ban`), which is in step.
    f.ignores.insert(
        "*!*@host.example".to_owned(),
        Ignore {
            expires: 3601,
            session: a.session,
        },
    );
    let list = [
        "*!*@host.example".to_owned(),
        "*!bob@other.example".to_owned(),
    ];
    assert_eq!(f.silence_changes(&list), (vec![], vec![]));
}
