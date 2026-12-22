//! CTCP to the pseudo-user, as GNUWorld's `dronescan::OnCTCP` (`dronescan.cc` 425-446) answers it: any client, IRC
//! operator or not, gets a NOTICE from the pseudo-user (`xClient::DoCTCP`, a NOTICE of `\1<ctcp> <text>\1`):
//!
//! - `DCC …`: the request with ` REJECT` added;
//! - `PING …`: the request echoed;
//! - `VERSION`: `VERSION RustWorld DroneScan <version>` (GNUWorld's `GNUWorld DroneScan v0.0.9.2`; user decision).
//!
//! As in GNUWorld's `msg_P`, the CTCP is the text between the first two `\1`s, and the command its first word in any
//! case; anything else gets no answer.

use rustworld_core::Ctx;
use rustworld_mesh::{InboundMessage, InboundTarget, MsgTarget, Source};

/// The VERSION reply's text.
pub fn version() -> String {
    format!("RustWorld DroneScan {}", env!("CARGO_PKG_VERSION"))
}

/// The CTCP reply to a PRIVMSG whose text is `text` (beginning with `\1`), or `None` for no answer.
pub fn reply(text: &str) -> Option<String> {
    // msg_P.cc 245-260: the text cut at every \1, empty pieces dropped; the first is the CTCP, the third on its text.
    let pieces: Vec<&str> = text.split('\u{1}').filter(|p| !p.is_empty()).collect();
    let ctcp = *pieces.first()?;
    let message = pieces
        .get(2..)
        .map_or_else(String::new, |p| p.join("\u{1}"));
    let command = ctcp
        .split(' ')
        .find(|w| !w.is_empty())?
        .to_ascii_uppercase();
    let answer = match command.as_str() {
        "DCC" => "REJECT".to_owned(),
        "PING" => message,
        "VERSION" => version(),
        _ => return None,
    };
    // client.cc 268-276, ctcpText: the text is added after a space only when there is one.
    Some(if answer.is_empty() {
        format!("\u{1}{ctcp}\u{1}")
    } else {
        format!("\u{1}{ctcp} {answer}\u{1}")
    })
}

/// Answers the CTCP `msg` to the pseudo-user, if it gets an answer.
pub fn answer(ctx: &Ctx, msg: &InboundMessage) {
    let Some(text) = reply(&msg.text) else {
        return;
    };
    let source = match &msg.target {
        InboundTarget::Pseudo(s) if !msg.secure => Source::Pseudo(*s),
        _ => Source::Server,
    };
    if let Err(e) = ctx.notice(source, MsgTarget::User(msg.from), &text) {
        let text = format!("CTCP reply to {} failed: {e}", msg.from_nick);
        crate::console::log_only(ctx, tracing::Level::WARN, &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// dronescan.cc 437-443 with client.cc 268-276: DCC gets REJECT appended, PING is echoed, VERSION names the
    /// module; the command in any case.
    #[test]
    fn ctcp_replies_are_gnuworlds() {
        assert_eq!(
            reply("\u{1}DCC CHAT chat 3232235777 5000\u{1}").as_deref(),
            Some("\u{1}DCC CHAT chat 3232235777 5000 REJECT\u{1}")
        );
        assert_eq!(
            reply("\u{1}PING 1700000000 123\u{1}").as_deref(),
            Some("\u{1}PING 1700000000 123\u{1}")
        );
        assert_eq!(
            reply("\u{1}version\u{1}"),
            Some(format!(
                "\u{1}version RustWorld DroneScan {}\u{1}",
                env!("CARGO_PKG_VERSION")
            ))
        );
        // No closing \1: the rest is the CTCP.
        assert_eq!(reply("\u{1}PING 5").as_deref(), Some("\u{1}PING 5\u{1}"));
    }

    /// Other CTCPs and empty ones get nothing (dronescan.cc 431-432).
    #[test]
    fn other_ctcps_get_nothing() {
        for text in [
            "\u{1}TIME\u{1}",
            "\u{1}\u{1}",
            "\u{1}",
            "\u{1}   \u{1}",
            "\u{1}ACTION waves\u{1}",
        ] {
            assert_eq!(reply(text), None, "{text:?}");
        }
    }
}
