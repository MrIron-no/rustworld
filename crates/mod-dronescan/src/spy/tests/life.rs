//! The life of a spy (dc:3565-3681, 3773-3809, 4096-4190, 4287-4382, 400-420, 508-518).

use rustworld_core::{SpawnError, UserSpec};

use super::*;

/// The specs asked for among `effects`.
fn spawns(effects: &[Effect]) -> Vec<UserSpec> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Spawn(spec) => Some(spec.clone()),
            _ => None,
        })
        .collect()
}

/// The quits among `effects`, as (session, reason).
fn quits(effects: &[Effect]) -> Vec<(SessionId, String)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Quit { session, reason } => Some((*session, reason.clone())),
            _ => None,
        })
        .collect()
}

/// Lands every spy asked for in `effects`: the bookkeeping is told, the state gets the user.
fn land_spawned(t: &mut T, effects: &[Effect]) -> Vec<Effect> {
    let mut out = Vec::new();
    for spec in spawns(effects) {
        let id = t.s.spawning[&spec.tag].id;
        add_user(&mut t.net, session(id), &spec.nick);
        out.extend(t.run(|s, w| s.landed(w, spec.tag, session(id))));
    }
    out
}

/// dc:3626-3644: the table's spy as the core's user: its nick, ident, host, address, real name, modes and account (an
/// empty one is none); no TLS, as GNUWorld's clients have none.
#[test]
fn a_spy_is_introduced_as_stored() {
    let mut t = T::new();
    t.tables.spy_clients = vec![SpyClient {
        account: Some("spyacct".to_owned()),
        modes: "+iw".to_owned(),
        ..spy(1, "spyone")
    }];
    let e = t.run(|s, w| s.introduce_all(w));
    assert_eq!(
        spawns(&e),
        [UserSpec {
            tag: 1,
            nick: "spyone".to_owned(),
            ident: "spy".to_owned(),
            host: "spy.example".to_owned(),
            ip: Some("10.9.0.1".parse().unwrap()),
            realname: "A spy".to_owned(),
            umodes: "+iw".to_owned(),
            account: Some("spyacct".to_owned()),
            tls: false,
        }]
    );
    // Asked once: on its way, it is not asked again.
    assert!(t.run(|s, w| s.introduce_all(w)).is_empty());
    let mut t = T::new();
    t.tables.spy_clients = vec![SpyClient {
        account: Some(String::new()),
        ip: "not an ip".to_owned(),
        ..spy(1, "spyone")
    }];
    let e = t.run(|s, w| s.introduce_all(w));
    assert_eq!(
        e[0],
        Effect::Log(
            "spy client 1: \"not an ip\" is no IP address; introduced as 0.0.0.0".to_owned()
        )
    );
    let spec = &spawns(&e)[0];
    // GNUWorld's AAAAAA (dc:3615-3622).
    assert_eq!(
        (spec.ip, spec.account.clone()),
        (Some("0.0.0.0".parse().unwrap()), None)
    );
    // A /bits suffix is ignored (ipmask_parse); a disabled spy is not introduced (dc:3566-3567).
    let mut t = T::new();
    t.tables.spy_clients = vec![
        SpyClient {
            ip: "10.1.2.3/32".to_owned(),
            ..spy(1, "spyone")
        },
        SpyClient {
            enabled: false,
            ..spy(2, "spytwo")
        },
    ];
    let e = t.run(|s, w| s.introduce_all(w));
    assert_eq!(spawns(&e).len(), 1);
    assert_eq!(spawns(&e)[0].ip, Some("10.1.2.3".parse().unwrap()));
}

