//! mod-cloner end to end on the fake mesh: the core user pool, the module and a permitted account driving it by private
//! messages to its pseudo-user. Written from the documented behaviour (GNUWorld's mod.cloner), not the implementation.
//!
//! The fake mesh applies introductions and quits to the network state but leaves joins and messages alone, so those
//! are checked as the actions the clones submitted (a join as `Action::Join`, a message as `Action::Message`), and a
//! test that needs a join to be true in the state (a CYCLE keeps the channels) applies it with `Env::apply_joins`.
#![allow(clippy::unwrap_used)]

mod cloner;
mod common;

use std::collections::BTreeSet;

use cloner::*;
use common::*;
use rustworld_mesh::fake::OutcomePolicy;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, InboundTarget, MsgKind, MsgTarget, SessionId};

fn casefold(s: &str) -> String {
    ircu3_core::rules::casefold_rfc1459(s)
}

/// LOADCLONES 40 -irkx: 40 users of the member within 3 s, with `+d` (clonemode), `+k`, `+x`, an account of
/// `fakeaccount`, a `~` ident of `fakeuser`, a host of `fakehost`, the clone description and a valid random nick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loadclones_with_flags_makes_forty_clones_with_the_right_identity() {
    let env = Env::start(Opts::default()).await;
    assert_eq!(env.cmd("LOADCLONES 40 -irkx").await, ["Queuing 40 Clones"]);
    env.wait_clones(40, 3).await;
    let clones = env.clones();
    let mut nicks = BTreeSet::new();
    for (_, u) in &clones {
        assert!(u.umodes.deaf, "{} lacks +d", u.nick);
        assert!(u.umodes.chserv, "{} lacks +k", u.nick);
        assert!(u.umodes.hidden_host, "{} lacks +x", u.nick);
        assert!(!u.umodes.pseudo_oper, "{} has +o without -o", u.nick);
        let account = u.account.as_deref().unwrap();
        assert!(FAKEACCOUNTS.contains(&account), "account {account}");
        let ident = u
            .ident
            .strip_prefix('~')
            .unwrap_or_else(|| panic!("ident {}", u.ident));
        assert!(FAKEUSERS.contains(&ident), "ident {}", u.ident);
        assert!(FAKEHOSTS.contains(&u.host.as_str()), "host {}", u.host);
        assert_eq!(u.realname, "This is a clone, this is only a clone...");
        assert!((5..=9).contains(&u.nick.len()), "nick {}", u.nick);
        assert!(
            u.nick.bytes().all(|b| (b'A'..=b'y').contains(&b)),
            "nick {}",
            u.nick
        );
        assert!(
            nicks.insert(u.nick.to_ascii_lowercase()),
            "nick twice: {}",
            u.nick
        );
    }
    // No flags: no `~`, no account, no +k/+x; the clonemode stays.
    assert_eq!(env.cmd("LOADCLONES 5").await, ["Queuing 5 Clones"]);
    env.wait_clones(45, 3).await;
    let first = sessions(&clones);
    let plain: Vec<_> = env
        .clones()
        .into_iter()
        .filter(|(s, _)| !first.contains(s))
        .collect();
    assert_eq!(plain.len(), 5);
    for (_, u) in plain {
        assert!(u.account.is_none() && !u.ident.starts_with('~'));
        assert!(u.umodes.deaf && !u.umodes.chserv && !u.umodes.hidden_host);
    }
    env.finish().await;
}

/// A clone loaded with -o shows as an operator when the grant has `o`; without it the command is refused and nothing
/// is queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clone_with_o_is_an_operator_only_when_the_grant_has_o() {
    let env = Env::start(Opts::default()).await;
    assert_eq!(env.cmd("LOADCLONES 3 -o").await, ["Queuing 3 Clones"]);
    env.wait_clones(3, 3).await;
    assert!(env.clones().iter().all(|(_, u)| u.umodes.pseudo_oper));
    env.finish().await;

    let env = Env::start(Opts {
        umodes: "idkx",
        ..Opts::default()
    })
    .await;
    let reply = env.cmd("LOADCLONES 3 -o").await;
    assert_eq!(reply.len(), 1, "{reply:?}");
    assert!(
        reply[0].contains("-o") && !reply[0].starts_with("Queuing"),
        "{reply:?}"
    );
    pause(1500).await;
    assert!(
        env.clones().is_empty(),
        "clones were made though -o was refused"
    );
    env.finish().await;
}

