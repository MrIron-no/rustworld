//! MODE and CLEARMODE against GNUWorld (MODECommand.cc, CLEARMODECommand.cc), on the seeded database: `#cs-a` with
//! alice 500, bob 200, carol 100 and Admin 75.

use rustworld_mesh::{Action, Outcome, Source};
use rustworld_util::irc::casefold;

use super::*;
use crate::commands::chantest::{
    adminlog, mode as mode_act, network, network_state, notice, run, started, started_applying,
    started_on, wallchops,
};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ADMIN_IPR, ALICE, BOB, CAROL, ME, user_id};

/// [`parse_modes`] of `line` (`<modes> [args]`) on a channel with `key`, at protocol 10.
fn parsed(line: &str, key: Option<&str>) -> Parsed {
    let words: Vec<&str> = line.split_whitespace().collect();
    parse_modes(words[0], &words[1..], key, UPLINK_PROTOCOL)
}

/// The change [`parse_modes`] gives: the modes, the arguments as GNUWorld writes them (`argString`), the bans, the
/// op/voice hint.
fn change(modes: &str, args: &str, bans: &str, wrong_mode: bool) -> Parsed {
    Parsed::Change(ModeChange {
        modes: modes.into(),
        args: args.split_whitespace().map(str::to_owned).collect(),
        limit: !args.is_empty() && !args.ends_with(' '),
        bans: bans.into(),
        wrong_mode,
    })
}

/// B4 (audit, security L1): the arguments go to the act as they were read, never split again; a ban mask with a
/// tab is dropped as an invalid mask, a key with one is the usage; `argString` is GNUWorld's.
#[test]
fn an_argument_with_a_tab() {
    assert_eq!(
        parse_modes("+bi", &["*!*@a\tb"], None, UPLINK_PROTOCOL),
        change("+i", "", "", false)
    );
    assert_eq!(
        parse_modes("+k", &["a\tb"], None, UPLINK_PROTOCOL),
        Parsed::Usage
    );
    assert_eq!(
        parse_modes("+k", &["a\u{a0}b"], None, UPLINK_PROTOCOL),
        Parsed::Usage
    );
    let Parsed::Change(c) = parse_modes("+bkl", &["*!*@a", "key", "5"], None, UPLINK_PROTOCOL)
    else {
        panic!("a change");
    };
    assert_eq!(c.args, ["*!*@a", "key", "5"]);
    assert_eq!(c.arg_string(), "*!*@a key 5");
}

/// MODECommand.cc 109-260: `o` and `v` are refused (the hint) without taking an argument, a lone sign is the usage; `i p r s m n t c C D` are
/// forwarded, anything else is dropped.
#[test]
fn the_letters() {
    assert_eq!(parsed("+o", None), Parsed::Usage);
    assert_eq!(parsed("+ov", None), Parsed::Usage);
    assert_eq!(parsed("+otv", None), change("+t", "", "", true));
    assert_eq!(
        parsed("+iprsmntcCD", None),
        change("+iprsmntcCD", "", "", false)
    );
    assert_eq!(parsed("+xRZAUq", None), Parsed::Usage);
    assert_eq!(parsed("+xRi", None), change("+i", "", "", false));
    assert_eq!(parsed("+ok nick", None), change("+k", "nick ", "", true));
}

/// MODECommand.cc 230-238: `u` and `M` only at protocol 11 or more.
#[test]
fn u_and_m_need_protocol_11() {
    assert_eq!(parsed("+uM", None), Parsed::Usage);
    assert_eq!(parsed("+uMn", None), change("+n", "", "", false));
    assert_eq!(
        parse_modes("+uMn", &[], None, 11),
        change("+uMn", "", "", false)
    );
}

/// MODECommand.cc 252-270: a sign is written when it changes and at the start; a `+` after a `+` is written again,
/// a `-` after a `-` is not.
#[test]
fn the_signs() {
    assert_eq!(parsed("++t", None), change("++t", "", "", false));
    assert_eq!(parsed("--t", None), change("-t", "", "", false));
    assert_eq!(parsed("+t-n+s", None), change("+t-n+s", "", "", false));
    assert_eq!(parsed("-t+", None), change("-t+", "", "", false));
}

