//! Tests of the commands that act as every clone: what they may target, and that they act in batches.

use rustworld_mesh::{Action, MsgTarget, SessionId};
use rustworld_util::join::JoinRefusal;

use super::tests::{CLONES, VISITOR, cmd, joins, landed, net, sid};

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
