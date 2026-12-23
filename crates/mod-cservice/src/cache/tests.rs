//! The cache: its indexes, its case rule, what it holds and the changes [`Cache::apply`] reports. The records and
//! their loads are tested in [`records`].

mod records;

use rustworld_mesh::SessionId;

use super::records::{Ban, Channel, Fingerprint, Gline, IpRestrict, Level, NoReg, User, Whitelist};
use super::*;

fn user(id: i32, name: &str) -> User {
    User {
        id,
        user_name: name.into(),
        ..User::default()
    }
}

fn channel(id: i32, name: &str) -> Channel {
    Channel {
        id,
        name: name.into(),
        registered_ts: 1000,
        ..Channel::default()
    }
}

fn level(channel_id: i32, user_id: i32, access: i32) -> Level {
    Level {
        channel_id,
        user_id,
        access,
        ..Level::default()
    }
}

fn ban(channel_id: i32, id: i32, mask: &str) -> Ban {
    Ban {
        id,
        channel_id,
        banmask: mask.into(),
        ..Ban::default()
    }
}

/// Applies `row` under its own key.
fn put(c: &mut Cache, row: Row) -> Vec<CacheChange> {
    c.apply(&row.key(), Some(row))
}

/// A cache with users 1 (Alice) and 2 (bob), channels 10 (#Foo) and 11 (#a[), levels and bans.
fn sample() -> Cache {
    let mut c = Cache::new();
    for row in [
        Row::User(user(1, "Alice")),
        Row::User(user(2, "bob")),
        Row::Channel(channel(10, "#Foo")),
        Row::Channel(channel(11, "#a[")),
        Row::Level(level(10, 1, 500)),
        Row::Level(level(10, 2, 100)),
        Row::Level(level(11, 1, 200)),
        Row::Ban(ban(10, 7, "*!*@bad.example")),
        Row::Ban(ban(10, 8, "*!*@worse.example")),
        Row::Ban(ban(11, 9, "*!*@x")),
    ] {
        put(&mut c, row);
    }
    c
}

#[test]
fn every_index_finds_its_rows() {
    let mut c = sample();
    for row in [
        Row::Fingerprint(Fingerprint {
            fingerprint: "AB:CD".into(),
            user_id: 1,
        }),
        Row::IpRestrict(IpRestrict {
            id: 3,
            user_id: 1,
            value: "10.0.0.0/8".into(),
            ..IpRestrict::default()
        }),
        Row::IpRestrict(IpRestrict {
            id: 4,
            user_id: 1,
            value: "192.0.2.1".into(),
            ..IpRestrict::default()
        }),
        Row::IpRestrict(IpRestrict {
            id: 5,
            user_id: 2,
            ..IpRestrict::default()
        }),
        Row::NoReg(NoReg {
            id: 6,
            channel_name: "#evil".into(),
            ..NoReg::default()
        }),
        Row::Whitelist(Whitelist {
            id: 7,
            ip: "192.0.2.7".into(),
            ..Whitelist::default()
        }),
        Row::Gline(Gline {
            id: 8,
            host: "*@Bad.Example".into(),
            ..Gline::default()
        }),
    ] {
        put(&mut c, row);
    }
    assert_eq!(c.counts(), [2, 2, 3, 3, 1, 3, 1, 1, 1]);
    assert_eq!(c.user(2).unwrap().record.user_name, "bob");
    assert_eq!(c.user_by_name("ALICE").unwrap().record.id, 1);
    assert_eq!(c.channel(11).unwrap().record.name, "#a[");
    assert_eq!(c.channel_by_name("#foo").unwrap().record.id, 10);
    assert_eq!(c.level(2, 10).unwrap().record.access, 100);
    assert!(c.level(2, 11).is_none());
    let on_foo: Vec<i32> = c.channel_levels(10).map(|l| l.record.user_id).collect();
    assert_eq!(on_foo, [1, 2]);
    let of_alice: Vec<i32> = c.user_levels(1).map(|l| l.record.channel_id).collect();
    assert_eq!(of_alice, [10, 11]);
    let bans: Vec<i32> = c.channel_bans(10).map(|b| b.id).collect();
    assert_eq!(bans, [7, 8]);
    assert_eq!(c.ban(11, 9).unwrap().banmask, "*!*@x");
    assert_eq!(c.fingerprint_user("AB:CD"), Some(1));
    assert_eq!(
        c.fingerprint_user("ab:cd"),
        None,
        "fingerprints are case-sensitive"
    );
    let ipr: Vec<i32> = c.user_ip_restricts(1).map(|r| r.id).collect();
    assert_eq!(ipr, [3, 4]);
    assert_eq!(c.noreg(6).unwrap().channel_name, "#evil");
    assert_eq!(c.noregs().count(), 1);
    assert_eq!(c.whitelist_by_ip("192.0.2.7").unwrap().id, 7);
    assert_eq!(c.gline_by_host("*@Bad.Example").unwrap().id, 8);
    assert!(
        c.gline_by_host("*@bad.example").is_none(),
        "G-lines by host are case-sensitive (cservice.h 211)"
    );
}

