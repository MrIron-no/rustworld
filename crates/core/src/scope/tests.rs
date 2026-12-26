//! Unit tests of the scope table and the submit check.

use super::*;
use rustworld_mesh::{MessageId, MsgKind, MsgTarget, QueryId, Source, UserOpMode};

const OWN: SessionId = SessionId(1);
const OTHER: SessionId = SessionId(2);

/// The module owns `OWN`, its pseudo-user, and nothing else.
fn own() -> impl Fn(SessionId) -> bool {
    |s| s == OWN
}

fn grant(scopes: &[Scope]) -> BTreeSet<Scope> {
    scopes.iter().copied().collect()
}

fn all_but(scope: Scope) -> BTreeSet<Scope> {
    Scope::ALL.into_iter().filter(|s| *s != scope).collect()
}

fn p() -> Source {
    Source::Pseudo(OWN)
}

fn msg(source: Source, target: MsgTarget) -> Action {
    Action::Message {
        source,
        target,
        kind: MsgKind::Notice,
        text: "hi".into(),
    }
}

fn mode(source: Source, modes: &str) -> Action {
    Action::Mode {
        source,
        channel: "#c".into(),
        modes: modes.into(),
        args: vec![],
    }
}

fn opmode(modes: &str) -> Action {
    Action::OpMode {
        source: Source::Server,
        channel: "#c".into(),
        modes: modes.into(),
        args: vec![],
    }
}

fn kick(source: Source) -> Action {
    Action::Kick {
        source,
        channel: "#c".into(),
        target: OTHER,
        reason: "r".into(),
    }
}

fn topic(source: Source) -> Action {
    Action::Topic {
        source,
        channel: "#c".into(),
        text: "t".into(),
    }
}

fn kill(source: Source) -> Action {
    Action::Kill {
        source,
        target: OTHER,
        reason: "r".into(),
    }
}

fn gline(source: Source) -> Action {
    Action::Gline {
        source,
        mask: "*@h".into(),
        reason: "r".into(),
        expire_ms: 1000,
        lifetime_ms: None,
        active: Some(true),
    }
}

fn gline_remove(source: Source) -> Action {
    Action::GlineRemove {
        source,
        mask: "*@h".into(),
    }
}

fn jupe(source: Source) -> Action {
    Action::Jupe {
        source,
        server: "evil.example".into(),
        reason: "r".into(),
        expire_ms: 1000,
    }
}

fn unjupe(source: Source) -> Action {
    Action::Unjupe {
        source,
        server: "evil.example".into(),
    }
}

fn invite(source: Source) -> Action {
    Action::Invite {
        source,
        channel: "#c".into(),
        target: OTHER,
    }
}

fn introduce(session: SessionId) -> Action {
    Action::Introduce(PseudoSpec {
        tls: true,
        session,
        nick: "X".into(),
        ident: "x".into(),
        host: "h".into(),
        realname: "r".into(),
        umodes: "+ik".into(),
        ip: None,
        account: None,
    })
}

fn quit(session: SessionId) -> Action {
    Action::Quit {
        session,
        reason: "bye".into(),
    }
}

fn join(session: SessionId) -> Action {
    Action::Join {
        session,
        channel: "#c".into(),
    }
}

fn part(session: SessionId) -> Action {
    Action::Part {
        session,
        channel: "#c".into(),
        reason: "r".into(),
    }
}

