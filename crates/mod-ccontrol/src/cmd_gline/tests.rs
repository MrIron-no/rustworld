//! Tests of the G-line commands, run against a module on a test database.

use rustworld_core::{GlineInfo, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, SessionId, Source, State};

use super::*;
use crate::commands::tests::Fixture;
use crate::store::{NewGline, OperPatch};

/// The member's server name (`CtxParts::for_test`).
const MEMBER: &str = "test.member";
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Opers of the service: `alice` (session 1, CODER), `bob` (session 2, ADMIN); both are IRC operators. Session
/// 10 `victim` (`~vic`, 10.9.9.9, realname "spam bot"), session 11 `admin` (`root`, 2001:db8:1:2::5), session 12
/// `carl` (an IRC operator at 10.77.0.1), 300 `drone` users at 10.20.x.y, and `#bad` with victim and admin in it.
fn net() -> State {
    let mut b = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .account(2, "bob", 2, 0)
        .oper(2, "opers")
        .user(10, "victim", "~vic", "v.example", "10.9.9.9")
        .user(11, "admin", "root", "r.example", "2001:db8:1:2::5")
        .user(12, "carl", "carl", "c.example", "10.77.0.1")
        .oper(12, "opers")
        .member("#bad", 10, false, false)
        .member("#bad", 11, false, false);
    for i in 0..300u128 {
        b = b.user(
            1000 + i,
            &format!("drone{i}"),
            "drone",
            "d.example",
            &format!("10.20.{}.{}", i / 200, i % 200 + 1),
        );
    }
    let mut state = b.build();
    state.users.get_mut(&SessionId(10)).unwrap().realname = "spam bot".to_owned();
    state
}

/// The shared [`Fixture`] on [`net`], with `bob` made an ADMIN who gets NOTICEs. Its host confirms every action
/// unless the test sets another policy.
async fn fixture(test: &str) -> Option<Fixture> {
    let mut f = Fixture::new(test).await?.with_net(net());
    let patch = OperPatch {
        level: Some(Level::Admin.as_i16()),
        use_notice: Some(true),
        ..OperPatch::default()
    };
    f.store_mut()
        .update_oper("bob", &patch, "test", 0)
        .await
        .unwrap();
    Some(f)
}

/// Runs `text` from session `from`; returns the reply lines.
async fn run(f: &mut Fixture, from: u128, text: &str) -> Vec<String> {
    f.notices(from, text).await
}

/// The actions (other than replies) the host was sent since the last call.
fn actions(f: &mut Fixture) -> Vec<Action> {
    f.sent().0
}

async fn row(f: &Fixture, mask: &str) -> Option<GlineRecord> {
    f.store().gline(mask).await.unwrap()
}

/// A host policy refusing every G-line action and confirming the rest.
fn refuse_glines(a: &Action) -> Outcome {
    match a {
        Action::Gline { .. } | Action::GlineRemove { .. } => {
            Outcome::Refused("gline: not allowed here".to_owned())
        }
        _ => Outcome::Confirmed,
    }
}

/// The parts of a submitted `Action::Gline`: (mask, reason, expire_ms, lifetime_ms, active), the reason without the
/// ` - ID: <tracking id>` it must end with.
fn gline_parts(a: &Action) -> (String, String, u64, Option<u64>, Option<bool>) {
    match a {
        Action::Gline {
            source,
            mask,
            reason,
            expire_ms,
            lifetime_ms,
            active,
        } => {
            assert_eq!(*source, Source::Server);
            let (reason, id) = reason
                .rsplit_once(" - ID: ")
                .unwrap_or_else(|| panic!("no tracking id in {reason:?}"));
            assert!(id.starts_with('U'), "{id}");
            (
                mask.clone(),
                reason.to_owned(),
                *expire_ms,
                *lifetime_ms,
                *active,
            )
        }
        other => panic!("not a G-line: {other:?}"),
    }
}

/// Asserts that `expire_ms` lies `len_ms` after a time between `before` and now.
fn assert_expiry(expire_ms: u64, before: i64, len_ms: i64) {
    let expire = i64::try_from(expire_ms).unwrap();
    assert!(
        expire >= before + len_ms && expire <= now_ms() + len_ms,
        "{expire} not {len_ms} after {before}"
    );
}

fn refused(line: &str) -> Vec<String> {
    vec![line.to_owned(), crate::gline::FIX_ALL.to_owned()]
}