/// Names compare as `strcasecmp` (ASCII), not rfc1459: `#Foo` is `#foo`, `#a[` is not `#a{`.
#[test]
fn names_compare_as_ascii_strcasecmp() {
    let c = sample();
    assert_eq!(c.channel_by_name("#FOO").unwrap().record.id, 10);
    assert_eq!(c.channel_by_name("#A[").unwrap().record.id, 11);
    assert!(c.channel_by_name("#a{").is_none());
    assert!(c.user_by_name("BOB").is_some());
    assert_eq!(name_key("Ünï[X]"), "Ünï[x]", "only ASCII letters fold");
}

/// A level or ban of a channel not held is dropped (cservice.cc 6425-6426, 6461-6462).
#[test]
fn rows_of_an_unheld_channel_are_dropped() {
    let mut c = sample();
    assert!(put(&mut c, Row::Level(level(99, 1, 100))).is_empty());
    assert!(put(&mut c, Row::Ban(ban(99, 1, "*!*@y"))).is_empty());
    assert!(c.level(1, 99).is_none() && c.channel_bans(99).count() == 0);
}

/// `registered_ts = 0` (a purge) or a deleted row: `ChannelPurged`, its levels and bans gone; a channel loaded with
/// `registered_ts = 0` is never held.
#[test]
fn a_purged_channel_takes_its_levels_and_bans() {
    let mut c = sample();
    let purged = Channel {
        registered_ts: 0,
        ..channel(10, "#Foo")
    };
    assert_eq!(
        put(&mut c, Row::Channel(purged.clone())),
        [CacheChange::ChannelPurged {
            id: 10,
            name: "#Foo".into(),
            in_chan: false
        }]
    );
    assert!(c.channel(10).is_none() && c.channel_by_name("#foo").is_none());
    assert_eq!(c.channel_levels(10).count(), 0);
    assert_eq!(c.channel_bans(10).count(), 0);
    let of_alice: Vec<i32> = c.user_levels(1).map(|l| l.record.channel_id).collect();
    assert_eq!(of_alice, [11]);
    assert_eq!(c.user_levels(2).count(), 0);
    assert!(
        put(&mut c, Row::Channel(purged)).is_empty(),
        "not held, nothing to do"
    );
    // The purge carries `in_chan`, so that X leaves a channel it was in.
    c.channel_mut(11).unwrap().rt.in_chan = true;
    assert_eq!(
        c.apply(&Key::Channel(11), None),
        [CacheChange::ChannelPurged {
            id: 11,
            name: "#a[".into(),
            in_chan: true
        }]
    );
    assert_eq!(c.counts()[..4], [2, 0, 0, 0]);
}

/// A removed user takes its levels and its bindings.
#[test]
fn a_removed_user_takes_its_levels_and_bindings() {
    let mut c = sample();
    assert!(c.bind(SessionId(5), 1, 100));
    assert_eq!(
        c.apply(&Key::User(1), None),
        [CacheChange::UserRemoved {
            id: 1,
            user_name: "Alice".into(),
            sessions: vec![SessionId(5)]
        }]
    );
    assert!(c.user_by_name("alice").is_none());
    assert_eq!(c.user_levels(1).count(), 0);
    let on_foo: Vec<i32> = c.channel_levels(10).map(|l| l.record.user_id).collect();
    assert_eq!(on_foo, [2]);
    assert_eq!(c.channel_levels(11).count(), 0);
    assert_eq!(c.bound_user(SessionId(5)), None);
    assert!(c.apply(&Key::User(1), None).is_empty());
}

