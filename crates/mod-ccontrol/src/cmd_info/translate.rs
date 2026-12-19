//! TRANSLATE `<numeric>`: the user a P10 numeric (`YYXXX`) names, as GNUWorld's TRANSLATECommand.cc.
//!
//! A mesh user's numeric is its numnick (`State::numnicks`): its home server's P10 numeric (the member's, from the
//! network config's P10 border, or the virtual Hydra server's) and its client numeric there. A P10 user's is its own
//! (`State::p10`). Without a P10 border the mesh users have no server numeric, so no numeric names them.

use ircu3_core::numnick::NumnickHome;
use ircu3_core::p10::{ClientNumeric, ServerNumeric};
use rustworld_core::BoxFuture;
use rustworld_mesh::{SessionId, State};
use rustworld_util::text::sanitize;

use super::{server_name, user_mask};
use crate::commands::{CommandCtx, Reply};

/// The P10 base64 alphabet (ircu2 `numnicks.c`).
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789[]";

/// The value of the P10 base64 digits `s`, `None` if one is not a digit.
fn decode(s: &str) -> Option<u32> {
    s.bytes().try_fold(0u32, |acc, b| {
        let digit = ALPHABET.iter().position(|&a| a == b)?;
        Some(acc * 64 + u32::try_from(digit).ok()?)
    })
}

/// `n` in `digits` P10 base64 digits.
fn encode(n: u32, digits: u32) -> String {
    (0..digits)
        .rev()
        .map(|i| {
            let digit = (n >> (6 * i)) & 63;
            char::from(ALPHABET[usize::try_from(digit).unwrap_or(0)])
        })
        .collect()
}

/// The P10 numerics of user `session` in `state` as GNUWorld shows them: the user's (`YYXXX`) and its server's
/// (`YY`); `None` when the user has none (a mesh user while there is no P10 border).
pub(crate) fn numeric_of(state: &State, session: SessionId) -> Option<(String, String)> {
    let (server, client) = match state.p10.user(session) {
        Some(foreign) => (foreign.server, foreign.numeric),
        None => {
            let numnick = state.numnicks.get(session)?;
            let p10 = state.network.as_ref()?.p10.as_ref()?;
            let server = match numnick.home {
                NumnickHome::Hydra => p10.hydra_numeric()?,
                NumnickHome::Member(id) => p10.member_numeric(id)?,
            };
            (server, numnick.client)
        }
    };
    let yy = encode(u32::from(server.0), 2);
    Some((format!("{yy}{}", encode(client.0, 3)), yy))
}

/// The P10 numeric of network member `id` (`YY`) and its value, while the network has a P10 border.
pub(crate) fn member_numeric(state: &State, id: rustworld_mesh::ServerId) -> Option<(String, u16)> {
    let p10 = state.network.as_ref()?.p10.as_ref()?;
    let n = p10.member_numeric(id)?.0;
    Some((encode(u32::from(n), 2), n))
}

/// The session and server name of the user whose numeric is `numeric` (`YYXXX`) in `state`.
fn find(state: &State, numeric: &str) -> Option<(SessionId, String)> {
    if numeric.len() != 5 || !numeric.is_ascii() {
        return None;
    }
    let (yy, xxx) = numeric.split_at(2);
    let server = ServerNumeric(u16::try_from(decode(yy)?).ok()?);
    let client = ClientNumeric(decode(xxx)?);
    if let Some(session) = state.p10.session(server, client) {
        let name = state.p10.servers.get(&server)?.name.clone();
        return Some((session, name));
    }
    let network = state.network.as_ref()?;
    let p10 = network.p10.as_ref()?;
    if p10.hydra_numeric() == Some(server) {
        let session = state.numnicks.session(NumnickHome::Hydra, client)?;
        return Some((session, p10.hydra_name()));
    }
    let member = network
        .members
        .iter()
        .find(|m| p10.member_numeric(m.id) == Some(server))?;
    let session = state
        .numnicks
        .session(NumnickHome::Member(member.id), client)?;
    Some((session, server_name(state, member.id)))
}

