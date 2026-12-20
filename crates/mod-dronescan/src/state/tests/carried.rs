//! Format 2 (ledger H7, user decision 2026-12-20): what SET changed, the join and nick counters and the cross-channel
//! tracker carried across a hot upgrade; format 1 still restored, without them.

use std::net::IpAddr;
use std::time::Duration;

use rustworld_core::Module;
use rustworld_mesh::SessionId;
use serde::Serialize;
use tokio::time::Instant;

use super::super::*;
use super::{busy, upgraded};
use crate::config::Config;
use crate::detect::tests::module;
use crate::flood::join::JoinWindow;
use crate::flood::saved::SavedFloods;
use crate::spy::state::SavedSpies;

/// The tests' variables as STATUS shows them.
fn variables(m: &Dronescan) -> Vec<String> {
    m.drone
        .settings
        .tests
        .iter()
        .map(|t| t.status())
        .filter(|s| !s.is_empty())
        .collect()
}

/// SET's changes come back over the new file's settings; what SET did not change takes the new file's value.
#[tokio::test]
async fn what_set_changed_survives_a_hot_upgrade() {
    let (mut m, ..) = module("jc_gline_enable = true");
    let s = &mut m.drone.settings;
    s.set_cc("7");
    assert!(s.set_margin("NM", "0.5"));
    assert!(!s.set_margin("CM", "2"), "out of range: ignored, not kept");
    assert_eq!(s.set_variable("REALCUTOFF", "9"), Some("COMMONREAL"));
    assert_eq!(s.set_variable("CHANNELRANGE", "0.35"), Some("RANGE"));
    assert_eq!(s.set_variable("BOGUS", "1"), None);
    m.floods.gline_enable = false;
    m.drone.settings.changed.gl = Some(false);
    let before = m.save();
    assert_eq!(before.set_changes.cc.as_deref(), Some("7"));
    assert_eq!(before.set_changes.cm, None);
    assert_eq!(before.set_changes.tests.len(), 2);

    let after = upgraded(
        &m,
        "jc_gline_enable = true\nchannel_margin = 0.6\nnick_margin = 0.2",
    );
    let s = &after.drone.settings;
    assert_eq!(s.channel_cutoff, 7);
    assert!((s.nick_margin - 0.5).abs() < f64::EPSILON, "SET's value");
    assert!(
        (s.channel_margin - 0.6).abs() < f64::EPSILON,
        "the new file's value"
    );
    assert!(variables(&after).contains(&"realCutoff: 9".to_owned()));
    assert!(variables(&after).contains(&"channelRange: 0.35".to_owned()));
    assert!(!after.floods.gline_enable, "SET GL OFF carried");
    assert_eq!(after.save().set_changes, before.set_changes);
}

/// SET GL ON is carried only while the new file enables G-lines, as SET GL ON itself requires; without a SET GL the
/// new file decides.
#[tokio::test]
async fn set_gl_on_needs_the_new_file() {
    let (mut m, ..) = module("jc_gline_enable = true");
    m.drone.settings.changed.gl = Some(true);
    assert!(!upgraded(&m, "").floods.gline_enable);
    assert!(upgraded(&m, "jc_gline_enable = true").floods.gline_enable);
    let (m, ..) = module("");
    assert!(upgraded(&m, "jc_gline_enable = true").floods.gline_enable);
}