/// MODECommand.cc 117-136: `b` needs an argument (the usage); a mask that is not `nick!user@host` is dropped
/// without taking its argument, so the next `b` reads it again.
#[test]
fn the_bans() {
    assert_eq!(parsed("+b", None), Parsed::Usage);
    assert_eq!(
        parsed("+bb *!*@a *!*@b", None),
        change("+bb", "*!*@a *!*@b ", "*!*@a, *!*@b", false)
    );
    assert_eq!(parsed("+bi nomask", None), change("+i", "", "", false));
    assert_eq!(parsed("+bb bad *!*@b", None), Parsed::Usage);
    assert_eq!(
        parsed("-b *!*@a", None),
        change("-b", "*!*@a ", "*!*@a", false)
    );
}

/// MODECommand.cc 137-180: `+k` needs an argument, is skipped (its argument taken) when the channel has a key, and
/// may not exceed 23 bytes (224); `-k` is skipped without a key and needs the key itself (223).
#[test]
fn the_key() {
    let k23 = "k".repeat(23);
    assert_eq!(parsed("+k", None), Parsed::Usage);
    assert_eq!(parsed("-k", Some("old")), Parsed::Usage);
    assert_eq!(parsed("+k key", None), change("+k", "key ", "", false));
    assert_eq!(
        parsed(&format!("+k {k23}"), None),
        change("+k", &format!("{k23} "), "", false)
    );
    assert_eq!(parsed(&format!("+k {k23}k"), None), Parsed::KeyTooLong);
    assert_eq!(parsed("+kt key", Some("old")), change("+t", "", "", false));
    assert_eq!(
        parsed("+kb key *!*@a", Some("old")),
        change("+b", "*!*@a ", "*!*@a", false)
    );
    assert_eq!(parsed("-k x", None), Parsed::Usage);
    assert_eq!(parsed("-k Old", Some("old")), Parsed::WrongKey);
    assert_eq!(
        parsed("-k old", Some("old")),
        change("-k", "old ", "", false)
    );
}

/// MODECommand.cc 181-206, 276-284: `-l` takes no argument; `+l` needs a number (else the usage) and goes last, the
/// last one given, and only when the line ends on `+`.
#[test]
fn the_limit() {
    assert_eq!(parsed("-l", None), change("-l", "", "", false));
    assert_eq!(parsed("+l", None), Parsed::Usage);
    assert_eq!(parsed("+l x", None), Parsed::Usage);
    assert_eq!(parsed("+l 5", None), change("+l", "5", "", false));
    assert_eq!(parsed("+lk 5 key", None), change("+kl", "key 5", "", false));
    assert_eq!(parsed("+ll 5 6", None), change("+l", "6", "", false));
    assert_eq!(parsed("+l-t 5", None), change("+-t", "", "", false));
    assert_eq!(parsed("+l-t+ 5", None), change("+-t+l", "5", "", false));
}

/// MODECommand.cc 47-87 in order: the usage with fewer than three words or no sign (true), not logged in, not
/// registered (7), X not in it (18), access below 100 (3), not on the network (4, as typed); a key too long (224)
/// and a wrong key (223) are false and send nothing.
#[tokio::test]
async fn mode_refusals_in_order() {
    let Some((mut m, ctx, log, mut net, id, _db)) = started("mode_refusals", "").await else {
        return;
    };
    let usage = notice(ALICE, "SYNTAX: MODE <#channel> <modes> [arguments]");
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a").await,
        (true, vec![usage.clone()])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a t").await,
        (true, vec![usage.clone()])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a +o").await,
        (true, vec![usage.clone()])
    );
    // B4: a key with a tab (the line is split on spaces only) is the usage, nothing sent.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a +k a\tb").await,
        (true, vec![usage.clone()])
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a +t").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #Nope +t").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #Nope doesn't appear to be registered"
            )]
        )
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a +t").await,
        (false, vec![notice(ALICE, "I'm not in that channel!")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "MODE #cs-a +t").await,
        (
            false,
            vec![notice(
                CAROL,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #CS-B +t").await,
        (
            false,
            vec![notice(ALICE, "Sorry, the channel #CS-B is empty")]
        )
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("MODE #cs-a +k {}", "k".repeat(24))
        )
        .await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel key cannot exceed 23 characters."
            )]
        )
    );
    let mut keyed = network_state(true, true);
    keyed
        .channels
        .get_mut(&casefold("#cs-a"))
        .unwrap()
        .modes
        .key = Some("sekrit".into());
    net = std::sync::Arc::new(keyed);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a -k nope").await,
        (
            false,
            vec![notice(
                ALICE,
                "You need to provide the existing key in order to unset the key."
            )]
        )
    );
}

