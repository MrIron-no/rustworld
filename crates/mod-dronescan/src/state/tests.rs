//! The hot upgrade's state: a round trip through `save_state` and `restore_state`, refusals of bytes this build cannot
//! read, and what the restored module does with it at the first events (the core's order: `restore_state`, `init`,
//! then `Ready`; docs/modules.md "Hot upgrade").

use std::net::IpAddr;
use std::time::Duration;

use rustworld_core::{Module, NetEvent};
use rustworld_mesh::SessionId;
use tokio::time::Instant;

use super::*;
use crate::config::Config;
use crate::detect::tests::{DRONES, console, deliver, module, reports};
use crate::spam::report::Resolved;
use crate::spam::score::{Actor, Occurrence, Score};
use crate::spy::Live;

fn actor(session: u128, ip: &str) -> Actor {
    Actor {
        session: SessionId(session),
        nick: format!("n{session}"),
        user: "u".to_owned(),
        host: "h.example".to_owned(),
        ip: ip.parse().ok(),
        ip_text: ip.to_owned(),
    }
}

fn pending(due_ms: u64, ip: &str) -> Pending {
    Pending {
        action: Resolved {
            action_type: "GLINE".to_owned(),
            reason: "Spam".to_owned(),
            duration: 3600,
            delay: 30,
            prefix_auto: true,
        },
        actor: actor(7, ip),
        rule: "r".to_owned(),
        detector: "spyone".to_owned(),
        due_ms,
    }
}

/// A module with something in every part `save` keeps.
fn busy(m: &mut Dronescan) {
    m.started_ms = 1_600_000_000_000;
    m.drone.restore_active(vec![ActiveChannel {
        name: "#drones".to_owned(),
        last_join_ms: 1_700_000_000_000,
        last_nick_ms: 0,
    }]);
    let ip: IpAddr = "10.0.0.7".parse().unwrap();
    m.floods
        .queue
        .push(QueuedGline::on_ip(ip, "flood", Duration::from_secs(3600)));
    m.floods
        .queue
        .sent("10.0.0.8".parse().unwrap(), Instant::now());
    let mut score = Score::default();
    score.occurrences.extend([1_700_000_000, 1_700_000_010]);
    score.last_text = "buy".to_owned();
    score.last_text_ts = 1_700_000_010;
    m.spam
        .scores
        .entry("1.#spam.7".to_owned())
        .or_default()
        .insert(3, score);
    let (entry, _) = m.spam.repeats.entry("2\u{1f}#spam\u{1f}hello");
    entry.push(Occurrence {
        ts: 1_700_000_005,
        actor: actor(7, "10.0.0.7"),
    });
    m.spam
        .repeats
        .set_expiry("2\u{1f}#spam\u{1f}hello", 1_700_000_065);
    m.spam_pending
        .insert(5, pending(4_000_000_000_000, "10.0.0.7"));
    m.spam_unarmed.push(pending(4_000_000_001_000, "10.0.0.9"));
    m.spam_cap_warned = Some(1_700_000_000);
    m.spies.live.insert(
        1,
        Live {
            session: SessionId(1001),
            nick: "spyone".to_owned(),
        },
    );
    m.spies.active.insert("#spam".to_owned(), 1);
}

/// `m`'s state handed to a fresh module of the same config, as a hot upgrade does before `init`, and applied.
fn upgraded(m: &Dronescan, config: &str) -> Dronescan {
    let (version, bytes) = m.save_state().unwrap();
    let mut fresh = Dronescan::new(Config::parse(&toml::from_str(config).unwrap()).unwrap());
    fresh.restore_state(version, &bytes).unwrap();
    fresh.apply_restored();
    fresh
}

#[tokio::test(start_paused = true)]
async fn the_state_survives_a_round_trip() {
    let (mut m, ..) = module("");
    busy(&mut m);
    tokio::time::advance(Duration::from_secs(30)).await;
    let before = m.save();
    assert_eq!(before.recently_glined.len(), 1);
    assert_eq!(before.recently_glined[0].1, 30_000);
    assert_eq!(before.spam_pending.len(), 2);
    let after = upgraded(&m, "");
    assert_eq!(after.save(), before);
    assert_eq!(after.started_ms, 1_600_000_000_000);
    // The 120-second window goes on from where it was.
    let ip8: IpAddr = "10.0.0.8".parse().unwrap();
    assert!(after.floods.queue.recently_glined(ip8, Instant::now()));
    tokio::time::advance(Duration::from_secs(91)).await;
    assert!(!after.floods.queue.recently_glined(ip8, Instant::now()));
    // Every delayed action waits for the first event, which arms or runs it.
    assert!(after.spam_pending.is_empty());
    assert_eq!(after.spam_unarmed.len(), 2);
    assert_eq!(after.spam.repeats.len(), 1);
}

