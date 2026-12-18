//! CHECK, INFO, SET, RESET, STATS, LIST ACTIVE and STATUS's test lines.
//!
//! The network is the command tests' with [`with_drones`] and the pseudo-user in the console channel: 30 clients. `q`
//! appears 50 times (50/30) and each digit twice (2/30), so each drone scores (5 × 50/30 + 2/30) / 6 = 1.4; the
//! average is 0.658, and at the default `nick_margin` every client but the service `E` is abnormal.

use rustworld_core::NetEvent;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Source, State};

use super::super::help;
use super::{Fixture, ME, net};
use crate::tests::with_drones;

fn drone_net() -> State {
    let mut n = with_drones(net());
    let mut extra = StateBuilder::new()
        .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
        .umodes(99, "+k")
        .member("#ds.console", 99, true, false)
        .build();
    n.users.append(&mut extra.users);
    n.nicks.append(&mut extra.nicks);
    n.channels.append(&mut extra.channels);
    n
}

async fn fixture(test: &str) -> Option<Fixture> {
    Fixture::new_on(test, "", drone_net()).await
}

/// `fixture` after `Ready`, its console emptied.
async fn running(test: &str) -> Option<Fixture> {
    let mut f = fixture(test).await?;
    f.deliver(NetEvent::Ready).await;
    f.console().await;
    f.sent();
    Some(f)
}

const NOT_CALIBRATED: &str = "The network has not been calibrated yet.";

#[tokio::test]
async fn before_the_calibration_there_is_nothing_to_check() {
    let Some(mut f) = fixture("before_the_calibration_there_is_nothing_to_check").await else {
        return;
    };
    assert_eq!(f.send(3, "CHECK #drones").await, [NOT_CALIBRATED]);
    assert_eq!(f.send(3, "INFO qqqqq0").await, [NOT_CALIBRATED]);
    assert_eq!(f.send(2, "RESET").await, [NOT_CALIBRATED]);
    assert_eq!(
        f.send(3, "CHECK").await,
        ["SYNTAX: CHECK (<#channel>) (<user>)"]
    );
    assert_eq!(f.send(3, "INFO").await, ["SYNTAX: INFO <user>"]);
    assert_eq!(
        f.send(3, "LIST active").await,
        ["There are currently no active drone channels."]
    );
}

#[tokio::test]
async fn check_shows_a_channels_members_and_each_test() {
    let Some(mut f) = running("check_shows_a_channels_members_and_each_test").await else {
        return;
    };
    let lines = f.send(3, "CHECK #DRONES").await;
    assert_eq!(lines[0], "Checking channel #drones:");
    assert_eq!(
        lines[1],
        "[A] (00000000000000000000000000000065) 1.400 qqqqq0!d@d.example (bot)"
    );
    assert_eq!(lines.len(), 1 + 10 + 2 + 6);
    assert!(lines[11].starts_with("min/avg/max channel entropy : 1.400 / 1.400 / 1.400"));
    assert!(lines[12].starts_with("Range above/below/total     : "));
    assert_eq!(
        lines[13..],
        [
            "           ABNORMALS: FAILED",
            "          COMMONREAL: FAILED",
            "            HASALLOP: PASSED",
            "               HASOP: FAILED",
            "            MAXCHANS: FAILED",
            "               RANGE: FAILED",
        ]
    );
    // Checking reports nothing to the console and changes no list.
    assert!(f.console().await.is_empty());
    assert_eq!(
        f.send(3, "CHECK QQQQQ0").await,
        ["Checking user qqqqq0:", "  User entropy: 1.400 (Abnormal)"]
    );
    assert_eq!(
        f.send(3, "CHECK E").await[1],
        "  User entropy: 0.033 (Normal)"
    );
    assert_eq!(
        f.send(3, "CHECK #none").await,
        ["Unable to find channel #none."]
    );
    assert_eq!(
        f.send(3, "CHECK nobody").await,
        ["Unable to find user nobody."]
    );
}

#[tokio::test]
async fn info_says_whether_a_user_is_normal() {
    let Some(mut f) = running("info_says_whether_a_user_is_normal").await else {
        return;
    };
    assert_eq!(
        f.send(3, "INFO QQQQQ0").await,
        ["Status of qqqqq0: Abnormal"]
    );
    assert_eq!(f.send(3, "INFO e").await, ["Status of E: Normal"]);
    assert_eq!(
        f.send(3, "INFO nobody").await,
        ["Unable to find user nobody."]
    );
}

