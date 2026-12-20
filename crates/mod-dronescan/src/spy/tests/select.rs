//! Selection (dc:3829-3989): the dedicated list first, then the general pool without dedicated spies; eligible means
//! enabled, on the network, not cooling down and (unless forcejoin) let in by the channel's join rules; idle first,
//! then the least loaded.

use super::*;

/// The selection for `channel` with `forcejoin`, `require_idle` and `exclude`, and the diagnostic.
fn pick(
    t: &mut T,
    channel: &str,
    forcejoin: bool,
    require_idle: bool,
    exclude: Option<i32>,
) -> (Option<i32>, String) {
    let mut found = None;
    t.run(|s, w| found = s.select(w, channel, forcejoin, require_idle, exclude));
    (found, t.s.diagnostic.clone())
}

/// dc:3852-3858, 3890-3906: only live spies; the first idle one, else the one covering the fewest channels.
#[test]
fn an_idle_spy_comes_first_then_the_least_loaded() {
    let mut t = T::new();
    assert_eq!(
        pick(&mut t, "#watch", false, false, None),
        (
            None,
            "0 disabled, 3 not live, 0 on cooldown, 0 blocked by channel mode/ban".to_owned()
        )
    );
    t.land(2);
    t.land(3);
    assert_eq!(
        pick(&mut t, "#watch", false, false, None),
        (Some(2), String::new())
    );
    t.s.covers.entry(2).or_default().insert("#a".to_owned());
    t.s.covers.entry(2).or_default().insert("#b".to_owned());
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(3));
    t.s.covers.entry(3).or_default().insert("#c".to_owned());
    t.s.covers.entry(3).or_default().insert("#d".to_owned());
    t.s.covers.entry(3).or_default().insert("#e".to_owned());
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(2));
    // A second spy must be idle (dc:3894-3895), and never the primary (excludeId, dc:3839-3840).
    assert_eq!(pick(&mut t, "#watch", false, true, None).0, None);
    t.land(1);
    assert_eq!(pick(&mut t, "#watch", false, true, None).0, Some(1));
    assert_eq!(pick(&mut t, "#watch", false, true, Some(1)).0, None);
}

/// dc:3846-3850, 3861-3872: disabled spies and spies cooling down for the channel are passed over and counted; a
/// spent cooldown is dropped.
#[test]
fn disabled_and_cooling_spies_are_passed_over() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.tables.spy_clients[0].enabled = false;
    let until = t.now_ms as i64 / 1000 + 10;
    t.s.cooldowns.insert((2, "#watch".to_owned()), until);
    assert_eq!(
        pick(&mut t, "#WATCH", false, false, None),
        (
            None,
            "1 disabled, 1 not live, 1 on cooldown, 0 blocked by channel mode/ban".to_owned()
        )
    );
    // Only for that channel.
    assert_eq!(pick(&mut t, "#other", false, false, None).0, Some(2));
    t.wait(10);
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(2));
    assert!(t.s.cooldowns.is_empty());
}

/// dc:3874-3885: unless forcejoin, the channel's join rules (+i, +k, full +l, +r without an account, a ban) refuse
/// a spy; forcejoin skips them; a spy already in the channel is not refused for it.
#[test]
fn the_channels_join_rules_hold_unless_forcejoin() {
    let mut t = T::new();
    t.land(1);
    let blocked = |t: &mut T, f: &dyn Fn(&mut rustworld_mesh::Channel)| {
        let mut net = base().build();
        add_user(&mut net, session(1), "spyone");
        f(net.channels.get_mut("#watch").unwrap());
        t.net = net;
        let (found, diag) = pick(t, "#watch", false, false, None);
        let forced = pick(t, "#watch", true, false, None).0;
        (found, diag, forced)
    };
    let refused = (
        None,
        "0 disabled, 2 not live, 0 on cooldown, 1 blocked by channel mode/ban".to_owned(),
        Some(1),
    );
    assert_eq!(blocked(&mut t, &|c| c.modes.invite_only = true), refused);
    assert_eq!(
        blocked(&mut t, &|c| c.modes.key = Some("k".to_owned())),
        refused
    );
    assert_eq!(blocked(&mut t, &|c| c.modes.limit = Some(1)), refused);
    assert_eq!(blocked(&mut t, &|c| c.modes.reg_only = true), refused);
    assert_eq!(
        blocked(&mut t, &|c| {
            c.bans.insert(
                "*!*@spy.example".to_owned(),
                rustworld_mesh::testkit::StateBuilder::new()
                    .ban("#x", "*!*@spy.example", "op")
                    .build()
                    .channels["#x"]
                    .bans["*!*@spy.example"]
                    .clone(),
            );
        }),
        refused
    );
    assert_eq!(blocked(&mut t, &|c| c.modes.limit = Some(2)).0, Some(1));
    // +Z is no GNUWorld check (dc:3875-3884): left to the network.
    assert_eq!(blocked(&mut t, &|c| c.modes.tls_only = true).0, Some(1));
    // In it already (the spy clients channel, say): no refusal.
    t.net = base().build();
    add_user(&mut t.net, session(1), "spyone");
    t.net.channels.get_mut("#watch").unwrap().modes.invite_only = true;
    t.enter(1, "#watch");
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(1));
    // A channel that does not exist has no rules (dc:3874, theChan null).
    assert_eq!(pick(&mut t, "#nowhere", false, false, None).0, Some(1));
}

/// dc:3914-3976: the channel's dedicated spies first; when none will do, the general pool, which never holds a spy
/// some channel has dedicated. The diagnostic is the pool's.
#[test]
fn dedicated_spies_come_first_and_stay_out_of_the_pool() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.land(3);
    t.dedicate(1, 3);
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(3));
    // #other may not take spy 3, even with 1 and 2 busy.
    t.s.covers.entry(1).or_default().insert("#a".to_owned());
    t.s.covers.entry(2).or_default().insert("#a".to_owned());
    assert_eq!(pick(&mut t, "#other", false, false, None).0, Some(1));
    // Spy 3 busy: #watch still prefers it over the idle pool (its list comes first, the busy fallback within it).
    t.s.covers.entry(3).or_default().insert("#b".to_owned());
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(3));
    // Spy 3 refused: the pool.
    t.tables.spy_clients[2].enabled = false;
    assert_eq!(pick(&mut t, "#watch", false, false, None).0, Some(1));
    t.tables.spy_clients[0].enabled = false;
    t.tables.spy_clients[1].enabled = false;
    assert_eq!(
        pick(&mut t, "#watch", false, false, None),
        (
            None,
            "2 disabled, 0 not live, 0 on cooldown, 0 blocked by channel mode/ban".to_owned()
        )
    );
}

/// dc:3925-3930: the dedicated list is walked from a random place, so its idle spies share the channels.
#[test]
fn the_dedicated_list_starts_at_a_random_place() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.dedicate(1, 1);
    t.dedicate(1, 2);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        seen.insert(pick(&mut t, "#watch", false, false, None).0.unwrap());
    }
    assert_eq!(seen, [1, 2].into_iter().collect());
}
