//! The flood counters' saved state (ledger H7): a round trip of real windows, and the bounds.

use std::net::IpAddr;
use std::time::Duration;

use rustworld_mesh::SessionId;
use tokio::time::Instant;

use super::super::join::{IpJoins, JoinWindow};
use super::super::saved::*;
use super::{config, flood_net, floods, ip, join_all};

/// Windows, nick counts and the tracker as the joins left them come back whole.
#[test]
fn a_flooded_window_and_the_tracker_round_trip() {
    let cfg = config("jc_cutoff = 3 jc_gline_enable = true");
    let net = flood_net(6, |n| format!("10.0.0.{}", n % 2)).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &net, 1..=6, now);
    f.on_nick_change(&cfg, 1, &net, SessionId(1), |_| false);
    let saved = f.save(now);
    assert_eq!(saved.windows[0].1.joins, 6);
    assert!(!saved.per_ip.is_empty());
    let mut g = floods(&cfg, now);
    g.restore(saved.clone(), now);
    assert_eq!(g.save(now), saved);
    assert_eq!(
        g.windows()
            .map(|(k, w)| (k.clone(), w.clone()))
            .collect::<Vec<_>>(),
        f.windows()
            .map(|(k, w)| (k.clone(), w.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(g.per_ip.get(ip("10.0.0.1")), f.per_ip.get(ip("10.0.0.1")));
}

fn window(name: &str, joins: u32, ips: u32, sessions_per_ip: u128) -> (String, JoinWindow) {
    let mut w = JoinWindow::new(name);
    for s in 0..u128::from(joins) {
        w.advance(SessionId(s));
    }
    for n in 0..ips {
        let ip: IpAddr = format!("10.{}.{}.{}", n >> 16, (n >> 8) & 255, n & 255)
            .parse()
            .unwrap();
        w.by_ip.insert(
            ip.to_string(),
            IpJoins {
                ip,
                joins: n,
                parts: 0,
                seen_oper: false,
                seen_logged_in: false,
                sessions: (0..sessions_per_ip).map(SessionId).collect(),
            },
        );
    }
    (name.to_lowercase(), w)
}

/// The windows with the most joins, the newest sessions, the per-IP records with the most joins, within the caps.
#[test]
fn the_saved_windows_are_bounded() {
    let mut windows: Vec<(String, JoinWindow)> = (0..SAVE_MAX_FLOOD_CHANNELS + 5)
        .map(|n| window(&format!("#c{n}"), 1, 0, 0))
        .collect();
    windows.push(window("#Big", 80_000, 30_000, 1));
    windows.push(window("#Next", 60_000, 30_000, 1));
    let kept = bound_windows(windows);
    assert_eq!(kept.len(), SAVE_MAX_FLOOD_CHANNELS);
    assert_eq!(kept[0].0, "#big", "the most joins first");
    assert_eq!(kept[1].0, "#next");
    let sessions: usize = kept
        .iter()
        .map(|(_, w)| w.joiners.len() + w.by_ip.values().map(|r| r.sessions.len()).sum::<usize>())
        .sum();
    assert_eq!(sessions, SAVE_MAX_FLOOD_SESSIONS);
    assert_eq!(kept[0].1.joiners.len(), 80_000);
    assert_eq!(
        kept[0].1.joiners.last(),
        Some(&SessionId(79_999)),
        "the newest kept"
    );
    let ips: usize = kept.iter().map(|(_, w)| w.by_ip.len()).sum();
    assert_eq!(ips, SAVE_MAX_FLOOD_IPS);
    // #next keeps its 20 000 records with the most joins.
    let next = &kept[1].1;
    assert_eq!(next.by_ip.len(), 20_000);
    assert!(next.by_ip.values().all(|r| r.joins >= 10_000));
    assert_eq!(next.joins, 60_000, "the counts are kept whole");
}

/// The highest nick counts, the newest tracker records with their first names, the newest pending IPs.
#[test]
fn the_saved_nick_counts_and_tracker_are_bounded() {
    let nicks: Vec<(String, String, u32)> = (0..SAVE_MAX_FLOOD_CHANNELS + 10)
        .map(|n| {
            (
                format!("#n{n}"),
                format!("#N{n}"),
                u32::try_from(n).unwrap(),
            )
        })
        .collect();
    let kept = bound_nicks(nicks);
    assert_eq!(kept.len(), SAVE_MAX_FLOOD_CHANNELS);
    assert_eq!(
        kept[0].2,
        u32::try_from(SAVE_MAX_FLOOD_CHANNELS + 9).unwrap()
    );
    assert!(kept.iter().all(|(_, _, c)| *c >= 10));

    let records: Vec<(IpAddr, SavedIpFlood)> = (0..SAVE_MAX_FLOOD_IPS + 10)
        .map(|n| {
            let n32 = u32::try_from(n).unwrap();
            (
                IpAddr::from(n32.to_be_bytes()),
                SavedIpFlood {
                    count: 1,
                    age_ms: u64::from(n32),
                    channels: vec!["#a".to_owned(), "#b".to_owned()],
                    nicks: vec!["x".to_owned()],
                },
            )
        })
        .collect();
    let pending: Vec<IpAddr> = (0..SAVE_MAX_FLOOD_IPS + 3)
        .map(|n| IpAddr::from(u32::try_from(n).unwrap().to_be_bytes()))
        .collect();
    let (kept, pending) = bound_tracker(records, pending);
    assert_eq!(kept.len(), SAVE_MAX_FLOOD_IPS);
    assert_eq!(kept[0].1.age_ms, 0, "the newest first");
    let names: usize = kept
        .iter()
        .map(|(_, r)| r.channels.len() + r.nicks.len())
        .sum();
    assert_eq!(names, SAVE_MAX_FLOOD_NAMES);
    assert_eq!(pending.len(), SAVE_MAX_FLOOD_IPS);
    assert_eq!(
        pending[0],
        IpAddr::from(3_u32.to_be_bytes()),
        "the oldest dropped"
    );
}

/// A tracker record restored keeps its age, so its window ends when it would have.
#[tokio::test(start_paused = true)]
async fn a_restored_record_keeps_its_age() {
    let cfg = config("");
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    f.per_ip
        .add(ip("10.0.0.1"), "#c", "n", now, Duration::from_secs(60), 99);
    tokio::time::advance(Duration::from_secs(50)).await;
    let saved = f.save(Instant::now());
    assert_eq!(saved.per_ip[0].1.age_ms, 50_000);
    let mut g = floods(&cfg, Instant::now());
    g.restore(saved, Instant::now());
    g.per_ip.expire(
        Instant::now() + Duration::from_secs(10),
        Duration::from_secs(60),
    );
    assert!(!g.per_ip.is_empty());
    g.per_ip.expire(
        Instant::now() + Duration::from_secs(11),
        Duration::from_secs(60),
    );
    assert!(g.per_ip.is_empty());
}
