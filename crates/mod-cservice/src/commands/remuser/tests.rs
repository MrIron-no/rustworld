//! REMUSER against GNUWorld (REMUSERCommand.cc 49-198), on the seeded database with phase 6's users
//! ([`crate::commands::acltest`]).

use std::sync::Arc;

use rustworld_mesh::Action;
use rustworld_mesh::testkit::StateBuilder;

use crate::cache::records::channel_flags;
use crate::commands::acltest::{ERIN, SETUP, level_row, saved};
use crate::commands::chantest::{adminlog, mode, notice, run, started, started_on};
use crate::commands::common::NOT_LOGGED_IN;
use crate::commands::responses::DB_ERROR;
use crate::testkit::{ALICE, BOB, CAROL, user_id};

const INSUF: &str = "Sorry, you have insufficient access to perform that command";
const HIGHER: &str = "Cannot remove a user with equal or higher access than your own";

/// REMUSERCommand.cc 51-124 in order: the usage (true), not logged in, not registered (7), the access check (3: carol
/// at 100, then 399, removing bob; 400 passes) only for a known target other than the sender, the target unknown
/// (73, even at access 100), no level (75).
#[tokio::test]
async fn remuser_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, _db)) = started("remuser_refusals", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a").await,
        (
            true,
            vec![notice(ALICE, "SYNTAX: REMUSER <#channel> <username>")]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a bob").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #nope bob").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #nope doesn't appear to be registered"
            )]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a bob").await,
        (false, vec![notice(CAROL, INSUF)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a nobody").await,
        (false, vec![notice(CAROL, "I don't know who nobody is.")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a dan").await,
        (false, vec![notice(CAROL, INSUF)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a dan").await,
        (
            false,
            vec![notice(ALICE, "dan doesn't appear to have access in #cs-a.")]
        )
    );
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 399;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a bob").await,
        (false, vec![notice(CAROL, INSUF)])
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 400;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a bob").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(CAROL, "Removed user bob from #cs-a"),
            notice(BOB, "Your access from #cs-a has been removed."),
            notice(ALICE, "carol removed bob from channel #cs-a"),
        ]
    );
}

/// REMUSERCommand.cc 87-95, 168: a user of any level removes itself (carol at 1), is not noted itself, and the
/// managers are (the sender's access 1, below 500).
#[tokio::test]
async fn anyone_removes_themselves() {
    let Some((mut m, ctx, log, net, id, db)) = started("remuser_self", SETUP).await else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 1;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a carol").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(CAROL, "Removed user carol from #cs-a"),
            notice(ALICE, "carol removed carol from channel #cs-a"),
        ]
    );
    assert_eq!(level_row(&db.pool, "#cs-a", "carol").await, None);
    assert!(m.cache.level(carol, id).is_none());
}

/// REMUSERCommand.cc 133-153: on `*` the sender itself (93: the table's English text, not GNUWorld's built-in one),
/// an owner itself (94), another user at the sender's access (93).
#[tokio::test]
async fn star_self_owner_self_and_equal_level() {
    let Some((mut m, ctx, log, net, id, _db)) = started("remuser_owner", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "REMUSER * admin").await,
        (false, vec![notice(ERIN, HIGHER)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a alice").await,
        (
            false,
            vec![notice(
                ALICE,
                "You can't remove yourself from a channel you own"
            )]
        )
    );
    let (bob, carol) = (user_id(&m, "bob"), user_id(&m, "carol"));
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    m.cache.level_mut(carol, id).unwrap().record.access = 450;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "REMUSER #cs-a carol").await,
        (false, vec![notice(BOB, HIGHER)])
    );
}

/// REMUSERCommand.cc 168-171, 190: an offline target gets the note saved; no manager note at 500; no adminlog row
/// for a sender without an admin level.
#[tokio::test]
async fn an_offline_target_gets_the_note_saved() {
    let Some((mut m, ctx, log, net, id, db)) = started("remuser_offline", SETUP).await else {
        return;
    };
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a Admin").await;
    assert!(ok);
    assert_eq!(acts, [notice(ALICE, "Removed user Admin from #cs-a")]);
    assert_eq!(
        saved(&db.pool, "admin").await,
        ["Your access from #cs-a has been removed."]
    );
    assert!(m.cache.level(1, id).is_none());
    assert_eq!(adminlog(&db.pool).await, []);
}

/// The network of [`crate::commands::chantest::network`] with bob opped on `#cs-a`.
fn bob_opped() -> Arc<rustworld_mesh::State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .umodes(1000, "+k")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .account(3, "carolacct", 33, 0)
            .umodes(3, "+x")
            .user(5, "erin", "er", "plain.example", "198.51.100.5")
            .member("#cs-a", 1000, true, false)
            .member("#cs-a", 1, true, false)
            .member("#cs-a", 2, true, false)
            .member("#cs-a", 3, false, true)
            .build(),
    )
}

/// REMUSERCommand.cc 184-187: under STRICTOP the removed user's opped sessions are deopped (`deopSuspendedOnChan`);
/// without it they are not.
#[tokio::test]
async fn strictop_deops_the_removed_user() {
    let Some((mut m, ctx, log, net, id, _db)) =
        started_on("remuser_strictop", SETUP, bob_opped(), |_: &Action| {
            rustworld_mesh::Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_STRICTOP;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a bob").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "Removed user bob from #cs-a"),
            notice(BOB, "Your access from #cs-a has been removed."),
            mode("-o", &["bob"]),
        ]
    );
    m.cache.channel_mut(id).unwrap().record.flags &= !channel_flags::F_STRICTOP;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "REMUSER #cs-a carol").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "Removed user carol from #cs-a"),
            notice(CAROL, "Your access from #cs-a has been removed."),
        ]
    );
}

/// REMUSERCommand.cc 176-195 (U3): a failed delete is `dbErrorMessage`; the level stays (in the database and the
/// cache); the STRICTOP deop and the manager note still follow; true.
#[tokio::test]
async fn a_failed_delete_keeps_the_level() {
    let setup = format!(
        "{SETUP} CREATE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE \
         plpgsql; CREATE TRIGGER refuse BEFORE DELETE ON levels FOR EACH ROW EXECUTE FUNCTION refuse();"
    );
    let Some((mut m, ctx, log, net, id, db)) =
        started_on("remuser_db_error", &setup, bob_opped(), |_: &Action| {
            rustworld_mesh::Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_STRICTOP;
    let (bob, carol) = (user_id(&m, "bob"), user_id(&m, "carol"));
    m.cache.level_mut(carol, id).unwrap().record.access = 450;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, CAROL, "REMUSER #cs-a bob").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(CAROL, DB_ERROR.text),
            mode("-o", &["bob"]),
            notice(ALICE, "carol removed bob from channel #cs-a"),
        ]
    );
    assert_eq!(m.cache.level(bob, id).unwrap().record.access, 200);
    assert_eq!(level_row(&db.pool, "#cs-a", "bob").await.unwrap().0, 200);
}