/// A reloaded row keeps the runtime fields (where `sqlUser::setAllMembers` zeroes `failed_logins`, sqlUser.cc
/// 136-137).
#[test]
fn runtime_fields_survive_a_reload() {
    let mut c = sample();
    c.bind(SessionId(5), 2, 100);
    c.user_mut(2).unwrap().rt.failed_logins = 3;
    c.channel_mut(10).unwrap().rt.in_chan = true;
    c.level_mut(2, 10).unwrap().rt.forced_access = 450;
    let changes = put(
        &mut c,
        Row::User(User {
            flags: 1,
            ..user(2, "bob")
        }),
    );
    assert_eq!(
        changes,
        [CacheChange::UserChanged {
            id: 2,
            old_name: "bob".into(),
            flags_before: 0,
            flags_after: 1
        }]
    );
    put(
        &mut c,
        Row::Channel(Channel {
            flags: 4,
            ..channel(10, "#Foo")
        }),
    );
    put(&mut c, Row::Level(level(10, 2, 150)));
    let u = c.user(2).unwrap();
    assert_eq!(
        (u.record.flags, u.rt.failed_logins, u.rt.bound_since),
        (1, 3, 100)
    );
    assert!(u.rt.sessions.contains(&SessionId(5)));
    let ch = c.channel(10).unwrap();
    assert!(ch.rt.in_chan && ch.record.flags == 4);
    let l = c.level(2, 10).unwrap();
    assert_eq!((l.record.access, l.rt.forced_access), (150, 450));
}

/// Two users whose names fold to the same key: the lower id holds the name (as `map::insert` keeps the first of a load
/// in id order), the other is reachable by id, a clash names both; when the holder goes, the other takes the name.
#[test]
fn a_name_held_twice_goes_to_the_lower_id() {
    let mut c = Cache::new();
    put(&mut c, Row::User(user(9, "Twin")));
    let clash = CacheChange::NameClash {
        table: Table::Users,
        name: "twin".into(),
        kept: 4,
        other: 9,
    };
    assert_eq!(
        put(&mut c, Row::User(user(4, "TWIN"))),
        [CacheChange::UserAdded { id: 4 }, clash.clone()]
    );
    assert_eq!(c.user_by_name("twin").unwrap().record.id, 4);
    assert_eq!(c.user(9).unwrap().record.user_name, "Twin");
    let mut d = Cache::new();
    put(&mut d, Row::User(user(4, "TWIN")));
    assert_eq!(
        put(&mut d, Row::User(user(9, "Twin"))),
        [CacheChange::UserAdded { id: 9 }, clash]
    );
    assert_eq!(d.user_by_name("Twin").unwrap().record.id, 4);
    c.apply(&Key::User(4), None);
    assert_eq!(c.user_by_name("twin").unwrap().record.id, 9);
    // A rename moves the name.
    put(&mut c, Row::User(user(9, "Other")));
    assert!(c.user_by_name("twin").is_none());
    assert_eq!(c.user_by_name("other").unwrap().record.id, 9);
}