/// dc:3573-3608: a taken nick takes a random suffix from 1 to 99, with GNUWorld's line unless another enabled spy
/// off the network has a free nick; after 200 tries GNUWorld gives up.
#[test]
fn a_taken_nick_takes_a_suffix() {
    let mut t = T::new();
    t.tables.spy_clients.truncate(1);
    add_user(&mut t.net, SessionId(50), "SPYONE");
    let e = t.run(|s, w| s.introduce_all(w));
    let nick = spawns(&e)[0].nick.clone();
    let n: u32 = nick.strip_prefix("spyone").unwrap().parse().unwrap();
    assert!((1..=99).contains(&n));
    assert_eq!(
        T::console(&e),
        [format!(
            "[SpyClient] Nick collision for spyone - using {nick} instead."
        )]
    );
    // Another spy off the network with a free nick silences the line.
    let mut t = T::new();
    add_user(&mut t.net, SessionId(50), "spyone");
    let mut nick = String::new();
    let e = t.run(|s, w| {
        let one = w.spy(1).unwrap().clone();
        s.introduce(w, &one, false, 0);
        nick = s.spawning.values().next().unwrap().nick.clone();
    });
    assert!(nick.starts_with("spyone") && nick != "spyone");
    assert!(T::console(&e).is_empty());
    // Every suffix taken.
    let mut t = T::new();
    t.tables.spy_clients.truncate(1);
    add_user(&mut t.net, SessionId(50), "spyone");
    for n in 1..=99u128 {
        add_user(&mut t.net, SessionId(50 + n), &format!("spyone{n}"));
    }
    let e = t.run(|s, w| s.introduce_all(w));
    assert_eq!(
        e,
        [Effect::Console(
            "[SpyClient] Could not find a free nick for spy client id 1 (spyone) after 200 attempts.".to_owned()
        )]
    );
    assert!(t.s.spawning.is_empty());
}

/// dc:3646-3662: a landed spy joins the console channel with spy_clients_join_console, and spy_clients_channel when
/// it exists; its personal quit is armed within [spy_client_quit_min, spy_client_quit_max].
#[test]
fn a_landed_spy_joins_its_channels_and_arms_its_quit() {
    let mut t = T::with_config(
        "spy_clients_join_console = true\nspy_clients_channel = \"#Spies\"\nspy_client_quit_min = \"1h\"\nspy_client_quit_max = \"2h\"",
    );
    t.tables.spy_clients.truncate(1);
    let e = t.run(|s, w| s.introduce_all(w));
    let e = land_spawned(&mut t, &e);
    // #Spies does not exist: GNUWorld's JoinChannel does nothing (server.cc 2817-2821).
    assert_eq!(T::joins(&e), [(session(1), "#ds.console".to_owned())]);
    let due = t.s.quits[&1];
    assert!((t.now_ms + 3_600_000..=t.now_ms + 7_200_000).contains(&due));
    assert_eq!(t.s.live[&1].session, session(1));
    let mut t = T::with_config("spy_clients_channel = \"#other\"");
    t.tables.spy_clients.truncate(1);
    let e = t.run(|s, w| s.introduce_all(w));
    let e = land_spawned(&mut t, &e);
    assert_eq!(T::joins(&e), [(session(1), "#other".to_owned())]);
}

/// A landed user the module does not know of (a stale tag), or a spy disabled while on its way, is quit.
#[test]
fn a_stale_or_disabled_landing_is_quit() {
    let mut t = T::new();
    let e = t.run(|s, w| s.landed(w, 42, SessionId(77)));
    let q = quits(&e);
    assert_eq!(q.len(), 1);
    assert!(QUIT_REASONS.contains(&q[0].1.as_str()));
    let e = t.run(|s, w| s.introduce_all(w));
    t.tables.spy_clients[0].enabled = false;
    let tag = spawns(&e)[0].tag;
    let e = t.run(|s, w| s.landed(w, tag, session(1)));
    assert_eq!(quits(&e), [(session(1), "Spy client disabled".to_owned())]);
    assert!(!t.s.live.contains_key(&1) && t.s.owns(session(1)));
}

/// A nick the network refuses is asked again with a suffix, up to three times; any other refusal is logged and said
/// in the console.
#[test]
fn a_refused_nick_is_asked_again_with_a_suffix() {
    let mut t = T::new();
    t.tables.spy_clients.truncate(1);
    let e = t.run(|s, w| s.introduce_all(w));
    let mut tag = spawns(&e)[0].tag;
    for _ in 0..3 {
        let e = t.run(|s, w| s.refused(w, tag, "nick spyone refused: in use"));
        let spec = &spawns(&e)[0];
        assert!(spec.nick.starts_with("spyone") && spec.nick != "spyone");
        tag = spec.tag;
    }
    let e = t.run(|s, w| s.refused(w, tag, "nick taken"));
    assert!(spawns(&e).is_empty());
    assert!(
        matches!(&e[..], [Effect::Log(l), Effect::Console(_)] if l.starts_with("spy client 1 (spyone"))
    );
    let e = t.run(|s, w| s.introduce_all(w));
    let tag = spawns(&e)[0].tag;
    let e = t.run(|s, w| s.refused(w, tag, "service: invalid account name"));
    assert_eq!(
        e,
        [
            Effect::Log("spy client 1 (spyone) refused: service: invalid account name".to_owned()),
            Effect::Console(
                "[SpyClient] Spy client id 1 (spyone) refused by the network: service: invalid account name."
                    .to_owned()
            ),
        ]
    );
}

