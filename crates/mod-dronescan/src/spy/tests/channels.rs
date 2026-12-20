//! Spies in channels (dc:3696-3770, 3996-4077, 864-929, 4198-4278, 404-420).

use super::*;

/// dc:3996-4036: the best spy joins now and is the channel's primary; nothing for a channel stopped, not monitored,
/// disabled or with a primary on the network; GNUWorld's line when no spy will do.
#[test]
fn a_join_makes_the_best_spy_the_primary() {
    let mut t = T::new();
    let e = t.run(|s, w| s.do_join(w, "#Watch", false));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] No available spy client for #Watch (0 disabled, 3 not live, 0 on cooldown, 0 blocked by channel mode/ban)."
        ]
    );
    t.land(1);
    t.land(2);
    let e = t.run(|s, w| s.do_join(w, "#Watch", false));
    assert_eq!(T::joins(&e), [(session(1), "#watch".to_owned())]);
    assert_eq!(t.s.active["#watch"], 1);
    assert_eq!(t.covers(), BTreeMap::from([(1, vec!["#watch".to_owned()])]));
    // A primary already: nothing.
    assert!(t.run(|s, w| s.do_join(w, "#watch", false)).is_empty());
    // Not monitored, disabled, stopped: nothing.
    assert!(t.run(|s, w| s.do_join(w, "#nowhere", false)).is_empty());
    t.tables.monitored[1].enabled = false;
    assert!(t.run(|s, w| s.do_join(w, "#other", false)).is_empty());
    t.tables.monitored[1].enabled = true;
    t.s.stopped.insert("#other".to_owned());
    assert!(t.run(|s, w| s.do_join(w, "#other", false)).is_empty());
    t.s.stopped.clear();
    // The idle spy takes the next channel.
    let e = t.run(|s, w| s.do_join(w, "#other", false));
    assert_eq!(T::joins(&e), [(session(2), "#other".to_owned())]);
}

/// server.cc 2817-2821: GNUWorld's join of a client into a channel that does not exist does nothing, yet dc:4033-4035
/// records the spy as its primary, so the channel is never retried. Here nothing is recorded.
#[test]
fn a_channel_that_does_not_exist_is_not_joined_nor_recorded() {
    let mut t = T::new();
    t.tables.monitored.push(chan(3, "#empty"));
    t.land(1);
    assert!(t.run(|s, w| s.do_join(w, "#empty", false)).is_empty());
    assert!(t.s.active.is_empty() && t.s.covers.is_empty());
}

/// dc:4041-4063: a join after a random delay in [min, max] seconds, run by the timer once due; cancelled by channel.
#[test]
fn scheduled_joins_run_when_due_and_can_be_cancelled() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.schedule_join(w, "#Watch", false, 0, 10));
    let due = t.s.joins[0].due_ms;
    assert!((t.now_ms..=t.now_ms + 10_000).contains(&due), "{due}");
    t.s.joins[0].due_ms = t.now_ms + 10_000;
    t.run(|s, w| s.schedule_join(w, "#other", false, 300, 300));
    assert_eq!(t.s.next_due(), Some(t.now_ms + 10_000));
    t.wait(9);
    assert!(t.run(|s, w| s.tick(w)).is_empty());
    t.wait(1);
    let e = t.run(|s, w| s.tick(w));
    assert_eq!(T::joins(&e), [(session(1), "#watch".to_owned())]);
    assert_eq!(t.s.next_due(), Some(t.now_ms + 290_000));
    t.run(|s, _| s.cancel_joins("#OTHER"));
    assert_eq!(t.s.next_due(), None);
    // A stopped channel schedules nothing (dc:4043-4044).
    t.s.stopped.insert("#other".to_owned());
    t.run(|s, w| s.schedule_join(w, "#other", false, 0, 0));
    assert!(t.s.joins.is_empty());
}