/// Every change of every table, and none for a row that is the same.
#[test]
fn each_change_is_reported() {
    let mut c = Cache::new();
    assert_eq!(
        put(&mut c, Row::User(user(1, "a"))),
        [CacheChange::UserAdded { id: 1 }]
    );
    assert!(put(&mut c, Row::User(user(1, "a"))).is_empty());
    assert_eq!(
        put(&mut c, Row::Channel(channel(2, "#c"))),
        [CacheChange::ChannelRegistered { id: 2 }]
    );
    assert_eq!(
        put(
            &mut c,
            Row::Channel(Channel {
                url: "u".into(),
                ..channel(2, "#c")
            })
        ),
        [CacheChange::ChannelChanged {
            id: 2,
            description_before: channel(2, "#c").description,
            url_before: String::new(),
            flags_before: channel(2, "#c").flags,
        }]
    );
    let lk = Key::Level {
        channel_id: 2,
        user_id: 1,
    };
    let (channel_id, user_id) = (2, 1);
    assert_eq!(
        put(&mut c, Row::Level(level(2, 1, 100))),
        [CacheChange::LevelAdded {
            channel_id,
            user_id
        }]
    );
    assert!(put(&mut c, Row::Level(level(2, 1, 100))).is_empty());
    assert_eq!(
        put(&mut c, Row::Level(level(2, 1, 200))),
        [CacheChange::LevelChanged {
            channel_id,
            user_id
        }]
    );
    assert_eq!(
        c.apply(&lk, None),
        [CacheChange::LevelRemoved {
            channel_id,
            user_id
        }]
    );
    assert_eq!(
        put(&mut c, Row::Ban(ban(2, 5, "m"))),
        [CacheChange::BanAdded {
            channel_id: 2,
            id: 5
        }]
    );
    assert_eq!(
        put(&mut c, Row::Ban(ban(2, 5, "n"))),
        [CacheChange::BanChanged {
            channel_id: 2,
            id: 5
        }]
    );
    assert_eq!(
        c.apply(
            &Key::Ban {
                id: 5,
                channel_id: 2
            },
            None
        ),
        [CacheChange::BanRemoved {
            channel_id: 2,
            id: 5,
            banmask: "n".into()
        }]
    );
    let fp = |u| {
        Row::Fingerprint(Fingerprint {
            fingerprint: "F".into(),
            user_id: u,
        })
    };
    let fpc = |user_id, change| CacheChange::Fingerprint {
        fingerprint: "F".into(),
        user_id,
        change,
    };
    assert_eq!(put(&mut c, fp(1)), [fpc(1, RowChange::Added)]);
    assert!(put(&mut c, fp(1)).is_empty());
    assert_eq!(put(&mut c, fp(3)), [fpc(3, RowChange::Changed)]);
    assert_eq!(c.apply(&fp(1).key(), None), [fpc(3, RowChange::Removed)]);
    let ipr = |d: &str| {
        Row::IpRestrict(IpRestrict {
            id: 6,
            user_id: 1,
            description: d.into(),
            ..IpRestrict::default()
        })
    };
    let iprc = |change| CacheChange::IpRestrict {
        user_id: 1,
        id: 6,
        change,
    };
    assert_eq!(put(&mut c, ipr("a")), [iprc(RowChange::Added)]);
    assert!(put(&mut c, ipr("a")).is_empty());
    assert_eq!(put(&mut c, ipr("b")), [iprc(RowChange::Changed)]);
    assert_eq!(c.apply(&ipr("b").key(), None), [iprc(RowChange::Removed)]);
    let nr = |r: &str| {
        Row::NoReg(NoReg {
            id: 7,
            reason: r.into(),
            ..NoReg::default()
        })
    };
    let nrc = |change| CacheChange::NoReg { id: 7, change };
    assert_eq!(put(&mut c, nr("a")), [nrc(RowChange::Added)]);
    assert_eq!(put(&mut c, nr("b")), [nrc(RowChange::Changed)]);
    assert_eq!(c.apply(&Key::NoReg(7), None), [nrc(RowChange::Removed)]);
    let wl = |ip: &str| {
        Row::Whitelist(Whitelist {
            id: 8,
            ip: ip.into(),
            ..Whitelist::default()
        })
    };
    let wlc = |change| CacheChange::Whitelist { id: 8, change };
    assert_eq!(put(&mut c, wl("192.0.2.1")), [wlc(RowChange::Added)]);
    assert_eq!(put(&mut c, wl("192.0.2.2")), [wlc(RowChange::Changed)]);
    assert!(c.whitelist_by_ip("192.0.2.1").is_none());
    assert_eq!(c.whitelist_by_ip("192.0.2.2").unwrap().id, 8);
    assert_eq!(c.apply(&Key::Whitelist(8), None), [wlc(RowChange::Removed)]);
    assert!(c.whitelist_by_ip("192.0.2.2").is_none());
    let gl = |host: &str| {
        Row::Gline(Gline {
            id: 9,
            host: host.into(),
            ..Gline::default()
        })
    };
    let glc = |change| CacheChange::Gline { id: 9, change };
    assert_eq!(put(&mut c, gl("*@a")), [glc(RowChange::Added)]);
    assert_eq!(put(&mut c, gl("*@b")), [glc(RowChange::Changed)]);
    assert!(c.gline_by_host("*@a").is_none());
    assert_eq!(c.apply(&Key::Gline(9), None), [glc(RowChange::Removed)]);
    assert!(c.gline_by_host("*@b").is_none());
    assert_eq!(
        c.apply(&Key::User(1), None),
        [CacheChange::UserRemoved {
            id: 1,
            user_name: "a".into(),
            sessions: vec![]
        }]
    );
}

