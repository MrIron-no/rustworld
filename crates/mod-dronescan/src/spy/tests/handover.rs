//! The spies across a hot upgrade (ledger Y38): the bookkeeping is saved and restored, and after the first `Ready`
//! the core's announcements of the carried spies (docs/modules.md, "Hot upgrade") keep them instead of quitting them
//! and introducing them again. GNUWorld has no hot upgrade; this is new.

use rustworld_core::UserSpec;

use super::state::SavedSpies;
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

/// Spy 1 on the network as `#watch`'s primary, spy 2 its second; a cooldown, a kick window, a stopped channel, a
/// pending join, personal quits, the sweeps' last tries, a join awaiting confirmation, a quit to retry, and spy 3
/// waiting to return with its kill backoff.
fn busy() -> T {
    let mut t = T::new();
    for id in [1, 2] {
        t.land(id);
        t.enter(id, "#watch");
        t.s.covers
            .entry(id)
            .or_default()
            .insert("#watch".to_owned());
    }
    t.s.active.insert("#watch".to_owned(), 1);
    t.s.second.insert("#watch".to_owned(), 2);
    t.s.cooldowns.insert((3, "#other".to_owned()), 1_000_300);
    t.s.kicks.insert(
        "#other".to_owned(),
        KickTrack {
            count: 1,
            first: 999_000,
        },
    );
    t.s.stopped.insert("#gone".to_owned());
    t.s.joins.push(PendingJoin {
        due_ms: t.now_ms + 5000,
        channel: "#other".to_owned(),
        forcejoin: false,
    });
    t.s.quits.insert(1, t.now_ms + 7_200_000);
    t.s.quits.insert(2, t.now_ms + 9_000_000);
    t.s.second_last.insert("#watch".to_owned(), 999_900);
    t.s.retry_last.insert("#other".to_owned(), 999_800);
    t.s.joined.insert((1, "#watch".to_owned()), t.now_ms - 1000);
    t.s.quit_retry
        .insert(SessionId(1099), "Ping timeout".to_owned());
    t.s.returns.insert(3, t.now_ms + 60_000);
    t.s.kills.insert(3, (20, 999_990));
    t.s.next_tag = 40;
    t
}

/// What a new process starts from: `t`'s bookkeeping, encoded and decoded as the module's state is, in a fresh one.
fn upgraded(t: &mut T) {
    let bytes = rmp_serde::to_vec_named(&t.s.save()).unwrap();
    let saved: SavedSpies = rmp_serde::from_slice(&bytes).unwrap();
    t.s = Spies::new(99);
    t.s.restore(saved);
}

#[test]
fn the_bookkeeping_survives_a_round_trip() {
    let mut t = busy();
    let before = t.s.save();
    upgraded(&mut t);
    assert_eq!(t.s.save(), before);
    assert_eq!(t.s.next_due(), Some(t.now_ms + 5000));
    assert!(t.s.is_primary(session(1), "#WATCH") && !t.s.is_primary(session(2), "#watch"));
    assert!(t.s.timer.is_none());
}

/// The core announces each carried spy as landed right after the first `Ready`: it is kept, with its channels; the
/// `Ready` introduces only the spies not on the network and schedules no join for a channel whose primary is.
#[test]
fn a_carried_spy_is_kept_when_it_is_announced_again() {
    let mut t = busy();
    upgraded(&mut t);
    let e = t.run(|s, w| s.ready(w));
    let asked: Vec<String> = spawns(&e).into_iter().map(|s| s.nick).collect();
    assert_eq!(asked, ["spythree"]);
    assert!(quits(&e).is_empty());
    let spec = &spawns(&e)[0];
    assert!(spec.tag >= 40, "tags go on past the saved counter");
    let e = t.run(|s, w| s.landed(w, 7, session(1)));
    assert!(e.is_empty(), "{e:?}");
    let e = t.run(|s, w| s.landed(w, 8, session(2)));
    assert!(e.is_empty(), "{e:?}");
    assert_eq!(t.covers()[&1], ["#watch"]);
    assert_eq!(t.s.active.get("#watch"), Some(&1));
    assert_eq!(t.s.second.get("#watch"), Some(&2));
    // spythree lands: the burst's channels are scheduled, `#watch` not (its primary is on the network).
    add_user(&mut t.net, session(3), "spythree");
    let e = t.run(|s, w| s.landed(w, spec.tag, session(3)));
    assert!(quits(&e).is_empty());
    assert!(
        t.s.joins.iter().all(|j| j.channel != "#watch"),
        "{:?}",
        t.s.joins
    );
}

