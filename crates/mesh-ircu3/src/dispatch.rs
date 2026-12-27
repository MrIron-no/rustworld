//! `Action` → `ServiceCore` call: the mapping of every RustWorld command to ircu3 (`docs/ircu3-interface-contract.md`,
//! "Actions", "Mapping").

use ircu3_core::p10::UserOpMode as IrcUserOpMode;
use ircu3_core::rules::casefold_rfc1459;
use ircu3_service::types::{
    InjectOp, MsgKind as IrcKind, MsgTarget as IrcTarget, OriginId, RequestId, ServiceAct, Time,
};
use ircu3_service::{ServiceCore, SubmitError};
use rustworld_mesh::{
    Action, MessageId, MsgTarget, QueryId, SERVER_SILENCE, SessionId, SilenceChange, Source,
    UserOpMode, silence_refusal,
};

use crate::bounded::BoundedMap;
use crate::mapping::{burst_modes, irc_kind, parse_channel_modes};
use crate::workarounds::introduce;

/// What a dispatched action is waiting for.
pub(crate) enum Dispatched {
    /// Done at once (off-log calls): `Confirmed` now.
    Now,
    /// A log submission: the outcome comes with ircu3's `Confirmed`/`Refused` for this request.
    Pending(RequestId),
    /// A question, sent at once (`Confirmed` now): its answers come as ircu3 events for this request.
    Asked(RequestId),
}

/// Why an action was not dispatched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Undispatched {
    /// ircu3 takes no submission yet (`SubmitError::NotReady`): the node is not ready, the signed config does not
    /// make this member a service member yet, or a user of its previous incarnation is still in the state. The
    /// member holds the action and tries it again.
    NotReady,
    /// Refused, with the reason reported as `Outcome::Refused`.
    Refused(String),
}

impl From<SubmitError> for Undispatched {
    fn from(e: SubmitError) -> Self {
        match e {
            SubmitError::NotReady => Undispatched::NotReady,
            other => Undispatched::Refused(other.to_string()),
        }
    }
}

impl From<String> for Undispatched {
    fn from(reason: String) -> Self {
        Undispatched::Refused(reason)
    }
}

/// Why an `Invite` with `Source::Server` is refused (the core refuses it before it gets here).
pub(crate) const SERVER_INVITE: &str = "an invite needs a pseudo-user, not the server";