/// MODECommand.cc 272-311 and T9: the mode act from X, then the modes read back from the live state once the network
/// has applied it (221), the bans (222), OPLOG with GNUWorld's spacing, the op/voice hint (220).
#[tokio::test]
async fn the_reply_after_the_wait() {
    let mut after = network_state(true, true);
    {
        let chan = after.channels.get_mut(&casefold("#cs-a")).unwrap();
        chan.modes.topic_ops = true;
        chan.modes.no_external = true;
        chan.modes.key = Some("key".into());
    }
    let Some((mut m, ctx, log, net, id, _db)) =
        started_applying("mode_reply", network(true, true), after, Outcome::Confirmed).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags = crate::cache::records::channel_flags::F_OPLOG;
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "MODE #CS-A +ntokb key *!*@bad.example",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            mode_act("+ntkb", &["key", "*!*@bad.example"]),
            notice(ALICE, "Mode for #cs-a is now: +tnk key "),
            notice(ALICE, "Ban-modes set for: *!*@bad.example"),
            wallchops("alice (alice) set mode: +ntkb key *!*@bad.example "),
            notice(
                ALICE,
                "Please use the OP, DEOP, VOICE and DEVOICE commands to give or remove ops or voice."
            ),
        ]
    );
}

/// T9: when the network does not answer in time, the reply shows what the live state holds; OPLOG off sends no line.
#[tokio::test]
async fn the_reply_after_a_timeout() {
    let Some((mut m, ctx, log, net, _id, _db)) =
        started_on("mode_timeout", "", network(true, true), |a: &Action| {
            if matches!(a, Action::Mode { .. }) {
                Outcome::TimedOut
            } else {
                Outcome::Confirmed
            }
        })
        .await
    else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "MODE #cs-a +l 12").await,
        (
            true,
            vec![
                mode_act("+l", &["12"]),
                notice(CAROL, "Mode for #cs-a is now: + "),
            ]
        )
    );
}

/// CLEARMODECommand.cc 47-112: the usage (true), the preamble at 400 (the empty notice as typed), then X's
/// `CLEARMODE` of `mstnipklrDcCuMZ`, the notice (156) with the channel's name and, under OPLOG, its line.
#[tokio::test]
async fn clearmode() {
    let Some((mut m, ctx, log, net, id, _db)) = started("clearmode", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "CLEARMODE").await,
        (true, vec![notice(ALICE, "SYNTAX: CLEARMODE <#channel>")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "CLEARMODE #cs-a").await,
        (
            false,
            vec![notice(
                BOB,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "CLEARMODE #cs-a").await,
        (false, vec![notice(ALICE, "I'm not in that channel!")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let mut gone = network_state(true, true);
    gone.channels.remove(&casefold("#cs-a"));
    assert_eq!(
        run(&mut m, &ctx, &log, &gone, ALICE, "CLEARMODE #CS-A").await,
        (
            false,
            vec![notice(ALICE, "Sorry, the channel #CS-A is empty")]
        )
    );
    let clear = Action::ClearMode {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        modes: "mstnipklrDcCuMZ".into(),
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "CLEARMODE #CS-A").await,
        (
            true,
            vec![
                clear.clone(),
                notice(ALICE, "#cs-a: Cleared channel modes.")
            ]
        )
    );
    m.cache.channel_mut(id).unwrap().record.flags = crate::cache::records::channel_flags::F_OPLOG;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "CLEARMODE #cs-a").await,
        (
            true,
            vec![
                clear,
                notice(ALICE, "#cs-a: Cleared channel modes."),
                wallchops("alice (alice) cleared channel modes."),
            ]
        )
    );
}

/// An admin's MODE that succeeds gets its `adminlog` row; Admin has 75 on `#cs-a`, so here it is refused.
#[tokio::test]
async fn mode_adminlog() {
    let Some((mut m, ctx, log, net, id, db)) = started("mode_adminlog", ADMIN_IPR).await else {
        return;
    };
    m.cache.unbind(BOB);
    assert!(m.cache.bind(BOB, 1, 1));
    let (ok, _) = run(&mut m, &ctx, &log, &net, BOB, "MODE #cs-a +t").await;
    assert!(!ok);
    m.cache.level_mut(1, id).unwrap().record.access = 100;
    let (ok, _) = run(&mut m, &ctx, &log, &net, BOB, "MODE #cs-a +t").await;
    assert!(ok);
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "MODE".to_owned(), "#cs-a +t".to_owned())]
    );
}