/// Every row of the amended local scope table: the action and the scope it needs.
fn table() -> Vec<(Action, Scope)> {
    vec![
        (quit(OWN), Scope::Pseudo),
        (join(OWN), Scope::Pseudo),
        (part(OWN), Scope::Pseudo),
        (msg(p(), MsgTarget::User(OTHER)), Scope::Pseudo),
        (msg(p(), MsgTarget::Channel("#c".into())), Scope::Pseudo),
        (msg(p(), MsgTarget::Broadcast), Scope::Broadcast),
        (
            msg(Source::Server, MsgTarget::User(OTHER)),
            Scope::ServerNotice,
        ),
        (
            msg(Source::Server, MsgTarget::Channel("#c".into())),
            Scope::ServerNotice,
        ),
        (msg(Source::Server, MsgTarget::Broadcast), Scope::Broadcast),
        (mode(p(), "+o"), Scope::Pseudo),
        (mode(Source::Server, "+o"), Scope::ChannelMode),
        (kick(p()), Scope::Pseudo),
        (kick(Source::Server), Scope::ChannelKick),
        (topic(p()), Scope::Pseudo),
        (topic(Source::Server), Scope::ChannelTopic),
        (opmode("+o"), Scope::ChannelOpmode),
        (
            Action::ClearMode {
                source: Source::Server,
                channel: "#c".into(),
                modes: "ob".into(),
            },
            Scope::ChannelClearmode,
        ),
        (kill(p()), Scope::UserKill),
        (kill(Source::Server), Scope::UserKill),
        (gline(p()), Scope::Gline),
        (gline(Source::Server), Scope::Gline),
        (gline_remove(p()), Scope::Gline),
        (gline_remove(Source::Server), Scope::Gline),
        (jupe(p()), Scope::Jupe),
        (jupe(Source::Server), Scope::Jupe),
        (unjupe(p()), Scope::Jupe),
        (unjupe(Source::Server), Scope::Jupe),
        (invite(p()), Scope::Pseudo),
        (invite(Source::PseudoAct(OWN)), Scope::ChannelInvite),
        (
            Action::Wallops {
                source: Source::Server,
                text: "w".into(),
            },
            Scope::Wallops,
        ),
        (
            Action::AccountSet {
                target: OTHER,
                account: "acc".into(),
                id: 7,
                flags: 0,
            },
            Scope::AccountSet,
        ),
        (
            Action::CheckReply {
                query: QueryId(3),
                reply: "OK".into(),
            },
            Scope::QueryAnswer,
        ),
        (
            Action::UserOpMode {
                target: OTHER,
                mode: UserOpMode::Oper { class: None },
            },
            Scope::UserOpmode,
        ),
        (
            Action::UserOpMode {
                target: OTHER,
                mode: UserOpMode::Oper {
                    class: Some("netadmin".into()),
                },
            },
            Scope::UserOpmode,
        ),
        (
            Action::UserOpMode {
                target: OTHER,
                mode: UserOpMode::Deoper,
            },
            Scope::UserOpmode,
        ),
        (
            Action::UserOpMode {
                target: OTHER,
                mode: UserOpMode::HideHost,
            },
            Scope::UserOpmode,
        ),
    ]
}

#[test]
fn scope_strings_round_trip_exactly() {
    let names: Vec<String> = Scope::ALL.iter().map(ToString::to_string).collect();
    assert_eq!(
        names,
        [
            "pseudo",
            "channel.mode",
            "channel.opmode",
            "channel.clearmode",
            "channel.kick",
            "channel.topic",
            "channel.invite",
            "channel.register",
            "account.set",
            "user.mode",
            "user.kill",
            "gline",
            "jupe",
            "broadcast",
            "wallops",
            "server.notice",
            "query.answer",
            "sasl.answer",
            "sline",
            "user.opmode",
            "channel.join",
            "channel.burst",
            "channel.burst.ts",
            "query.xquery",
            "account.lookup",
            "channel.ts",
            "user.tls.fingerprint",
        ]
    );
    for scope in Scope::ALL {
        assert_eq!(scope.to_string().parse::<Scope>().unwrap(), scope);
    }
    assert_eq!("channel.invite".parse::<Scope>(), Ok(Scope::ChannelInvite));
    assert_eq!(
        "channel.Mode".parse::<Scope>(),
        Err(UnknownScope("channel.Mode".into()))
    );
}

/// The scope list is ircu3's, name for name.
#[test]
fn scopes_are_exactly_ircu3s() {
    let ours: BTreeSet<&str> = Scope::ALL.iter().map(|s| s.as_str()).collect();
    let theirs: BTreeSet<&str> = ircu3_core::service::SCOPES
        .iter()
        .map(|s| s.name())
        .collect();
    assert_eq!(ours, theirs);
}