/// The reconcile applies every loaded row and removes every held key the load lacks: deletions are seen.
#[test]
fn the_reconcile_finds_deletions_and_changes() {
    let mut c = sample();
    let tables = vec![
        (Table::Users, vec![Row::User(user(1, "Alice"))]),
        (
            Table::Channels,
            vec![
                Row::Channel(channel(10, "#Foo")),
                Row::Channel(channel(12, "#new")),
            ],
        ),
        (
            Table::Levels,
            vec![
                Row::Level(level(10, 1, 450)),
                Row::Level(level(12, 1, 500)),
                // A level of a channel not held: dropped.
                Row::Level(level(11, 1, 200)),
            ],
        ),
        (
            Table::Bans,
            vec![
                Row::Ban(ban(10, 7, "*!*@bad.example")),
                Row::Ban(ban(10, 7, "*!*@dup.example")),
            ],
        ),
    ];
    let changes = c.reconcile(tables);
    assert_eq!(
        changes,
        [
            CacheChange::UserRemoved {
                id: 2,
                user_name: "bob".into(),
                sessions: vec![]
            },
            CacheChange::ChannelPurged {
                id: 11,
                name: "#a[".into(),
                in_chan: false
            },
            CacheChange::ChannelRegistered { id: 12 },
            CacheChange::LevelChanged {
                channel_id: 10,
                user_id: 1
            },
            CacheChange::LevelAdded {
                channel_id: 12,
                user_id: 1
            },
            CacheChange::BanRemoved {
                channel_id: 10,
                id: 8,
                banmask: "*!*@worse.example".into()
            },
        ]
    );
    assert_eq!(
        c.ban(10, 7).unwrap().banmask,
        "*!*@bad.example",
        "of two bans with one id, the first is kept"
    );
    assert!(c.reconcile(vec![]).is_empty());
}

/// `=nick` (`getUserRecord`, cservice.cc 1446-1458): the user the nick's session is bound to; none for a session
/// that is not logged in or a nick not on the network.
#[test]
fn the_nick_lookup_goes_through_the_binding() {
    let net = crate::testkit::network();
    let mut c = sample();
    c.bind(crate::testkit::CAROL, 2, 100);
    assert_eq!(c.user_record("=Carol", &net).unwrap().record.id, 2);
    assert!(c.user_record("=alice", &net).is_none());
    assert!(c.user_record("=nobody", &net).is_none());
    assert_eq!(c.user_record("alice", &net).unwrap().record.id, 1);
    assert!(c.user_record("", &net).is_none());
}

/// Binding records the sessions on the user and the time it was first bound; unbinding the last clears it.
#[test]
fn bindings_track_sessions() {
    let mut c = sample();
    assert!(!c.bind(SessionId(5), 99, 1), "no such user");
    assert!(c.bind(SessionId(5), 1, 100));
    assert!(!c.bind(SessionId(5), 1, 150), "already bound");
    assert!(c.bind(SessionId(6), 1, 200));
    assert_eq!(c.user(1).unwrap().rt.bound_since, 100);
    assert!(c.bind(SessionId(6), 2, 300), "moved to another user");
    assert_eq!(
        c.bindings().collect::<Vec<_>>(),
        [(SessionId(5), 1), (SessionId(6), 2)]
    );
    assert_eq!(c.unbind(SessionId(5)), Some(1));
    assert_eq!(c.user(1).unwrap().rt.bound_since, 0);
    assert!(c.user(1).unwrap().rt.sessions.is_empty());
    assert_eq!(c.unbind(SessionId(5)), None);
}

/// A user's sessions are kept in binding order, the oldest first (`networkClientList`, a vector `addAuthedClient`
/// appends to, sqlUser.h 106, 218-219; GNUWorld's MAXLOGINS exception reads its front, cservice.cc 7190).
#[test]
fn the_oldest_session_is_first() {
    let mut c = Cache::new();
    put(&mut c, Row::User(user(2, "bob")));
    for s in [7, 3, 9] {
        assert!(c.bind(SessionId(s), 2, 100));
    }
    assert_eq!(
        c.user(2).unwrap().rt.sessions,
        [SessionId(7), SessionId(3), SessionId(9)]
    );
    c.unbind(SessionId(3));
    assert!(c.bind(SessionId(3), 2, 100));
    assert_eq!(
        c.user(2).unwrap().rt.sessions,
        [SessionId(7), SessionId(9), SessionId(3)]
    );
}