#[tokio::test]
async fn bytes_this_build_cannot_read_change_nothing() {
    let (m, ..) = module("");
    let (version, bytes) = m.save_state().unwrap();
    assert_eq!(version, STATE_VERSION);
    let mut fresh = Dronescan::new(Config::parse(&toml::Table::new()).unwrap());
    let err = fresh.restore_state(version + 1, &bytes).unwrap_err();
    assert!(err.to_string().contains("format 3 is not known"), "{err}");
    assert!(fresh.restore_state(version, b"\xc1garbage").is_err());
    assert!(fresh.restored.is_none());
}

/// The channels on the handed-over active list are not reported again by the calibration at the first `Ready`; a
/// module without a handover reports them, and later checks report as before.
#[tokio::test]
async fn a_carried_drone_channel_is_not_reported_again() {
    let (mut m, ctx, log, net) = module("");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
    let mut after = upgraded(&m, "");
    deliver(&mut after, &ctx, &net, NetEvent::Ready).await;
    let lines = console(&log).await;
    assert!(reports(&lines).is_empty(), "{lines:?}");
    assert_eq!(after.drone.active().count(), 1);
    assert!(!after.skip_active_once);
    // A server linking later checks every channel again, as without a handover.
    deliver(
        &mut after,
        &ctx,
        &net,
        NetEvent::ServerLinked {
            name: "leaf.example".to_owned(),
        },
    )
    .await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
}

/// A delayed action handed over runs at the first event once it is due: its G-line is queued.
#[tokio::test]
async fn a_due_action_runs_at_the_first_event() {
    let (mut m, ctx, _log, net) = module("");
    m.spam_unarmed.push(pending(1, "10.0.0.7"));
    let mut after = upgraded(&m, "");
    assert!(after.floods.queue.is_empty());
    deliver(&mut after, &ctx, &net, NetEvent::Resync).await;
    let masks: Vec<String> = after
        .floods
        .queue
        .waiting()
        .map(QueuedGline::mask)
        .collect();
    assert_eq!(masks, ["*@10.0.0.7"]);
}

/// The saved spam state is bounded: the texts expiring last and the most recently scored buckets, each with its newest
/// occurrences, within the save's caps; the repeat participants follow what is kept.
#[test]
fn the_saved_spam_state_is_bounded() {
    let mut entries = Vec::new();
    for n in 0..15_i64 {
        let mut entry = RepeatEntry::default();
        for k in 0..10_000_i64 {
            entry.push(Occurrence {
                ts: n * 100_000 + k,
                actor: actor(u128::try_from(k % 3).unwrap(), "10.0.0.7"),
            });
        }
        entry.expires_at = n;
        entries.push((format!("text{n}"), entry));
    }
    let kept = bound_repeats(entries);
    let total: usize = kept.iter().map(|(_, e)| e.occurrences.len()).sum();
    assert_eq!(total, SAVE_MAX_OCCURRENCES);
    assert_eq!(kept[0].0, "text14", "the texts expiring last first");
    for (_, e) in &kept {
        let counted: usize = e.participants.values().map(|(n, _)| n).sum();
        assert_eq!(counted, e.occurrences.len());
    }
    let mut scores = crate::spam::score::Scores::new();
    for n in 0..(SAVE_MAX_SCORES + 10) {
        let mut score = Score::default();
        score
            .occurrences
            .extend([i64::try_from(n).unwrap(), i64::try_from(n).unwrap() + 1]);
        scores
            .entry(format!("1.#c.{n}"))
            .or_default()
            .insert(1, score);
    }
    let kept = bound_scores(scores);
    let buckets: usize = kept.values().map(|r| r.len()).sum();
    assert_eq!(buckets, SAVE_MAX_SCORES);
    assert!(!kept.contains_key("1.#c.0"), "the oldest bucket goes");
    let occurrences: usize = kept
        .values()
        .flat_map(|r| r.values())
        .map(|s| s.occurrences.len())
        .sum();
    assert_eq!(occurrences, SAVE_MAX_OCCURRENCES);
}

/// The gauges show what the handover brought once `init` has registered them.
#[tokio::test]
async fn the_gauges_show_the_handed_over_state() {
    let (mut m, ctx, ..) = module("");
    busy(&mut m);
    let after = upgraded(&m, "");
    after.set_gauges(&ctx);
    let gauge = |(family, help, labels): crate::metrics::Family| {
        ctx.metrics()
            .gauge(family, help, labels)
            .unwrap()
            .with(&[])
            .get()
    };
    assert_eq!(gauge(crate::metrics::ACTIVE), 1);
    assert_eq!(gauge(crate::metrics::QUEUE_LENGTH), 1);
}

mod carried;