#[test]
fn every_table_row_allowed_with_its_scope() {
    for (action, scope) in table() {
        assert_eq!(required(&action), Ok(vec![scope]), "{action:?}");
        assert_eq!(
            check("m", &grant(&[scope]), &own(), &action),
            Ok(()),
            "{action:?}"
        );
    }
}

#[test]
fn every_table_row_refused_without_its_scope() {
    for (action, scope) in table() {
        let err = check("m", &all_but(scope), &own(), &action).unwrap_err();
        assert_eq!(
            err,
            ScopeError::NotGranted {
                scope,
                instance: "m".into()
            },
            "{action:?}"
        );
        assert_eq!(err.to_string(), format!("scope: {scope} not granted to m"));
    }
}

#[test]
fn pseudo_source_not_owned_is_refused() {
    let all: BTreeSet<Scope> = Scope::ALL.into_iter().collect();
    let foreign = Source::Pseudo(OTHER);
    let actions = [
        msg(foreign.clone(), MsgTarget::User(OWN)),
        msg(foreign.clone(), MsgTarget::Channel("#c".into())),
        mode(foreign.clone(), "+o"),
        Action::OpMode {
            source: foreign.clone(),
            channel: "#c".into(),
            modes: "+o".into(),
            args: vec![],
        },
        Action::ClearMode {
            source: foreign.clone(),
            channel: "#c".into(),
            modes: "o".into(),
        },
        kick(foreign.clone()),
        topic(foreign.clone()),
        kill(foreign.clone()),
        gline(foreign.clone()),
        gline_remove(foreign.clone()),
        jupe(foreign.clone()),
        unjupe(foreign.clone()),
        invite(foreign.clone()),
        Action::Wallops {
            source: foreign,
            text: "w".into(),
        },
        quit(OTHER),
        join(OTHER),
        part(OTHER),
    ];
    for action in actions {
        let err = check("m", &all, &own(), &action).unwrap_err();
        assert_eq!(
            err,
            ScopeError::NotOwned {
                session: OTHER,
                instance: "m".into()
            },
            "{action:?}"
        );
    }
    assert_eq!(
        check("m", &all, &own(), &quit(OTHER))
            .unwrap_err()
            .to_string(),
        "source: session 00000000000000000000000000000002 is not owned by m"
    );
}

/// On the grant's authority a pseudo-user still has to be the module's own, and the act needs the server's scope.
#[test]
fn pseudo_act_needs_ownership_and_the_servers_scope() {
    let all: BTreeSet<Scope> = Scope::ALL.into_iter().collect();
    for action in [
        kick(Source::PseudoAct(OTHER)),
        kill(Source::PseudoAct(OTHER)),
        invite(Source::PseudoAct(OTHER)),
    ] {
        assert!(
            matches!(
                check("m", &all, &own(), &action),
                Err(ScopeError::NotOwned { session: OTHER, .. })
            ),
            "{action:?}"
        );
    }
    let own_kick = kick(Source::PseudoAct(OWN));
    assert!(check("m", &all, &own(), &own_kick).is_ok());
    // `pseudo` alone is enough for a kick as a user, not for one on the grant's authority.
    assert!(check("m", &grant(&[Scope::Pseudo]), &own(), &kick(p())).is_ok());
    assert!(check("m", &grant(&[Scope::Pseudo]), &own(), &own_kick).is_err());
    assert!(check("m", &grant(&[Scope::ChannelKick]), &own(), &own_kick).is_ok());
}

#[test]
fn introduce_is_core_only_even_with_pseudo_granted() {
    let (none, mine) = (|_: SessionId| false, own());
    for owned in [&none as &dyn Fn(SessionId) -> bool, &mine] {
        let err = check(
            "m",
            &grant(&[Scope::Pseudo]),
            owned,
            &introduce(SessionId(42)),
        )
        .unwrap_err();
        assert_eq!(err, ScopeError::CoreOnly("introduce"));
        assert_eq!(err.to_string(), "action: introduce is core-only");
    }
    // Not even re-introducing the module's own pseudo-user.
    assert_eq!(
        check("m", &grant(&[Scope::Pseudo]), &own(), &introduce(OWN)),
        Err(ScopeError::CoreOnly("introduce"))
    );
}