/// One `Action` → its ircu3 call (`docs/ircu3-interface-contract.md`, "Actions", "Mapping"). `queries` and `directed`
/// are the member's open registration checks and stealth messages; a `DirectedReply` takes its message out of
/// `directed`.
pub(crate) fn dispatch(
    core: &mut ServiceCore,
    queries: &BoundedMap<QueryId, (OriginId, u64)>,
    directed: &mut BoundedMap<MessageId, (OriginId, RequestId)>,
    now: Time,
    action: Action,
) -> Result<Dispatched, Undispatched> {
    let pending =
        |r: Result<RequestId, SubmitError>| r.map(Dispatched::Pending).map_err(Into::into);
    let now_done = |r: Result<(), SubmitError>| r.map(|()| Dispatched::Now).map_err(Into::into);
    let asked = |r: Result<RequestId, SubmitError>| r.map(Dispatched::Asked).map_err(Into::into);
    match action {
        Action::Introduce(spec) => introduce(core, now, &spec).map(Dispatched::Pending),
        Action::Quit { session, reason } => pending(core.quit(now, session, &reason)),
        Action::Message {
            source,
            target,
            kind,
            text,
        } => {
            let target = match target {
                MsgTarget::User(u) => IrcTarget::User(u),
                MsgTarget::Channel(c) => IrcTarget::Channel(casefold_rfc1459(&c)),
                MsgTarget::Broadcast => IrcTarget::Broadcast,
            };
            let kind = irc_kind(&kind);
            now_done(match source {
                // A message carries no authority: from the pseudo-user either way.
                Source::Pseudo(s) | Source::PseudoAct(s) => core.send(now, s, target, kind, &text),
                Source::Server => core.send_as_server(now, target, kind, &text),
            })
        }
        Action::Join { session, channel } => pending(core.submit(
            now,
            InjectOp::Join {
                session,
                channel,
                key: None,
            },
        )),
        Action::BurstJoin {
            session,
            channel,
            ts,
            modes,
            args,
            op,
            voice,
        } => {
            let modes = burst_modes(&modes, &args)?;
            pending(core.burst_join(now, session, &channel, ts, modes, op, voice))
        }
        Action::Part {
            session,
            channel,
            reason,
        } => pending(core.submit(
            now,
            InjectOp::Part {
                session,
                channel,
                reason,
            },
        )),
        Action::Mode {
            source,
            channel,
            modes,
            args,
        } => {
            let changes = parse_channel_modes(&modes, &args, |n| core.find_user(n))?;
            pending(match source {
                Source::Pseudo(session) => core.submit(
                    now,
                    InjectOp::Mode {
                        session,
                        channel,
                        changes,
                    },
                ),
                Source::PseudoAct(by) => {
                    core.pseudo_act(now, by, ServiceAct::Mode { channel, changes })
                }
                Source::Server => core.server_act(now, ServiceAct::Mode { channel, changes }),
            })
        }
        Action::OpMode {
            source,
            channel,
            modes,
            args,
        } => {
            let changes = parse_channel_modes(&modes, &args, |n| core.find_user(n))?;
            pending(match source {
                Source::Pseudo(session) => core.submit(
                    now,
                    InjectOp::OperMode {
                        session,
                        channel,
                        changes,
                    },
                ),
                Source::PseudoAct(by) => {
                    core.pseudo_act(now, by, ServiceAct::OpMode { channel, changes })
                }
                Source::Server => core.server_act(now, ServiceAct::OpMode { channel, changes }),
            })
        }
        Action::ClearMode {
            source,
            channel,
            modes,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(
                now,
                InjectOp::ClearMode {
                    session,
                    channel,
                    modes,
                },
            ),
            Source::PseudoAct(by) => {
                core.pseudo_act(now, by, ServiceAct::ClearMode { channel, modes })
            }
            Source::Server => core.server_act(now, ServiceAct::ClearMode { channel, modes }),
        }),
        Action::Kick {
            source,
            channel,
            target,
            reason,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(
                now,
                InjectOp::Kick {
                    session,
                    channel,
                    target,
                    reason,
                },
            ),
            Source::PseudoAct(by) => core.pseudo_act(
                now,
                by,
                ServiceAct::Kick {
                    channel,
                    target,
                    reason,
                },
            ),
            Source::Server => core.server_act(
                now,
                ServiceAct::Kick {
                    channel,
                    target,
                    reason,
                },
            ),
        }),
        Action::Topic {
            source,
            channel,
            text,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(
                now,
                InjectOp::Topic {
                    session,
                    channel,
                    text,
                },
            ),
            Source::PseudoAct(by) => core.pseudo_act(now, by, ServiceAct::Topic { channel, text }),
            Source::Server => core.server_act(now, ServiceAct::Topic { channel, text }),
        }),
        Action::Kill {
            source,
            target,
            reason,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(
                now,
                InjectOp::Kill {
                    session,
                    target,
                    reason,
                },
            ),
            Source::PseudoAct(by) => core.pseudo_act(now, by, ServiceAct::Kill { target, reason }),
            Source::Server => core.server_act(now, ServiceAct::Kill { target, reason }),
        }),
        Action::Gline {
            source,
            mask,
            reason,
            expire_ms,
            lifetime_ms,
            active,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(
                now,
                gline_op(session, mask, reason, expire_ms, lifetime_ms, active),
            ),
            Source::PseudoAct(by) => core.pseudo_act(
                now,
                by,
                server_gline_act(mask, reason, expire_ms, lifetime_ms, active),
            ),
            Source::Server => core.server_act(
                now,
                server_gline_act(mask, reason, expire_ms, lifetime_ms, active),
            ),
        }),
        Action::GlineRemove { source, mask } => pending(match source {
            Source::Pseudo(session) => core.submit(now, gline_remove_op(session, mask)),
            Source::PseudoAct(by) => core.pseudo_act(now, by, server_gline_remove_act(mask)),
            Source::Server => core.server_act(now, server_gline_remove_act(mask)),
        }),
        Action::Jupe {
            source,
            server: name,
            reason,
            expire_ms,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(now, jupe_op(session, name, reason, expire_ms)),
            Source::PseudoAct(by) => {
                core.pseudo_act(now, by, server_jupe_act(name, reason, expire_ms))
            }
            Source::Server => core.server_act(now, server_jupe_act(name, reason, expire_ms)),
        }),
        Action::Unjupe {
            source,
            server: name,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(now, unjupe_op(session, name)),
            Source::PseudoAct(by) => core.pseudo_act(now, by, server_unjupe_act(name)),
            Source::Server => core.server_act(now, server_unjupe_act(name)),
        }),
        Action::Invite {
            source,
            channel,
            target,
        } => pending(match source {
            Source::Pseudo(session) => core.submit(now, invite_op(session, channel, target)),
            Source::PseudoAct(by) => {
                core.pseudo_act(now, by, ServiceAct::Invite { channel, target })
            }
            // An invite comes from a user: ircu3 refuses a service member's server invite, as ircu2 does.
            Source::Server => return Err(Undispatched::Refused(SERVER_INVITE.to_owned())),
        }),
        Action::Silence { source, changes } => match source {
            // A SILENCE list is a user's own: on the grant's authority it is the same.
            Source::Pseudo(session) | Source::PseudoAct(session) => {
                let op = silence_op(core.state(), session, &changes)?;
                pending(core.submit(now, op))
            }
            // A server has no SILENCE list (ircu2 takes none from a server).
            Source::Server => Err(Undispatched::Refused(SERVER_SILENCE.to_owned())),
        },
        Action::Wallops { source, text } => now_done(match source {
            Source::Pseudo(s) | Source::PseudoAct(s) => {
                core.send(now, s, IrcTarget::Broadcast, IrcKind::Wallops, &text)
            }
            Source::Server => {
                core.send_as_server(now, IrcTarget::Broadcast, IrcKind::Wallops, &text)
            }
        }),
        Action::AccountSet {
            target,
            account,
            id,
            flags,
        } => pending(core.submit(
            now,
            InjectOp::Account {
                session: target,
                account,
                id,
                flags: Some(flags),
            },
        )),
        Action::UserOpMode { target, mode } => {
            let (mode, class) = irc_user_opmode(mode);
            pending(core.set_user_opmode(now, target, mode, class))
        }
        Action::CheckReply { query, reply } => {
            let (from, key) = *queries
                .get(&query)
                .ok_or_else(|| format!("unknown query {}", query.0))?;
            now_done(core.reply_check(now, from, key, &reply))
        }
        Action::AccountLookup { name } => asked(core.account_lookup(now, &name)),
        Action::XQuery {
            target,
            routing,
            query,
        } => asked(core.xquery(now, &target, &routing, &query)),
        Action::DirectedReply { message, known } => {
            let (from, request) = directed
                .take(&message)
                .ok_or_else(|| format!("unknown message {}", message.0))?;
            now_done(core.reply_directed(now, from, request, known))
        }
    }
}

