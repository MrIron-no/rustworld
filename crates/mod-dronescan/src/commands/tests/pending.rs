//! The users `dronescan-import` left pending, resolved at the first `Ready` and after REHASH (`crate::pending`).

use rustworld_mesh::{AccountLookupResult, Answer};

use super::*;

/// Writes the pending user `account` at `access`, as `dronescan-import` does.
async fn pend(f: &Fixture, account: &str, access: i32) {
    sqlx::query(
        "INSERT INTO dronescan.import_pending (account, access, last_seen, created_at, updated_at, updated_by) \
         VALUES ($1, $2, to_timestamp(1700000000), to_timestamp(1600000000), to_timestamp(1650000000), 'root')",
    )
    .bind(account)
    .bind(access)
    .execute(&f.pool)
    .await
    .unwrap();
}

/// The accounts still pending.
async fn pending(f: &Fixture) -> Vec<String> {
    f.store()
        .pending_users()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.account)
        .collect()
}

/// The `[Import]` console lines sent since the last call.
async fn import_lines(f: &mut Fixture) -> Vec<String> {
    f.console()
        .await
        .into_iter()
        .filter(|l| l.contains("[Import]"))
        .collect()
}

/// Lets the lookup tasks run and delivers the poll timer until no lookup is outstanding (at most about 5 s).
async fn settle(f: &mut Fixture) {
    for _ in 0..500 {
        if !f.module.pending.running() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        let id = f.module.pending.timer.unwrap();
        f.deliver(NetEvent::Timer { id }).await;
    }
    panic!("the lookups did not settle");
}

/// The policy backend answers `name` with `found` (its ID, else no such account), and anything else unavailable.
fn backend(f: &Fixture, name: &'static str, found: Option<u64>) {
    f.log.answer_with(move |a| match a {
        Action::AccountLookup { name: asked } if asked.eq_ignore_ascii_case(name) => {
            vec![Answer::Account(match found {
                Some(id) => AccountLookupResult::Found {
                    name: name.to_owned(),
                    id,
                },
                None => AccountLookupResult::NotFound,
            })]
        }
        _ => vec![Answer::Account(AccountLookupResult::Unavailable(
            "backend down".into(),
        ))],
    });
}

/// A client logged in to the account (hank, ID 8, logged in as `Hank`) gives its ID: the user is added with it and
/// GNUWorld's fields, the row dropped, the addition said in the console and audited, and nothing is asked.
#[tokio::test]
async fn a_pending_user_logged_in_now_is_added_with_its_id() {
    let Some(mut f) = Fixture::new("a_pending_user_logged_in_now_is_added_with_its_id").await
    else {
        return;
    };
    pend(&f, "hank", 500).await;
    f.deliver(NetEvent::Ready).await;
    let hank = f.store().snapshot().user("hank").unwrap().clone();
    assert_eq!((hank.account_id, hank.access), (8, 500));
    assert_eq!(hank.last_seen, Some(1_700_000_000_000));
    assert_eq!(hank.created_at, 1_600_000_000_000);
    assert_eq!(hank.updated_by.as_deref(), Some("root"));
    assert!(pending(&f).await.is_empty());
    assert_eq!(
        import_lines(&mut f).await,
        ["[I] [Import] Added hank at level 500 with account ID 8 (logged in now)."]
    );
    assert!(f.log.take_asks().await.is_empty());
    // Nothing outstanding: no poll timer.
    assert!(!f.module.pending.running() && f.module.pending.timer.is_none());
    let (audit, log) = f.take_logs();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["command"], "IMPORTUSER");
    assert_eq!(audit[0]["args"], "hank 500 8");
    assert_eq!(audit[0]["actor"], "E!dronescan@undernet.org");
    assert!(
        log.iter()
            .any(|l| l == "[Import] Added hank at level 500 with account ID 8 (logged in now)."),
        "{log:?}"
    );
    // A client logged in to it is now the user.
    assert_eq!(
        f.send(8, "ACCESS").await[0],
        "Username : hank       Access:  500"
    );
}

