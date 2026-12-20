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

/// A network config naming server 1, the test users' server, `hub.example.net`, as TOML.
fn netconfig() -> String {
    format!(
        r#"
version = 1
name = "testnet"
admin_key = "{key}"
links = []
[[members]]
id = 1
name = "hub.example.net"
role = "hub"
votes = 1
cert_sha256 = "{cert}"
"#,
        key = "0123456789abcdef".repeat(4),
        cert = "ab".repeat(32)
    )
}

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
    n.network = Some(toml::from_str(&netconfig()).unwrap());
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
    // GNUWorld asserted on these before its first calibration (a fixed bug).
    assert_eq!(f.send(3, "CHECK #drones").await, [NOT_CALIBRATED]);
    assert_eq!(f.send(3, "INFO qqqqq0").await, [NOT_CALIBRATED]);
    assert_eq!(f.send(2, "RESET").await, [NOT_CALIBRATED]);
    assert_eq!(
        f.send(3, "CHECK").await,
        ["SYNTAX: CHECK (<#channel>) (<user>)"]
    );
    // dronescan.cc 678-679: INFO without a nick says nothing; nor for an unknown one (684-685).
    assert!(f.send(3, "INFO").await.is_empty());
    assert!(f.send(3, "INFO nobody").await.is_empty());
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
    // CHECKCommand.cc 72-76 with the server's name for its numeric (user decision).
    assert_eq!(
        lines[1],
        "[A] (hub.example.net) 1.400 qqqqq0!d@d.example (bot)"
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
    // dronescan.cc 684-685: silent for an unknown nick.
    assert!(f.send(3, "INFO nobody").await.is_empty());
}

/// SET as GNUWorld's (dronescan.cc 691-763): silent with fewer than two words, for CC, CM and NM (read with `atoi`
/// and `atof`; CM and NM outside 0 to 1 ignored) and for test variables (logged at INFO); only an unknown option is
/// answered.
#[tokio::test]
async fn set_changes_a_setting_and_checks_every_channel_again() {
    let Some(mut f) = running("set_changes_a_setting_and_checks_every_channel_again").await else {
        return;
    };
    assert!(f.send(2, "SET").await.is_empty());
    assert!(f.send(2, "SET CM").await.is_empty());
    // Out of range: nothing set, nothing said, nothing checked.
    for text in ["SET CM 2", "SET NM -1", "SET CM 1.5x"] {
        assert!(f.send(2, text).await.is_empty(), "{text}");
    }
    assert!(f.console().await.is_empty(), "nothing was set");
    assert!(f.sent().is_empty(), "no topic");
    assert_eq!(
        f.send(2, "SET bogus 1").await,
        ["No test accepted the variable BOGUS"]
    );
    assert!(f.send(2, "set channelrange 0.5").await.is_empty());
    let console = f.console().await;
    // dronescan.cc 755: "%s set %s to %s in %s", then resetAndCheck (dronescan.h 270-274).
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
    // atoi into an unsigned short (MAXCHANSTest.cc 56): `two` is 0.
    assert!(f.send(2, "SET maxchans two").await.is_empty());
    assert_eq!(
        f.console().await[0],
        "[I] bob set MAXCHANS to two in MAXCHANS"
    );
    f.sent();
    // A wider nick margin makes the users normal; a higher cutoff skips #drones. Neither is logged.
    assert!(f.send(2, "SET NM 1").await.is_empty());
    assert!(!f.console().await.iter().any(|l| l.contains(" set ")));
    assert_eq!(f.send(3, "INFO alice").await, ["Status of alice: Normal"]);
    assert_eq!(
        f.send(3, "INFO qqqqq0").await,
        ["Status of qqqqq0: Abnormal"]
    );
    assert!(f.send(2, "SET CC 11x").await.is_empty());
    let console = f.console().await;
    assert!(!console.iter().any(|l| l.starts_with("[W]")), "{console:?}");
    assert!(
        matches!(&f.sent()[..], [_, Action::Topic { text, .. }] if text.contains("nickMargin: 1  channelCutoff: 11")),
        "the topic shows the live values"
    );
    assert_eq!(f.send(3, "STATS").await[1], "CM/NM/CC: 0.80/1.00/11");
    // CC is atoi into an unsigned int: -1 wraps. CM is atof: a word is 0.
    assert!(f.send(2, "SET CC -1").await.is_empty());
    assert!(f.send(2, "SET CM abc").await.is_empty());
    assert_eq!(
        f.send(3, "STATS").await[1],
        "CM/NM/CC: 0.00/1.00/4294967295"
    );
}

/// Before the calibration SET only stores the value and sets the topic.
#[tokio::test]
async fn set_before_the_calibration_checks_nothing() {
    let Some(mut f) = fixture("set_before_the_calibration_checks_nothing").await else {
        return;
    };
    assert!(f.send(2, "SET REALCUTOFF 7").await.is_empty());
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

/// GNUWorld's checkChannels skips only small channels (dronescan.cc 1956-1983): an exceptional channel is reported by
/// RESET and SET (and at a calibration); joins still leave it alone (1672).
#[tokio::test]
async fn checking_every_channel_reports_exceptional_channels() {
    let Some(mut f) = running("checking_every_channel_reports_exceptional_channels").await else {
        return;
    };
    assert_eq!(
        f.send(1, "ADDEXCEPTIONALCHANNEL #drones").await,
        ["Successfully added #drones to the exceptional channels list"]
    );
    assert!(f.send(2, "RESET").await.is_empty());
    let console = f.console().await;
    assert!(
        console[1].starts_with("[W] [50] (  10) #drones + "),
        "{console:?}"
    );
    f.deliver(NetEvent::Resync).await;
    assert!(
        f.console()
            .await
            .iter()
            .any(|l| l.starts_with("[W] [50] (  10) #drones + "))
    );
}

/// RESET is silent (dronescan.cc 673-676): resetAndCheck alone.
#[tokio::test]
async fn reset_scores_again_and_checks_every_channel() {
    let Some(mut f) = running("reset_scores_again_and_checks_every_channel").await else {
        return;
    };
    assert!(f.send(2, "RESET").await.is_empty());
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
        // dronescan.cc 663-664: GNUWorld's first line, counting the scored clients.
        [
            "Allocated custom data: 30",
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

/// What SET changes is kept for a hot upgrade (ledger H7, user decision 2026-12-20): only what was taken, as the
/// words given; SET GL's last change too.
#[tokio::test]
async fn set_keeps_what_it_changed_for_a_hot_upgrade() {
    let Some(mut f) = running("set_keeps_what_it_changed_for_a_hot_upgrade").await else {
        return;
    };
    for text in [
        "SET CC 12",
        "SET CM 2",
        "SET NM 0.3",
        "SET maxchans 4",
        "SET bogus 1",
        "SET GL ON",
    ] {
        f.send(2, text).await;
    }
    let changed = f.module_mut().drone.settings.changed.clone();
    assert_eq!(changed.cc.as_deref(), Some("12"));
    assert_eq!(changed.cm, None, "out of range: not taken");
    assert_eq!(changed.nm.as_deref(), Some("0.3"));
    assert_eq!(
        changed.tests.into_iter().collect::<Vec<_>>(),
        [("MAXCHANS".to_owned(), "4".to_owned())]
    );
    assert_eq!(changed.gl, None, "GL ON refused without the config");
    let (_, bytes) = rustworld_core::Module::save_state(f.module_mut()).unwrap();
    let saved = crate::state::decode(crate::state::STATE_VERSION, &bytes).unwrap();
    assert_eq!(saved.set_changes.cc.as_deref(), Some("12"));
}
