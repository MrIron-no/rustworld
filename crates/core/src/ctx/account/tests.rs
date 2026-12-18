//! [`Ctx::account_id`] against a test host: each source, in order, and the reasons when none can say.

use std::collections::BTreeSet;
use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{AccountLookupResult, Action, Answer, Outcome, State};

use crate::ctx::{Ctx, HostLog, TEST_HOST_UNANSWERED};
use crate::scope::Scope;

use super::{ACCOUNT_ID_TIMEOUT, LookupError};

const X: &str = "channels.undernet.org";

/// A context with `scopes`, `channel_service` and `state`, whose host confirms everything.
fn ctx(scopes: &[Scope], channel_service: Option<&str>, state: State) -> (Ctx, HostLog) {
    let service = channel_service.map(str::to_owned);
    Ctx::new_for_test_answering_with(
        "svc",
        scopes.iter().copied().collect::<BTreeSet<_>>(),
        None,
        Arc::new(state),
        |_: &Action| Outcome::Confirmed,
        move |parts| parts.channel_service = service,
    )
}

fn both(channel_service: Option<&str>) -> (Ctx, HostLog) {
    ctx(
        &[Scope::AccountLookup, Scope::QueryXquery],
        channel_service,
        State::new(),
    )
}

fn lookup(name: &str) -> Action {
    Action::AccountLookup { name: name.into() }
}

fn account(result: AccountLookupResult) -> Vec<Answer> {
    vec![Answer::Account(result)]
}

fn unavailable() -> Vec<Answer> {
    account(AccountLookupResult::Unavailable("backend down".into()))
}

fn replies(lines: &[&str]) -> Vec<Answer> {
    lines
        .iter()
        .map(|l| Answer::XReply {
            from: X.into(),
            text: (*l).into(),
        })
        .collect()
}

/// Answers a lookup with `lookup` and an `XQUERY` with `xquery`.
fn answer(log: &HostLog, lookup: Vec<Answer>, xquery: Vec<Answer>) {
    log.answer_with(move |a| match a {
        Action::AccountLookup { .. } => lookup.clone(),
        _ => xquery.clone(),
    });
}

#[tokio::test]
async fn a_client_logged_in_gives_the_id_without_asking() {
    let state = StateBuilder::new()
        .user(1, "a", "a", "h", "10.0.0.1")
        .account(1, "Alice", 0, 0)
        .user(2, "b", "b", "h", "10.0.0.2")
        .account(2, "alice", 42, 0)
        .build();
    let (ctx, log) = ctx(&[Scope::AccountLookup], None, state);
    assert_eq!(ctx.account_id("ALICE").await, Ok(42));
    assert!(log.take_asks().await.is_empty());
}

#[tokio::test]
async fn an_invalid_name_asks_nothing() {
    let (ctx, log) = both(Some(X));
    assert_eq!(
        ctx.account_id("a'b").await,
        Err(LookupError::InvalidAccount("a'b".into()))
    );
    assert_eq!(
        ctx.account_id("").await,
        Err(LookupError::InvalidAccount(String::new()))
    );
    assert!(log.take_asks().await.is_empty());
}

#[tokio::test]
async fn the_policy_backend_finds_the_account() {
    let (ctx, log) = both(Some(X));
    answer(
        &log,
        account(AccountLookupResult::Found {
            name: "Alice".into(),
            id: 7,
        }),
        Vec::new(),
    );
    assert_eq!(ctx.account_id("alice").await, Ok(7));
    assert_eq!(log.take_asks().await, [lookup("alice")]);
}

#[tokio::test]
async fn the_policy_backend_knows_no_such_account() {
    let (ctx, log) = both(Some(X));
    answer(&log, account(AccountLookupResult::NotFound), Vec::new());
    assert_eq!(ctx.account_id("alice").await, Err(LookupError::NotFound));
    assert_eq!(log.take_asks().await, [lookup("alice")]);
}

#[tokio::test]
async fn unavailable_without_a_channel_service_says_why() {
    let (ctx, log) = both(None);
    let err = ctx.account_id("alice").await.unwrap_err();
    assert_eq!(
        err,
        LookupError::Unavailable(format!(
            "policy backend: {TEST_HOST_UNANSWERED}; channel service: none configured"
        ))
    );
    assert_eq!(
        err.to_string(),
        format!(
            "account lookup unavailable: policy backend: {TEST_HOST_UNANSWERED}; channel service: none configured"
        )
    );
    assert_eq!(log.take_asks().await, [lookup("alice")]);
}

