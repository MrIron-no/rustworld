//! TOPIC against GNUWorld (TOPICCommand.cc), on the seeded database: `#cs-a` with alice 500, bob 200, carol 100 and
//! Admin 75.

use rustworld_mesh::{Action, Source};

use crate::commands::chantest::{notice, run, started};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, CAROL, ME, user_id};

/// X's topic on `#cs-a`.
fn topic_act(text: &str) -> Action {
    Action::Topic {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        text: text.into(),
    }
}

/// TOPICCommand.cc 48-99 in order: the usage with fewer than three words (true), not logged in, not registered (7),
/// X not in it (18), access below 50 (3), not on the network (4, as typed), then the topic: at most 145 bytes
/// (141, false), sent as `(<user>) <topic>` with the words joined by one space.
#[tokio::test]
async fn topic_in_order() {
    let Some((mut m, ctx, log, net, id, _db)) = started("topic_order", "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "TOPIC #cs-a").await,
        (
            true,
            vec![notice(ALICE, "SYNTAX: TOPIC <#channel> <topic>")]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "TOPIC #cs-a hi").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "TOPIC #Nope hi").await,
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
        run(&mut m, &ctx, &log, &net, ALICE, "TOPIC #cs-a hi").await,
        (false, vec![notice(ALICE, "I'm not in that channel!")])
    );
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 49;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "TOPIC #cs-a hi").await,
        (
            false,
            vec![notice(
                CAROL,
                "Sorry, you have insufficient access to perform that command"
            )]
        )
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 50;
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "TOPIC #CS-B hi").await,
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
            CAROL,
            "TOPIC #CS-A  a   new topic"
        )
        .await,
        (true, vec![topic_act("(carol) a new topic")])
    );
}

/// T12 (user decision 2026-12-23): the 145-byte limit is on what is sent, `(<user>) <topic>`, where GNUWorld's is on
/// the topic as typed (TOPICCommand.cc 92-97); the error text is GNUWorld's.
#[tokio::test]
async fn topic_at_145_and_146() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("topic_length", "").await else {
        return;
    };
    // `(alice) ` is 8 bytes: a body of 137 makes 145.
    let body = "t".repeat(137);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("TOPIC #cs-a {body}")
        )
        .await,
        (true, vec![topic_act(&format!("(alice) {body}"))])
    );
    let too_long = notice(ALICE, "ERROR: Topic cannot exceed 145 chars");
    for body in [
        format!("{} {}", "t".repeat(100), "u".repeat(37)),
        "t".repeat(145),
    ] {
        assert!(body.len() >= 138);
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("TOPIC #cs-a {body}")
            )
            .await,
            (false, vec![too_long.clone()])
        );
    }
}
