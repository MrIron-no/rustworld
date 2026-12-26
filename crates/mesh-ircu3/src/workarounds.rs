//! Places where RustWorld compensates for features `ircu3-service` does not offer yet.
//!
//! Each workaround sits behind one narrow function, so it can be replaced when ircu3 gains the feature. The gaps are
//! described in `docs/ircu3-interface-contract.md` ("Current limitations of `ircu3-service`").
//!
//! | Function | What ircu3 lacks | What replaces the workaround |
//! |---|---|---|
//! | [`sender_identity`] | `Event::Message` carries no sender nick or account | sender fields on `Event::Message` |
//! | [`link_watch`] | no event when the last hub link drops or comes back | link up/down events |
//! | [`ready_check`] | no notice when a linked member never becomes ready (no grant in the applied config) | a "not a service member" event |
//! | [`introduce`] | `introduce` picks its own session and drops the `RequestId`; no refusal for a nick in use | `introduce_as`, a nick-collision refusal |

use ircu3_service::ServiceCore;
use ircu3_service::types::{InjectOp, RequestId, SessionId, Time};
use rustworld_mesh::PseudoSpec;

use crate::dispatch::Undispatched;
use crate::mapping::{ParsedUmodes, parse_umodes};

/// What a message's sender is, as far as the adapter can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SenderIdentity {
    pub nick: String,
    pub account: Option<String>,
}

/// The sender of an `Event::Message`. ircu3 reports only the sender's session, so nick and account are read from
/// ircu3's live state (the state the core gets in the `Live` sent ahead of the message). `None` if
/// the user is gone: the caller drops the message. Races with a nick or account change between sending and delivery.
pub(crate) fn sender_identity(core: &ServiceCore, session: SessionId) -> Option<SenderIdentity> {
    core.state().users.get(&session).map(|u| SenderIdentity {
        nick: u.nick.clone(),
        account: u.account.clone(),
    })
}

/// What [`link_watch`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkChange {
    /// Nothing to report.
    None,
    /// The member was linked and no hub link remains: send `Lost`.
    Lost,
    /// The member was not linked, has a hub link again and can act: send `Linked` and a `Snapshot`.
    Relinked,
}

/// Detects link loss and recovery. ircu3 emits no event when the last hub link drops, so this is polled on the
/// adapter's 1 s tick. `up` = `Linked` was sent and no `Lost` since; `seen_ready` = ircu3 sent
/// `Event::Ready` at least once (before that, `Event::Ready` itself links).
pub(crate) fn link_watch(core: &ServiceCore, up: bool, seen_ready: bool) -> LinkChange {
    let linked = !core.linked_peers().is_empty();
    if up && !linked {
        LinkChange::Lost
    } else if !up && seen_ready && linked && core.is_ready() {
        LinkChange::Relinked
    } else {
        LinkChange::None
    }
}

/// How long after the first hub link [`ready_check`] waits for `Event::Ready`.
pub(crate) const READY_WAIT_NS: u64 = 30_000_000_000;

/// The warning of [`ready_check`].
pub(crate) const NO_READY_YET: &str =
    "no Ready yet: check that the signed network config grants this member a [[service]] entry";

/// State of [`ready_check`].
#[derive(Debug, Default)]
pub(crate) struct ReadyCheck {
    first_link_ns: Option<u64>,
    warned: bool,
}

/// A linked member becomes ready once its node is ready and the applied signed config makes it a service member
/// (no particular rules version is required). A member without a `[[service]]` grant in that
/// config never becomes ready, and ircu3 says nothing. Warns once if `Event::Ready` has not come [`READY_WAIT_NS`]
/// after the first hub link.
pub(crate) fn ready_check(
    st: &mut ReadyCheck,
    core: &ServiceCore,
    now: Time,
    seen_ready: bool,
) -> Option<&'static str> {
    if seen_ready || st.warned {
        return None;
    }
    if st.first_link_ns.is_none() && !core.linked_peers().is_empty() {
        st.first_link_ns = Some(now.mono_ns);
    }
    let since = st.first_link_ns?;
    if now.mono_ns.saturating_sub(since) >= READY_WAIT_NS {
        st.warned = true;
        return Some(NO_READY_YET);
    }
    None
}

/// How long a member may go without any hub link before [`link_check`] warns, and how often it warns again.
pub(crate) const LINK_WAIT_NS: u64 = 30_000_000_000;
/// See [`LINK_WAIT_NS`].
pub(crate) const LINK_REWARN_NS: u64 = 300_000_000_000;

/// State of [`link_check`].
#[derive(Debug, Default)]
pub(crate) struct LinkCheck {
    unlinked_since_ns: Option<u64>,
    warned_ns: Option<u64>,
}

