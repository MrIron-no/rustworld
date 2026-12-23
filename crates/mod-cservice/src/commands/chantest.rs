//! The fixtures of the channel commands' tests (phase 5): the network, the module started on the seeded database
//! (`#cs-a` with alice 500, bob 200, carol 100 and Admin 75), a command run and the acts it is checked against.

use std::sync::Arc;

use rustworld_core::Ctx;
use rustworld_core::ctx::HostLog;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, SessionId, Source, State};
use sqlx::PgPool;

use crate::Cservice;
use crate::store::testdb::TestDb;
use crate::testkit::{ALICE, BOB, CAROL, ME, ask, module_started_on, user_id};

/// The network: X (`+k`) on `#cs-a` (opped when `x_op`, left out when `x_in` is false); alice opped there, bob, carol
/// (`+x`, account `carolacct`) voiced, dave (`+k`) opped; erin and gus (`+k`) on the network only; bob in
/// `#coder-com`.
pub(crate) fn network(x_in: bool, x_op: bool) -> Arc<State> {
    Arc::new(network_state(x_in, x_op))
}

/// [`network`] before it is shared, for a test to change.
pub(crate) fn network_state(x_in: bool, x_op: bool) -> State {
    let mut b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .umodes(1000, "+k")
        .user(1, "alice", "~al", "host.example", "192.0.2.1")
        .user(2, "bob", "bob", "oper.example", "192.0.2.1")
        .user(3, "carol", "ca", "real.example", "192.0.2.9")
        .account(3, "carolacct", 33, 0)
        .umodes(3, "+x")
        .user(4, "dave", "dave", "service.example", "192.0.2.4")
        .umodes(4, "+k")
        .user(5, "erin", "er", "plain.example", "198.51.100.5")
        .user(6, "gus", "gus", "service.example", "192.0.2.6")
        .umodes(6, "+k");
    if x_in {
        b = b.member("#cs-a", 1000, x_op, false);
    }
    b.member("#cs-a", 1, true, false)
        .member("#cs-a", 2, false, false)
        .member("#cs-a", 3, false, true)
        .member("#cs-a", 4, true, false)
        .member("#coder-com", 2, false, false)
        .build()
}

/// The module on the seeded database after `setup` and on `net`, the host answering each act with `answer`: X in
/// `#cs-a` (`in_chan`), alice, bob and carol logged in as themselves; `#cs-a`'s id.
pub(crate) async fn started_on(
    test: &str,
    setup: &str,
    net: Arc<State>,
    answer: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    let (mut m, ctx, log, net, db) = module_started_on(test, "", setup, net, answer).await?;
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    for (s, name) in [(ALICE, "alice"), (BOB, "bob"), (CAROL, "carol")] {
        let u = user_id(&m, name);
        assert!(m.cache.bind(s, u, 1));
    }
    Some((m, ctx, log, net, id, db))
}

/// [`started_on`] the [`network`] with X opped, every act confirmed.
pub(crate) async fn started(
    test: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    started_on(test, setup, network(true, true), |_: &Action| {
        Outcome::Confirmed
    })
    .await
}

/// `text` from `from` on `net`: whether it succeeded (counted by `totalCommands`) and the acts it sent, those of
/// paced batches (KICK's) after the others.
pub(crate) async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    log: &HostLog,
    net: &State,
    from: SessionId,
    text: &str,
) -> (bool, Vec<Action>) {
    let _ = log.take().await;
    let before = m.total_commands;
    ask(m, ctx, net, from, text).await;
    let (mut acts, paced) = log.take().await;
    acts.extend(paced.into_iter().flat_map(|p| p.actions));
    (m.total_commands > before, acts)
}

/// A notice from X to `to`.
pub(crate) fn notice(to: SessionId, text: &str) -> Action {
    Action::Message {
        source: Source::Pseudo(ME),
        target: MsgTarget::User(to),
        kind: MsgKind::Notice,
        text: text.into(),
    }
}

/// X's mode act on `#cs-a`.
pub(crate) fn mode(modes: &str, args: &[&str]) -> Action {
    Action::Mode {
        source: Source::PseudoAct(ME),
        channel: "#cs-a".into(),
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// X's `WALLCHOPS` to `#cs-a`.
pub(crate) fn wallchops(text: &str) -> Action {
    Action::Message {
        source: Source::Pseudo(ME),
        target: MsgTarget::Channel("#cs-a".into()),
        kind: MsgKind::Wallchops,
        text: text.into(),
    }
}

/// The `adminlog` rows: user, command, arguments.
pub(crate) async fn adminlog(pool: &PgPool) -> Vec<(i32, String, String)> {
    sqlx::query_as("SELECT user_id, cmd, args FROM adminlog ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// [`started_on`] a host that confirms every act and, on X's first mode act, replaces the live state
/// ([`Ctx::snapshot`]) with `after`, as the network applying it would; the host answers that act with `outcome`.
pub(crate) async fn started_applying(
    test: &str,
    net: Arc<State>,
    after: State,
    outcome: Outcome,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    use std::sync::{Mutex, OnceLock, RwLock};

    use rustworld_core::Module;

    use crate::Config;
    use crate::store::testdb::seeded_database;

    let db = seeded_database(test).await?;
    let mut m = Cservice::new(Config::parse(&toml::from_str("").unwrap()).unwrap());
    let live: Arc<OnceLock<Arc<RwLock<Arc<State>>>>> = Arc::new(OnceLock::new());
    let slot = Arc::clone(&live);
    let after = Mutex::new(Some(after));
    let (ctx, log) = Ctx::new_for_test_answering_with(
        "cservice",
        m.manifest().scopes,
        Some(ME),
        Arc::clone(&net),
        move |a: &Action| {
            if !matches!(a, Action::Mode { .. }) {
                return Outcome::Confirmed;
            }
            if let (Some(next), Some(lock)) = (after.lock().unwrap().take(), live.get()) {
                *lock.write().unwrap() = Arc::new(next);
            }
            outcome.clone()
        },
        move |parts| {
            let _ = slot.set(Arc::clone(&parts.snapshot));
        },
    );
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    let _ = log.take().await;
    let id = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    for (s, name) in [(ALICE, "alice"), (BOB, "bob"), (CAROL, "carol")] {
        let u = user_id(&m, name);
        assert!(m.cache.bind(s, u, 1));
    }
    Some((m, ctx, log, net, id, db))
}