/// Nobody logged in: the account lookup's ID is used.
#[tokio::test]
async fn a_pending_user_is_added_with_the_looked_up_id() {
    let Some(mut f) = Fixture::new("a_pending_user_is_added_with_the_looked_up_id").await else {
        return;
    };
    backend(&f, "zed", Some(77));
    pend(&f, "zed", 750).await;
    f.deliver(NetEvent::Ready).await;
    settle(&mut f).await;
    let zed = f.store().snapshot().user("zed").unwrap().clone();
    assert_eq!((zed.account_id, zed.access), (77, 750));
    assert!(pending(&f).await.is_empty());
    assert_eq!(
        import_lines(&mut f).await,
        ["[I] [Import] Added zed at level 750 with account ID 77 (account lookup)."]
    );
    assert_eq!(
        f.log.take_asks().await,
        [Action::AccountLookup { name: "zed".into() }]
    );
    let (audit, _) = f.take_logs();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["args"], "zed 750 77");
}

/// No such account: not added, the row dropped, said in the console and the log, nothing audited.
#[tokio::test]
async fn a_pending_user_with_no_account_is_dropped() {
    let Some(mut f) = Fixture::new("a_pending_user_with_no_account_is_dropped").await else {
        return;
    };
    backend(&f, "zed", None);
    pend(&f, "zed", 750).await;
    f.deliver(NetEvent::Ready).await;
    settle(&mut f).await;
    assert!(f.store().snapshot().user("zed").is_none());
    assert!(pending(&f).await.is_empty());
    let line = "[Import] Did not add zed (level 750): no such account.";
    assert_eq!(import_lines(&mut f).await, [format!("[W] {line}")]);
    let (audit, log) = f.take_logs();
    assert!(audit.is_empty(), "{audit:?}");
    assert!(log.iter().any(|l| l == line), "{log:?}");
}

/// Neither online nor answered (the test host's backend is unavailable and no channel service is linked): not
/// added, the row dropped.
#[tokio::test]
async fn a_pending_user_nobody_can_answer_for_is_dropped() {
    let Some(mut f) = Fixture::new("a_pending_user_nobody_can_answer_for_is_dropped").await else {
        return;
    };
    pend(&f, "zed", 300).await;
    f.deliver(NetEvent::Ready).await;
    settle(&mut f).await;
    assert!(f.store().snapshot().user("zed").is_none());
    assert!(pending(&f).await.is_empty());
    let lines = import_lines(&mut f).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with(
            "[W] [Import] Did not add zed (level 300): no account ID found (account lookup unavailable: "
        ),
        "{lines:?}"
    );
    assert!(f.take_logs().0.is_empty());
}

/// An account that is a user already (added by ADDUSER meanwhile) is not added again: the user keeps its ID and
/// level, the row is dropped, and nothing is asked.
#[tokio::test]
async fn a_pending_user_that_is_a_user_already_is_not_added_twice() {
    let Some(mut f) =
        Fixture::new("a_pending_user_that_is_a_user_already_is_not_added_twice").await
    else {
        return;
    };
    pend(&f, "bob", 1000).await;
    f.deliver(NetEvent::Ready).await;
    let bob = f.store().snapshot().user("bob").unwrap().clone();
    assert_eq!((bob.account_id, bob.access), (2, 750));
    assert_eq!(f.store().users().count(), 4);
    assert!(pending(&f).await.is_empty());
    assert_eq!(
        import_lines(&mut f).await,
        ["[W] [Import] Did not add bob (level 1000): bob is a user already."]
    );
    assert!(f.log.take_asks().await.is_empty());
    assert!(f.take_logs().0.is_empty());
}

/// The store adds no second row even when asked to adopt an account that is a user already.
#[tokio::test]
async fn adopting_an_existing_user_inserts_nothing() {
    let Some(mut f) = Fixture::new("adopting_an_existing_user_inserts_nothing").await else {
        return;
    };
    pend(&f, "bob", 1000).await;
    let store = f.module_mut().store.as_mut().unwrap();
    assert_eq!(store.adopt_pending("bob", 99).await.unwrap(), None);
    assert_eq!(store.snapshot().user("bob").unwrap().account_id, 2);
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dronescan.users WHERE account = 'bob'")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(rows, 1);
    assert!(pending(&f).await.is_empty());
}

