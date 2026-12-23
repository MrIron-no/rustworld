//! Pure translations between RustWorld's mesh types and ircu3's: mode strings, user modes, message kinds and
//! stealth names. No `ServiceCore` here; the stateful parts live in `member.rs` and `workarounds.rs`.

use ircu3_core::event::ChanFlag;
use ircu3_service::types::{ModeChange, SessionId, UserModes};
use rustworld_mesh::MsgKind;
use rustworld_mesh::modes::{self, ModeItem};

/// ircu3's message kind for a RustWorld one.
pub(crate) fn irc_kind(kind: &MsgKind) -> ircu3_service::types::MsgKind {
    match kind {
        MsgKind::Privmsg => ircu3_service::types::MsgKind::Privmsg,
        MsgKind::Notice => ircu3_service::types::MsgKind::Notice,
        MsgKind::Wallchops => ircu3_service::types::MsgKind::Wallchops,
    }
}

/// RustWorld's message kind for an ircu3 one; `None` for the kinds RustWorld has no `MsgKind` for (`TAGMSG`,
/// `WALLCHOPS`, `WALLVOICES`, `WALLOPS`, `WALLUSERS`).
pub(crate) fn inbound_kind(kind: ircu3_service::types::MsgKind) -> Option<MsgKind> {
    match kind {
        ircu3_service::types::MsgKind::Privmsg => Some(MsgKind::Privmsg),
        ircu3_service::types::MsgKind::Notice => Some(MsgKind::Notice),
        _ => None,
    }
}

/// The stealth name of a `name@server` target as the sender wrote it: the part before the `@` and before any
/// `%host`, case kept.
pub(crate) fn stealth_name(name: &str) -> String {
    let before_at = name.split('@').next().unwrap_or(name);
    before_at.split('%').next().unwrap_or(before_at).to_string()
}

/// A pseudo-user's user modes, parsed from a `PseudoSpec.umodes` string such as `"+ik"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedUmodes {
    /// The replicated modes beyond `+i`; `+o` is `pseudo_oper`, ircu3's shown operator mode of a pseudo-user.
    pub umodes: UserModes,
    /// `+i`.
    pub invisible: bool,
}

/// Parses `"+ik"`-style user modes. Only additions make sense on an introduction; a `-` switches the letters after it
/// off again. `+z` (TLS) and unknown letters are refused.
pub(crate) fn parse_umodes(text: &str) -> Result<ParsedUmodes, String> {
    let mut out = ParsedUmodes::default();
    let mut on = true;
    for c in text.chars() {
        match c {
            '+' => on = true,
            '-' => on = false,
            'i' => out.invisible = on,
            'o' => out.umodes.pseudo_oper = on,
            'w' => out.umodes.wallops = on,
            'd' => out.umodes.deaf = on,
            'k' => out.umodes.chserv = on,
            'g' => out.umodes.debug = on,
            'R' => out.umodes.block_unauth = on,
            'x' => out.umodes.hidden_host = on,
            'I' => out.umodes.hide_idle = on,
            'c' => out.umodes.common_chans = on,
            ' ' => {}
            other => return Err(format!("unsupported user mode {other:?}")),
        }
    }
    Ok(out)
}

/// The boolean channel mode of a letter.
fn chan_flag(c: char) -> Option<ChanFlag> {
    Some(match c {
        'i' => ChanFlag::InviteOnly,
        'm' => ChanFlag::Moderated,
        'n' => ChanFlag::NoExternal,
        't' => ChanFlag::TopicOps,
        's' => ChanFlag::Secret,
        'p' => ChanFlag::Private,
        'r' => ChanFlag::RegOnly,
        'D' => ChanFlag::DelJoins,
        'R' => ChanFlag::Registered,
        'c' => ChanFlag::NoColour,
        'C' => ChanFlag::NoCtcp,
        'u' => ChanFlag::NoPartMsgs,
        'M' => ChanFlag::ModerateNoReg,
        'Z' => ChanFlag::TlsOnly,
        _ => return None,
    })
}

