//! The G-line queue: de-duplication, the recently G-lined IPs, the reason and the ID.

use std::time::Duration;

use tokio::time::Instant;

use super::super::gline::{
    GlineQueue, QueuedGline, RECENT_SIZE, RECENT_WINDOW, gline_id, gline_reason, next_gline_id,
};
use super::ip;

fn g(addr: &str) -> QueuedGline {
    QueuedGline::on_ip(ip(addr), "Flooding", Duration::from_secs(3600))
}

#[test]
fn the_id_and_reason_are_gnuworlds() {
    assert_eq!(gline_id('E', 1_700_000_000, 0), "E1700000000-0");
    assert_eq!(gline_id('E', 1_700_000_000, 42), "E1700000000-42");
    assert_eq!(
        gline_reason(true, 3, "Flooding", "E1-0"),
        "AUTO [3] Flooding - ID: E1-0"
    );
    assert_eq!(
        gline_reason(false, 1, "Spam", "E1-1"),
        "[1] Spam - ID: E1-1"
    );
    // The counter only grows.
    let a = next_gline_id(5);
    let b = next_gline_id(5);
    let n = |id: &str| id.rsplit('-').next().unwrap().parse::<u64>().unwrap();
    assert!(a.starts_with("E5-") && b.starts_with("E5-"));
    assert!(n(&b) > n(&a));
}

#[test]
fn a_queued_gline_is_on_star_at_its_ip() {
    let gl = g("10.0.0.1");
    assert_eq!(gl.mask(), "*@10.0.0.1");
    assert!(gl.prefix_auto);
    assert_eq!(g("2001:db8::1").mask(), "*@2001:db8::1");
}

#[test]
fn each_mask_is_queued_once() {
    let mut q = GlineQueue::new();
    assert!(q.is_empty());
    assert!(q.push(g("10.0.0.1")));
    assert!(!q.push(g("10.0.0.1")));
    let mut other_user = g("10.0.0.1");
    other_user.user = "bot".to_owned();
    assert!(q.push(other_user));
    let mut upper = g("10.0.0.1");
    upper.user = "BOT".to_owned();
    assert!(!q.push(upper), "masks compare without case");
    assert!(q.push(g("10.0.0.2")));
    assert_eq!(q.len(), 3);
    assert!(q.contains("*@10.0.0.2") && !q.contains("*@10.0.0.3"));
}

#[tokio::test(start_paused = true)]
async fn an_ip_glined_in_the_last_120_seconds_is_skipped() {
    let mut q = GlineQueue::new();
    let t0 = Instant::now();
    q.push(g("10.0.0.1"));
    let (next, skipped) = q.next(t0);
    assert_eq!(
        (next.as_ref().map(QueuedGline::mask), skipped),
        (Some("*@10.0.0.1".to_owned()), 0)
    );
    q.sent(ip("10.0.0.1"), t0);
    // Queued again (it left the queue), and again with another user part: both skipped while recent.
    q.push(g("10.0.0.1"));
    let mut by_user = g("10.0.0.1");
    by_user.user = "bot".to_owned();
    q.push(by_user);
    q.push(g("10.0.0.2"));
    tokio::time::advance(RECENT_WINDOW - Duration::from_millis(1)).await;
    let (next, skipped) = q.next(Instant::now());
    assert_eq!(
        (next.map(|n| n.mask()), skipped),
        (Some("*@10.0.0.2".to_owned()), 2)
    );
    assert!(q.is_empty());
    q.push(g("10.0.0.1"));
    assert!(q.recently_glined(ip("10.0.0.1"), Instant::now()));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(!q.recently_glined(ip("10.0.0.1"), Instant::now()));
    let (next, skipped) = q.next(Instant::now());
    assert_eq!(
        (next.map(|n| n.mask()), skipped),
        (Some("*@10.0.0.1".to_owned()), 0)
    );
    assert_eq!(q.next(Instant::now()), (None, 0));
}

#[test]
fn the_recent_list_keeps_the_newest_150() {
    let mut q = GlineQueue::new();
    let t0 = Instant::now();
    for i in 0..=RECENT_SIZE {
        let a = ip(&format!("10.0.{}.{}", i / 256, i % 256));
        q.sent(a, t0);
    }
    assert_eq!(q.recent().count(), RECENT_SIZE);
    assert!(
        !q.recently_glined(ip("10.0.0.0"), t0),
        "the oldest fell off"
    );
    assert!(q.recently_glined(ip("10.0.0.150"), t0));
}

#[test]
fn a_gline_put_back_goes_first() {
    let mut q = GlineQueue::new();
    q.push(g("10.0.0.1"));
    q.push(g("10.0.0.2"));
    let t0 = Instant::now();
    let (first, _) = q.next(t0);
    q.push_front(first.unwrap());
    assert_eq!(q.next(t0).0.unwrap().mask(), "*@10.0.0.1");
}