/// The TRANSLATE reply for `args` over `state` (TRANSLATECommand.cc:40-70). The first line, when the user is found,
/// is the msgchan line to log.
pub(crate) fn translate_lines(state: &State, args: &[String]) -> (Option<String>, Reply) {
    let numeric = args.first().map_or("", String::as_str);
    let Some((session, server)) = find(state, numeric).filter(|(s, _)| state.users.contains_key(s))
    else {
        return (
            None,
            vec![format!("Unable to find numeric {}", sanitize(numeric))],
        );
    };
    let Some(user) = state.users.get(&session) else {
        return (None, Vec::new());
    };
    // GNUWorld adds the real host for a +x +r user; the state has no hidden hosts, so the host is the one shown.
    let line = format!(
        "{} is {} on server {}",
        sanitize(numeric),
        user_mask(user),
        sanitize(&server)
    );
    (Some(format!("TRANSLATE {}", args.join(" "))), vec![line])
}

/// TRANSLATE `<numeric>`.
pub(crate) fn translate_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    // TRANSLATECommand.cc:42-45: exactly one argument.
    let lines = if cx.args.len() != 1 {
        vec![cx.usage()]
    } else {
        let net = cx.ctx.net();
        let (log, lines) = translate_lines(net.state(), cx.args);
        if let Some(log) = log {
            cx.chan_log(&log);
        }
        lines
    };
    Box::pin(async move { lines })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ircu3_core::numnick::Numnicks;
    use ircu3_core::p10::P10Config;

    use super::super::test_support::{args, state};
    use super::*;

    #[test]
    fn decode_reads_p10_base64() {
        assert_eq!(decode("AA"), Some(0));
        assert_eq!(decode("AB"), Some(1));
        assert_eq!(decode("BA"), Some(64));
        assert_eq!(decode("]]"), Some(4095));
        assert_eq!(decode("A!"), None);
    }

    /// The fixture's state with a P10 border of numeric 10 (`AK`) and alice holding a numnick on the hub (member 1,
    /// numeric 11, `AL`).
    fn bordered() -> State {
        let mut s = state();
        let network = s.network.as_mut().unwrap();
        network.p10 = Some(Box::new(P10Config {
            name: "mesh.example.net".to_owned(),
            numeric: ServerNumeric(10),
            description: "mesh".to_owned(),
            gateway: "hub.example.net".to_owned(),
            oper_class: "oper".to_owned(),
            uworld: Vec::new(),
            servers: Vec::new(),
            uplinks: Vec::new(),
            network_features: false,
            network_time: false,
        }));
        s.numnicks = Numnicks::default();
        s.numnicks.sync(
            SessionId(1),
            NumnickHome::Member(rustworld_mesh::ServerId(1)),
        );
        s
    }

    /// TRANSLATECommand.cc:47-50 and 65-66: the user's nick!user@host and server; the msgchan line `TRANSLATE %s`.
    #[test]
    fn translate_names_the_user_of_a_numeric() {
        let state = bordered();
        let numeric = alices_numeric(&state);
        let (log, lines) = translate_lines(&state, &args(&numeric));
        assert_eq!(
            lines,
            [format!(
                "{numeric} is alice!al@a.example on server hub.example.net"
            )]
        );
        assert_eq!(log, Some(format!("TRANSLATE {numeric}")));
    }

    /// alice's numeric: `AL` and her client numeric in three P10 base64 digits.
    fn alices_numeric(state: &State) -> String {
        let client = state.numnicks.get(SessionId(1)).unwrap().client.0;
        let (numeric, server) = numeric_of(state, SessionId(1)).unwrap();
        assert_eq!(server, "AL");
        assert_eq!(numeric, format!("AL{}", encode(client, 3)));
        assert_eq!(decode(&numeric[2..]), Some(client));
        numeric
    }

    /// TRANSLATECommand.cc:47-49: `Unable to find numeric %s`, nothing logged.
    #[test]
    fn translate_of_an_unknown_numeric() {
        let border = bordered();
        let alice = alices_numeric(&border);
        let other_server = format!("AM{}", &alice[2..]);
        for numeric in [other_server.as_str(), "ALAA", "x", "AL!AF"] {
            let (log, lines) = translate_lines(&border, &args(numeric));
            assert_eq!(lines, [format!("Unable to find numeric {numeric}")]);
            assert_eq!(log, None);
        }
        // No P10 border: no mesh user has a server numeric.
        let (_, lines) = translate_lines(&state(), &args(&alice));
        assert_eq!(lines, [format!("Unable to find numeric {alice}")]);
    }
}