fn spec_with_account(account: Option<&str>) -> PseudoSpec {
    PseudoSpec {
        tls: true,
        session: OWN,
        nick: "X".into(),
        ident: "x".into(),
        host: "h".into(),
        realname: "r".into(),
        umodes: "+i".into(),
        ip: None,
        account: account.map(str::to_owned),
    }
}

#[test]
fn introduce_with_an_account_needs_account_set() {
    let spec = spec_with_account(Some("acct"));
    let err = check_introduce("m", &grant(&[Scope::Pseudo]), &spec).unwrap_err();
    assert_eq!(
        err,
        ScopeError::NotGranted {
            scope: Scope::AccountSet,
            instance: "m".into()
        }
    );
    assert!(err.to_string().contains("account.set"), "{err}");
    assert_eq!(
        check_introduce("m", &grant(&[Scope::Pseudo, Scope::AccountSet]), &spec),
        Ok(())
    );
}

#[test]
fn introduce_without_an_account_needs_no_account_set() {
    let spec = spec_with_account(None);
    assert_eq!(
        check_introduce("m", &grant(&[Scope::Pseudo]), &spec),
        Ok(())
    );
    assert_eq!(
        check_introduce("m", &grant(&[Scope::AccountSet]), &spec),
        Err(ScopeError::NotGranted {
            scope: Scope::Pseudo,
            instance: "m".into()
        })
    );
}

#[test]
fn introduce_with_another_modules_session_is_refused() {
    let all: BTreeSet<Scope> = Scope::ALL.into_iter().collect();
    assert_eq!(
        check("m", &all, &own(), &introduce(OTHER)),
        Err(ScopeError::CoreOnly("introduce"))
    );
}

#[test]
fn pool_sessions_are_owned_like_the_pseudo_user() {
    let pools = crate::pool::PoolShared::default();
    let (a_pool, b_pool) = (SessionId(10), SessionId(20));
    pools.land_for_test("a", a_pool);
    pools.land_for_test("b", b_pool);
    let a = crate::pool::owner(&pools, "a", Some(OWN));
    assert!(a(OWN) && a(a_pool) && !a(b_pool) && !a(OTHER));
    let g = grant(&[Scope::Pseudo]);
    for action in [
        join(a_pool),
        part(a_pool),
        quit(a_pool),
        msg(Source::Pseudo(a_pool), MsgTarget::Channel("#c".into())),
        join(OWN),
    ] {
        assert_eq!(check("a", &g, &a, &action), Ok(()), "{action:?}");
    }
    for action in [
        join(b_pool),
        quit(b_pool),
        msg(Source::Pseudo(b_pool), MsgTarget::Channel("#c".into())),
    ] {
        assert_eq!(
            check("a", &g, &a, &action),
            Err(ScopeError::NotOwned {
                session: b_pool,
                instance: "a".into()
            }),
            "{action:?}"
        );
    }
    // Without a pseudo-user the pool users are still owned; once gone, a pool user is not.
    let a = crate::pool::owner(&pools, "a", None);
    assert_eq!(check("a", &g, &a, &quit(a_pool)), Ok(()));
    pools.leave_for_test("a", a_pool);
    assert!(matches!(
        check("a", &g, &a, &quit(a_pool)),
        Err(ScopeError::NotOwned { .. })
    ));
}

#[test]
fn quit_of_own_pseudo_is_allowed() {
    assert_eq!(
        check("m", &grant(&[Scope::Pseudo]), &own(), &quit(OWN)),
        Ok(())
    );
}

#[test]
fn clearmode_with_foreign_pseudo_is_refused() {
    let action = Action::ClearMode {
        source: Source::Pseudo(OTHER),
        channel: "#c".into(),
        modes: "ob".into(),
    };
    let g = grant(&[Scope::ChannelClearmode, Scope::Pseudo]);
    assert_eq!(
        check("m", &g, &own(), &action),
        Err(ScopeError::NotOwned {
            session: OTHER,
            instance: "m".into()
        })
    );
}