#[tokio::test]
async fn set_changes_a_setting_and_checks_every_channel_again() {
    let Some(mut f) = running("set_changes_a_setting_and_checks_every_channel_again").await else {
        return;
    };
    // Read-level users cannot.
    assert!(f.send(3, "SET CM 0.5").await.is_empty());
    assert_eq!(
        f.send(2, "SET CM").await,
        ["SYNTAX: SET <CC|CM|NM|GL|REALCUTOFF|MAXCHANS|CHANNELRANGE> <value>"]
    );
    for (text, reply) in [
        ("SET CM 2", "Invalid value 2 for CM: a number from 0 to 1"),
        ("SET NM -1", "Invalid value -1 for NM: a number from 0 to 1"),
        ("SET CC x", "Invalid value x for CC: a whole number from 0"),
        ("SET bogus 1", "No test accepted the variable BOGUS"),
        ("SET maxchans two", "two is not a whole number from 0"),
        ("SET CHANNELRANGE 1.5", "1.5 is not a number from 0 to 1"),
    ] {
        assert_eq!(f.send(2, text).await, [reply], "{text}");
    }
    assert!(f.console().await.is_empty(), "nothing was set");
    assert_eq!(
        f.send(2, "set channelrange 0.5").await,
        ["CHANNELRANGE set to 0.5."]
    );
    let console = f.console().await;
    assert_eq!(console[0], "[I] bob set CHANNELRANGE to 0.5 in RANGE");
    assert_eq!(console[1], "[I] Checking channels for drones:");
    // Every channel is checked, the active ones too.
    assert!(
        console[2].starts_with("[W] [50] (  10) #drones + "),
        "{console:?}"
    );
    assert!(console[3].starts_with("[I] Finished checking 4 channels. 1/10 "));
    assert!(
        matches!(&f.sent()[..], [Action::Topic { source: Source::PseudoAct(ME), channel, text }]
            if channel == "#ds.console" && text.contains("channelMargin: 0.8  nickMargin: 0.1  channelCutoff: 10")),
        "the topic"
    );
    let status = f.send(3, "STATUS").await;
    assert!(
        status.contains(&" RANGE     : channelRange: 0.5".to_owned()),
        "{status:?}"
    );
    // A wider nick margin makes the users normal; a higher cutoff skips #drones.
    assert_eq!(f.send(2, "SET NM 1").await, ["NM set to 1."]);
    assert_eq!(f.send(3, "INFO alice").await, ["Status of alice: Normal"]);
    assert_eq!(
        f.send(3, "INFO qqqqq0").await,
        ["Status of qqqqq0: Abnormal"]
    );
    f.console().await;
    assert_eq!(f.send(2, "SET CC 11").await, ["CC set to 11."]);
    let console = f.console().await;
    assert!(!console.iter().any(|l| l.starts_with("[W]")), "{console:?}");
    assert!(
        matches!(&f.sent()[..], [_, Action::Topic { text, .. }] if text.contains("nickMargin: 1  channelCutoff: 11")),
        "the topic shows the live values"
    );
    assert_eq!(f.send(3, "STATS").await[1], "CM/NM/CC: 0.80/1.00/11");
}

/// Before the calibration SET only stores the value and sets the topic.
#[tokio::test]
async fn set_before_the_calibration_checks_nothing() {
    let Some(mut f) = fixture("set_before_the_calibration_checks_nothing").await else {
        return;
    };
    assert_eq!(
        f.send(2, "SET REALCUTOFF 7").await,
        ["REALCUTOFF set to 7."]
    );
    assert_eq!(
        f.console().await,
        ["[I] bob set REALCUTOFF to 7 in COMMONREAL"]
    );
    assert!(matches!(&f.sent()[..], [Action::Topic { .. }]));
    f.deliver(NetEvent::Ready).await;
    // Ten drones share `bot`, at least 7: COMMONREAL still fails and #drones is still reported.
    assert!(f.console().await.iter().any(|l| l.starts_with("[W] [50]")));
    let status = f.send(3, "STATUS").await;
    assert!(status.contains(&" COMMONREAL: realCutoff: 7".to_owned()));
}

#[tokio::test]
async fn reset_scores_again_and_checks_every_channel() {
    let Some(mut f) = running("reset_scores_again_and_checks_every_channel").await else {
        return;
    };
    assert!(f.send(3, "RESET").await.is_empty(), "750");
    assert_eq!(
        f.send(2, "RESET").await,
        ["Scored every user again and checked every channel."]
    );
    let console = f.console().await;
    assert_eq!(console[0], "[I] Checking channels for drones:");
    assert!(console[1].starts_with("[W] [50] (  10) #drones + "));
    assert!(matches!(&f.sent()[..], [Action::Topic { .. }]));
}

#[tokio::test]
async fn stats_list_active_and_status_show_the_detector() {
    let Some(mut f) = running("stats_list_active_and_status_show_the_detector").await else {
        return;
    };
    assert_eq!(
        f.send(3, "STATS").await,
        [
            "Scored clients: 30",
            "CM/NM/CC: 0.80/0.10/10",
            "jcI/jcC : 10/10",
            "ncI/ncC : 10/10",
        ]
    );
    let active = f.send(3, "LIST ACTIVE").await;
    assert_eq!(active.len(), 2);
    assert_eq!(active[0], "Active drone channels:");
    let secs = rustworld_util::time::now_unix_ms() / 1000;
    let shown: u64 = active[1]
        .trim_start_matches("  [  10] (")
        .split(')')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(secs.abs_diff(shown) < 60, "{}", active[1]);
    assert!(active[1].ends_with(") #drones"));
    let status = f.send(3, "STATUS").await;
    assert_eq!(
        status[1..8],
        [
            "Tests:",
            " ABNORMALS : ",
            " COMMONREAL: realCutoff: 4",
            " HASALLOP  : ",
            " HASOP     : ",
            " MAXCHANS  : maxChans: 2",
            " RANGE     : channelRange: 0.2",
        ]
    );
    assert_eq!(status[8], "GLINEQUEUE : 0");
}

#[test]
fn help_check_and_set() {
    let one = |w: &str| help::help_lines(&[w.to_owned()]);
    assert_eq!(
        one("check"),
        [
            "Command    : CHECK",
            "Syntax     : CHECK (<#channel>) (<user>)",
            "Description: Check a channel or user against active tests",
            " ",
            "Examples:",
            "  CHECK #drones",
            "  CHECK SomeNick",
        ]
    );
    let set = one("set");
    assert_eq!(
        set[1],
        "Syntax     : SET <CC|CM|NM|GL|REALCUTOFF|MAXCHANS|CHANNELRANGE> <value>"
    );
    assert!(set.iter().any(|l| l.starts_with("  CHANNELRANGE - RANGE")));
    for name in ["INFO", "STATS", "RESET"] {
        assert!(one(name).len() >= 3, "{name} has a description");
    }
}
