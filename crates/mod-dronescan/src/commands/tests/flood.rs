//! SET GL, LIST JOINFLOOD, STATUS's G-line queue, and exceptional channels left out of the join floods.

use std::time::Duration;

use rustworld_core::NetEvent;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, SessionId, State};

use super::{Fixture, net};
use crate::flood::gline::QueuedGline;

/// The command tests' network with `#Flood`: sessions 1 to 9 and 101 to 103 (`f1` … `f3`), twelve members.
fn flood_net() -> State {
    let mut n = net();
    // Stand-ins for sessions 1 to 9 make the channel; the users stay those of `net`.
    let mut b = StateBuilder::new().channel("#Flood");
    for s in (1..=9u128).chain(101..=103) {
        b = b
            .user(s, &format!("f{s}"), "f", "f.example", "10.5.0.1")
            .member("#Flood", s, false, false);
    }
    let mut built = b.build();
    for s in 1..=9u128 {
        built.users.remove(&SessionId(s));
        built.nicks.remove(&format!("f{s}"));
        n.users
            .get_mut(&SessionId(s))
            .unwrap()
            .channels
            .insert("#flood".to_owned());
    }
    n.users.append(&mut built.users);
    n.nicks.append(&mut built.nicks);
    n.channels.append(&mut built.channels);
    n
}

/// The fixture on [`flood_net`] with `config`, RUNNING and past the grace period.
async fn running(test: &str, config: &str) -> Option<Fixture> {
    let mut f = Fixture::new_on(test, config, flood_net()).await?;
    f.deliver(NetEvent::Ready).await;
    f.module_mut().floods.last_burst = None;
    f.console().await;
    f.sent();
    Some(f)
}

async fn join(f: &mut Fixture, sessions: impl IntoIterator<Item = u128>) {
    for s in sessions {
        f.deliver(NetEvent::Join {
            channel: "#Flood".to_owned(),
            session: SessionId(s),
            kind: rustworld_core::JoinKind::Live,
        })
        .await;
    }
}

#[tokio::test]
async fn set_gl_needs_the_config_to_turn_glines_on() {
    let Some(mut f) = running("set_gl_needs_the_config_to_turn_glines_on", "").await else {
        return;
    };
    assert_eq!(
        f.send(2, "SET GL ON").await,
        ["You have to enable auto-glines in the conf first"]
    );
    assert_eq!(
        f.send(2, "set gl off").await,
        ["I'm not setting glines - no change"]
    );
    assert!(!f.module_mut().floods.gline_enable);
    assert!(f.console().await.is_empty());
}

#[tokio::test]
async fn set_gl_turns_glines_off_and_on() {
    let Some(mut f) = running(
        "set_gl_turns_glines_off_and_on",
        "jc_gline_enable = true\nconsole_level = 0",
    )
    .await
    else {
        return;
    };
    assert!(f.module_mut().floods.gline_enable);
    assert_eq!(
        f.send(2, "SET GL ON").await,
        ["I am already setting glines - no change"]
    );
    assert_eq!(f.send(2, "SET GL Off").await, ["Glines deactivated"]);
    assert!(!f.module_mut().floods.gline_enable);
    // Kept for a hot upgrade (ledger H7).
    assert_eq!(f.module_mut().drone.settings.changed.gl, Some(false));
    assert_eq!(f.console().await, ["[I] bob is deactivating auto-glines"]);
    assert_eq!(
        f.send(2, "SET GL OFF").await,
        ["I'm not setting glines - no change"]
    );
    assert_eq!(f.send(2, "SET gl on").await, ["Glines activated"]);
    assert!(f.module_mut().floods.gline_enable);
    assert_eq!(f.module_mut().drone.settings.changed.gl, Some(true));
    assert_eq!(f.console().await, ["[I] bob is activating auto-glines"]);
    assert_eq!(f.send(2, "SET GL maybe").await, ["Syntax: set GL <ON|OFF>"]);
    // dronescan.cc 691-692: fewer than three words, nothing.
    assert!(f.send(2, "SET GL").await.is_empty());
    // No check of every channel, no topic.
    assert!(f.sent().is_empty());
    assert!(f.console().await.is_empty());
}

#[tokio::test]
async fn list_joinflood_shows_the_flooded_channels_of_this_window() {
    let Some(mut f) = running(
        "list_joinflood_shows_the_flooded_channels_of_this_window",
        "jc_cutoff = 3\nconsole_level = 0",
    )
    .await
    else {
        return;
    };
    assert_eq!(
        f.send(3, "LIST joinflood").await,
        ["There are currently no channels being join flooded."]
    );
    join(&mut f, [1, 2]).await;
    // GNUWorld's header comes with any window, flooded or not.
    assert_eq!(
        f.send(3, "LIST JOINFLOOD").await,
        ["Currently joinflooded channels:"]
    );
    join(&mut f, [3, 101]).await;
    assert!(
        f.console()
            .await
            .contains(&"[W] #Flood is being join flooded.".to_owned())
    );
    assert_eq!(
        f.send(3, "LIST JOINFLOOD").await,
        ["Currently joinflooded channels:", "  #Flood (4)"]
    );
}

#[tokio::test]
async fn exceptional_channels_are_left_out_of_join_floods() {
    let Some(mut f) = running(
        "exceptional_channels_are_left_out_of_join_floods",
        "jc_cutoff = 3",
    )
    .await
    else {
        return;
    };
    f.send(2, "ADDEXCEPTIONALCHANNEL #flood").await;
    join(&mut f, (1..=9).chain(101..=103)).await;
    assert_eq!(
        f.send(3, "LIST JOINFLOOD").await,
        ["There are currently no channels being join flooded."]
    );
}

#[tokio::test]
async fn status_shows_the_gline_queue() {
    let Some(mut f) = running("status_shows_the_gline_queue", "").await else {
        return;
    };
    assert!(
        f.send(3, "STATUS")
            .await
            .contains(&"GLINEQUEUE : 0".to_owned())
    );
    for ip in ["10.0.0.1", "10.0.0.2"] {
        f.module_mut().floods.queue.push(QueuedGline::on_ip(
            ip.parse().unwrap(),
            "x",
            Duration::from_secs(60),
        ));
    }
    assert!(
        f.send(3, "STATUS")
            .await
            .contains(&"GLINEQUEUE : 2".to_owned())
    );
    assert!(!f.sent().iter().any(|a| matches!(a, Action::Gline { .. })));
}
