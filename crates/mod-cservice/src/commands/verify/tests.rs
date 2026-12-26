//! ISREG (ISREGCommand.cc 32-55) and VERIFY (VERIFYCommand.cc 31-203), every answer, against the seeded database.

use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome};

use super::*;
use crate::cache::records::channel_flags;
use crate::testkit::{
    ALICE, ASK_NOW, BOB, CAROL, answer, module_started, module_started_on, user_id,
};

/// The network of the tests and `svc`, a service (`+k`, session 4).
fn network() -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .oper(2, "admin")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .account(3, "carolacct", 33, 0)
            .umodes(3, "+x")
            .user(4, "svc", "svc", "services.example", "10.0.0.2")
            .umodes(4, "+k")
            .user(5, "opbot", "op", "bot.example", "10.0.0.3")
            .umodes(5, "+o")
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// User `v`, with a level of 0 on `*` and on `#coder-com` (set by each case).
const SETUP: &str = "INSERT INTO users (user_name, password, language_id, last_updated) VALUES ('v', '', 1, 0); \
                     INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
                     SELECT c.id, u.id, 0, 0, 0, 0 FROM channels c, users u \
                     WHERE c.name IN ('*', '#coder-com') AND u.user_name = 'v';";

/// ISREG: the registered name (64), or the name given (65); both succeed.
#[tokio::test]
async fn isreg_answers() {
    let Some((mut m, ctx, log, net, _db)) = module_started("isreg", "", "").await else {
        return;
    };
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ISREG").await,
        ["SYNTAX: ISREG <#channel>"]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "ISREG #CS-A").await,
        ["#cs-a is registered."]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "isreg #Nope").await,
        ["#Nope is not registered."]
    );
}

/// VERIFY's answers before the levels (VERIFYCommand.cc 31-81): the usage, a nick not on the network (5), a service
/// (159), a client not logged in (148) or an IRC operator not logged in (147), the mask as ircu shows it; then a
/// logged-in user with no level (149), with GNUWorld's ` and an IRC operator` for an operator (164). No login needed.
#[tokio::test]
async fn verify_before_the_levels() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started_on("verify_first", "", SETUP, network(), |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    let ask = async |m: &mut Cservice, text: &str| answer(m, &ctx, &log, &net, ALICE, text).await;
    assert_eq!(ask(&mut m, "VERIFY").await, ["SYNTAX: VERIFY <nick>"]);
    assert_eq!(
        ask(&mut m, "VERIFY nobody").await,
        ["I don't see nobody anywhere"]
    );
    assert_eq!(
        ask(&mut m, "VERIFY SVC").await,
        ["svc is an Official Undernet Service Bot."]
    );
    assert_eq!(
        ask(&mut m, "VERIFY carol").await,
        ["carol!ca@carolacct.users.undernet.org is NOT logged in."]
    );
    assert_eq!(
        ask(&mut m, "VERIFY bob").await,
        ["bob!bob@oper.example is an IRC operator"]
    );
    assert_eq!(
        ask(&mut m, "VERIFY opbot").await,
        ["opbot!op@bot.example is an IRC operator"],
        "a pseudo-user shown as an operator is one (S17)"
    );
    assert!(m.cache.bind(BOB, user_id(&m, "bob"), 1));
    assert!(m.cache.bind(CAROL, user_id(&m, "carol"), 1));
    assert_eq!(
        ask(&mut m, "VERIFY bob").await,
        ["bob!bob@oper.example is logged in as bob and an IRC operator"]
    );
    assert_eq!(
        ask(&mut m, "VERIFY carol").await,
        ["carol!ca@carolacct.users.undernet.org is logged in as carol"]
    );
}

/// The admin bands (VERIFYCommand.cc 113-155) by the admin level with `verify` (alumni counted): 1-500
/// Representative, 501-949 Administrator, 950-1000 Developer, an alumnus at any level; then the coder bands of S4
/// for a user with no admin level: 1-199, 200-399, 400-498, 499 and above. A suspended admin level counts as 0; a
/// suspended coder level too (the effective level, without notices).
#[tokio::test]
async fn verify_bands() {
    let Some((mut m, ctx, log, net, _db)) = module_started("verify_bands", "", SETUP).await else {
        return;
    };
    let v = user_id(&m, "v");
    assert!(m.cache.bind(CAROL, v, 1));
    let star = m.cache.channel_by_name("*").unwrap().record.id;
    let coder = m.cache.channel_by_name("#coder-com").unwrap().record.id;
    let mask = "carol!ca@carolacct.users.undernet.org";
    let line = |what: &str| format!("{mask} is {what} and logged in as v");
    for (admin, code, what) in [
        (1, 0, "an Official CService Representative"),
        (500, 0, "an Official CService Representative"),
        (501, 499, "an Official CService Administrator"),
        (949, 0, "an Official CService Administrator"),
        (950, 0, "an Official CService Developer"),
        (1000, 0, "an Official CService Developer"),
        (0, 1, "an Official Coder-Com Representative"),
        (0, 199, "an Official Coder-Com Representative"),
        (0, 200, "an Official Coder-Com Contributer"),
        (0, 399, "an Official Coder-Com Contributer"),
        (0, 400, "an Official Coder-Com Developer"),
        (0, 498, "an Official Coder-Com Developer"),
        (0, 499, "an Official Coder-Com Senior"),
        (0, 1000, "an Official Coder-Com Senior"),
    ] {
        m.cache.level_mut(v, star).unwrap().record.access = admin;
        m.cache.level_mut(v, coder).unwrap().record.access = code;
        assert_eq!(
            answer(&mut m, &ctx, &log, &net, ALICE, "VERIFY carol").await,
            [line(what)],
            "{admin} {code}"
        );
    }
    m.cache.level_mut(v, star).unwrap().record.access = 300;
    m.cache.user_mut(v).unwrap().record.flags = user_flags::F_ALUMNI;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "VERIFY carol").await,
        [format!(
            "{mask} is a member of the CService Alumni and logged in as v"
        )]
    );
    m.cache.user_mut(v).unwrap().record.flags = 0;
    m.cache.level_mut(v, star).unwrap().record.suspend_expires = ASK_NOW + 1;
    m.cache.level_mut(v, coder).unwrap().record.access = 250;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "VERIFY carol").await,
        [line("an Official Coder-Com Contributer")]
    );
    m.cache.level_mut(v, coder).unwrap().record.suspend_expires = ASK_NOW + 1;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "VERIFY carol").await,
        [format!("{mask} is logged in as v")]
    );
    m.cache.level_mut(v, coder).unwrap().record.suspend_expires = 0;
    m.cache.channel_mut(coder).unwrap().record.flags = channel_flags::F_SUSPEND;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, ALICE, "VERIFY carol").await,
        [format!("{mask} is logged in as v")],
        "no notice to carol from a suspended coder channel"
    );
}

/// S4's bands at their edges.
#[test]
fn the_coder_bands() {
    let id = |l| coder_band(l).map(|(id, _)| id);
    assert_eq!(id(0), None);
    assert_eq!(id(-5), None);
    assert_eq!((id(1), id(199)), (Some(IS_CODER_REP), Some(IS_CODER_REP)));
    assert_eq!(
        (id(200), id(399)),
        (Some(IS_CODER_CONTRIB), Some(IS_CODER_CONTRIB))
    );
    assert_eq!(
        (id(400), id(498)),
        (Some(IS_CODER_DEVEL), Some(IS_CODER_DEVEL))
    );
    assert_eq!(
        (id(499), id(5000)),
        (Some(IS_CODER_SENIOR), Some(IS_CODER_SENIOR))
    );
}
