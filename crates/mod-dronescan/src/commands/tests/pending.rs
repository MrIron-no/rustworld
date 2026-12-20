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