/// JOIN: an open channel takes every clone, a +i channel none, a channel with a ban matching the clones none, and a
/// ban on one host only keeps out the clones of that host. An unknown channel is answered, not joined.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_follows_the_channels_join_rules() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40").await;
    env.wait_clones(40, 3).await;
    let all = sessions(&env.clones());

    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("JOIN #open").await, ["Done. 40 clones joined."]);
    let joined = env.joins_since(start, "#open");
    assert_eq!(joined.len(), 40);
    assert_eq!(joined.iter().copied().collect::<BTreeSet<_>>(), all);

    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("JOIN #inv").await, ["Done. 0 clones joined."]);
    assert_eq!(env.cmd("JOIN #ban").await, ["Done. 0 clones joined."]);
    assert_eq!(
        env.cmd("JOIN nochannel").await,
        ["Unable to locate that channel."]
    );
    assert!(
        env.fake.submitted()[start..]
            .iter()
            .all(|(_, a)| !matches!(a, Action::Join { .. }))
    );

    // A count limits it; the channel name without `#` is found.
    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("JOIN open 7").await, ["Done. 7 clones joined."]);
    assert_eq!(env.joins_since(start, "#open").len(), 7);

    // A ban on one host of the list: only the clones of the other hosts join.
    let mut state = (*env.fake.state()).clone();
    let extra = StateBuilder::new()
        .user(PERM, "Perm", "p", "perm.test", "10.0.0.1")
        .member("#hostban", PERM, true, false)
        .ban("#hostban", "*!*@clone.fbi.gov", "x")
        .build();
    state.channels.insert(
        casefold("#hostban"),
        extra.channels[&casefold("#hostban")].clone(),
    );
    env.fake.push_live(state, vec![]);
    pause(100).await;
    let expect = env
        .clones()
        .iter()
        .filter(|(_, u)| u.host != "clone.fbi.gov")
        .count();
    let start = env.fake.submitted().len();
    assert_eq!(
        env.cmd("JOIN #hostban").await,
        [format!("Done. {expect} clones joined.")]
    );
    let joined = env.joins_since(start, "#hostban");
    assert_eq!(joined.len(), expect);
    let state = env.fake.state();
    assert!(
        joined
            .iter()
            .all(|s| state.users[s].host != "clone.fbi.gov")
    );
    env.finish().await;
}

/// SAYALL #chan text: every one of the 40 clones sends it, once, as itself. NOTICEALL and ACTALL send their kinds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sayall_is_sent_by_every_clone_once() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40").await;
    env.wait_clones(40, 3).await;
    let all = sessions(&env.clones());

    let start = env.fake.submitted().len();
    assert!(env.cmd("SAYALL #open hello there  world").await.is_empty());
    let msgs = env.channel_messages(start, "#open");
    assert_eq!(msgs.len(), 40, "{msgs:?}");
    assert!(
        msgs.iter()
            .all(|(_, k, t)| *k == MsgKind::Privmsg && t == "hello there  world")
    );
    assert_eq!(msgs.iter().map(|m| m.0).collect::<BTreeSet<_>>(), all);

    let start = env.fake.submitted().len();
    env.cmd("NOTICEALL #open heads up").await;
    let msgs = env.channel_messages(start, "#open");
    assert_eq!(msgs.len(), 40);
    assert!(
        msgs.iter()
            .all(|(_, k, t)| *k == MsgKind::Notice && t == "heads up")
    );

    let start = env.fake.submitted().len();
    env.cmd("actall #open waves").await;
    let msgs = env.channel_messages(start, "#open");
    assert_eq!(msgs.len(), 40);
    assert!(msgs.iter().all(|(_, _, t)| t == "\u{1}ACTION waves\u{1}"));

    // To a nick: a private message to that user.
    let start = env.fake.submitted().len();
    env.cmd("MSGALL other psst").await;
    let to_user = env.fake.submitted()[start..]
        .iter()
        .filter(|(_, a)| {
            matches!(a, Action::Message { target: MsgTarget::User(s), text, .. }
                if *s == SessionId(OTHER) && text == "psst")
        })
        .count();
    assert_eq!(to_user, 40);

    assert_eq!(
        env.cmd("SAYALL #nope hi").await,
        ["Unable to find channel: #nope"]
    );
    assert_eq!(
        env.cmd("SAYALL nobody hi").await,
        ["Unable to find nick: nobody"]
    );
    assert_eq!(
        env.cmd("SAYALL #open").await,
        ["Usage: SAYALL <#channel/nickname> <message>"]
    );
    env.finish().await;
}