#[tokio::test]
async fn unavailable_asks_the_channel_service_which_says_yes() {
    let (ctx, log) = both(Some(X));
    answer(
        &log,
        unavailable(),
        replies(&["ISUSER YES Alice:42:3", "ISUSER EOL"]),
    );
    assert_eq!(ctx.account_id("alice").await, Ok(42));
    let asks = log.take_asks().await;
    assert_eq!(asks[0], lookup("alice"));
    let Action::XQuery {
        target,
        routing,
        query,
    } = &asks[1]
    else {
        panic!("{asks:?}");
    };
    assert_eq!((target.as_str(), query.as_str()), (X, "ISUSER +alice"));
    assert!(
        routing
            .strip_prefix("rw")
            .is_some_and(|n| n.parse::<u64>().is_ok()),
        "{routing}"
    );
}

#[tokio::test]
async fn unavailable_asks_the_channel_service_which_says_no() {
    let (ctx, _log) = both(Some(X));
    answer(
        &_log,
        unavailable(),
        replies(&["ISUSER NO +alice", "ISUSER EOL"]),
    );
    assert_eq!(ctx.account_id("Alice").await, Err(LookupError::NotFound));
}

#[tokio::test]
async fn the_channel_service_failing_or_silent_is_unavailable() {
    let (ctx, log) = both(Some(X));
    answer(&log, unavailable(), replies(&["ISUSER EOL"]));
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: backend down; channel service: no answer for the account before EOL"
                .into()
        ))
    );
    answer(
        &log,
        unavailable(),
        vec![Answer::XQueryFailed {
            reason: "Server not online".into(),
        }],
    );
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: backend down; channel service: Server not online".into()
        ))
    );
    answer(
        &log,
        unavailable(),
        replies(&["ISUSER YES alice:0:0", "ISUSER EOL"]),
    );
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: backend down; channel service: the account has no valid ID".into()
        ))
    );
}

#[tokio::test]
async fn a_refused_question_is_unavailable() {
    let (ctx, log) = Ctx::new_for_test_answering_with(
        "svc",
        BTreeSet::from([Scope::AccountLookup, Scope::QueryXquery]),
        None,
        Arc::new(State::new()),
        |a: &Action| match a {
            Action::XQuery { .. } => Outcome::Refused("no such server".into()),
            _ => Outcome::Confirmed,
        },
        |parts| parts.channel_service = Some(X.into()),
    );
    answer(&log, unavailable(), Vec::new());
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: backend down; channel service: no such server".into()
        ))
    );
}

#[tokio::test]
async fn each_source_needs_its_scope() {
    let (ctx, log) = ctx(&[], Some(X), State::new());
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: account.lookup not granted; channel service: query.xquery not granted"
                .into()
        ))
    );
    assert!(log.take_asks().await.is_empty());
    // Without account.lookup the channel service is asked at once.
    let (ctx, log) = self::ctx(&[Scope::QueryXquery], Some(X), State::new());
    answer(
        &log,
        Vec::new(),
        replies(&["ISUSER YES alice:5:0", "ISUSER EOL"]),
    );
    assert_eq!(ctx.account_id("alice").await, Ok(5));
    assert!(matches!(
        log.take_asks().await.as_slice(),
        [Action::XQuery { .. }]
    ));
}

#[tokio::test(start_paused = true)]
async fn no_answer_times_out() {
    let (ctx, log) = both(Some(X));
    answer(&log, Vec::new(), Vec::new());
    let started = tokio::time::Instant::now();
    assert_eq!(ctx.account_id("alice").await, Err(LookupError::TimedOut));
    assert_eq!(started.elapsed(), ACCOUNT_ID_TIMEOUT);
}

#[tokio::test]
async fn a_gone_host_is_unavailable() {
    let (ctx, rx) = Ctx::new_for_test("svc", BTreeSet::from([Scope::AccountLookup]), None);
    drop(rx);
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(
            "policy backend: host: gone; channel service: none configured".into()
        ))
    );
}