/// dc:400-420: at Ready every enabled spy is introduced, and the channels are scheduled once they have all landed or
/// been refused.
#[test]
fn ready_introduces_the_spies_then_schedules_the_channels() {
    let mut t = T::new();
    let e = t.run(|s, w| s.ready(w));
    assert_eq!(spawns(&e).len(), 3);
    assert!(t.s.joins.is_empty() && t.s.burst_pending);
    let specs = spawns(&e);
    let mut e2 = Vec::new();
    for spec in &specs[..2] {
        let id = t.s.spawning[&spec.tag].id;
        add_user(&mut t.net, session(id), &spec.nick);
        e2.extend(t.run(|s, w| s.landed(w, spec.tag, session(id))));
    }
    assert!(t.s.joins.is_empty());
    let e = t.run(|s, w| s.spawn_failed(w, specs[2].tag, &SpawnError::NotLinked));
    assert_eq!(
        e[0],
        Effect::Log(format!(
            "spy client 3 (spythree) not introduced: {}",
            SpawnError::NotLinked
        ))
    );
    assert_eq!(t.s.joins.len(), 2);
    assert!(!t.s.burst_pending);
    // With no spies at all, the channels' lines come at once.
    let mut t = T::new();
    t.tables.spy_clients.clear();
    let e = t.run(|s, w| s.ready(w));
    assert_eq!(T::console(&e).len(), 2);
}

/// dc:4134-4141, 4160-4190: a personal quit quits the spy with one of GNUWorld's reasons, replaces it in its channels
/// and brings it back once the network has it gone.
#[test]
fn a_personal_quit_comes_back() {
    let mut t = T::with_config("rand_rejoin_min = \"10s\"\nrand_rejoin_max = \"10s\"");
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.s.quits.insert(1, t.now_ms);
    let e = t.run(|s, w| s.tick(w));
    let q = quits(&e);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].0, session(1));
    assert!(QUIT_REASONS.contains(&q[0].1.as_str()));
    assert!(!t.s.live.contains_key(&1) && t.s.active.is_empty());
    assert_eq!(t.s.joins[0].due_ms, t.now_ms + 10_000);
    assert!(t.s.owns(session(1)) && t.s.was_spy(session(1)));
    // Gone: introduced again at once (the module asked for the quit). The core reports the user's quit first, so
    // the user has left the state and nothing is remembered.
    t.net.users.remove(&session(1));
    let e = t.run(|s, w| s.gone(w, session(1)));
    assert_eq!(spawns(&e)[0].nick, "spyone");
    assert!(!t.s.owns(session(1)) && !t.s.was_spy(session(1)));
    assert!(t.s.former.is_empty());
    // The replacement goes to spy 2.
    t.wait(10);
    let e = t.run(|s, w| s.tick(w));
    assert_eq!(T::joins(&e), [(session(2), "#watch".to_owned())]);
}