/// CYCLE 1:50: half of the clones quit and as many come back, with the flags and channels they had; CYCLE OFF stops it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cycle_replaces_half_and_the_replacements_rejoin() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40 -irkx").await;
    env.wait_clones(40, 3).await;
    env.cmd("JOIN #open").await;
    env.apply_joins();
    pause(100).await;
    let before = sessions(&env.clones());
    assert_eq!(env.fake.state().channels["#open"].members.len(), 42);

    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("CYCLE 1:50").await, ["Cycle set to 1:50.000000"]);
    until_secs(4, "20 quits", || env.quits_since(start).len() >= 20).await;
    // Stop right after the first round: the replacements come with the next tick.
    assert_eq!(env.cmd("CYCLE OFF").await, ["Cycle stopped."]);
    let quits = env.quits_since(start);
    assert_eq!(quits.len(), 20, "{quits:?}");
    assert!(quits.iter().all(|(s, _)| before.contains(s)));
    until_secs(4, "the replacements", || {
        let c = sessions(&env.clones());
        c.len() == 40 && c.difference(&before).count() == 20
    })
    .await;
    let clones = env.clones();
    let new: Vec<_> = clones.iter().filter(|(s, _)| !before.contains(s)).collect();
    for (s, u) in &new {
        assert!(u.ident.starts_with('~') && u.account.is_some(), "{u:?}");
        assert!(
            u.umodes.chserv && u.umodes.hidden_host && u.umodes.deaf,
            "{u:?}"
        );
        until_secs(3, "a replacement to rejoin", || {
            env.joins_since(start, "#open").contains(s)
        })
        .await;
    }
    let rejoined: BTreeSet<_> = env.joins_since(start, "#open").into_iter().collect();
    assert_eq!(rejoined, new.iter().map(|(s, _)| *s).collect());
    // Off: it stays at 40 and nobody else quits.
    pause(2300).await;
    assert_eq!(env.clones().len(), 40);
    assert_eq!(env.quits_since(start).len(), 20);
    env.finish().await;
}

/// CYCLE with bad arguments gets GNUWorld's replies and sets nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_cycle_arguments_get_the_error_replies() {
    let env = Env::start(Opts::default()).await;
    let usage = "Usage: CYCLE <OFF | time:pct>";
    for bad in [
        "CYCLE",
        "CYCLE 5",
        "CYCLE 5:",
        "CYCLE :50",
        "CYCLE 1:2:3",
        "CYCLE :",
        "CYCLE ::",
    ] {
        assert_eq!(env.cmd(bad).await, [usage], "{bad}");
    }
    for bad in ["CYCLE 0:50", "CYCLE -3:50", "CYCLE abc:50"] {
        assert_eq!(
            env.cmd(bad).await,
            ["Cycle time must be greater than 0."],
            "{bad}"
        );
    }
    for bad in [
        "CYCLE 5:abc",
        "CYCLE 5:nan",
        "CYCLE 5:inf",
        "CYCLE 5:1e99",
        "CYCLE 5:%",
    ] {
        assert_eq!(env.cmd(bad).await, ["Invalid percentage."], "{bad}");
    }
    for bad in ["CYCLE 5:101", "CYCLE 5:-1", "CYCLE 5:100.5", "CYCLE 5:1e30"] {
        assert_eq!(
            env.cmd(bad).await,
            ["Cycle percentage must be between 0 and 100."],
            "{bad}"
        );
    }
    assert_eq!(env.cmd("CYCLE OFF").await, ["Cycle not running."]);
    assert_eq!(env.cmd("CYCLE 5:50").await, ["Cycle set to 5:50.000000"]);
    assert_eq!(env.cmd("cycle off").await, ["Cycle stopped."]);
    assert_eq!(
        env.cmd("CYCLE 0:0").await,
        ["Cycle time must be greater than 0."]
    );
    assert_eq!(env.cmd("CYCLE 3:0").await, ["Cycle set to 3:0.000000"]);
    assert_eq!(env.cmd("CYCLE 3:100").await, ["Cycle set to 3:100.000000"]);
    env.finish().await;
}

