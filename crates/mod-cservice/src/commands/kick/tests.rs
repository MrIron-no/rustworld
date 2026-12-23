//! KICK against GNUWorld (KICKCommand.cc), on the seeded database: `#cs-a` with alice 500, bob 200, carol 100 and
//! Admin 75; X, alice, bob, carol (`+x`) and dave (`+k`) on it.

use rustworld_mesh::{Action, SessionId, Source};

use crate::commands::chantest::{notice, run, started};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, BOB, CAROL, ME, user_id};

/// X's kick of `who` from `#cs-a` with `reason`.
fn kicked(who: SessionId, reason: &str) -> Action {
    Action::Kick {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        target: who,
        reason: reason.into(),
    }
}

/// KICKCommand.cc 44-95 in order: the usage with fewer than three words (true), not logged in, not registered (7),
/// X not in it (18), access below 50 (3), not on the network (4, the channel's name).
#[tokio::test]
async fn kick_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, _db)) = started("kick_refusals", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a").await,
        (
            true,
            vec![notice(
                ALICE,
                "SYNTAX: KICK <#channel> <nicks | *!*@*.host> [reason]"
            )]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a bob").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #Nope bob").await,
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
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a bob").await,
        (false, vec![notice(ALICE, "I'm not in that channel!")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 49;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "KICK #cs-a bob").await,
        (
            false,
            vec![notice(
                CAROL,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 50;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "KICK #cs-a bob").await,
        (true, vec![kicked(BOB, "(carol) No reason supplied")])
    );
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #CS-B bob").await,
        (
            false,
            vec![notice(ALICE, "Sorry, the channel #cs-b is empty")]
        )
    );
}

/// KICKCommand.cc 137-145, 177-196: nicks, comma-separated in the third word, each refusal ending the command:
/// unknown (5, as typed), not on the channel (6), a channel service (66). A nick named twice is kicked once; the
/// sender may name itself. The reason is `(<user>) <words joined by a space>`.
#[tokio::test]
async fn kick_nicks() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("kick_nicks", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a bob,Nobody").await,
        (false, vec![notice(ALICE, "I don't see Nobody anywhere")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a bob,erin").await,
        (
            false,
            vec![notice(ALICE, "I can't find erin on channel #cs-a")]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a gus").await,
        (
            false,
            vec![notice(ALICE, "I can't find gus on channel #cs-a")]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a DAVE").await,
        (
            false,
            vec![notice(ALICE, "I don't think dave would appreciate that.")]
        )
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "KICK #cs-a BOB,carol,,bob go   away  now"
        )
        .await,
        (
            true,
            vec![
                kicked(BOB, "(alice) go away now"),
                kicked(CAROL, "(alice) go away now"),
            ]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "KICK #cs-a alice").await,
        (true, vec![kicked(ALICE, "(alice) No reason supplied")])
    );
}

/// KICKCommand.cc 108-136: a mask is a mask only at 200 or more (else a nick nobody has, 5); it kicks every member
/// whose shown or real `nick!user@host` matches, but the sender and the channel services; a block of 1 to 31 bits is
/// refused; a mask that kicks nobody is no match (34).
#[tokio::test]
async fn kick_masks() {
    let Some((mut m, ctx, log, net, id, _db)) = started("kick_masks", "").await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 199;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "KICK #cs-a *!*@*.example").await,
        (
            false,
            vec![notice(BOB, "I don't see *!*@*.example anywhere")]
        )
    );
    m.cache.level_mut(bob, id).unwrap().record.access = 200;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "KICK #cs-a *!*@*.example bye"
        )
        .await,
        (
            true,
            vec![kicked(ALICE, "(bob) bye"), kicked(CAROL, "(bob) bye")]
        )
    );
    // Carol's hidden host and her real one both match.
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "KICK #cs-a *!*@carolacct.users.undernet.org"
        )
        .await,
        (true, vec![kicked(CAROL, "(bob) No reason supplied")])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "KICK #cs-a *!ca@real.example,carol"
        )
        .await,
        (true, vec![kicked(CAROL, "(bob) No reason supplied")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "KICK #cs-a *!*@192.0.2.0/24").await,
        (false, vec![notice(BOB, "No Match!")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "KICK #cs-a bob!*@*").await,
        (false, vec![notice(BOB, "No Match!")])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "KICK #cs-a *!*@*.example,*!*@2001:db8::/31"
        )
        .await,
        (
            false,
            vec![notice(
                BOB,
                "CIDR range for *!*@2001:db8::/31 is too wide, maximum allowed is /32"
            )]
        )
    );
}

/// B3 (audit, security M2): the kicks go as one paced batch, each member once however many targets name it.
#[tokio::test]
async fn kicks_are_one_paced_batch() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("kick_paced", "").await else {
        return;
    };
    let _ = log.take().await;
    crate::testkit::ask(
        &mut m,
        &ctx,
        &net,
        ALICE,
        "KICK #cs-a *!*@*.example,carol,*!ca@*,bob",
    )
    .await;
    let (plain, paced) = log.take().await;
    assert_eq!(plain, []);
    assert_eq!(paced.len(), 1);
    assert_eq!(paced[0].per_interval, super::KICK_BURST);
    assert_eq!(paced[0].interval, super::KICK_INTERVAL);
    assert_eq!(
        paced[0].actions,
        [
            kicked(BOB, "(alice) No reason supplied"),
            kicked(CAROL, "(alice) No reason supplied"),
        ]
    );
}

/// Re-audit (2026-12-23, security Low): one KICK kicks at most [`super::KICK_MAX_TARGETS`] members, the first found in
/// the channel's order; GNUWorld has no cap (KICKCommand.cc 103-218, `kickMembers` in src/server.cc).
#[tokio::test]
async fn one_kick_is_capped() {
    let mut b = rustworld_mesh::testkit::StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false);
    let extra = super::KICK_MAX_TARGETS as u128 + 10;
    for i in 0..extra {
        let s = 10_000 + i;
        b = b
            .user(s, &format!("m{i}"), "m", "mass.example", "198.51.100.7")
            .member("#cs-a", s, false, false);
    }
    let net = std::sync::Arc::new(b.build());
    let Some((mut m, ctx, log, net, _id, _db)) =
        crate::commands::chantest::started_on("kick_cap", "", net, |_: &Action| {
            rustworld_mesh::Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "KICK #cs-a *!*@mass.example",
    )
    .await;
    assert!(ok);
    assert_eq!(acts.len(), super::KICK_MAX_TARGETS);
    let first: Vec<SessionId> = (0..super::KICK_MAX_TARGETS as u128)
        .map(|i| SessionId(10_000 + i))
        .collect();
    let kicked: Vec<SessionId> = acts
        .iter()
        .filter_map(|a| match a {
            Action::Kick { target, .. } => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(kicked, first);
}