#[tokio::test]
async fn gline_on_a_nick_glines_its_ident_and_address() {
    let Some(mut f) = fixture("gline_on_a_nick_glines_its_ident_and_address").await else {
        return;
    };
    let before = now_ms();
    let reply = run(&mut f, 1, "GLINE victim 1h spamming | seen in #help").await;
    let sent = actions(&mut f);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (mask, reason, expire, lifetime, active) = gline_parts(&sent[0]);
    assert_eq!(mask, "~*@10.9.9.9");
    assert_eq!(reason, "[1] spamming");
    assert_expiry(expire, before, HOUR_MS);
    assert_eq!((lifetime, active), (None, Some(true)));
    let row = row(&f, "~*@10.9.9.9").await.unwrap();
    assert_eq!(
        row.reason,
        format!("[1] spamming - ID: {}", row.tracking_id)
    );
    assert_eq!(row.set_by, "alice!a@a.example");
    assert_eq!(row.expires_at, Some(i64::try_from(expire).unwrap()));
    assert!(row.tracking_id.starts_with('U'), "{}", row.tracking_id);
    assert_eq!(
        reply,
        [format!(
            "G-line on ~*@10.9.9.9 set for 1h, 1 users affected (ID: {})",
            row.tracking_id
        )]
    );

    // An IPv6 user's address is widened to its /64; an ident without `~` is kept.
    run(&mut f, 1, "GLINE admin 1h r").await;
    assert_eq!(gline_parts(&actions(&mut f)[0]).0, "root@2001:db8:1:2::/64");

    assert_eq!(
        run(&mut f, 1, "GLINE nobody 1h r").await,
        ["I can't find 'nobody' online, please specify a host instead"]
    );
    assert!(actions(&mut f).is_empty());
}