/// Parses a channel mode string and its arguments (`"+o-v"`, `["nick1", "nick2"]`) into ircu3 `ModeChange`s.
///
/// ircu3 does not export its mode-string parser (`parse_modes` is crate-private). The grammar (which letters exist,
/// which take an argument) is RustWorld's shared [`rustworld_mesh::modes::parse_channel_modes`]; this maps its items
/// to ircu3's changes. `resolve` turns a nick into a session. Every error (unknown letter, missing argument, unknown
/// nick, a bad limit, arguments left over) refuses the whole change, so nothing half-parsed is ever submitted.
pub(crate) fn parse_channel_modes(
    modes: &str,
    args: &[String],
    resolve: impl Fn(&str) -> Option<SessionId>,
) -> Result<Vec<ModeChange>, String> {
    let mut out = Vec::new();
    for ModeItem { on, letter, arg } in modes::parse_channel_modes(modes, args)? {
        // The grammar gives `o v b e` and an added `k` or `l` their argument.
        let arg = || {
            arg.clone()
                .ok_or_else(|| format!("mode {letter} needs an argument"))
        };
        out.push(match letter {
            'o' | 'v' => {
                let nick = arg()?;
                let target = resolve(&nick).ok_or_else(|| format!("no such nick {nick}"))?;
                if letter == 'o' {
                    ModeChange::Op { target, on }
                } else {
                    ModeChange::Voice { target, on }
                }
            }
            'b' => ModeChange::Ban { mask: arg()?, on },
            'e' => ModeChange::Except { mask: arg()?, on },
            'k' if on => ModeChange::Key(Some(arg()?)),
            'k' => ModeChange::Key(None),
            'l' if on => {
                let text = arg()?;
                let limit = text
                    .parse::<u32>()
                    .map_err(|_| format!("bad channel limit {text:?}"))?;
                ModeChange::Limit(Some(limit))
            }
            'l' => ModeChange::Limit(None),
            other => match chan_flag(other) {
                Some(flag) => ModeChange::Flag { flag, on },
                None => return Err(format!("unknown channel mode {other:?}")),
            },
        });
    }
    Ok(out)
}