/// dc:508-518, 4160-4190: a spy killed, G-lined, collided or split off is retired (its channels replaced) and
/// introduced again, after 10 seconds (a deviation, proposed: GNUWorld's next tick), doubled for each repeat within
/// five minutes, at most five minutes; a spy still in the state is remembered until its quit is reported.
#[test]
fn a_spy_gone_otherwise_is_replaced_and_comes_back_after_a_backoff() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.net.users.remove(&session(1));
    let e = t.run(|s, w| s.gone(w, session(1)));
    assert!(spawns(&e).is_empty());
    assert!(t.s.live.is_empty() && t.s.active.is_empty() && t.s.covers.is_empty());
    assert_eq!(t.s.joins.len(), 1);
    assert!(t.s.quits.is_empty());
    assert_eq!(t.s.returns[&1], t.now_ms + 10_000);
    t.s.joins.clear();
    t.wait(9);
    assert!(spawns(&t.run(|s, w| s.tick(w))).is_empty());
    t.wait(1);
    let e = t.run(|s, w| s.tick(w));
    assert_eq!(spawns(&e)[0].nick, "spyone");
    // Killed again and again: 20, 40, ... 300 seconds; after five quiet minutes 10 again.
    let mut delays = Vec::new();
    for _ in 0..7 {
        let tag = *t.s.spawning.keys().next().unwrap();
        t.run(|s, w| s.landed(w, tag, session(1)));
        t.run(|s, w| s.gone(w, session(1)));
        let due = t.s.returns[&1];
        delays.push((due - t.now_ms) / 1000);
        t.now_ms = due;
        t.run(|s, w| s.tick(w));
    }
    assert_eq!(delays, [20, 40, 80, 160, 300, 300, 300]);
    let tag = *t.s.spawning.keys().next().unwrap();
    t.run(|s, w| s.landed(w, tag, session(1)));
    t.wait(301);
    t.run(|s, w| s.gone(w, session(1)));
    assert_eq!(t.s.returns[&1], t.now_ms + 10_000);
    // A session that is no spy: nothing.
    assert!(t.run(|s, w| s.gone(w, SessionId(5))).is_empty());
    // Gone while still in the state (the quit not reported yet): remembered until it is.
    let mut t = T::new();
    t.land(2);
    t.run(|s, w| s.gone(w, session(2)));
    assert!(t.s.was_spy(session(2)));
    t.run(|s, _| s.forget(session(2)));
    assert!(t.s.former.is_empty());
}

/// dc:3773-3809: a spy disabled or deleted parts its channels without replacement and quits for good.
#[test]
fn a_detached_spy_parts_and_quits_for_good() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.enter(1, "#watch");
    let e = t.run(|s, w| s.detach(w, 1));
    assert_eq!(
        e,
        [
            Effect::Part {
                session: session(1),
                channel: "#watch".to_owned()
            },
            Effect::Quit {
                session: session(1),
                reason: "Spy client disabled".to_owned()
            },
        ]
    );
    assert!(t.s.joins.is_empty() && t.s.live.is_empty() && t.s.quits.is_empty());
    assert!(t.run(|s, w| s.gone(w, session(1))).is_empty());
    // Enabled again while leaving: it comes back once gone.
    t.land(2);
    t.run(|s, w| s.detach(w, 2));
    let two = t.tables.spy_clients[1].clone();
    t.run(|s, w| s.introduce(w, &two, false, 0));
    t.net.users.remove(&session(2));
    let e = t.run(|s, w| s.gone(w, session(2)));
    assert_eq!(spawns(&e)[0].nick, "spytwo");
}

/// dc:4287-4306: at shutdown every spy quits with a random reason, without parting, and the channels are forgotten.
#[test]
fn shutdown_quits_every_spy() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    let e = t.run(|s, _| s.shutdown());
    let q = quits(&e);
    assert_eq!(q.len(), 2);
    assert!(q.iter().all(|(_, r)| QUIT_REASONS.contains(&r.as_str())));
    assert!(t.s.live.is_empty() && t.s.active.is_empty() && t.s.covers.is_empty());
}

/// dc:4314-4382: after REHASH a spy gone from the table or disabled is detached with GNUWorld's line, a new one is
/// introduced, and the channels it left get a replacement within ten seconds, or GNUWorld's line.
#[test]
fn rehash_resyncs_the_spies() {
    let mut t = T::new();
    t.land(1);
    t.land(2);
    t.run(|s, w| s.do_join(w, "#watch", false));
    t.run(|s, w| s.do_join(w, "#other", false));
    t.tables.spy_clients[0].enabled = false;
    t.tables.spy_clients.remove(1);
    t.tables.spy_clients.push(spy(4, "spyfour"));
    let e = t.run(|s, w| s.resync(w));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] Detached spy client id 1 (removed or disabled in DB).",
            "[SpyClient] Detached spy client id 2 (removed or disabled in DB).",
            "[SpyClient] No available spy client to take over #watch after removal (1 disabled, 2 not live, 0 on cooldown, 0 blocked by channel mode/ban).",
            "[SpyClient] No available spy client to take over #other after removal (1 disabled, 2 not live, 0 on cooldown, 0 blocked by channel mode/ban).",
        ]
    );
    let nicks: Vec<String> = spawns(&e).into_iter().map(|s| s.nick).collect();
    assert_eq!(nicks, ["spythree", "spyfour"]);
    // With a spy on the network the orphan is scheduled.
    t.land(3);
    t.s.active.insert("#watch".to_owned(), 3);
    t.s.covers.entry(3).or_default().insert("#watch".to_owned());
    t.land(4);
    t.tables.spy_clients.retain(|s| s.id != 3);
    let e = t.run(|s, w| s.resync(w));
    assert_eq!(
        T::console(&e),
        ["[SpyClient] Detached spy client id 3 (removed or disabled in DB)."]
    );
    assert_eq!(t.s.joins.len(), 1);
    assert!(t.s.joins[0].due_ms <= t.now_ms + 10_000);
}