#[test]
fn every_mesh_scope_name_parses() {
    let mut actions: Vec<Action> = table().into_iter().map(|(a, _)| a).collect();
    actions.extend([
        introduce(SessionId(99)),
        Action::DirectedReply {
            message: MessageId(1),
            known: false,
        },
        mode(Source::Server, "+R"),
        mode(p(), "+R"),
        opmode("-R"),
        msg(Source::Pseudo(OTHER), MsgTarget::Broadcast),
    ]);
    for action in &actions {
        let names: Vec<&str> = action
            .required_scope_name()
            .into_iter()
            .chain(action.extra_scope_names())
            .collect();
        for name in &names {
            assert!(name.parse::<Scope>().is_ok(), "{name} from {action:?}");
        }
        assert_eq!(required(action).unwrap().len(), names.len(), "{action:?}");
    }
}

#[test]
fn server_notice_granted_allows_server_messages() {
    let g = grant(&[Scope::ServerNotice]);
    let none = |_: SessionId| false;
    assert_eq!(
        check("m", &g, &none, &msg(Source::Server, MsgTarget::User(OTHER))),
        Ok(())
    );
    assert_eq!(
        check(
            "m",
            &g,
            &none,
            &msg(Source::Server, MsgTarget::Channel("#c".into()))
        ),
        Ok(())
    );
}

#[test]
fn server_kick_needs_channel_kick() {
    let refused = check("m", &grant(&[Scope::Pseudo]), &own(), &kick(Source::Server));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "scope: channel.kick not granted to m"
    );
    assert_eq!(
        check(
            "m",
            &grant(&[Scope::ChannelKick]),
            &own(),
            &kick(Source::Server)
        ),
        Ok(())
    );
}

#[test]
fn pseudo_broadcast_needs_broadcast() {
    let action = msg(p(), MsgTarget::Broadcast);
    assert_eq!(
        check("m", &grant(&[Scope::Pseudo]), &own(), &action)
            .unwrap_err()
            .to_string(),
        "scope: broadcast not granted to m"
    );
    assert_eq!(
        check("m", &grant(&[Scope::Broadcast]), &own(), &action),
        Ok(())
    );
}

#[test]
fn directed_reply_is_refused() {
    let all: BTreeSet<Scope> = Scope::ALL.into_iter().collect();
    let action = Action::DirectedReply {
        message: MessageId(4),
        known: true,
    };
    let err = check("m", &all, &own(), &action).unwrap_err();
    assert_eq!(err, ScopeError::CoreOnly("directed reply"));
    assert_eq!(err.to_string(), "action: directed reply is core-only");
}

#[test]
fn unknown_required_scope_fails_closed() {
    assert_eq!(
        parse_required(["pseudo", "channel.bogus"]),
        Err(ScopeError::UnknownScope("channel.bogus".into()))
    );
    assert_eq!(
        ScopeError::UnknownScope("channel.bogus".into()).to_string(),
        "scope: action requires unknown scope `channel.bogus`"
    );
    assert_eq!(
        parse_required(["pseudo", "channel.mode"]),
        Ok(vec![Scope::Pseudo, Scope::ChannelMode])
    );
}

#[test]
fn pseudo_mode_r_also_needs_channel_mode() {
    for action in [mode(p(), "+R"), mode(p(), "-R"), mode(p(), "+o-R")] {
        assert_eq!(
            required(&action),
            Ok(vec![
                Scope::Pseudo,
                Scope::ChannelRegister,
                Scope::ChannelMode
            ]),
            "{action:?}"
        );
        assert_eq!(
            check(
                "m",
                &grant(&[Scope::Pseudo, Scope::ChannelRegister]),
                &own(),
                &action
            )
            .unwrap_err()
            .to_string(),
            "scope: channel.mode not granted to m",
            "{action:?}"
        );
        assert_eq!(
            check(
                "m",
                &grant(&[Scope::Pseudo, Scope::ChannelRegister, Scope::ChannelMode]),
                &own(),
                &action
            ),
            Ok(()),
            "{action:?}"
        );
    }
    // Without `R` a pseudo-sourced MODE needs `pseudo` only.
    assert_eq!(required(&mode(p(), "+o")), Ok(vec![Scope::Pseudo]));
}