/// The pseudo-user `session`'s `SILENCE` of `changes`, unless [`silence_refusal`] refuses them against its list in
/// `state`: ircu3 drops an addition past the list's cap (25 entries, `25 * 40` bytes) without a refusal, so it is
/// refused here, whole, and the module hears of it. From rules version 3 (`rules::service_silence_uncapped`) the
/// member's pseudo-users have no cap and only the masks are checked. ircu3 checks that the session is the member's
/// own.
fn silence_op(
    state: &ircu3_core::state::State,
    session: SessionId,
    changes: &[SilenceChange],
) -> Result<InjectOp, String> {
    let list = state
        .users
        .get(&session)
        .map_or(&[][..], |u| u.silence.as_slice());
    let uncapped = ircu3_core::rules::service_silence_uncapped(state.rules_version);
    if let Some(why) = silence_refusal(list, changes, uncapped) {
        return Err(why);
    }
    Ok(InjectOp::Silence {
        session,
        changes: changes.iter().map(SilenceChange::to_ircu3).collect(),
    })
}

/// RustWorld's user `OPMODE` → ircu3's, with the operator class `Oper` names (`None`: the grant's default). ircu3
/// refuses a class the grant does not list.
fn irc_user_opmode(mode: UserOpMode) -> (IrcUserOpMode, Option<String>) {
    match mode {
        UserOpMode::Oper { class } => (IrcUserOpMode::Oper, class),
        UserOpMode::Deoper => (IrcUserOpMode::Deoper, None),
        UserOpMode::HideHost => (IrcUserOpMode::HideHost, None),
    }
}