/// dc:3696-3753: a primary leaving promotes the second spy; otherwise the spy cools down for the channel for a
/// random time in [rand_rejoin_min, rand_rejoin_max], and a primary with replace gets a replacement join in that range.
/// A second spy leaving needs no replacement.
#[test]
fn leaving_a_channel_promotes_or_cools_down_and_replaces() {
    let mut t = T::with_config("rand_rejoin_min = \"10s\"\nrand_rejoin_max = \"20s\"");
    t.land(1);
    t.land(2);
    t.s.active.insert("#watch".to_owned(), 1);
    t.s.second.insert("#watch".to_owned(), 2);
    t.s.covers.entry(1).or_default().insert("#watch".to_owned());
    t.s.covers.entry(2).or_default().insert("#watch".to_owned());
    let mut promoted = false;
    t.run(|s, w| promoted = s.untrack(w, 1, "#watch", true, false));
    assert!(promoted);
    assert_eq!(t.s.active["#watch"], 2);
    assert!(t.s.second.is_empty() && t.s.cooldowns.is_empty() && t.s.joins.is_empty());
    assert_eq!(t.covers(), BTreeMap::from([(2, vec!["#watch".to_owned()])]));
    t.run(|s, w| promoted = s.untrack(w, 2, "#watch", true, false));
    assert!(!promoted);
    let now = t.now_ms as i64 / 1000;
    let until = t.s.cooldowns[&(2, "#watch".to_owned())];
    assert!((now + 10..=now + 20).contains(&until), "{until}");
    let due = t.s.joins[0].due_ms;
    assert!((t.now_ms + 10_000..=t.now_ms + 20_000).contains(&due));
    // A second spy leaving: a cooldown, no replacement.
    t.s.joins.clear();
    t.s.second.insert("#other".to_owned(), 1);
    t.s.covers.entry(1).or_default().insert("#other".to_owned());
    t.run(|s, w| promoted = s.untrack(w, 1, "#other", true, false));
    assert!(!promoted && t.s.joins.is_empty());
    assert!(t.s.cooldowns.contains_key(&(1, "#other".to_owned())));
    // A spy with no role: nothing.
    t.run(|s, w| promoted = s.untrack(w, 3, "#other", true, false));
    assert!(!promoted && !t.s.cooldowns.contains_key(&(3, "#other".to_owned())));
}

/// dc:3756-3770: a part is sent only when the spy is in the channel; no replacement.
#[test]
fn a_spy_parts_only_where_it_is() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    let e = t.run(|s, w| s.part(w, 1, "#WATCH"));
    assert!(e.is_empty(), "not in the state yet: {e:?}");
    assert!(t.s.active.is_empty() && t.s.joins.is_empty());
    t.s.cooldowns.clear();
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.enter(1, "#watch");
    let e = t.run(|s, w| s.stop_watching(w, "#watch"));
    assert_eq!(
        e,
        [Effect::Part {
            session: session(1),
            channel: "#watch".to_owned()
        }]
    );
}

/// SC 2063-2067: a channel starting to be watched gets a join within five minutes, or GNUWorld's warning.
#[test]
fn watching_starts_with_a_join_within_five_minutes() {
    let mut t = T::new();
    let mut warning = None;
    t.run(|s, w| warning = s.start_watching(w, "#watch", false));
    assert_eq!(
        warning.as_deref(),
        Some("Warning: no available spy client for #watch.")
    );
    t.land(1);
    t.run(|s, w| warning = s.start_watching(w, "#watch", false));
    assert_eq!(warning, None);
    let due = t.s.joins[0].due_ms;
    assert!((t.now_ms..=t.now_ms + 300_000).contains(&due));
}

/// dc:864-929: a kicked spy is reported; the first kick schedules a replacement in 300-1500 seconds (or GNUWorld's
/// line), a second within 24 hours stops the channel. Another user's kick is no spy's.
#[test]
fn kicks_are_reported_and_two_in_a_day_stop_the_channel() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    assert!(
        t.run(|s, w| s.kicked(w, "#watch", SessionId(1), Some("op"), "bye"))
            .is_empty()
    );
    let e = t.run(|s, w| s.kicked(w, "#Watch", session(1), Some("op"), "go away"));
    assert_eq!(
        T::console(&e),
        ["[SpyClient] spyone was kicked from #Watch by op (go away)."]
    );
    assert!(t.s.active.is_empty());
    let due = t.s.joins[0].due_ms;
    assert!((t.now_ms + 300_000..=t.now_ms + 1_500_000).contains(&due));
    // Spy 1's cooldown (at most rand_rejoin_max, 5 minutes) is over by then: it comes back (dc:916's "a different
    // spy client if possible" is only a comment).
    t.now_ms = due;
    let e = t.run(|s, w| s.tick(w));
    assert_eq!(T::joins(&e), [(session(1), "#watch".to_owned())]);
    let e = t.run(|s, w| s.kicked(w, "#Watch", session(1), None, "again"));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] spyone was kicked from #Watch by <server> (again).",
            "[SpyClient] Stopping monitoring of #Watch after 2 spy client kicks in 24h.",
        ]
    );
    assert!(t.s.stopped.contains("#watch") && t.s.joins.is_empty());
    assert!(t.run(|s, w| s.do_join(w, "#watch", false)).is_empty());
}