/// The join windows, the nick counts and the cross-channel tracker come back; the tracker's records keep their age.
#[tokio::test(start_paused = true)]
async fn the_flood_counters_survive_a_hot_upgrade() {
    let (mut m, ..) = module("");
    busy(&mut m);
    let mut w = JoinWindow::new("#Flood");
    for s in 1..=4 {
        w.advance(SessionId(s));
    }
    w.flooded = true;
    let ip: IpAddr = "10.0.0.7".parse().unwrap();
    m.floods.restore(
        SavedFloods {
            windows: vec![("#flood".to_owned(), w)],
            nicks: vec![("#nicks".to_owned(), "#Nicks".to_owned(), 3)],
            per_ip: Vec::new(),
            pending: vec![ip],
        },
        Instant::now(),
    );
    m.floods.per_ip.add(
        ip,
        "#Flood",
        "bot1",
        Instant::now(),
        Duration::from_secs(300),
        99,
    );
    tokio::time::advance(Duration::from_secs(20)).await;
    let before = m.save();
    assert_eq!(before.floods.windows.len(), 1);
    assert_eq!(
        before.floods.nicks,
        [("#nicks".to_owned(), "#Nicks".to_owned(), 3)]
    );
    assert_eq!(before.floods.per_ip[0].1.age_ms, 20_000);
    let after = upgraded(&m, "");
    assert_eq!(after.save(), before);
    let (key, w) = after.floods.windows().next().unwrap();
    assert_eq!((key.as_str(), w.joins, w.flooded), ("#flood", 4, true));
    // The record's window goes on from its age: 280 s more and it is still there, then it expires.
    let mut floods = after.floods;
    floods.per_ip.expire(
        Instant::now() + Duration::from_secs(280),
        Duration::from_secs(300),
    );
    assert_eq!(floods.per_ip.get(ip).unwrap().count, 1);
    floods.per_ip.expire(
        Instant::now() + Duration::from_secs(281),
        Duration::from_secs(300),
    );
    assert!(floods.per_ip.is_empty());
    assert_eq!(floods.per_ip.take_pending(), [ip]);
}

/// Format 1's fields, as the build before format 2 wrote them.
#[derive(Serialize)]
struct V1 {
    started_ms: u64,
    drone_active: Vec<ActiveChannel>,
    gline_queue: Vec<QueuedGline>,
    recently_glined: Vec<(IpAddr, u64)>,
    spam_scores: Scores,
    spam_repeats: Vec<(String, RepeatEntry)>,
    spam_pending: Vec<Pending>,
    spam_cap_warned: Option<i64>,
    spies: SavedSpies,
}

/// A state of format 1 is restored as before: what it has comes back, SET's changes and the counters start empty.
#[tokio::test]
async fn a_state_of_format_1_still_restores() {
    let (mut m, ..) = module("");
    busy(&mut m);
    let s = m.save();
    let v1 = V1 {
        started_ms: s.started_ms,
        drone_active: s.drone_active.clone(),
        gline_queue: s.gline_queue.clone(),
        recently_glined: s.recently_glined.clone(),
        spam_scores: s.spam_scores.clone(),
        spam_repeats: s.spam_repeats.clone(),
        spam_pending: s.spam_pending.clone(),
        spam_cap_warned: s.spam_cap_warned,
        spies: s.spies.clone(),
    };
    let bytes = rmp_serde::to_vec_named(&v1).unwrap();
    let mut fresh = Dronescan::new(Config::parse(&toml::from_str("").unwrap()).unwrap());
    fresh.restore_state(STATE_VERSION_V1, &bytes).unwrap();
    fresh.apply_restored();
    let after = fresh.save();
    assert_eq!(after.started_ms, s.started_ms);
    assert_eq!(after.drone_active, s.drone_active);
    assert_eq!(after.spies, s.spies);
    assert_eq!(after.set_changes, SetChanges::default());
    assert_eq!(after.floods, SavedFloods::default());
    // Format 1 bytes carrying format 2's fields: those are not taken.
    let mut m2 = m;
    m2.drone.settings.set_cc("3");
    let bytes = encode(&m2.save()).unwrap();
    let mut fresh = Dronescan::new(Config::parse(&toml::from_str("").unwrap()).unwrap());
    fresh.restore_state(STATE_VERSION_V1, &bytes).unwrap();
    fresh.apply_restored();
    assert_eq!(fresh.drone.settings.channel_cutoff, 10);
}

/// SET's saved words are bounded: a word longer than a line could carry is dropped, as are variables past the limit.
#[test]
fn set_changes_are_bounded() {
    let mut c = SetChanges {
        cc: Some("x".repeat(513)),
        nm: Some("0.5".to_owned()),
        ..SetChanges::default()
    };
    for n in 0..20 {
        c.tests.insert(format!("V{n:02}"), "1".to_owned());
    }
    c.tests.insert("LONG".to_owned(), "1".repeat(600));
    let b = c.bounded();
    assert_eq!(b.cc, None);
    assert_eq!(b.nm.as_deref(), Some("0.5"));
    assert_eq!(b.tests.len(), crate::drone::changes::SAVE_MAX_VARIABLES);
    assert!(!b.tests.contains_key("LONG"));
}
