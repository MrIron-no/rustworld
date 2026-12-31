//! The cutting of lines: GNUWorld's `sendText` cut of a notice, `StringTokenizer`'s words of a command and the
//! command log's text.

use super::SECURE_ONLY;

/// GNUWorld's `sendText` cut of `text` (src/server.cc 2296-2318): one piece per line, a line longer than `room` bytes
/// broken at its last space in the second half of what fits, else at `room`, the spaces after a break dropped; empty
/// lines are not sent.
pub fn notice_lines(text: &str, room: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.split(['\r', '\n']) {
        let mut line = line;
        while !line.is_empty() {
            let mut take = line.len().min(room);
            while !line.is_char_boundary(take) {
                take -= 1;
            }
            if take < line.len()
                && let Some(space) = line[..take].rfind(' ')
                && space > take / 2
            {
                take = space;
            }
            if take == 0 {
                take = line.chars().next().map_or(line.len(), char::len_utf8);
            }
            out.push(line[..take].to_owned());
            line = line[take..].trim_start_matches(' ');
        }
    }
    out
}

/// The words of `line` as GNUWorld's `StringTokenizer` gives them (libgnuworld/StringTokenizer.cc 71-170): split on
/// spaces, empty words dropped.
pub fn words(line: &str) -> Vec<&str> {
    line.split(' ').filter(|w| !w.is_empty()).collect()
}

/// The arguments of command `name` run with the line's `words` (the words after the command) as the logs show them:
/// SET TOTP CONFIRM's token (`SET TOTP CONFIRM <token> [-force]`, TOTP and CONFIRM in any case), a live one-time
/// password, is `***`; every other word is as typed.
pub fn redacted_args<'a>(name: &str, words: &[&'a str]) -> Vec<&'a str> {
    let mut args: Vec<&str> = words.iter().skip(1).copied().collect();
    if name == "SET"
        && args.len() > 2
        && args[0].eq_ignore_ascii_case("TOTP")
        && args[1].eq_ignore_ascii_case("CONFIRM")
    {
        args[2] = "***";
    }
    args
}

/// The command log record's text (cservice.cc 883-904) of command `name` run with the line's `words` by the client
/// shown as `nick_user_host`, whose network account is `account` (its name and id), if any:
/// `<COMMAND> [<arguments>] by <nick!ident@host>[ (user <account>, ID <id>)]`. The arguments are the words after the
/// command joined by one space (`assemble(1)`, [`redacted_args`]), left out for LOGIN, NEWPASS and SUSPENDME
/// ([`SECURE_ONLY`]), whose lines hold a password. GNUWorld's record carries them as fields (`command_line`, `user_id`, `user_name`, `client`);
/// the core's module log takes a text (P7).
pub fn command_log_text(
    name: &str,
    words: &[&str],
    nick_user_host: &str,
    account: Option<(&str, u64)>,
) -> String {
    let mut text = name.to_owned();
    if !SECURE_ONLY.contains(&name) {
        for word in redacted_args(name, words) {
            text.push(' ');
            text.push_str(word);
        }
    }
    text.push_str(" by ");
    text.push_str(nick_user_host);
    if let Some((account, id)) = account {
        text.push_str(&format!(" (user {account}, ID {id})"));
    }
    text
}