/// T23, as GNUWorld: MODE's change goes through `changeModes`' filter (src/server.cc 2037-2096). A ban the channel
/// has is not sent again and the signs are written once per turn; a change of nothing but such letters sends no act.
/// The replies, the ban line and OPLOG are MODE's own, as they were typed.
#[tokio::test]
async fn the_change_filtered_as_change_modes() {
    let mut state = network_state(true, true);
    let banned = rustworld_mesh::testkit::StateBuilder::new()
        .ban("#cs-a", "*!*@bad.example", "x")
        .build();
    state
        .channels
        .get_mut(&casefold("#cs-a"))
        .unwrap()
        .bans
        .clone_from(&banned.channels[&casefold("#cs-a")].bans);
    let net = std::sync::Arc::new(state);
    let Some((mut m, ctx, log, net, id, _db)) =
        started_on("mode_filtered", "", net, |_: &Action| Outcome::Confirmed).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags = crate::cache::records::channel_flags::F_OPLOG;
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "MODE #cs-a +t+bb *!*@BAD.example *!*@new.example",
    )
    .await;
    assert!(ok);
    assert_eq!(acts[0], mode_act("+tb", &["*!*@new.example"]));
    assert_eq!(
        acts[3],
        wallchops("alice (alice) set mode: +t+bb *!*@BAD.example *!*@new.example ")
    );
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "MODE #cs-a +b *!*@bad.example",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "Mode for #cs-a is now: + "),
            notice(ALICE, "Ban-modes set for: *!*@bad.example"),
            wallchops("alice (alice) set mode: +b *!*@bad.example "),
        ]
    );
}

/// MODECommand.cc 109-286: `R` (and `Z`, `A`, `U`) is no letter MODE knows, so a user's MODE never sends it: `-R`
/// or `+R` alone is the usage with nothing sent, and with other letters only those go. X's own `+R` (the reop, the
/// joins) is not MODE's.
#[tokio::test]
async fn mode_never_sends_r() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("mode_r", "").await else {
        return;
    };
    let usage = notice(ALICE, "SYNTAX: MODE <#channel> <modes> [arguments]");
    for line in ["MODE #cs-a -R", "MODE #cs-a +R", "MODE #cs-a -RZAU"] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, line).await,
            (true, vec![usage.clone()]),
            "{line}"
        );
    }
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a -R+t").await;
    assert!(ok);
    assert_eq!(acts[0], mode_act("+t", &[]));
    assert!(
        !acts
            .iter()
            .any(|a| matches!(a, Action::Mode { modes, .. } if modes.contains('R'))),
        "{acts:?}"
    );
}

/// T40: what MODE keeps and `Channel::parseModes` refuses (a key with a comma or a leading `:`, a limit of 0 or past
/// `INT_MAX`, a mask with a leading `:`) sends nothing; MODE's replies and OPLOG are unchanged, as GNUWorld ignores
/// `xServer::Mode`'s result (MODECommand.cc 299-317).
#[tokio::test]
async fn the_change_parsed_as_parse_modes() {
    let Some((mut m, ctx, log, net, id, _db)) =
        started_on("mode_parsed", "", network(true, true), |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags = crate::cache::records::channel_flags::F_OPLOG;
    for (line, oplog) in [
        ("MODE #cs-a +tk a,b", "+tk a,b "),
        ("MODE #cs-a +tk :ab", "+tk :ab "),
        ("MODE #cs-a +tl 0", "+tl 0"),
        ("MODE #cs-a +tl 2147483648", "+tl 2147483648"),
    ] {
        let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, line).await;
        assert!(ok, "{line}");
        assert_eq!(
            acts,
            [
                notice(ALICE, "Mode for #cs-a is now: + "),
                wallchops(&format!("alice (alice) set mode: {oplog}")),
            ],
            "{line}"
        );
    }
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "MODE #cs-a +tb :a!b@c").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "Mode for #cs-a is now: + "),
            notice(ALICE, "Ban-modes set for: :a!b@c"),
            wallchops("alice (alice) set mode: +tb :a!b@c "),
        ]
    );
}