#[test]
fn mode_r_needs_channel_register() {
    for action in [
        mode(Source::Server, "+R"),
        mode(Source::Server, "-R"),
        mode(p(), "+R"),
        mode(p(), "+o-R"),
        opmode("+R"),
    ] {
        let required = required(&action).unwrap();
        let base = required[0];
        assert_eq!(required[1], Scope::ChannelRegister, "{action:?}");
        assert_eq!(
            check("m", &grant(&[base]), &own(), &action)
                .unwrap_err()
                .to_string(),
            "scope: channel.register not granted to m",
            "{action:?}"
        );
        let all: BTreeSet<Scope> = required.iter().copied().collect();
        assert_eq!(check("m", &all, &own(), &action), Ok(()), "{action:?}");
    }
}

/// An invite comes from a user: one from the server is refused whatever the grant holds, as ircu3 and ircu2 do.
#[test]
fn a_server_invite_is_refused_with_every_scope() {
    let everything: BTreeSet<Scope> = Scope::ALL.iter().copied().collect();
    assert_eq!(
        check("m", &everything, &own(), &invite(Source::Server)),
        Err(ScopeError::ServerInvite)
    );
    assert_eq!(
        check("m", &everything, &own(), &invite(Source::PseudoAct(OWN))),
        Ok(())
    );
}

fn wallchops(source: Source, target: MsgTarget) -> Action {
    Action::Message {
        source,
        target,
        kind: MsgKind::Wallchops,
        text: "hi".into(),
    }
}

#[test]
fn a_wallchops_goes_from_a_pseudo_user_to_a_channel_only() {
    let everything: BTreeSet<Scope> = Scope::ALL.iter().copied().collect();
    let chan = || MsgTarget::Channel("#c".into());
    for (source, target) in [
        (p(), MsgTarget::User(OTHER)),
        (p(), MsgTarget::Broadcast),
        (Source::PseudoAct(OWN), MsgTarget::User(OTHER)),
        (Source::Server, chan()),
    ] {
        assert_eq!(
            check("m", &everything, &own(), &wallchops(source, target)),
            Err(ScopeError::WallchopsShape)
        );
    }
    // To a channel it needs `pseudo`, as any message from a pseudo-user.
    for source in [p(), Source::PseudoAct(OWN)] {
        assert_eq!(
            check(
                "m",
                &grant(&[Scope::Pseudo]),
                &own(),
                &wallchops(source.clone(), chan())
            ),
            Ok(())
        );
        assert_eq!(
            check("m", &grant(&[]), &own(), &wallchops(source, chan())),
            Err(ScopeError::NotGranted {
                scope: Scope::Pseudo,
                instance: "m".into()
            })
        );
    }
    assert_eq!(
        ScopeError::WallchopsShape.to_string(),
        "message: a WALLCHOPS goes from a pseudo-user to a channel"
    );
}

fn silence(source: Source) -> Action {
    Action::Silence {
        source,
        changes: vec![rustworld_mesh::SilenceChange::add("*!*@h")],
    }
}

/// A SILENCE changes a pseudo-user's own list: it needs `pseudo` and a session the module owns, and a server, which
/// has no list, is refused whatever the grant.
#[test]
fn a_silence_is_a_pseudo_users_own() {
    let everything: BTreeSet<Scope> = Scope::ALL.iter().copied().collect();
    assert_eq!(
        check("m", &everything, &own(), &silence(Source::Server)),
        Err(ScopeError::ServerSilence)
    );
    assert_eq!(
        ScopeError::ServerSilence.to_string(),
        format!("source: {}", rustworld_mesh::SERVER_SILENCE)
    );
    for source in [p(), Source::PseudoAct(OWN)] {
        assert_eq!(
            check(
                "m",
                &grant(&[Scope::Pseudo]),
                &own(),
                &silence(source.clone())
            ),
            Ok(())
        );
        assert_eq!(
            check("m", &grant(&[]), &own(), &silence(source)),
            Err(ScopeError::NotGranted {
                scope: Scope::Pseudo,
                instance: "m".into()
            })
        );
    }
    assert_eq!(
        check("m", &everything, &own(), &silence(Source::Pseudo(OTHER))),
        Err(ScopeError::NotOwned {
            session: OTHER,
            instance: "m".into()
        })
    );
}