/// A CYCLE of 0 percent, or of a share that rounds down to no clone, quits nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cycle_of_nothing_quits_nobody() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 10").await;
    env.wait_clones(10, 3).await;
    let start = env.fake.submitted().len();
    env.cmd("CYCLE 1:0").await;
    env.cmd("CYCLE 1:5").await;
    pause(2300).await;
    assert!(env.quits_since(start).is_empty());
    assert_eq!(env.clones().len(), 10);
    env.finish().await;
}

/// QUITALL (and KILLALL) quit every clone with the reason and empty the state; QUIT n quits n; bad counts are answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitall_and_quit_empty_the_clones() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40").await;
    env.wait_clones(40, 3).await;
    let all = sessions(&env.clones());

    assert_eq!(env.cmd("QUIT 0").await, ["Invalid number of clones."]);
    assert_eq!(env.cmd("QUIT 41").await, ["Invalid number of clones."]);
    assert_eq!(env.cmd("QUIT -1").await, ["Usage: QUIT <#> [reason]"]);
    assert_eq!(env.cmd("QUIT many").await, ["Usage: QUIT <#> [reason]"]);
    assert_eq!(env.cmd("QUIT").await, ["Usage: QUIT <#> [reason]"]);
    assert_eq!(env.clones().len(), 40, "a refused QUIT quit someone");

    let start = env.fake.submitted().len();
    assert_eq!(
        env.cmd("QUIT 10 so long").await,
        ["Done. 10 clones have been killed."]
    );
    env.wait_clones(30, 3).await;
    assert!(env.quits_since(start).iter().all(|(_, r)| r == "so long"));

    let start = env.fake.submitted().len();
    assert_eq!(
        env.cmd("QUITALL bye").await,
        ["Done. 30 clones have been killed."]
    );
    env.wait_clones(0, 3).await;
    let quits = env.quits_since(start);
    assert_eq!(quits.len(), 30);
    assert!(quits.iter().all(|(s, r)| all.contains(s) && r == "bye"));
    // Nobody is left to speak, and the module still answers.
    let start = env.fake.submitted().len();
    env.cmd("SAYALL #open anyone?").await;
    assert!(env.channel_messages(start, "#open").is_empty());
    assert_eq!(
        env.cmd("KILLALL").await,
        ["Done. 0 clones have been killed."]
    );
    // And it can load again.
    env.cmd("LOADCLONES 3").await;
    env.wait_clones(3, 3).await;
    env.finish().await;
}

/// At the grant limit the answer says how many fit; the clones that fit are made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_for_the_grant_queues_what_fits() {
    // A grant of 10 users on the member, one of which is the Cloner.
    let env = Env::start(Opts {
        grant: 10,
        ..Opts::default()
    })
    .await;
    assert_eq!(
        env.cmd("LOADCLONES 20").await,
        ["Queuing 9 Clones (20 asked; the network grant allows 9 more)"]
    );
    env.wait_clones(9, 3).await;
    // Full now: nothing more fits.
    assert_eq!(
        env.cmd("LOADCLONES 1").await,
        ["Queuing 0 Clones (1 asked; the network grant allows 0 more)"]
    );
    pause(1300).await;
    assert_eq!(env.clones().len(), 9);
    env.finish().await;
}