/// A pseudo-user's `GlineSet`. `expire_ms` and `lifetime_ms` are absolute wall-clock ms; no lifetime means the
/// expiry. `active` passes through: `None` changes an existing G-line without touching its activity.
fn gline_op(
    session: SessionId,
    mask: String,
    reason: String,
    expire_ms: u64,
    lifetime_ms: Option<u64>,
    active: Option<bool>,
) -> InjectOp {
    InjectOp::Gline {
        session,
        mask,
        reason,
        expire_ms,
        lifetime_ms: lifetime_ms.unwrap_or(expire_ms),
        active,
    }
}

/// A pseudo-user's removal of the G-line `mask`, which in ircu3 (as in ircu2's `GLINE -mask`) deactivates it: the
/// record stays, inactive, until its expiry and is then forgotten. An expiry and lifetime of 0 and an empty reason are
/// "not given" to ircu3's G-line modify, so an existing G-line keeps them and only its activity changes. For a mask
/// with no G-line ircu3 adds nothing (a new G-line needs a reason and an expiry), so the removal is applied and changes
/// nothing. That case is not refused here: the live state may not hold a G-line set moments ago on another server
/// yet, and a later rewind may still change it, so it does not decide reliably whether the G-line exists.
fn gline_remove_op(session: SessionId, mask: String) -> InjectOp {
    InjectOp::Gline {
        session,
        mask,
        reason: String::new(),
        expire_ms: 0,
        lifetime_ms: 0,
        active: Some(false),
    }
}

/// A pseudo-user's jupe of `server`: an active `JupeSet`.
fn jupe_op(session: SessionId, server: String, reason: String, expire_ms: u64) -> InjectOp {
    InjectOp::Jupe {
        session,
        server,
        reason,
        expire_ms,
        active: true,
    }
}

/// A pseudo-user's unjupe of `server`: an inactive `JupeSet`. ircu3 changes only the activity of an existing jupe
/// (its reason and expiry stay); for a server with no jupe the expiry of 0 is out of range, so nothing is created.
fn unjupe_op(session: SessionId, server: String) -> InjectOp {
    InjectOp::Jupe {
        session,
        server,
        reason: String::new(),
        expire_ms: 0,
        active: false,
    }
}

/// The server's `GlineSet` (`ServiceAct::Gline`), with the fields and defaults of [`gline_op`].
fn server_gline_act(
    mask: String,
    reason: String,
    expire_ms: u64,
    lifetime_ms: Option<u64>,
    active: Option<bool>,
) -> ServiceAct {
    ServiceAct::Gline {
        mask,
        reason,
        expire_ms,
        lifetime_ms: lifetime_ms.unwrap_or(expire_ms),
        active,
    }
}