/// A service member dials only the hubs the network config links it to (`[[link]]`) that have an address (in the
/// config, a `[[member.peer]]`, or a seed that verified as that hub); with none it dials nobody, and with failing
/// dials ircu3 logs only at debug. Either way nothing says the member is not linked. Warns once the member has had no
/// hub link for [`LINK_WAIT_NS`], then every [`LINK_REWARN_NS`] while it still has none, naming the hubs it dials or
/// saying that it has none to dial. A link resets it.
pub(crate) fn link_check(st: &mut LinkCheck, core: &ServiceCore, now: Time) -> Option<String> {
    if !core.linked_peers().is_empty() {
        *st = LinkCheck::default();
        return None;
    }
    let since = *st.unlinked_since_ns.get_or_insert(now.mono_ns);
    if now.mono_ns.saturating_sub(since) < LINK_WAIT_NS {
        return None;
    }
    if st
        .warned_ns
        .is_some_and(|w| now.mono_ns.saturating_sub(w) < LINK_REWARN_NS)
    {
        return None;
    }
    st.warned_ns = Some(now.mono_ns);
    let secs = now.mono_ns.saturating_sub(since) / 1_000_000_000;
    let dial = core.dial_peers();
    Some(if dial.is_empty() {
        format!(
            "no hub link for {secs} s, and no hub to dial: the network config links this member (`[[link]]`) to no \
             hub that has an address there, a [[member.peer]] or a verified seed"
        )
    } else {
        let hubs: Vec<String> = dial
            .iter()
            .map(|(m, a)| format!("{} at {a}", m.name))
            .collect();
        format!(
            "no hub link for {secs} s; dialling {}. Log `ircu3_service` at debug to see why the dials fail \
             (TLS pin, address, firewall)",
            hubs.join(", ")
        )
    })
}

/// Introduces `spec` with the session the core chose (`MeshCommand::NewSession`) through
/// `submit(InjectOp::Introduce)`. ircu3's own `introduce` picks the session itself and drops the `RequestId`, so its
/// outcome could not be correlated. The spec's ip (default `127.0.0.1`, as `introduce` fills it), account and `tls`
/// (`+z`; `true` unless a module opted out, as ircu3's `PseudoUser::new`) are passed on.
///
/// - `+o` is `UserModes::pseudo_oper`: every server shows the pseudo-user as an operator, with no operator grant and no
///   privilege. ircu3 refuses the introduction unless the grant's `umodes` lists `o`.
/// - A nick in use is refused here with a reason containing "nick" (the core fails the module with that reason): ircu3 does not
///   refuse it, apply would resolve it as an ircu2 nick collision (a kill of one user, or both on the same second).
/// - Race: the pre-check is best-effort. It sees only the live state, so two introductions of one nick in flight
///   at once, or a remote user taking the nick in the same beacon, both pass it and the collision kills one or both.
pub(crate) fn introduce(
    core: &mut ServiceCore,
    now: Time,
    spec: &PseudoSpec,
) -> Result<RequestId, Undispatched> {
    let modes = parse_umodes(&spec.umodes)?;
    if core.find_user(&spec.nick).is_some() {
        return Err(Undispatched::Refused(format!(
            "nick {} is in use",
            spec.nick
        )));
    }
    core.submit(now, introduce_op(spec, modes))
        .map_err(Into::into)
}

/// The `InjectOp::Introduce` for `spec` with its parsed user modes: the spec's ip (else
/// [`rustworld_mesh::DEFAULT_PSEUDO_IP`], [`PseudoSpec::ip_text`]), account and TLS.
pub(crate) fn introduce_op(spec: &PseudoSpec, modes: ParsedUmodes) -> InjectOp {
    InjectOp::Introduce {
        session: spec.session,
        nick: spec.nick.clone(),
        ident: spec.ident.clone(),
        host: spec.host.clone(),
        ip: spec.ip_text(),
        realname: spec.realname.clone(),
        account: spec.account.clone(),
        umodes: modes.umodes,
        tls: spec.tls,
        invisible: modes.invisible,
        hydra: None,
        account_id: 0,
        account_flags: 0,
        // ircu3 refuses a fingerprint from a service member: a pseudo-user has no client certificate.
        tls_fingerprint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Ready` needs no particular rules version, so the warning points at the service grant.
    #[test]
    fn the_ready_warning_names_the_grant() {
        assert!(
            !NO_READY_YET.contains("allow_unreleased_rules"),
            "{NO_READY_YET}"
        );
        assert!(NO_READY_YET.contains("[[service]]"), "{NO_READY_YET}");
    }
}