/// dc:892-898: a kick more than 24 hours after the first starts a new window; with no spy left, GNUWorld's line.
#[test]
fn a_kick_after_a_day_starts_a_new_window() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.run(|s, w| s.kicked(w, "#watch", session(1), Some("op"), "x"));
    t.wait(86_401);
    t.s.joins.clear();
    t.s.cooldowns.clear();
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.s.cooldowns.clear();
    t.tables.spy_clients[0].enabled = false;
    let e = t.run(|s, w| s.kicked(w, "#watch", session(1), Some("op"), "y"));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] spyone was kicked from #watch by op (y).",
            "[SpyClient] No available spy client to replace spyone in #watch (1 disabled, 2 not live, 0 on cooldown, 0 blocked by channel mode/ban).",
        ]
    );
    assert_eq!(t.s.kicks["#watch"].count, 1);
    assert!(t.s.stopped.is_empty());
}

/// dc:900-908: when the kicked primary's second spy was promoted, a stopping channel parts it too; a first kick with
/// a promotion schedules nothing.
#[test]
fn a_stopped_channel_parts_its_promoted_second_spy() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    for id in [1, 2] {
        t.s.covers
            .entry(id)
            .or_default()
            .insert("#watch".to_owned());
        t.enter(id, "#watch");
    }
    t.s.active.insert("#watch".to_owned(), 1);
    t.s.second.insert("#watch".to_owned(), 2);
    let e = t.run(|s, w| s.kicked(w, "#watch", session(1), Some("op"), "x"));
    assert_eq!(T::console(&e).len(), 1);
    assert!(t.s.joins.is_empty());
    assert_eq!(t.s.active["#watch"], 2);
    t.s.second.insert("#watch".to_owned(), 3);
    t.land(3);
    t.enter(3, "#watch");
    t.s.covers.entry(3).or_default().insert("#watch".to_owned());
    let e = t.run(|s, w| s.kicked(w, "#watch", session(2), Some("op"), "x"));
    assert!(e.contains(&Effect::Part {
        session: session(3),
        channel: "#watch".to_owned()
    }));
    assert!(t.s.stopped.contains("#watch"));
    assert!(t.s.active.is_empty() && t.s.second.is_empty());
}

/// dc:4198-4241: a channel with a primary and no second spy gets an idle one, never the primary, at once the first
/// time and then once per interval (the channel's minutes, else second_spy_join_interval; zero never).
#[test]
fn a_second_spy_joins_once_per_interval() {
    let mut t = T::with_config("second_spy_join_interval = \"1h\"");
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    let e = t.run(|s, w| s.check_second_joins(w));
    assert_eq!(T::joins(&e), [(session(2), "#watch".to_owned())]);
    assert_eq!(t.s.second["#watch"], 2);
    // It stays until it leaves; then the interval holds.
    t.run(|s, w| {
        s.untrack(w, 2, "#watch", false, false);
    });
    t.s.cooldowns.clear();
    t.wait(3599);
    assert!(t.run(|s, w| s.check_second_joins(w)).is_empty());
    t.wait(1);
    assert_eq!(t.run(|s, w| s.check_second_joins(w)).len(), 1);
    // The channel's own minutes, and zero for never.
    t.run(|s, w| {
        s.untrack(w, 2, "#watch", false, false);
    });
    t.s.cooldowns.clear();
    t.tables.monitored[0].second_spy_join_interval_min = Some(1);
    t.wait(60);
    assert_eq!(t.run(|s, w| s.check_second_joins(w)).len(), 1);
    t.run(|s, w| {
        s.untrack(w, 2, "#watch", false, false);
    });
    t.s.cooldowns.clear();
    t.tables.monitored[0].second_spy_join_interval_min = Some(0);
    t.wait(3600);
    assert!(t.run(|s, w| s.check_second_joins(w)).is_empty());
    let mut off = T::with_config("second_spy_join_interval = \"0\"");
    off.land(1);
    off.land(2);
    off.run(|s, w| s.do_join(w, "#watch", false));
    assert!(off.run(|s, w| s.check_second_joins(w)).is_empty());
}