/// LOADCLONES with an absurd count is bounded by the grant, or by max_clones when that is lower; nothing overflows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_absurd_loadclones_count_is_bounded() {
    let env = Env::start(Opts {
        grant: 12,
        ..Opts::default()
    })
    .await;
    assert_eq!(
        env.cmd("LOADCLONES 999999999").await,
        ["Queuing 11 Clones (999999999 asked; the network grant allows 11 more)"]
    );
    env.wait_clones(11, 3).await;
    let reply = env.cmd("LOADCLONES 99999999999999999999999999").await;
    assert_eq!(reply.len(), 1, "{reply:?}");
    assert!(
        reply[0].starts_with("Queuing 0 Clones (") && reply[0].ends_with("allows 0 more)"),
        "{reply:?}"
    );
    env.finish().await;

    let env = Env::start(Opts {
        max_clones: 50,
        ..Opts::default()
    })
    .await;
    assert_eq!(
        env.cmd("LOADCLONES 999999999").await,
        ["Queuing 50 Clones (999999999 asked; max_clones is 50)"]
    );
    env.wait_clones(50, 4).await;
    pause(1300).await;
    assert_eq!(env.clones().len(), 50, "max_clones was exceeded");
    assert_eq!(
        env.cmd("LOADCLONES 1").await,
        ["Queuing 0 Clones (1 asked; max_clones is 50)"]
    );
    env.finish().await;
}

/// LOADCLONES with a bad count or without one is answered and queues nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_loadclones_arguments_are_answered() {
    let env = Env::start(Opts::default()).await;
    assert_eq!(
        env.cmd("LOADCLONES").await,
        ["Usage: LOADCLONES <# of clones> [-iorkx]"]
    );
    for bad in [
        "LOADCLONES 0",
        "LOADCLONES -5",
        "LOADCLONES abc",
        "LOADCLONES -99999999999999999999",
    ] {
        assert_eq!(
            env.cmd(bad).await,
            ["LOADCLONES: Invalid number of clones"],
            "{bad}"
        );
    }
    // Unknown flags and a flag word without a dash are ignored.
    assert_eq!(env.cmd("LOADCLONES 2 -zq").await, ["Queuing 2 Clones"]);
    assert_eq!(env.cmd("LOADCLONES 2 irkx").await, ["Queuing 2 Clones"]);
    env.wait_clones(4, 3).await;
    assert!(
        env.clones()
            .iter()
            .all(|(_, u)| u.account.is_none() && !u.ident.starts_with('~'))
    );
    env.finish().await;
}

/// Unloading the module quits every clone (and its own pseudo-user).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unloading_the_module_quits_every_clone() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40").await;
    env.wait_clones(40, 3).await;
    let all = sessions(&env.clones());
    let start = env.fake.submitted().len();
    env.core.unload("cloner").await.unwrap();
    env.wait_clones(0, 5).await;
    let quit: BTreeSet<_> = env.quits_since(start).into_iter().map(|(s, _)| s).collect();
    assert!(all.is_subset(&quit), "not every clone was quit");
    env.finish().await;
}

/// Polls `SAYALL` until the module has `n` clones to speak with; returns the sessions that spoke the last time.
async fn wait_known(env: &Env, n: usize) -> BTreeSet<SessionId> {
    for round in 0..400 {
        let start = env.fake.submitted().len();
        env.cmd(&format!("SAYALL #open probe{round}")).await;
        let spoke: BTreeSet<_> = env
            .channel_messages(start, "#open")
            .into_iter()
            .map(|m| m.0)
            .collect();
        if spoke.len() == n {
            return spoke;
        }
        pause(10).await;
    }
    panic!("the restored module does not know {n} clones");
}