/// The server's removal of the G-line `mask`: a deactivation with nothing else given, as [`gline_remove_op`].
fn server_gline_remove_act(mask: String) -> ServiceAct {
    ServiceAct::Gline {
        mask,
        reason: String::new(),
        expire_ms: 0,
        lifetime_ms: 0,
        active: Some(false),
    }
}

/// The server's jupe of `server`: an active jupe.
fn server_jupe_act(server: String, reason: String, expire_ms: u64) -> ServiceAct {
    ServiceAct::Jupe {
        server,
        reason,
        expire_ms,
        active: true,
    }
}

/// The server's unjupe of `server`: a deactivation that keeps the jupe's reason and expiry. ircu3 ignores a server's
/// deactivation of a server with no live jupe, so nothing is created.
fn server_unjupe_act(server: String) -> ServiceAct {
    ServiceAct::Jupe {
        server,
        reason: String::new(),
        expire_ms: 0,
        active: false,
    }
}

/// A pseudo-user's invite of `target` to `channel`.
fn invite_op(session: SessionId, channel: String, target: SessionId) -> InjectOp {
    InjectOp::Invite {
        session,
        channel,
        target,
    }
}

#[cfg(test)]
mod tests {
    use ircu3_node::config::{LinkSpec, NetworkConfig, NodeConfig, Role};
    use ircu3_service::types::{Incarnation, ServerId as IrcServerId};
    use rustworld_mesh::SessionId;

    use super::*;
    use crate::workarounds::introduce_op;

