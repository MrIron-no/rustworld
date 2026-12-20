//! Tests of the commands that act as every clone: what they may target, and that they act in batches.

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustworld_core::PacedId;
use rustworld_mesh::{Action, MsgTarget, SessionId};
use rustworld_util::join::JoinRefusal;

use super::tests::{CLONES, VISITOR, cmd, joins, landed, net, sid};
use super::{BULK_BURST, BULK_BUSY, BULK_GRACE, BULK_INTERVAL, InFlight};

/// The SAYALL family does not message a service: a user of a service member, a `+k` user, one of the clones or the
/// module's own pseudo-user. Any other user, and channels, may be messaged.
#[test]
fn the_sayall_family_does_not_message_services() {
    let mut c = landed();
    let mut n = net();
    for (command, target) in [
        ("SAYALL", "someone"),
        ("MSGALL", "X"),
        ("ACTALL", "clone1"),
        ("NOTICEALL", "cloner"),
    ] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("{command} {target} hello")),
            [format!(
                "{target} is a service; clones do not message services."
            )],
            "{command} {target}"
        );
    }
    assert!(n.actions.is_empty() && n.batches.is_empty());
    assert!(cmd(&mut c, &mut n, "SAYALL visitor hello").is_empty());
    assert_eq!(n.batches, [4]);
    assert!(n.actions.iter().all(|a| matches!(
        a,
        Action::Message { target: MsgTarget::User(s), .. } if *s == SessionId(VISITOR)
    )));
    assert!(cmd(&mut c, &mut n, "SAYALL #open hello").is_empty());
    assert_eq!(n.batches, [4, 4]);
}

/// Each command that acts as many clones submits them as one batch, and asks for its quits as one batch.
#[test]
fn bulk_commands_act_in_one_batch() {
    let mut c = landed();
    let mut n = net();
    cmd(&mut c, &mut n, "NOTICEALL #open psst");
    assert_eq!(n.batches, [4]);
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #open"),
        ["Done. 4 clones joined."]
    );
    assert_eq!(n.batches, [4, 4]);
    assert_eq!(
        cmd(&mut c, &mut n, "PART #here 3"),
        ["Done. 3 clones parted."]
    );
    assert_eq!(n.batches, [4, 4, 3]);
    assert_eq!(
        cmd(&mut c, &mut n, "QUIT 2"),
        ["Done. 2 clones have been killed."]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "KILLALL"),
        ["Done. 2 clones have been killed."]
    );
    assert_eq!(n.quit_batches, [2, 2]);
    assert_eq!(n.quits.len(), CLONES as usize);
}

/// JOIN stops looking at the clones once it has as many as it was asked for: the clone the channel bans after
/// them is never looked at.
#[test]
fn join_stops_scanning_once_enough_clones_are_found() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #banned 1"),
        ["Done. 1 clones joined."]
    );
    assert_eq!(joins(&n), [(sid(0), "#banned".to_owned())]);
    assert!(n.skipped.is_empty(), "{:?}", n.skipped);
    // Asked for more than are allowed: every clone is looked at, and the refusal reported.
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #banned 4"),
        ["Done. 3 clones joined."]
    );
    assert_eq!(n.skipped, [JoinRefusal::Banned]);
}

/// While a bulk batch is running, JOIN, PART and the SAYALL family are refused and submit nothing. Their usage and
/// lookups are still answered, and JOIN `-d`, QUIT and KILLALL, which send no batch of their own, go on.
#[test]
fn bulk_commands_wait_for_the_running_batch() {
    let mut c = landed();
    let mut n = net();
    n.running = true;
    for text in [
        "JOIN #open",
        "PART #here",
        "SAYALL #open hi",
        "NOTICEALL visitor hi",
    ] {
        assert_eq!(cmd(&mut c, &mut n, text), [BULK_BUSY], "{text}");
    }
    assert!(n.batches.is_empty() && n.actions.is_empty());
    assert_eq!(
        cmd(&mut c, &mut n, "SAYALL #nowhere hi"),
        ["Unable to find channel: #nowhere"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #open 2 -d 1"),
        ["Queuing 1 clones per second (2 in total)."]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "QUIT 1"),
        ["Done. 1 clones have been killed."]
    );
    n.running = false;
    assert!(cmd(&mut c, &mut n, "SAYALL #open hi").is_empty());
    assert_eq!(n.batches, [3]);
}

/// A batch is in flight from its submission until its end, or until it has overrun its pace by [`BULK_GRACE`] on
/// the monotonic clock.
#[test]
fn in_flight_batches_end_or_time_out() {
    let t0 = tokio::time::Instant::now();
    let mut f = InFlight::default();
    assert!(!f.running(t0));
    f.started(PacedId(1), 1, t0);
    f.started(PacedId(2), 1, t0);
    assert!(f.running(t0));
    f.ended(PacedId(1));
    assert!(f.running(t0), "the other batch still runs");
    f.ended(PacedId(7));
    f.ended(PacedId(2));
    assert!(!f.running(t0));

    // A batch of three rounds is given its three intervals and the grace, then forgotten.
    let actions = 2 * BULK_BURST as usize + 1;
    f.started(PacedId(4), actions, t0);
    let deadline = t0 + BULK_INTERVAL * 3 + BULK_GRACE;
    assert!(f.running(deadline - Duration::from_millis(1)));
    assert!(!f.running(deadline));
    assert!(!f.running(t0), "forgotten for good");
}

/// A bulk command whose batch the host is too busy to take says so rather than report nothing done.
#[test]
fn a_bulk_command_the_host_is_too_busy_for_says_so() {
    let mut c = landed();
    let mut n = net();
    n.busy = true;
    for text in ["JOIN #open", "PART #here", "SAYALL #open hi"] {
        assert_eq!(cmd(&mut c, &mut n, text), [BULK_BUSY], "{text}");
    }
    assert!(n.actions.is_empty());
}