/// A carried spy that left the network during the upgrade is announced as gone: it is retired (its channel promotes
/// the second spy) and introduced again after its backoff.
#[test]
fn a_carried_spy_gone_in_the_upgrade_comes_back() {
    let mut t = busy();
    upgraded(&mut t);
    t.run(|s, w| s.ready(w));
    t.net.users.remove(&session(1));
    let e = t.run(|s, w| s.gone(w, session(1)));
    assert!(spawns(&e).is_empty());
    assert_eq!(t.s.active.get("#watch"), Some(&2));
    let due = t.s.returns[&1];
    t.now_ms = due;
    let e = t.run(|s, w| s.tick(w));
    let asked: Vec<String> = spawns(&e).into_iter().map(|s| s.nick).collect();
    assert!(asked.contains(&"spyone".to_owned()), "{asked:?}");
}

/// A spy still on its way at the upgrade comes back as refused with the core's `hot upgrade`: it is asked again, under
/// its own nick.
#[test]
fn a_spy_pending_at_the_upgrade_is_introduced_again() {
    let mut t = T::new();
    t.tables.spy_clients.truncate(1);
    let e = t.run(|s, w| s.introduce_all(w));
    let tag = spawns(&e)[0].tag;
    upgraded(&mut t);
    let e = t.run(|s, w| s.refused(w, tag, "hot upgrade"));
    let again = spawns(&e);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].nick, "spyone");
    assert_ne!(again[0].tag, tag);
}

/// A spy whose quit was asked before the upgrade and that is announced again (the quit went with the old process) is
/// quit again.
#[test]
fn a_leaving_spy_announced_again_is_quit_again() {
    let mut t = busy();
    t.run(|s, w| s.personal_quit(w, 1));
    upgraded(&mut t);
    let e = t.run(|s, w| s.landed(w, 7, session(1)));
    let q = quits(&e);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].0, session(1));
    assert!(QUIT_REASONS.contains(&q[0].1.as_str()));
}

/// A carried spy that was deleted or disabled while the module was being upgraded is detached at the `Ready`.
#[test]
fn a_carried_spy_no_longer_enabled_is_detached_at_ready() {
    let mut t = busy();
    upgraded(&mut t);
    t.tables.spy_clients[1].enabled = false;
    let e = t.run(|s, w| s.ready(w));
    assert_eq!(quits(&e), [(session(2), DISABLED_REASON.to_owned())]);
    assert_eq!(
        T::console(&e),
        ["[SpyClient] Detached spy client id 2 (removed or disabled in DB)."]
    );
    assert!(!t.s.live.contains_key(&2));
}

/// A carried channel deleted or disabled while the module was being upgraded is left at the `Ready`: its primary and
/// second spies part (they are in it on the network) and its pending joins are cancelled.
#[test]
fn a_carried_channel_no_longer_watched_is_left_at_ready() {
    let mut t = busy();
    upgraded(&mut t);
    t.tables.monitored.retain(|c| c.name != "#watch");
    t.tables.monitored[0].enabled = false;
    let e = t.run(|s, w| s.ready(w));
    let mut parted: Vec<(SessionId, String)> = e
        .iter()
        .filter_map(|e| match e {
            Effect::Part { session, channel } => Some((*session, channel.clone())),
            _ => None,
        })
        .collect();
    parted.sort();
    assert_eq!(
        parted,
        [
            (session(1), "#watch".to_owned()),
            (session(2), "#watch".to_owned())
        ]
    );
    assert!(t.s.active.is_empty() && t.s.second.is_empty());
    assert!(
        t.s.joins.iter().all(|j| j.channel != "#other"),
        "{:?}",
        t.s.joins
    );
}

/// The real order for a spy that had a session at the freeze: the core quits that client just before the `Ready` and
/// refuses the spy right after it, while the old client may still be in the state. The spy waits for its nick, then
/// comes back under it.
#[test]
fn a_pending_spy_waits_for_its_old_client_to_leave() {
    let mut t = T::new();
    t.tables.spy_clients.truncate(1);
    let e = t.run(|s, w| s.introduce_all(w));
    let tag = spawns(&e)[0].tag;
    upgraded(&mut t);
    // The old client, quit by the core, is still in the state.
    add_user(&mut t.net, SessionId(1500), "spyone");
    let e = t.run(|s, w| s.refused(w, tag, "hot upgrade"));
    assert!(spawns(&e).is_empty(), "{e:?}");
    let due = t.s.returns[&1];
    t.net.users.remove(&SessionId(1500));
    t.now_ms = due;
    let e = t.run(|s, w| s.tick(w));
    let again = spawns(&e);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].nick, "spyone");
}