/// A hot upgrade (the core's freeze, hand-over and restore, as `rustworld ctl upgrade` does it; the CLI test drives the
/// real binary but its fake backend cannot be scripted) keeps the clones, and the restored module still controls them.
///
/// The old process quits nobody. The new fake mesh did not introduce the restored clones itself, so it leaves them in
/// the state after a quit: the quits are checked as submitted actions. Loading more clones after the upgrade is not
/// tried: a new `FakeMesh` numbers its sessions from the same base as the old one, so the first new session would equal
/// one handed over (a fake-only artefact as far as known).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hot_upgrade_keeps_the_clones_under_the_modules_control() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 40 -irkx").await;
    env.wait_clones(40, 3).await;
    let all = sessions(&env.clones());
    assert!(env.quits_since(0).is_empty());

    let env = env.upgrade().await;
    assert_eq!(sessions(&env.clones()), all, "the clones changed hands");
    assert!(env.quits_since(0).is_empty(), "the upgrade quit someone");

    // The module learns of its clones when the core announces them after the first Ready.
    assert_eq!(wait_known(&env, 40).await, all);
    let start = env.fake.submitted().len();
    env.cmd("SAYALL #open after the upgrade").await;
    let msgs = env.channel_messages(start, "#open");
    assert_eq!(msgs.len(), 40);
    assert_eq!(msgs.iter().map(|m| m.0).collect::<BTreeSet<_>>(), all);
    assert!(msgs.iter().all(|(_, _, t)| t == "after the upgrade"));
    // Joins work as the clones.
    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("JOIN #open").await, ["Done. 40 clones joined."]);
    assert_eq!(env.joins_since(start, "#open").len(), 40);

    let start = env.fake.submitted().len();
    assert_eq!(
        env.cmd("QUITALL").await,
        ["Done. 40 clones have been killed."]
    );
    let quit: BTreeSet<_> = env.quits_since(start).into_iter().map(|(s, _)| s).collect();
    assert!(all.is_subset(&quit) && quit.len() == 40);
    env.finish().await;
}

/// A second hot upgrade right after the first still keeps the clones.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_hot_upgrades_in_a_row_keep_the_clones() {
    let env = Env::start(Opts::default()).await;
    env.cmd("LOADCLONES 10").await;
    env.wait_clones(10, 3).await;
    let all = sessions(&env.clones());
    let env = env.upgrade().await.upgrade().await;
    assert_eq!(sessions(&env.clones()), all);
    assert!(env.quits_since(0).is_empty());
    assert_eq!(wait_known(&env, 10).await, all);
    env.finish().await;
}

/// Commands from anyone not permitted get no reply and do nothing: a user with another account, one without, a NOTICE,
/// a channel message; operators only while allow_opers is true; the account compares case-insensitively.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_permitted_senders_are_answered() {
    let env = Env::start(Opts::default()).await;
    for text in [
        "SHOWCOMMANDS",
        "HELP HELP",
        "LOADCLONES 10 -irkx",
        "QUITALL",
        "JOIN #open",
        "CYCLE 1:50",
    ] {
        assert!(
            env.say(OTHER, "Other", Some("someoneelse"), text)
                .await
                .is_empty(),
            "{text}"
        );
        assert!(env.say(ANON, "Anon", None, text).await.is_empty(), "{text}");
    }
    // An account that is only a prefix or a superstring of the permitted one is not permitted.
    assert!(
        env.say(OTHER, "Other", Some("mriro"), "LOADCLONES 3")
            .await
            .is_empty()
    );
    assert!(
        env.say(OTHER, "Other", Some("mrironx"), "LOADCLONES 3")
            .await
            .is_empty()
    );
    assert!(
        env.say(OTHER, "Other", Some(""), "LOADCLONES 3")
            .await
            .is_empty()
    );
    // A NOTICE from the permitted user, and a channel message, are ignored.
    env.send(
        PERM,
        "Perm",
        Some(PERMITTED),
        MsgKind::Notice,
        "LOADCLONES 3",
    );
    env.fake.deliver(inbound(
        PERM,
        "Perm",
        Some(PERMITTED),
        false,
        InboundTarget::Channel("#open".into()),
        MsgKind::Privmsg,
        "LOADCLONES 3",
    ));
    // An unknown or empty command from a permitted user is ignored too.
    assert!(env.cmd("DANCE").await.is_empty());
    assert!(env.cmd("").await.is_empty());
    assert!(env.cmd("   ").await.is_empty());
    pause(1300).await;
    assert!(
        env.clones().is_empty(),
        "an unpermitted command loaded clones"
    );
    assert!(env.replies_since(0, OTHER).is_empty() && env.replies_since(0, ANON).is_empty());

    // The permitted account in any case, and an operator without a permitted account.
    assert_eq!(
        env.say(OTHER, "Other", Some("MRIRON"), "LOADCLONES 2")
            .await,
        ["Queuing 2 Clones"]
    );
    assert_eq!(
        env.say(OPER, "Op", None, "LOADCLONES 2").await,
        ["Queuing 2 Clones"]
    );
    env.wait_clones(4, 3).await;
    env.finish().await;

    // allow_opers = false: the operator is no longer let in, the permitted account still is.
    let env = Env::start(Opts {
        allow_opers: false,
        ..Opts::default()
    })
    .await;
    assert!(env.say(OPER, "Op", None, "LOADCLONES 2").await.is_empty());
    assert_eq!(env.cmd("LOADCLONES 1").await, ["Queuing 1 Clones"]);
    env.wait_clones(1, 3).await;
    env.finish().await;
}