#[tokio::test]
async fn gline_takes_the_default_length_and_fixes_a_bare_at() {
    let Some(mut f) = fixture("gline_takes_the_default_length_and_fixes_a_bare_at").await else {
        return;
    };
    let before = now_ms();
    run(&mut f, 1, "GLINE @10.9.9.9 spam here").await;
    let (mask, reason, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(
        (mask.as_str(), reason.as_str()),
        ("*@10.9.9.9", "[1] spam here")
    );
    assert_expiry(expire, before, HOUR_MS);
}

#[tokio::test]
async fn gline_refuses_what_it_may_not_set() {
    let Some(mut f) = fixture("gline_refuses_what_it_may_not_set").await else {
        return;
    };
    let cases: [(&str, Vec<String>); 9] = [
        (
            "GLINE #chan 1h r",
            vec!["Please use the CHANGLINE command to gline channels".to_owned()],
        ),
        (
            "GLINE a#b@c 1h r",
            vec!["Nice try, but i dont think glining that host is such a good idea".to_owned()],
        ),
        (
            "GLINE $Rfoo 1h r",
            vec!["Please use SGLINE to set this gline".to_owned()],
        ),
        (
            "GLINE *@host.example 3d1s r",
            refused("Please use FORCEGLINE to gline for that amount of time"),
        ),
        (
            "GLINE *@host.example 101d r",
            refused("Glining for more than 1209600 seconds is not allowed."),
        ),
        (
            "GLINE *@*.nowhere 2h1s r",
            refused(
                "Wildcard gline for more than 86400 seconds (or more than 7200 without ident), please use \
                     FORCEGLINE instead",
            ),
        ),
        ("GLINE *@* 1h r", refused(crate::gline::TOO_WIDE)),
        ("GLINE *@10.0.0.0/8 1h r", refused(crate::gline::TOO_WIDE)),
        (
            "GLINE *@d.example 1h r",
            refused("This gline would affect more than 255 users, please use FORCEGLINE"),
        ),
    ];
    for (line, want) in cases {
        assert_eq!(run(&mut f, 1, line).await, want, "{line}");
    }
    // Wider than an IPv4 /24 or an IPv6 /48, or a wildcard host with an ident: too wide for GLINE and FORCEGLINE.
    for mask in [
        "*@10.20.*",
        "*@10.20.0.0/16",
        "*@10.20.0.0/23",
        "*@2001:db8::/47",
        "*@2001:db8:*",
        "vic@*.example",
        "~*@10.9.9.*",
    ] {
        let want = refused(crate::gline::TOO_WIDE);
        assert_eq!(
            run(&mut f, 1, &format!("GLINE {mask} 1h r")).await,
            want,
            "{mask}"
        );
        let force = format!("FORCEGLINE -fu {mask} 1h r");
        assert_eq!(run(&mut f, 1, &force).await, want, "{mask}");
    }
    // An IPv4 block is rewritten to its canonical form and set (ccontrol.cc:3058-3064).
    run(&mut f, 1, "FORCEGLINE *@10.9.9.9/24 1h r").await;
    assert_eq!(gline_parts(&actions(&mut f)[0]).0, "*@10.9.9.0/24");
}

#[tokio::test]
async fn an_oper_address_needs_forcegline() {
    let Some(mut f) = fixture("an_oper_address_needs_forcegline").await else {
        return;
    };
    // carl is an IRC operator now; the module has not seen him oper (the fixture runs no `init`): GLINE needs no
    // FORCEGLINE for him (GLINECommand.cc:208-221 checks only the addresses IRC operators opered from).
    let reply = run(&mut f, 1, "GLINE *@10.77.0.1 1h r").await;
    assert!(
        reply[0].starts_with("G-line on *@10.77.0.1 set for 1h"),
        "{reply:?}"
    );
    actions(&mut f);
    // An address an IRC operator opered from stays protected after he is gone.
    f.deliver(NetEvent::OperChange {
        session: SessionId(12),
        oper: true,
    })
    .await;
    let mut gone = net();
    gone.users.remove(&SessionId(12));
    let mut f = f.with_net(gone);
    // GLINE stops once, naming him, and sends it when the same oper sends it again.
    let stop = refused(
        "There is someone who previously opered from that host (carl!carl@c.example). Send the gline again to force.",
    );
    assert_eq!(run(&mut f, 1, "GLINE *@10.77.0.1 1h r").await, stop);
    assert!(actions(&mut f).is_empty());
    // ccontrol.cc:3803-3820: the exception is shared by every oper, so another oper's try within five minutes sends it.
    let reply = run(&mut f, 2, "GLINE *@10.77.0.1 1h r").await;
    assert_eq!(
        reply[0],
        "There is someone who previously opered from that host. G-line sent (forced)"
    );
    assert!(
        reply[1].starts_with("G-line on *@10.77.0.1 set for 1h"),
        "{reply:?}"
    );
    assert_eq!(gline_parts(&actions(&mut f)[0]).0, "*@10.77.0.1");
    // isIpOfOper compares the host with the address exactly (ccontrol.cc:3103): a block holding it is no match.
    let reply = run(&mut f, 2, "FORCEGLINE *@10.77.0.* 4d r").await;
    assert!(
        reply[0].starts_with("G-line on *@10.77.0.0/24 set for 4d"),
        "{reply:?}"
    );
}

#[tokio::test]
async fn no_command_glines_a_network_service() {
    let Some(f) = fixture("no_command_glines_a_network_service").await else {
        return;
    };
    let mut state = net();
    let svc = StateBuilder::new()
        .user(50, "ChanServ", "cs", "services.example", "10.66.0.1")
        .umodes(50, "+k")
        .build();
    state.users.extend(svc.users);
    state.nicks.extend(svc.nicks);
    state.users.get_mut(&SessionId(50)).unwrap().realname = "Channel Service".to_owned();
    let mut f = f.with_net(state);
    let service = vec![crate::gline::SERVICE.to_owned()];
    for (from, line) in [
        (1, "GLINE ChanServ 1h r"),
        (1, "GLINE *@services.example 1h r"),
        (1, "GLINE cs@10.66.0.1 1h r"),
        (2, "FORCEGLINE *@10.66.0.1 1h r"),
        (1, "SGLINE *@services.example 1h r"),
        (1, "SGLINE -rn Channel* 1h r"),
    ] {
        assert_eq!(run(&mut f, from, line).await, service, "{line}");
    }
    assert!(actions(&mut f).is_empty());
}

#[tokio::test]
async fn forcegline_limits_and_fu() {
    let Some(mut f) = fixture("forcegline_limits_and_fu").await else {
        return;
    };
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE *@10.9.9.9 1h r").await,
        ["Please use the GLINE command to set that gline"]
    );
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE vic 1h r").await,
        ["GLINE: Please specify gline mask in the format: user@host"]
    );
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE #x@y 1h r").await,
        ["I don't think glining that host is such a good idea, lose the #"]
    );
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE $Rx 1h r").await,
        ["Please use SGLINE to set that gline"]
    );
    // bob is an ADMIN: no -fu, and told so for what needs it.
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE -fu *@d.example 1h r").await,
        ["Only SMT+ can use the -fu option"]
    );
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE *@d.example 1h r").await,
        refused("Sorry, you can't set a gline which affects more than 255 users")
    );
    assert_eq!(
        run(&mut f, 2, "FORCEGLINE *@10.9.9.9 15d r").await,
        refused("Sorry, you can't set a gline for more than 1209600 seconds")
    );
    // alice is a CODER.
    assert_eq!(
        run(&mut f, 1, "FORCEGLINE *@d.example 1h r").await,
        refused("This gline affects more than 255 users, please use the -fu flag")
    );
    assert_eq!(
        run(&mut f, 1, "FORCEGLINE -fu *@10.9.9.9 101d r").await,
        refused("Glining for more than 1209600 seconds is not allowed")
    );
    assert_eq!(run(&mut f, 1, "FORCEGLINE -fu *@10.9.9.9").await.len(), 1);
    assert!(actions(&mut f).is_empty());

    let before = now_ms();
    run(&mut f, 2, "FORCEGLINE *@10.9.9.9 14d r").await;
    let (_, _, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_expiry(expire, before, 14 * DAY_MS);
    run(&mut f, 1, "FORCEGLINE -fu *@d.example 100d drones").await;
    let (mask, reason, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(
        (mask.as_str(), reason.as_str()),
        ("*@d.example", "[300] drones")
    );
    assert_expiry(expire, before, 100 * DAY_MS);
}

#[tokio::test]
async fn sgline_host_and_realname() {
    let Some(mut f) = fixture("sgline_host_and_realname").await else {
        return;
    };
    let before = now_ms();
    run(&mut f, 1, "SGLINE -rn spam* 2d no spam bots").await;
    let (mask, reason, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(
        (mask.as_str(), reason.as_str()),
        ("$Rspam*", "[1] no spam bots")
    );
    assert_expiry(expire, before, 2 * DAY_MS);
    assert!(row(&f, "$Rspam*").await.is_some());

    // No limit on users, and up to 100 days.
    run(&mut f, 1, "SGLINE drone@* 100d drones").await;
    let (mask, reason, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(
        (mask.as_str(), reason.as_str()),
        ("drone@*", "[300] drones")
    );

    assert_eq!(
        run(&mut f, 1, "SGLINE *@* 1h r").await,
        refused(crate::gline::TOO_WIDE)
    );
    assert_eq!(
        run(&mut f, 1, "SGLINE -rn *?$ 1h r").await,
        ["You must specify at least one character other than *?$ as the realname!"]
    );
    assert_eq!(
        run(&mut f, 1, "SGLINE host 1h r").await,
        ["GLINE: Please specify gline mask in the format of user@host"]
    );
    assert_eq!(
        run(&mut f, 1, "SGLINE -rn spam 1h").await,
        ["Usage:  SGLINE [-rn] <user@host> [duration] <reason>"]
    );
    assert!(actions(&mut f).is_empty());
}

#[tokio::test]
async fn a_duration_that_does_not_parse_is_refused_not_taken_as_reason() {
    let Some(mut f) =
        fixture("a_duration_that_does_not_parse_is_refused_not_taken_as_reason").await
    else {
        return;
    };
    for line in [
        "GLINE *@10.9.9.9 9999d spam",
        "FORCEGLINE -fu *@10.9.9.9 9999d spam",
        "SGLINE -rn spam* 9999d spam",
        "SGLINE drone@* 99999999999999999999999 spam",
        "GCHAN #bad 9999d drones",
    ] {
        let word = line.split(' ').rev().nth(1).unwrap();
        assert_eq!(
            run(&mut f, 1, line).await,
            [format!("Invalid duration: {word}")],
            "{line}"
        );
    }
    assert!(actions(&mut f).is_empty());

    // A plain word still starts the reason, with the default length.
    let before = now_ms();
    run(&mut f, 1, "GLINE *@10.9.9.9 9999days spam").await;
    let (_, reason, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(reason, "[1] 9999days spam");
    assert_expiry(expire, before, HOUR_MS);
}

#[tokio::test]
async fn gchan_permanent_and_timed() {
    let Some(mut f) = fixture("gchan_permanent_and_timed").await else {
        return;
    };
    let before = now_ms();
    let reply = run(&mut f, 1, "GCHAN #bad -per drones gather here").await;
    let (mask, reason, expire, lifetime, active) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(
        (mask.as_str(), reason.as_str()),
        ("#bad", "drones gather here")
    );
    assert_expiry(expire, before, 730 * DAY_MS);
    assert_eq!((lifetime, active), (None, Some(true)));
    let row = row(&f, "#bad").await.unwrap();
    assert_eq!(row.expires_at, None);
    assert_eq!(
        reply,
        [format!(
            "G-line on #bad set permanently, 2 users affected (ID: {})",
            row.tracking_id
        )]
    );

    run(&mut f, 1, "GCHAN #worse 2h r").await;
    let (_, reason, expire, ..) = gline_parts(&actions(&mut f)[0]);
    assert_eq!(reason, "r");
    assert_expiry(expire, before, 2 * HOUR_MS);

    let reply = run(&mut f, 1, "GCHAN #worst bad place").await;
    assert_eq!(
        reply[0],
        "No duration was set, using 3600 seconds by default"
    );
    assert_eq!(gline_parts(&actions(&mut f)[0]).1, "bad place");

    assert_eq!(
        run(&mut f, 1, "GCHAN bad 1h r").await,
        [
            "GCHAN: Please specify a legal channel name (must start with # and no longer than 300 characters)"
        ]
    );
}

#[tokio::test]
async fn remgline_and_remgchan_deactivate() {
    let Some(mut f) = fixture("remgline_and_remgchan_deactivate").await else {
        return;
    };
    run(&mut f, 1, "GLINE *@10.9.9.9 1h r").await;
    run(&mut f, 1, "GCHAN #bad 1h r").await;
    actions(&mut f);
    assert_eq!(
        run(&mut f, 1, "REMGLINE *@10.9.9.9").await,
        ["Removal of gline succeeded: *@10.9.9.9"]
    );
    let remove = |mask: &str| Action::GlineRemove {
        source: Source::Server,
        mask: mask.to_owned(),
    };
    assert_eq!(actions(&mut f), [remove("*@10.9.9.9")]);
    assert!(row(&f, "*@10.9.9.9").await.is_none());
    assert_eq!(
        run(&mut f, 1, "REMGCHAN #bad").await,
        ["Removal of gline succeeded: #bad"]
    );
    assert_eq!(actions(&mut f), [remove("#bad")]);
    assert!(row(&f, "#bad").await.is_none());
    // A block is removed under the canonical form GLINE sets it with.
    assert_eq!(
        run(&mut f, 1, "REMGLINE *@10.9.9.1/24").await,
        ["Removal of gline succeeded: *@10.9.9.0/24"]
    );
    assert_eq!(actions(&mut f), [remove("*@10.9.9.0/24")]);

    for (line, want) in [
        (
            "REMGLINE #bad",
            "Please use REMGCHAN to remove a BADCHAN gline",
        ),
        (
            "REMGLINE $Rx",
            "Please use REMSGLINE to remove a realname gline",
        ),
        (
            "REMGLINE host",
            "Invalid G-line. Please specify a user@. i.e: REMGLINE *@ip",
        ),
        (
            "REMGLINE @host",
            "Invalid G-line. Please specify a user@. i.e: REMGLINE *@ip",
        ),
        (
            "REMGLINE *@*",
            "Please use REMSGLINE to remove a this gline",
        ),
        (
            "REMGLINE *@10.9.*",
            "Please use REMSGLINE to remove a this gline",
        ),
        (
            "REMGLINE *@10.9.0.0/16",
            "Please use REMSGLINE to remove a this gline",
        ),
        (
            "REMGCHAN bad",
            "Invalid channel name. It must begin with # and can't be more than 300 characters in length.",
        ),
    ] {
        assert_eq!(run(&mut f, 1, line).await, [want], "{line}");
    }
    assert!(actions(&mut f).is_empty());
}

#[tokio::test]
async fn remsgline_exact_and_forced() {
    let Some(mut f) = fixture("remsgline_exact_and_forced").await else {
        return;
    };
    run(&mut f, 1, "SGLINE -rn spam* 1h r").await;
    run(&mut f, 1, "GLINE *@10.9.9.9 1h r").await;
    // checkGline4 rewrites `10.9.9.*` to the block `10.9.9.0/24`, which needs FORCEGLINE (ccontrol.cc:3058-3077).
    run(&mut f, 1, "FORCEGLINE *@10.9.9.* 1h r").await;
    actions(&mut f);
    assert_eq!(
        run(&mut f, 1, "REMSGLINE $Rspam*").await,
        ["Removal of gline ($Rspam*) succeeded"]
    );
    assert_eq!(actions(&mut f).len(), 1);
    assert!(row(&f, "$Rspam*").await.is_none());
    // -fr removes every stored G-line the mask matches.
    assert_eq!(
        run(&mut f, 1, "REMSGLINE -fr *10.9.9.*").await,
        ["Removal of gline (*10.9.9.*) succeeded"]
    );
    assert_eq!(actions(&mut f).len(), 2);
    assert!(f.store().glines().await.unwrap().is_empty());
    // An address block is written canonically.
    assert_eq!(
        run(&mut f, 1, "REMSGLINE *@10.9.9.9/24").await,
        ["Removal of gline (*@10.9.9.0/24) succeeded"]
    );
    assert_eq!(
        run(&mut f, 1, "REMSGLINE #bad").await,
        ["Please use REMGCHAN to remove a BADCHAN gline"]
    );
}

#[tokio::test]
async fn scangline_by_mask_and_by_id() {
    let Some(mut f) = fixture("scangline_by_mask_and_by_id").await else {
        return;
    };
    run(&mut f, 1, "GLINE *@10.9.9.9 1h spam").await;
    run(&mut f, 1, "SGLINE -rn spam* 1h bots").await;
    run(&mut f, 1, "GLINE vic@other.example 1h r").await;
    let row = row(&f, "*@10.9.9.9").await.unwrap();
    let lines = run(&mut f, 1, "SCANGLINE *10.9.9.9").await;
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[0], "-= Gline List =-");
    assert!(
        lines[1].starts_with(&format!(
            "Host: *@10.9.9.9, Expires: [{}] ",
            row.expires_at.unwrap() / 1000
        )),
        "{}",
        lines[1]
    );
    assert!(
        lines[1].ends_with(&format!(
            "Added by alice!a@a.example at [{}] 0s ago",
            row.set_at / 1000
        )),
        "{}",
        lines[1]
    );
    assert_eq!(lines[2], "-= RealName Gline List =-");
    assert_eq!(lines[3], "-= End Of Gline List =-");

    // ccontrol.cc:4143: a permanent channel G-line (expiry 0) is not listed.
    run(&mut f, 1, "GCHAN #perm -per r").await;
    assert!(f.store().gline("#perm").await.unwrap().is_some());
    let lines = run(&mut f, 1, "SCANGLINE #*").await;
    assert_eq!(
        lines,
        [
            "-= Gline List =-",
            "-= RealName Gline List =-",
            "-= End Of Gline List =-"
        ]
    );
    // SCANGLINECommand.cc:41.
    assert!(f.take_logs().1.contains(&"SCANGLINE #*".to_owned()));

    let lines = run(&mut f, 1, "SCANGLINE $R*").await;
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[2].starts_with("Host: $Rspam*, ") && lines[2].ends_with(" ago."));

    let lines = run(&mut f, 1, &format!("SCANGLINE id {}", row.tracking_id)).await;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        lines[0],
        format!("-= Gline Search By ID: {} =-", row.tracking_id)
    );
    let reason = format!(", Reason: [1] spam - ID: {}", row.tracking_id);
    assert!(lines[1].starts_with("Host: *@10.9.9.9, ") && lines[1].ends_with(&reason));
    assert_eq!(lines[2], "-= End Of Gline Search =-");
    assert_eq!(run(&mut f, 1, "SCANGLINE ID U0-0").await.len(), 2);
}

#[tokio::test]
async fn a_mesh_refusal_is_shown_and_nothing_is_stored() {
    let Some(mut f) = fixture("a_mesh_refusal_is_shown_and_nothing_is_stored").await else {
        return;
    };
    run(&mut f, 1, "GLINE *@10.9.9.9 1h r").await;
    actions(&mut f);
    let mut f = f.with_policy(refuse_glines);
    assert_eq!(
        run(&mut f, 1, "GLINE vic@10.9.9.9 1h r").await,
        ["The network refused the G-line on vic@10.9.9.9: gline: not allowed here"]
    );
    assert!(row(&f, "vic@10.9.9.9").await.is_none());
    assert_eq!(
        run(&mut f, 1, "REMGLINE *@10.9.9.9").await,
        ["The network refused to remove the G-line on *@10.9.9.9: gline: not allowed here"]
    );
    assert!(row(&f, "*@10.9.9.9").await.is_some());
    assert_eq!(actions(&mut f).len(), 2);
}

/// A network G-line on `mask` set by `by`.
fn info(mask: &str, by: &str, active: bool) -> GlineInfo {
    GlineInfo {
        mask: mask.to_owned(),
        reason: "network reason".to_owned(),
        set_by: by.to_owned(),
        expire_ms: 4_000_000_000_000,
        lifetime_ms: 4_000_000_000_000,
        active,
    }
}

#[tokio::test]
async fn network_glines_are_copied_when_sync_is_on() {
    let Some(mut f) = fixture("network_glines_are_copied_when_sync_is_on").await else {
        return;
    };
    let added = |i: GlineInfo| NetEvent::GlineAdded {
        mask: i.mask.clone(),
        info: i,
    };
    f.deliver(added(info("*@1.2.3.4", "oper.example", true)))
        .await;
    let copied = row(&f, "*@1.2.3.4").await.unwrap();
    assert_eq!(
        (
            copied.reason.as_str(),
            copied.set_by.as_str(),
            copied.expires_at
        ),
        ("network reason", "oper.example", Some(4_000_000_000_000))
    );
    // The module's own G-lines (set by this member) are not copied over.
    f.deliver(added(info("*@5.6.7.8", MEMBER, true))).await;
    assert!(row(&f, "*@5.6.7.8").await.is_none());
    // A deactivation by someone else deletes the row.
    f.deliver(NetEvent::GlineChanged {
        info: info("*@1.2.3.4", "other.example", false),
    })
    .await;
    assert!(row(&f, "*@1.2.3.4").await.is_none());

    // With sync off nothing is copied.
    f.store_mut()
        .set_setting("sync_network_glines", "false")
        .await
        .unwrap();
    f.deliver(added(info("*@9.9.9.9", "oper.example", true)))
        .await;
    assert!(row(&f, "*@9.9.9.9").await.is_none());
    let settings = f.store().settings().clone();
    assert!(
        !crate::gline::on_gline_event(f.store(), &info("*@9.9.9.9", "x", true), &settings, MEMBER)
            .await
            .unwrap()
    );
}

/// The fixture's network with an active G-line on each of `masks`, set by `testkit`.
fn net_with_glines(masks: &[&str]) -> State {
    let mut state = net();
    let mut b = StateBuilder::new();
    for m in masks {
        b = b.gline(m, "network reason");
    }
    state.glines = b.build().glines;
    state
}

#[tokio::test]
async fn network_removals_delete_the_rows_of_every_setter() {
    let Some(mut f) = fixture("network_removals_delete_the_rows_of_every_setter").await else {
        return;
    };
    run(&mut f, 1, "GLINE *@10.9.9.9 1h r").await;
    assert!(row(&f, "*@10.9.9.9").await.is_some());
    // Just answered: a removal event now may be older than the G-line, so the row stays.
    f.deliver(NetEvent::GlineChanged {
        info: info("*@10.9.9.9", MEMBER, false),
    })
    .await;
    assert!(row(&f, "*@10.9.9.9").await.is_some());
    // Past the grace period: deactivated elsewhere (the record still names this member as its setter).
    f.module_mut().gline_ops.recent.grace = Duration::ZERO;
    f.deliver(NetEvent::GlineChanged {
        info: info("*@10.9.9.9", MEMBER, false),
    })
    .await;
    assert!(row(&f, "*@10.9.9.9").await.is_none());
    // With sync off a record that leaves the network takes its row along, whatever the case of the key.
    f.store_mut()
        .set_setting("sync_network_glines", "false")
        .await
        .unwrap();
    f.store()
        .upsert_gline(&NewGline {
            mask: "*@Host.Example".to_owned(),
            reason: "r".to_owned(),
            set_by: "oper.example".to_owned(),
            set_at: 0,
            expires_at: None,
            tracking_id: String::new(),
            updated_at: 0,
        })
        .await
        .unwrap();
    f.deliver(NetEvent::GlineRemoved {
        mask: "*@host.example".to_owned(),
    })
    .await;
    assert!(row(&f, "*@Host.Example").await.is_none());
}

#[tokio::test]
async fn an_own_g_line_whose_row_was_lost_is_restored_at_a_resync() {
    let Some(f) = fixture("an_own_g_line_whose_row_was_lost_is_restored").await else {
        return;
    };
    // This member is the setter the test network names.
    let mut f = f
        .with_parts(|p| p.member_name = "testkit".to_owned())
        .with_net(net_with_glines(&["*@10.1.1.1"]));
    f.module_mut().gline_ops.recent.grace = Duration::ZERO;
    // Linked: a later Resync is one of a module that fell behind.
    f.deliver(NetEvent::Ready).await;
    run(&mut f, 1, "GLINE *@10.1.1.1 1h r").await;
    assert!(row(&f, "*@10.1.1.1").await.is_some());
    // A removal event older than the G-line takes the row; the network still holds it.
    f.deliver(NetEvent::GlineRemoved {
        mask: "*@10.1.1.1".to_owned(),
    })
    .await;
    assert!(row(&f, "*@10.1.1.1").await.is_none());
    f.deliver(NetEvent::Resync).await;
    let restored = row(&f, "*@10.1.1.1").await.unwrap();
    assert_eq!(restored.set_by, "testkit");
    assert_eq!(restored.reason, "network reason");
    assert!(
        restored.tracking_id.starts_with('U'),
        "{}",
        restored.tracking_id
    );
    let (_, logged) = f.take_logs();
    assert!(
        logged
            .iter()
            .any(|l| l.contains("1 of this member's restored")),
        "{logged:?}"
    );
}

#[tokio::test]
async fn a_g_line_still_being_set_keeps_its_row_when_an_older_removal_arrives() {
    let Some(f) = fixture("a_g_line_still_being_set_keeps_its_row").await else {
        return;
    };
    let new = |mask: &str| NewGline {
        mask: mask.to_owned(),
        reason: "r".to_owned(),
        set_by: MEMBER.to_owned(),
        set_at: 0,
        expires_at: None,
        tracking_id: String::new(),
        updated_at: 0,
    };
    f.store().upsert_gline(&new("*@10.9.9.9")).await.unwrap();
    let removed = crate::gline::on_gline_gone(f.store(), "*@10.9.9.9", |_| true)
        .await
        .unwrap();
    assert_eq!(removed, 0);
    assert!(row(&f, "*@10.9.9.9").await.is_some());
    let removed = crate::gline::on_gline_gone(f.store(), "*@10.9.9.9", |_| false)
        .await
        .unwrap();
    assert_eq!(removed, 1);
}

/// BurstGlines (ccontrol.cc:685-697): at the `Ready` of a link, every stored G-line in force that the network does not
/// hold active is sent again, with its stored reason and expiry; the table keeps them through the link's `Resync`.
#[tokio::test]
async fn stored_glines_are_sent_again_at_a_link() {
    let Some(f) = fixture("stored_glines_are_sent_again_at_a_link").await else {
        return;
    };
    let mut f = f.with_net(net_with_glines(&["*@10.1.1.1"]));
    let new = |mask: &str, expires_at| NewGline {
        mask: mask.to_owned(),
        reason: "[1] r - ID: U1-1".to_owned(),
        set_by: MEMBER.to_owned(),
        set_at: 0,
        expires_at,
        tracking_id: "U1-1".to_owned(),
        updated_at: 0,
    };
    let later = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap() + 3_600_000;
    f.store()
        .upsert_gline(&new("*@10.1.1.1", Some(later)))
        .await
        .unwrap();
    f.store()
        .upsert_gline(&new("*@10.2.2.2", Some(later)))
        .await
        .unwrap();
    f.store()
        .upsert_gline(&new("*@10.3.3.3", Some(1)))
        .await
        .unwrap();
    f.store().upsert_gline(&new("#perm", None)).await.unwrap();
    f.sent();
    f.deliver(NetEvent::Resync).await;
    assert!(row(&f, "*@10.2.2.2").await.is_some());
    f.deliver(NetEvent::Ready).await;
    f.replies(1).await;
    let (_, paced) = f.sent();
    assert!(
        f.take_logs()
            .1
            .contains(&"[Burst] sending 2 stored G-lines the network does not hold".to_owned())
    );
    let masks: Vec<(String, String)> = paced
        .iter()
        .flat_map(|p| p.actions.iter())
        .filter_map(|a| match a {
            rustworld_mesh::Action::Gline { mask, reason, .. } => {
                Some((mask.clone(), reason.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        masks,
        [
            ("#perm".to_owned(), "[1] r - ID: U1-1".to_owned()),
            ("*@10.2.2.2".to_owned(), "[1] r - ID: U1-1".to_owned()),
        ]
    );
    // A second Ready without a link in between sends nothing.
    f.deliver(NetEvent::Ready).await;
    f.replies(1).await;
    assert!(f.sent().1.is_empty());
}

#[tokio::test]
async fn a_resync_reconciles_the_table_with_the_network() {
    let Some(f) = fixture("a_resync_reconciles_the_table_with_the_network").await else {
        return;
    };
    let mut f = f.with_net(net_with_glines(&["*@10.1.1.1", "*@10.4.4.4"]));
    let new = |mask: &str| NewGline {
        mask: mask.to_owned(),
        reason: "network reason".to_owned(),
        set_by: MEMBER.to_owned(),
        set_at: 0,
        expires_at: None,
        tracking_id: "U1-1".to_owned(),
        updated_at: 0,
    };
    // Still on the network, and gone from it while the module was not looking.
    f.deliver(NetEvent::Ready).await;
    f.store().upsert_gline(&new("*@10.1.1.1")).await.unwrap();
    f.store().upsert_gline(&new("*@10.2.2.2")).await.unwrap();
    f.deliver(NetEvent::Resync).await;
    assert!(row(&f, "*@10.1.1.1").await.is_some());
    assert!(row(&f, "*@10.2.2.2").await.is_none());
    // A network G-line set by someone else whose GlineAdded was missed is copied.
    let copied = row(&f, "*@10.4.4.4").await.unwrap();
    assert_eq!(copied.set_by, "testkit");
    // A G-line that never expires is stored with the latest expiry the table holds.
    assert_eq!(copied.expires_at, Some(253_402_300_799_999));
    let (_, logged) = f.take_logs();
    assert!(
        logged
            .iter()
            .any(|l| l.starts_with("[Resync] G-line table: 1 removed")),
        "{logged:?}"
    );
}

#[tokio::test]
async fn an_unanswered_gline_is_stored_anyway() {
    let Some(f) = fixture("an_unanswered_gline_is_stored_anyway").await else {
        return;
    };
    let mut f = f.with_policy(|a: &Action| match a {
        Action::Gline { .. } => Outcome::TimedOut,
        _ => Outcome::Confirmed,
    });
    let reply = run(&mut f, 1, "GLINE *@10.9.9.9 1h r").await;
    let row = row(&f, "*@10.9.9.9").await.unwrap();
    assert_eq!(row.reason, format!("[1] r - ID: {}", row.tracking_id));
    assert_eq!(
        reply,
        [format!(
            "No answer from the network about the G-line on *@10.9.9.9; it may be set, so it is recorded (ID: \
                 {})",
            row.tracking_id
        )]
    );
    assert_eq!(actions(&mut f).len(), 1);
}

/// SGLINE and GCHAN have no length cap of their own (M5, SGLINECommand.cc, GCHANCommand.cc).
#[tokio::test]
async fn sgline_and_timed_gchan_have_no_length_cap() {
    let Some(mut f) = fixture("sgline_and_timed_gchan_have_no_length_cap").await else {
        return;
    };
    let before = now_ms();
    run(&mut f, 1, "SGLINE drone@* 101d r").await;
    run(&mut f, 1, "GCHAN #bad 101d r").await;
    let sent = actions(&mut f);
    assert_eq!(sent.len(), 2);
    for a in &sent {
        assert_expiry(gline_parts(a).2, before, 101 * DAY_MS);
    }
    // A permanent channel G-line is not a length.
    run(&mut f, 1, "GCHAN #bad -per r").await;
    assert_eq!(actions(&mut f).len(), 1);
}

/// SGLINECommand.cc:73-87: a `$` mask without `-rn` is no user@host.
#[tokio::test]
async fn sgline_wants_user_at_host_without_rn() {
    let Some(mut f) = fixture("sgline_wants_user_at_host_without_rn").await else {
        return;
    };
    assert_eq!(
        run(&mut f, 1, "SGLINE $Rspam* 1h r").await,
        ["GLINE: Please specify gline mask in the format of user@host"]
    );
    assert!(actions(&mut f).is_empty());
}

#[tokio::test]
/// REMSGLINECommand.cc:74 (removeAllMatchingGlines): every match, no cap.
async fn remsgline_fr_removes_every_match() {
    let Some(mut f) = fixture("remsgline_fr_removes_every_match").await else {
        return;
    };
    for i in 0..55 {
        f.store()
            .upsert_gline(&NewGline {
                mask: format!("*@10.99.0.{i}"),
                reason: "r".to_owned(),
                set_by: "s".to_owned(),
                set_at: 0,
                expires_at: None,
                tracking_id: "U0-0".to_owned(),
                updated_at: 0,
            })
            .await
            .unwrap();
    }
    assert_eq!(
        run(&mut f, 1, "REMSGLINE -fr *@10.99.0.*").await,
        ["Removal of gline (*@10.99.0.*) succeeded"]
    );
    assert_eq!(actions(&mut f).len(), 55);
    assert!(f.store().glines().await.unwrap().is_empty());
    // REMSGLINECommand.cc:76.
    assert!(
        f.take_logs()
            .1
            .contains(&"REMSGLINE -fr *@10.99.0.*".to_owned())
    );
}

/// GCHANCommand.cc:63 and REMGCHANCommand.cc:47: any name starting with `#`, at most 300 bytes.
#[test]
fn gchan_channels_start_with_a_hash() {
    assert!(valid_channel(&format!("#{}", "a".repeat(299))));
    assert!(!valid_channel(&format!("#{}", "a".repeat(300))));
    for good in ["#", "#*", "#a*", "#*,#*"] {
        assert!(valid_channel(good), "{good:?}");
    }
    for bad in ["bad", "&local", ""] {
        assert!(!valid_channel(bad), "{bad:?}");
    }
}

/// GCHANCommand.cc:63-70 and REMGCHANCommand.cc:47-53: a name without `#` is refused.
#[tokio::test]
async fn gchan_and_remgchan_refuse_names_without_a_hash() {
    let Some(mut f) = fixture("gchan_and_remgchan_refuse_names_without_a_hash").await else {
        return;
    };
    assert_eq!(
        run(&mut f, 1, "GCHAN bad 1h r").await,
        [
            "GCHAN: Please specify a legal channel name (must start with # and no longer than 300 characters)"
        ]
    );
    assert_eq!(
        run(&mut f, 1, "REMGCHAN bad").await,
        [
            "Invalid channel name. It must begin with # and can't be more than 300 characters in length."
        ]
    );
    assert!(actions(&mut f).is_empty());
}
