//! A `-o` whose confirmation comes before the network shows the user without the operator status.

use super::*;

#[tokio::test]
async fn a_deoper_confirmed_before_its_oper_change_is_sent_once() {
    let mut h = alice_opered();
    h.set_account(1, None);
    let acts = h.acts();
    assert_eq!(acts.len(), 1);
    let (id, target, mode) = acts[0].clone();
    assert_eq!(mode, UserOpMode::Deoper);
    // Confirmed while the state still shows this member's grant: no second `-o`.
    h.deliver(NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    });
    assert!(h.modes().is_empty());
    h.deliver(NetEvent::Timer { id: 1 });
    assert!(h.modes().is_empty());
    // Then the network shows it.
    h.state.users.get_mut(&target).unwrap().oper = None;
    h.deliver(NetEvent::OperChange {
        session: target,
        oper: false,
    });
    assert!(h.modes().is_empty());
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::INFO,
            "(alice) - alice!a@a.example - REMOTE DEOPER (-o): logged out".to_owned()
        )]
    );
    // Logging in again opers again.
    h.set_account(1, Some("alice"));
    assert_eq!(h.modes(), [(sid(1), oper_as(Some("admin")))]);
}