/// Only the first `Ready` resolves; a later one leaves a row written since. REHASH resolves it.
#[tokio::test]
async fn pending_users_are_resolved_at_the_first_ready_and_by_rehash() {
    let Some(mut f) =
        Fixture::new("pending_users_are_resolved_at_the_first_ready_and_by_rehash").await
    else {
        return;
    };
    f.deliver(NetEvent::Ready).await;
    pend(&f, "hank", 500).await;
    f.deliver(NetEvent::Ready).await;
    assert_eq!(pending(&f).await, ["hank"]);
    assert!(import_lines(&mut f).await.is_empty());
    assert_eq!(
        f.send(1, "REHASH").await,
        ["Reloading all caches from the database...", "Done."]
    );
    assert_eq!(f.store().snapshot().user("hank").unwrap().account_id, 8);
    assert!(pending(&f).await.is_empty());
    assert_eq!(
        import_lines(&mut f).await,
        ["[I] [Import] Added hank at level 500 with account ID 8 (logged in now)."]
    );
}

/// A REHASH before the first `Ready` leaves the rows to it.
#[tokio::test]
async fn a_rehash_before_the_first_ready_leaves_them_to_it() {
    let Some(mut f) = Fixture::new("a_rehash_before_the_first_ready_leaves_them_to_it").await
    else {
        return;
    };
    pend(&f, "hank", 500).await;
    f.send(1, "REHASH").await;
    assert_eq!(pending(&f).await, ["hank"]);
    f.deliver(NetEvent::Ready).await;
    assert!(pending(&f).await.is_empty());
    assert!(f.store().snapshot().user("hank").is_some());
}

/// A lookup that never answers holds nothing up: `Ready` returns at once, the module keeps answering commands, and
/// each poll finds nothing and polls again.
#[tokio::test]
async fn a_lookup_that_never_answers_does_not_stall_the_module() {
    let Some(mut f) = Fixture::new("a_lookup_that_never_answers_does_not_stall_the_module").await
    else {
        return;
    };
    // Asked, never answered (until the core's 30 seconds).
    f.log.answer_with(|_| Vec::new());
    pend(&f, "zed", 300).await;
    pend(&f, "hank", 500).await;
    let ready = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        f.deliver(NetEvent::Ready),
    );
    assert!(ready.await.is_ok(), "Ready waited for the lookup");
    // hank, logged in now, is added at once; zed waits for its lookup.
    assert!(f.store().snapshot().user("hank").is_some());
    assert_eq!(f.module.pending.waiting(), ["zed"]);
    assert_eq!(pending(&f).await, ["zed"]);
    assert_eq!(
        f.send(1, "ACCESS bob").await[0],
        "Username : bob        Access:  750"
    );
    for _ in 0..3 {
        let id = f.module.pending.timer.unwrap();
        f.deliver(NetEvent::Timer { id }).await;
        assert_ne!(f.module.pending.timer, Some(id), "polls again");
    }
    assert_eq!(f.module.pending.waiting(), ["zed"]);
    assert_eq!(
        f.log.take_asks().await,
        [Action::AccountLookup { name: "zed".into() }]
    );
}

/// A REHASH while lookups are outstanding starts no second resolution: it runs once the first has ended. A result of
/// an earlier resolution is dropped.
#[tokio::test]
async fn a_rehash_during_a_resolution_waits_for_it() {
    let Some(mut f) = Fixture::new("a_rehash_during_a_resolution_waits_for_it").await else {
        return;
    };
    f.log.answer_with(|_| Vec::new());
    pend(&f, "zed", 300).await;
    f.deliver(NetEvent::Ready).await;
    assert_eq!(f.module.pending.waiting(), ["zed"]);
    pend(&f, "hank", 500).await;
    f.send(1, "REHASH").await;
    // No second resolution: hank waits, zed is not asked again.
    assert_eq!(pending(&f).await, ["hank", "zed"]);
    assert_eq!(
        f.log.take_asks().await,
        [Action::AccountLookup { name: "zed".into() }]
    );
    // A stale result is dropped; the current one is applied, then the resolution the REHASH asked for runs.
    f.module.pending.send_result(true, "zed", Ok(55));
    f.module
        .pending
        .send_result(false, "zed", Err(rustworld_core::LookupError::NotFound));
    let id = f.module.pending.timer.unwrap();
    f.deliver(NetEvent::Timer { id }).await;
    assert!(f.store().snapshot().user("zed").is_none());
    assert_eq!(f.store().snapshot().user("hank").unwrap().account_id, 8);
    assert!(pending(&f).await.is_empty());
    assert!(!f.module.pending.running());
    assert_eq!(
        import_lines(&mut f).await,
        [
            "[W] [Import] Did not add zed (level 300): no such account.",
            "[I] [Import] Added hank at level 500 with account ID 8 (logged in now).",
        ]
    );
    assert!(f.log.take_asks().await.is_empty());
}