/// dc:4229-4231: only an idle spy will do as a second one.
#[test]
fn a_second_spy_must_be_idle() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.run(|s, w| s.do_join(w, "#other", false));
    assert!(t.run(|s, w| s.check_second_joins(w)).is_empty());
    assert!(t.s.second.is_empty());
}

/// dc:4253-4278: an enabled channel without a primary on the network is retried, at most every 300 seconds.
#[test]
fn a_channel_without_a_primary_is_retried_every_five_minutes() {
    let mut t = T::new();
    t.tables.monitored[1].enabled = false;
    let e = t.run(|s, w| s.check_missing_joins(w));
    assert_eq!(T::console(&e).len(), 1, "{e:?}");
    t.land(1);
    t.wait(299);
    assert!(t.run(|s, w| s.check_missing_joins(w)).is_empty());
    t.wait(1);
    let e = t.run(|s, w| s.check_missing_joins(w));
    assert_eq!(T::joins(&e), [(session(1), "#watch".to_owned())]);
    // A joinasservice channel is the pseudo-user's.
    let mut t = T::new();
    t.tables.monitored[0].joinasservice = true;
    t.tables.monitored[1].enabled = false;
    t.land(1);
    assert!(t.run(|s, w| s.check_missing_joins(w)).is_empty());
}

/// dc:404-420: at burst each enabled channel that is not joinasservice gets a join within ten seconds, or GNUWorld's
/// line.
#[test]
fn the_burst_schedules_each_channel() {
    let mut t = T::new();
    t.tables.monitored.push(MonitoredChannel {
        joinasservice: true,
        ..chan(3, "#svc")
    });
    let e = t.run(|s, w| s.burst(w));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] No available spy client for #other at burst (0 disabled, 3 not live, 0 on cooldown, 0 blocked by channel mode/ban).",
            "[SpyClient] No available spy client for #watch at burst (0 disabled, 3 not live, 0 on cooldown, 0 blocked by channel mode/ban).",
        ]
    );
    t.land(1);
    t.run(|s, w| s.burst(w));
    assert_eq!(t.s.joins.len(), 2);
    assert!(t.s.joins.iter().all(|j| j.due_ms <= t.now_ms + 10_000));
}

/// A join is recorded when asked; a spy still not among the channel's members a minute later is dropped by the
/// sweep and the channel joined again (port-only: GNUWorld's joins cannot fail after being sent). A promoted second
/// takes over when it is there.
#[test]
fn a_spy_missing_from_the_members_is_joined_again() {
    let mut t = T::new();
    t.tables.monitored[1].enabled = false;
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    assert_eq!(t.s.active["#watch"], 1);
    // Within the grace: kept.
    t.wait(59);
    t.run(|s, w| s.drop_absent(w));
    assert_eq!(t.s.active["#watch"], 1);
    // The network never had it join: dropped, no cooldown, and the sweep joins again (the retry is paced from the
    // first join, which the test made directly, so it is due).
    t.wait(1);
    let e = t.run(|s, w| s.sweep(w));
    assert_eq!(T::joins(&e), [(session(1), "#watch".to_owned())]);
    assert!(t.s.cooldowns.is_empty());
    // In the channel now: kept for good.
    t.enter(1, "#watch");
    t.wait(600);
    assert!(T::joins(&t.run(|s, w| s.sweep(w))).is_empty());
    assert_eq!(t.s.active["#watch"], 1);
    // A primary missing with a second in the channel: the second is promoted.
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.enter(2, "#watch");
    t.s.second.insert("#watch".to_owned(), 2);
    t.wait(60);
    t.run(|s, w| s.drop_absent(w));
    assert_eq!(t.s.active["#watch"], 2);
    assert!(t.s.second.is_empty());
}

/// A join the core did not take is dropped at once.
#[test]
fn a_join_the_core_refused_is_dropped_at_once() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.run(|s, _| s.join_failed(session(1), "#Watch"));
    assert!(t.s.active.is_empty() && t.s.covers.is_empty() && t.s.joined.is_empty());
}

/// dc:4235-4240 with server.cc 2817-2821: GNUWorld records a second spy in a channel that does not exist; here not.
#[test]
fn a_second_spy_is_not_recorded_in_a_channel_that_does_not_exist() {
    let mut t = T::new();
    t.tables.monitored.push(chan(3, "#gone"));
    t.land(1);
    t.land(2);
    t.s.active.insert("#gone".to_owned(), 1);
    t.run(|s, w| s.check_second_joins(w));
    assert!(!t.s.second.contains_key("#gone"));
}