/// A sender who is not in the network state is judged by the account the message carries; it is no operator.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sender_missing_from_the_state_is_not_an_operator() {
    let env = Env::start(Opts::default()).await;
    assert!(env.say(999, "Ghost", None, "LOADCLONES 2").await.is_empty());
    assert_eq!(
        env.say(999, "Ghost", Some("mriron"), "LOADCLONES 2").await,
        ["Queuing 2 Clones"]
    );
    env.finish().await;
}

/// SHOWCOMMANDS and HELP answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn showcommands_and_help_answer() {
    let env = Env::start(Opts::default()).await;
    let lines = env.cmd("SHOWCOMMANDS").await;
    assert_eq!(lines.len(), 3, "{lines:?}");
    for c in [
        "LOADCLONES",
        "CYCLE",
        "JOIN",
        "PART",
        "QUITALL",
        "SAYALL",
        "ACTALL",
        "NOTICEALL",
    ] {
        assert!(lines[1].contains(c), "{c} missing from {lines:?}");
    }
    assert!(env.cmd("HELP LOADCLONES").await[0].starts_with("LOADCLONES <# of clones> [-iorkx]"));
    assert!(env.cmd("HELP NOSUCH").await.is_empty());
    assert!(env.cmd("HELP").await.is_empty());
    env.finish().await;
}

/// A clone the core refuses (here: every introduce refused for a moment) is asked for again, and the burst goes on:
/// every clone lands in the end. A real nick collision cannot be provoked on the fake mesh: the module draws nicks that
/// are not in the state it was handed, and the fake mesh's state is that state, so a refusal is injected with the
/// outcome policy instead; it takes the same Refused path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_clones_are_asked_again_and_the_burst_goes_on() {
    let env = Env::start(Opts {
        burst: 5,
        ..Opts::default()
    })
    .await;
    env.fake.set_policy(OutcomePolicy::RefuseScope {
        scope: "pseudo".into(),
        reason: "nick in use".into(),
    });
    let start = env.fake.submitted().len();
    assert_eq!(env.cmd("LOADCLONES 12").await, ["Queuing 12 Clones"]);
    until_secs(4, "the first burst to be introduced", || {
        env.fake.submitted()[start..]
            .iter()
            .any(|(_, a)| matches!(a, Action::Introduce(_)))
    })
    .await;
    env.fake.set_policy(OutcomePolicy::ConfirmAll);
    env.wait_clones(12, 8).await;
    let introduced = env.fake.submitted()[start..]
        .iter()
        .filter(|(_, a)| matches!(a, Action::Introduce(_)))
        .count();
    assert!(introduced > 12, "no clone was refused and asked again");
    // Still working: the module answers and controls what landed.
    assert_eq!(
        env.cmd("QUITALL").await,
        ["Done. 12 clones have been killed."]
    );
    env.wait_clones(0, 3).await;
    env.finish().await;
}