/// The channel modes a burst join adds, from a mode string and its arguments (`"+nstk"`, `["key"]`): `+` and the
/// channel's flags, `k` with a key and `l` with a limit. A `-`, `o v b e` (status and lists, which a burst join does
/// not carry this way) or any other error refuses the whole string.
pub(crate) fn burst_modes(
    modes: &str,
    args: &[String],
) -> Result<ircu3_core::state::ChannelModes, String> {
    let mut out = ircu3_core::state::ChannelModes::default();
    for ModeItem { on, letter, arg } in modes::parse_channel_modes(modes, args)? {
        if !on {
            return Err(format!("a burst join only adds modes: -{letter}"));
        }
        match letter {
            'k' => out.key = Some(arg.ok_or("mode k needs an argument")?),
            'l' => {
                let text = arg.ok_or("mode l needs an argument")?;
                out.limit = Some(
                    text.parse::<u32>()
                        .map_err(|_| format!("bad channel limit {text:?}"))?,
                );
            }
            'i' => out.invite_only = true,
            'm' => out.moderated = true,
            'n' => out.no_external = true,
            't' => out.topic_ops = true,
            's' => out.secret = true,
            'p' => out.private = true,
            'r' => out.reg_only = true,
            'D' => out.del_joins = true,
            'R' => out.registered = true,
            'c' => out.no_colour = true,
            'C' => out.no_ctcp = true,
            'u' => out.no_part_msgs = true,
            'M' => out.moderate_noreg = true,
            'Z' => out.tls_only = true,
            other => return Err(format!("a burst join cannot set mode {other}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn resolve(nick: &str) -> Option<SessionId> {
        match nick {
            "alice" => Some(SessionId(1)),
            "bob" => Some(SessionId(2)),
            _ => None,
        }
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn burst_modes_add_flags_key_and_limit_and_refuse_the_rest() {
        let m = burst_modes("+nstkl", &args(&["sekrit", "12"])).unwrap();
        assert!(m.no_external && m.secret && m.topic_ops && !m.invite_only);
        assert_eq!((m.key.as_deref(), m.limit), (Some("sekrit"), Some(12)));
        assert_eq!(burst_modes("", &[]).unwrap(), Default::default());
        assert!(burst_modes("-n", &[]).is_err());
        assert!(burst_modes("+o", &args(&["alice"])).is_err());
        assert!(burst_modes("+b", &args(&["*!*@h"])).is_err());
        assert!(burst_modes("+l", &args(&["many"])).is_err());
        assert!(burst_modes("+k", &[]).is_err());
    }

    #[test]
    fn channel_modes_with_arguments() {
        let changes = parse_channel_modes(
            "+o-v+b+k+l-ntR",
            &args(&["alice", "bob", "*!*@h", "key", "10"]),
            resolve,
        )
        .unwrap();
        assert_eq!(
            changes,
            vec![
                ModeChange::Op {
                    target: SessionId(1),
                    on: true
                },
                ModeChange::Voice {
                    target: SessionId(2),
                    on: false
                },
                ModeChange::Ban {
                    mask: "*!*@h".into(),
                    on: true
                },
                ModeChange::Key(Some("key".into())),
                ModeChange::Limit(Some(10)),
                ModeChange::Flag {
                    flag: ChanFlag::NoExternal,
                    on: false
                },
                ModeChange::Flag {
                    flag: ChanFlag::TopicOps,
                    on: false
                },
                ModeChange::Flag {
                    flag: ChanFlag::Registered,
                    on: false
                },
            ]
        );
    }

    #[test]
    fn channel_mode_removals_without_arguments() {
        assert_eq!(
            parse_channel_modes("-lk", &[], resolve).unwrap(),
            vec![ModeChange::Limit(None), ModeChange::Key(None)]
        );
        assert_eq!(
            parse_channel_modes("-k", &args(&["old"]), resolve).unwrap(),
            vec![ModeChange::Key(None)]
        );
    }

    #[test]
    fn channel_mode_errors() {
        assert_eq!(
            parse_channel_modes("+o", &[], resolve).unwrap_err(),
            "mode o needs an argument"
        );
        assert_eq!(
            parse_channel_modes("+o", &args(&["carol"]), resolve).unwrap_err(),
            "no such nick carol"
        );
        assert_eq!(
            parse_channel_modes("+q", &[], resolve).unwrap_err(),
            "unknown channel mode 'q'"
        );
        assert_eq!(
            parse_channel_modes("+l", &args(&["x"]), resolve).unwrap_err(),
            "bad channel limit \"x\""
        );
        assert_eq!(
            parse_channel_modes("+m", &args(&["x"]), resolve).unwrap_err(),
            "too many mode arguments"
        );
    }

    #[test]
    fn umodes() {
        let p = parse_umodes("+ik").unwrap();
        assert!(p.invisible && p.umodes.chserv && !p.umodes.pseudo_oper);
        assert_eq!(
            p.umodes,
            UserModes {
                chserv: true,
                ..UserModes::default()
            }
        );
        let p = parse_umodes("+owdgRxIc").unwrap();
        assert!(p.umodes.pseudo_oper && !p.invisible);
        assert!(p.umodes.wallops && p.umodes.deaf && p.umodes.debug && p.umodes.block_unauth);
        assert!(p.umodes.hidden_host && p.umodes.hide_idle && p.umodes.common_chans);
        assert_eq!(parse_umodes("").unwrap(), ParsedUmodes::default());
        assert!(parse_umodes("+z").is_err());
        assert!(parse_umodes("+Q").is_err());
        assert!(!parse_umodes("+o-o").unwrap().umodes.pseudo_oper);
    }

    #[test]
    fn stealth_names() {
        assert_eq!(stealth_name("Debug@x.testnet"), "Debug");
        assert_eq!(stealth_name("debug%host@x.testnet"), "debug");
        assert_eq!(stealth_name("plain"), "plain");
    }

    #[test]
    fn kinds() {
        assert_eq!(
            inbound_kind(ircu3_service::types::MsgKind::Notice),
            Some(MsgKind::Notice)
        );
        assert_eq!(inbound_kind(ircu3_service::types::MsgKind::Wallops), None);
        assert_eq!(
            irc_kind(&MsgKind::Privmsg),
            ircu3_service::types::MsgKind::Privmsg
        );
        assert_eq!(
            irc_kind(&MsgKind::Wallchops),
            ircu3_service::types::MsgKind::Wallchops
        );
        // Inbound, a WALLCHOPS stays dropped.
        assert_eq!(inbound_kind(ircu3_service::types::MsgKind::Wallchops), None);
    }
}