/// A pool resync: a spy believed on the network that the core no longer holds is gone (replaced and introduced
/// again); one the module waited for lands.
#[test]
fn a_pool_resync_reconciles_the_spies() {
    let mut t = T::new();
    t.land(1);
    let e = t.run(|s, w| {
        let two = w.spy(2).unwrap().clone();
        s.introduce(w, &two, false, 0);
    });
    let tag = spawns(&e)[0].tag;
    add_user(&mut t.net, session(2), "spytwo");
    t.net.users.remove(&session(1));
    t.run(|s, w| s.pool_resync(w, &[(tag, session(2))]));
    assert!(t.s.returns.contains_key(&1));
    assert!(t.s.live.contains_key(&2) && !t.s.live.contains_key(&1));
    // A user landed under a tag the module dropped (a spy detached on its way) and reported only by the resync is
    // quit.
    let e = t.run(|s, w| {
        let three = w.spy(3).unwrap().clone();
        s.introduce(w, &three, false, 0);
        s.detach(w, 3);
    });
    let tag = spawns(&e)[0].tag;
    let e = t.run(|s, w| s.pool_resync(w, &[(tag, session(3)), (1, session(2))]));
    let q = quits(&e);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].0, session(3));
}

/// A detach settles a pending burst: the channels are scheduled once nothing is on its way.
#[test]
fn a_detach_settles_the_burst() {
    let mut t = T::new();
    t.tables.spy_clients.truncate(2);
    t.land(2);
    t.run(|s, w| s.ready(w));
    assert!(t.s.burst_pending);
    t.run(|s, w| s.detach(w, 1));
    assert!(!t.s.burst_pending);
    assert_eq!(t.s.joins.len(), 2);
}

/// Port-only: the core refusing an introduce because the grant has no room, or the spy as invalid, is said in the
/// console as well as logged.
#[test]
fn no_room_and_an_invalid_spy_are_said_in_the_console() {
    let mut t = T::new();
    let e = t.run(|s, w| s.introduce_all(w));
    let tags: Vec<u64> = spawns(&e).iter().map(|s| s.tag).collect();
    let e = t.run(|s, w| s.spawn_failed(w, tags[0], &SpawnError::TooMany { fit: 0 }));
    assert_eq!(
        T::console(&e),
        [
            "[SpyClient] Spy client id 1 (spyone) not introduced: the grant's max_pseudo_users has no room left."
        ]
    );
    let e = t.run(|s, w| {
        s.spawn_failed(w, tags[1], &SpawnError::Invalid("bad ident".to_owned()));
    });
    assert_eq!(
        T::console(&e),
        ["[SpyClient] Spy client id 2 (spytwo) not introduced: bad ident."]
    );
    let e = t.run(|s, w| s.spawn_failed(w, tags[2], &SpawnError::NotLinked));
    assert!(T::console(&e).is_empty());
}

/// A refused quit is asked again by the minute's sweep, until the spy is gone.
#[test]
fn a_refused_quit_is_retried_by_the_sweep() {
    let mut t = T::new();
    t.land(1);
    t.run(|s, w| s.detach(w, 1));
    t.run(|s, _| s.quit_failed(session(1), "Spy client disabled".to_owned()));
    let e = t.run(|s, w| s.sweep(w));
    assert_eq!(quits(&e), [(session(1), "Spy client disabled".to_owned())]);
    t.run(|s, _| s.quit_failed(session(1), "Spy client disabled".to_owned()));
    t.net.users.remove(&session(1));
    t.run(|s, w| s.gone(w, session(1)));
    assert!(quits(&t.run(|s, w| s.sweep(w))).is_empty());
}