    /// A core for the member `x`, never linked: enough for refusals decided before anything reaches ircu3.
    fn core() -> ServiceCore {
        let net = NetworkConfig {
            name: "testnet".into(),
            casemapping: "rfc1459".into(),
            members: vec![
                ircu3_node::config::Member {
                    name: "h1".into(),
                    id: IrcServerId(1),
                    role: Role::Hub,
                    address: Some("h1:7000".into()),
                    cert_sha256: vec!["1".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
                ircu3_node::config::Member {
                    name: "x".into(),
                    id: IrcServerId(9),
                    role: Role::Service,
                    address: None,
                    cert_sha256: vec!["9".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
            ],
            links: vec![LinkSpec {
                a: "x".into(),
                b: "h1".into(),
            }],
        };
        let node = NodeConfig::with_defaults("x", IrcServerId(9), net);
        ServiceCore::new(node, Incarnation(1), now())
    }

    fn now() -> Time {
        Time {
            wall_ms: 1_000,
            mono_ns: 0,
        }
    }

    fn run(action: Action) -> Result<Dispatched, Undispatched> {
        let mut core = core();
        let queries = BoundedMap::new(8);
        let mut directed = BoundedMap::new(8);
        dispatch(&mut core, &queries, &mut directed, now(), action)
    }

    const S: SessionId = SessionId(7);

    #[test]
    fn a_gline_without_a_lifetime_lives_until_its_expiry() {
        assert_eq!(
            gline_op(S, "*@h".into(), "r".into(), 5_000, None, None),
            InjectOp::Gline {
                session: S,
                mask: "*@h".into(),
                reason: "r".into(),
                expire_ms: 5_000,
                lifetime_ms: 5_000,
                active: None,
            }
        );
    }

    #[test]
    fn a_gline_keeps_its_lifetime_and_active_state() {
        for active in [Some(true), Some(false), None] {
            assert_eq!(
                gline_op(S, "$Rbot".into(), "r".into(), 5_000, Some(9_000), active),
                InjectOp::Gline {
                    session: S,
                    mask: "$Rbot".into(),
                    reason: "r".into(),
                    expire_ms: 5_000,
                    lifetime_ms: 9_000,
                    active,
                }
            );
        }
    }

    #[test]
    fn a_jupe_is_an_active_jupe_set() {
        assert_eq!(
            jupe_op(S, "old.example".into(), "gone".into(), 5_000),
            InjectOp::Jupe {
                session: S,
                server: "old.example".into(),
                reason: "gone".into(),
                expire_ms: 5_000,
                active: true,
            }
        );
    }

    #[test]
    fn an_unjupe_deactivates_without_creating() {
        assert_eq!(
            unjupe_op(S, "old.example".into()),
            InjectOp::Jupe {
                session: S,
                server: "old.example".into(),
                reason: String::new(),
                expire_ms: 0,
                active: false,
            }
        );
    }

    fn pseudo(ip: Option<std::net::IpAddr>, account: Option<&str>) -> rustworld_mesh::PseudoSpec {
        rustworld_mesh::PseudoSpec {
            tls: true,
            session: S,
            nick: "Clone1".into(),
            ident: "c".into(),
            host: "h.example".into(),
            realname: "r".into(),
            umodes: "+ik".into(),
            ip,
            account: account.map(str::to_owned),
        }
    }

    fn introduce_fields(op: InjectOp) -> (String, Option<String>) {
        match op {
            InjectOp::Introduce { ip, account, .. } => (ip, account),
            other => panic!("not an introduce: {other:?}"),
        }
    }

    /// A pseudo-user is shown as a TLS user (`+z`) unless its spec opts out.
    #[test]
    fn an_introduce_carries_tls() {
        let modes = crate::mapping::parse_umodes("+ik").expect("valid modes");
        let tls = |spec: &rustworld_mesh::PseudoSpec| match introduce_op(spec, modes.clone()) {
            InjectOp::Introduce { tls, .. } => tls,
            other => panic!("not an introduce: {other:?}"),
        };
        let mut spec = pseudo(None, None);
        assert!(tls(&spec), "on by default");
        spec.tls = false;
        assert!(!tls(&spec), "a module may opt out");
    }

    #[test]
    fn an_introduce_carries_the_given_ip_and_account() {
        let modes = crate::mapping::parse_umodes("+ik").expect("valid modes");
        let v4: std::net::IpAddr = "192.0.2.9".parse().expect("an address");
        assert_eq!(
            introduce_fields(introduce_op(&pseudo(Some(v4), Some("acct")), modes.clone())),
            ("192.0.2.9".to_owned(), Some("acct".to_owned()))
        );
        let v6: std::net::IpAddr = "2001:db8::7".parse().expect("an address");
        assert_eq!(
            introduce_fields(introduce_op(&pseudo(Some(v6), None), modes.clone())),
            ("2001:db8::7".to_owned(), None)
        );
    }

    #[test]
    fn an_introduce_without_an_ip_uses_the_default() {
        let modes = crate::mapping::parse_umodes("+ik").expect("valid modes");
        assert_eq!(
            introduce_fields(introduce_op(&pseudo(None, None), modes)),
            ("127.0.0.1".to_owned(), None)
        );
    }

    #[test]
    fn an_invite_is_an_invite() {
        assert_eq!(
            invite_op(S, "#c".into(), SessionId(8)),
            InjectOp::Invite {
                session: S,
                channel: "#c".into(),
                target: SessionId(8),
            }
        );
    }

    /// Expiry, lifetime and reason are "not given" (0, 0, empty): an existing G-line keeps them and only its activity
    /// changes; for a mask with no G-line ircu3 adds nothing (a new G-line needs a reason and an expiry).
    #[test]
    fn a_gline_removal_deactivates_and_keeps_the_rest() {
        assert_eq!(
            gline_remove_op(S, "*@h".into()),
            InjectOp::Gline {
                session: S,
                mask: "*@h".into(),
                reason: String::new(),
                expire_ms: 0,
                lifetime_ms: 0,
                active: Some(false),
            }
        );
    }

    #[test]
    fn a_server_gline_without_a_lifetime_lives_until_its_expiry() {
        for active in [Some(true), Some(false), None] {
            assert_eq!(
                server_gline_act("*@h".into(), "r".into(), 5_000, None, active),
                ServiceAct::Gline {
                    mask: "*@h".into(),
                    reason: "r".into(),
                    expire_ms: 5_000,
                    lifetime_ms: 5_000,
                    active,
                }
            );
        }
        assert_eq!(
            server_gline_act("*@h".into(), "r".into(), 5_000, Some(9_000), None),
            ServiceAct::Gline {
                mask: "*@h".into(),
                reason: "r".into(),
                expire_ms: 5_000,
                lifetime_ms: 9_000,
                active: None,
            }
        );
    }

    /// As a pseudo-user's removal: only the activity is given.
    #[test]
    fn a_server_gline_removal_deactivates_and_keeps_the_rest() {
        assert_eq!(
            server_gline_remove_act("*@h".into()),
            ServiceAct::Gline {
                mask: "*@h".into(),
                reason: String::new(),
                expire_ms: 0,
                lifetime_ms: 0,
                active: Some(false),
            }
        );
    }

    #[test]
    fn server_jupes_set_and_deactivate() {
        assert_eq!(
            server_jupe_act("old.example".into(), "gone".into(), 5_000),
            ServiceAct::Jupe {
                server: "old.example".into(),
                reason: "gone".into(),
                expire_ms: 5_000,
                active: true,
            }
        );
        assert_eq!(
            server_unjupe_act("old.example".into()),
            ServiceAct::Jupe {
                server: "old.example".into(),
                reason: String::new(),
                expire_ms: 0,
                active: false,
            }
        );
    }

    #[test]
    fn user_opmodes_map_to_ircu3s() {
        assert_eq!(
            irc_user_opmode(UserOpMode::Oper { class: None }),
            (IrcUserOpMode::Oper, None)
        );
        assert_eq!(
            irc_user_opmode(UserOpMode::Oper {
                class: Some("admin".into())
            }),
            (IrcUserOpMode::Oper, Some("admin".into()))
        );
        assert_eq!(
            irc_user_opmode(UserOpMode::Deoper),
            (IrcUserOpMode::Deoper, None)
        );
        assert_eq!(
            irc_user_opmode(UserOpMode::HideHost),
            (IrcUserOpMode::HideHost, None)
        );
    }

    /// Every act on the grant's authority from a pseudo-user (`pseudo_act`) reaches ircu3 as the server's do.
    #[test]
    fn pseudo_acts_reach_ircu3() {
        let by = Source::PseudoAct(S);
        let cases = [
            Action::Mode {
                source: by.clone(),
                channel: "#c".into(),
                modes: "+m".into(),
                args: vec![],
            },
            Action::ClearMode {
                source: by.clone(),
                channel: "#c".into(),
                modes: "o".into(),
            },
            Action::Kick {
                source: by.clone(),
                channel: "#c".into(),
                target: S,
                reason: "r".into(),
            },
            Action::Kill {
                source: by.clone(),
                target: S,
                reason: "r".into(),
            },
            Action::Gline {
                source: by.clone(),
                mask: "*@h".into(),
                reason: "r".into(),
                expire_ms: 5_000,
                lifetime_ms: None,
                active: Some(true),
            },
            Action::Jupe {
                source: by.clone(),
                server: "old.example".into(),
                reason: "r".into(),
                expire_ms: 5_000,
            },
            Action::Invite {
                source: by.clone(),
                channel: "#c".into(),
                target: S,
            },
            Action::Topic {
                source: by,
                channel: "#c".into(),
                text: "t".into(),
            },
        ];
        for action in cases {
            assert!(
                matches!(run(action.clone()), Err(Undispatched::NotReady)),
                "{action:?}"
            );
        }
    }

    /// An invite from the server is refused before ircu3 (which refuses it too): an invite comes from a user.
    #[test]
    fn a_server_invite_is_refused() {
        let got = run(Action::Invite {
            source: Source::Server,
            channel: "#c".into(),
            target: S,
        });
        assert!(matches!(got, Err(Undispatched::Refused(r)) if r == SERVER_INVITE));
    }

    /// A silence from the server is refused before ircu3 (which has no server list either); one from a pseudo-user
    /// reaches ircu3 from either pseudo source.
    #[test]
    fn a_silence_is_a_pseudo_users() {
        let silence = |source| Action::Silence {
            source,
            changes: vec![SilenceChange::add("*!*@h")],
        };
        let got = run(silence(Source::Server));
        assert!(matches!(got, Err(Undispatched::Refused(r)) if r == SERVER_SILENCE));
        for source in [Source::Pseudo(S), Source::PseudoAct(S)] {
            assert!(matches!(
                run(silence(source.clone())),
                Err(Undispatched::NotReady)
            ));
        }
    }

    /// The pseudo-user's own `SILENCE`, unless ircu3 would drop an addition for the list's cap (25 entries): ircu3
    /// applies it without a refusal, so the adapter refuses it whole, naming the masks.
    #[test]
    fn a_silence_past_the_cap_is_refused_before_ircu3() {
        let mut builder =
            rustworld_mesh::testkit::StateBuilder::new().user(7, "X", "c", "h", "10.0.0.1");
        let state = builder.clone().build();
        let changes = vec![SilenceChange::add("*!*@new")];
        assert_eq!(
            silence_op(&state, S, &changes),
            Ok(InjectOp::Silence {
                session: S,
                changes: vec![ircu3_core::event::SilenceChange {
                    mask: "*!*@new".into(),
                    on: true
                }],
            })
        );
        builder = builder.silence(7, &(0..25).map(|i| format!("*!*@h{i}")).collect::<Vec<_>>());
        let full = builder.build();
        let why = silence_op(&full, S, &changes).expect_err("past the cap");
        assert!(
            why.contains("silence list full") && why.contains("*!*@new"),
            "{why}"
        );
        // A removal is never past the cap.
        assert!(silence_op(&full, S, &[SilenceChange::remove("*!*@h0")]).is_ok());
    }

    /// Every server-sourced act reaches ircu3: an unlinked core answers `NotReady`, never a local refusal.
    #[test]
    fn server_sourced_acts_reach_ircu3() {
        let server = Source::Server;
        let cases = [
            Action::Kill {
                source: server.clone(),
                target: S,
                reason: "r".into(),
            },
            Action::Gline {
                source: server.clone(),
                mask: "*@h".into(),
                reason: "r".into(),
                expire_ms: 5_000,
                lifetime_ms: None,
                active: Some(true),
            },
            Action::GlineRemove {
                source: server.clone(),
                mask: "*@h".into(),
            },
            Action::Kick {
                source: server.clone(),
                channel: "#c".into(),
                target: S,
                reason: "r".into(),
            },
            Action::Topic {
                source: server.clone(),
                channel: "#c".into(),
                text: "t".into(),
            },
            Action::Jupe {
                source: server.clone(),
                server: "old.example".into(),
                reason: "r".into(),
                expire_ms: 5_000,
            },
            Action::Unjupe {
                source: server.clone(),
                server: "old.example".into(),
            },
            Action::Message {
                source: server,
                target: MsgTarget::Channel("#c".into()),
                kind: rustworld_mesh::MsgKind::Notice,
                text: "t".into(),
            },
            Action::UserOpMode {
                target: S,
                mode: UserOpMode::Oper { class: None },
            },
            Action::UserOpMode {
                target: S,
                mode: UserOpMode::Deoper,
            },
            Action::UserOpMode {
                target: S,
                mode: UserOpMode::HideHost,
            },
        ];
        for action in cases {
            assert!(
                matches!(run(action.clone()), Err(Undispatched::NotReady)),
                "{action:?}"
            );
        }
    }
}
