//! GNUWorld's answers to a CTCP (`cservice::OnCTCP`, cservice.cc 1266-1301).

/// GNUWorld's VERSION answer (cservice.cc 1280-1282), with RustWorld's version where GNUWorld has its build time.
pub fn version() -> String {
    format!(
        "Undernet P10 Channel Services II [RustWorld {}] Release 2.0.0B1",
        env!("CARGO_PKG_VERSION")
    )
}

/// `xClient::ctcpText` (src/client.cc 268-276): `\1<ctcp>[ <text>]\1`.
fn ctcp_text(ctcp: &str, text: &str) -> String {
    if text.is_empty() {
        format!("\u{1}{ctcp}\u{1}")
    } else {
        format!("\u{1}{ctcp} {text}\u{1}")
    }
}

/// The answer of GNUWorld's `OnCTCP` (cservice.cc 1266-1301) to the CTCP PRIVMSG `text`, or `None` for none. The CTCP
/// and its message are cut as `msg_P` cuts them (libircu/msg_P.cc 240-265): the first piece between `\1`s, the third
/// on.
pub fn ctcp_reply(text: &str) -> Option<String> {
    let pieces: Vec<&str> = text.split('\u{1}').filter(|p| !p.is_empty()).collect();
    let ctcp = *pieces.first()?;
    let message = pieces
        .get(2..)
        .map_or_else(String::new, |p| p.join("\u{1}"));
    let command = ctcp
        .split(' ')
        .find(|w| !w.is_empty())?
        .to_ascii_uppercase();
    let answer = |t: &str| Some(ctcp_text(ctcp, t));
    match command.as_str() {
        "PING" | "ECHO" => answer(&message),
        "GENDER" => answer("Tried to be a man again - there was a slip - now I'm an IT"),
        "VERSION" => answer(&version()),
        "PROBLEM?" => answer("Blame Bleep!"),
        "PUSHER" => answer("Pak, Chooie, Unf."),
        "SOUND" => answer("I'm deaf, remember?"),
        "DCC" => answer("REJECT"),
        "FLOOD" => None,
        "PAGE" => answer("I'm always here, no need to page"),
        "USERINFO" => answer("I'm a user, not an abuser"),
        "TIME" => answer("Time you got a watch?"),
        _ => Some(ctcp_text("ERRMSG", ctcp)),
    }
}
