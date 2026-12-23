//! INVITE against GNUWorld (INVITECommand.cc), on the seeded database: `#cs-a` with alice
//! 500, bob 200, carol 100 and Admin 75.

use rustworld_mesh::{Action, Source};

use super::*;
use crate::cache::load::{Key, Row};
use crate::cache::records::Ban;
use crate::commands::chantest::{notice, run, started};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, ASK_NOW, CAROL, ME, user_id};

/// X's invite of `to` to `#cs-a`.
fn invited(to: SessionId) -> Action {
    Action::Invite {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        target: to,
    }
}

/// INVITECommand.cc 43-56: the usage (true), not logged in (false); then each channel in turn, each refusal told and
/// the next one tried: not registered (7, as typed), X not in it (18), access below 100 (3), banned at 75 or more;
/// a channel not on the network gets nothing. Always true. Each channel looked up is marked used.
#[tokio::test]
async fn invite_refusals_and_the_invite() {
    let Some((mut m, ctx, log, net, id, _db)) = started("invite_refusals", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "INVITE").await,
        (
            true,
            vec![notice(
                ALICE,
                "SYNTAX: INVITE <#channel> <#channel> <#channel> ... "
            )]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "INVITE #cs-a").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    m.cache.channel_mut(id).unwrap().rt.last_used = 0;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "INVITE #Nope #CS-A").await,
        (
            true,
            vec![
                notice(ALICE, "The channel #Nope doesn't appear to be registered"),
                invited(ALICE),
            ]
        )
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.last_used, ASK_NOW);
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "INVITE #cs-b").await,
        (true, vec![notice(ALICE, "I'm not in that channel!")])
    );
    // Not on the network: `Invite` by name finds no channel and sends nothing.
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "INVITE #cs-b").await,
        (true, vec![])
    );
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "INVITE #cs-a").await,
        (
            true,
            vec![notice(
                CAROL,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 100;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "INVITE #cs-a").await,
        (true, vec![invited(CAROL)])
    );
}

/// INVITECommand.cc 96-100: a ban at level 75 or more refuses the invite with its notice; one at 74 does not.
#[tokio::test]
async fn invite_ban_notice() {
    let Some((mut m, ctx, log, net, id, _db)) = started("invite_ban", "").await else {
        return;
    };
    let ban = |level| Ban {
        id: 1,
        channel_id: id,
        banmask: "*!*@real.example".into(),
        level,
        ..Default::default()
    };
    let key = Key::Ban {
        id: 1,
        channel_id: id,
    };
    m.cache.apply(&key, Some(Row::Ban(ban(75))));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "INVITE #cs-a").await,
        (
            true,
            vec![notice(
                CAROL,
                "Can't invite you to channel #cs-a, you are banned"
            )]
        )
    );
    m.cache.apply(&key, Some(Row::Ban(ban(74))));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "INVITE #cs-a").await,
        (true, vec![invited(CAROL)])
    );
}

/// INVITECommand.cc 58-75: the comma form, from a second word with a comma, reads the rest of the line split on
/// commas, its pieces 0 to 9 (10 channels); the space form, where GNUWorld reads words 1 to 9 of the line (9
/// channels), reads 10 as well (T12, user decision 2026-12-23).
#[tokio::test]
async fn invite_caps() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("invite_caps", "").await else {
        return;
    };
    let names: Vec<String> = (1..=12).map(|i| format!("#n{i}")).collect();
    let not_reg = |n: &str| {
        notice(
            ALICE,
            &format!("The channel {n} doesn't appear to be registered"),
        )
    };
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        &format!("INVITE {}", names.join(" ")),
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        names[..10].iter().map(|n| not_reg(n)).collect::<Vec<_>>()
    );
    let (_, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        &format!("INVITE {}", names.join(",")),
    )
    .await;
    assert_eq!(
        acts,
        names[..10].iter().map(|n| not_reg(n)).collect::<Vec<_>>()
    );
    // The comma form takes the rest of the line: a space stays in a piece; empty pieces are dropped.
    let (_, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "INVITE #n1,,#cs-a, #n2 #cs-a",
    )
    .await;
    assert_eq!(
        acts,
        [not_reg("#n1"), invited(ALICE), not_reg(" #n2 #cs-a"),]
    );
}
