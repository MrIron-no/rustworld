//! IRC name rules: which nicks, idents, hostnames and channel names the network accepts, and RFC 1459
//! case-insensitive comparison.

use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::state::{ChannelModes, UserModes};

use crate::mask::{HOST_MAX, USER_MAX};
use crate::text::sanitize;

/// The longest nick, in characters (ircu2's `NICKLEN` at its largest).
pub const NICK_MAX: usize = 15;

/// The longest channel name, in bytes (ircu2's `CHANNELLEN`).
const CHANNEL_MAX: usize = 200;

/// Whether `nick` is a nick ircu2 accepts: 1 to [`NICK_MAX`] characters, the first a letter or one of
/// ``[]\`^{}|_``, the rest also digits and `-`.
pub fn valid_nick(nick: &str) -> bool {
    let special = |c: char| "[]\\`^{}|_".contains(c);
    let mut chars = nick.chars();
    nick.len() <= NICK_MAX
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || special(c))
        && chars.all(|c| c.is_ascii_alphanumeric() || special(c) || c == '-')
}

/// Whether `ident` is a usable ident (the user part of `nick!user@host`): non-empty printable ASCII other than `@`
/// and `!`, not starting with `:`, at most [`USER_MAX`] characters.
pub fn valid_ident(ident: &str) -> bool {
    word_ok(ident, USER_MAX)
}

/// Whether `host` is a usable hostname for a user the service introduces: the same characters as [`valid_ident`],
/// at most [`HOST_MAX`] characters.
pub fn valid_host(host: &str) -> bool {
    word_ok(host, HOST_MAX)
}

/// The longest services account name accepted by [`valid_account`].
pub const ACCOUNT_MAX: usize = 64;

/// Whether `account` is a plausible services account name: 1 to [`ACCOUNT_MAX`] ASCII letters, digits and
/// ``-_.[]\`^{}|``, the characters ircu3 allows in account names. That leaves out wildcards, `@`, `!`, `#`, `&`,
/// `:` and the like, so a stored account can never read as a mask, a channel or a trailing parameter, and stored
/// names stay independent of a database's locale.
pub fn valid_account(account: &str) -> bool {
    !account.is_empty()
        && account.len() <= ACCOUNT_MAX
        && account
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.[]\\`^{}|".contains(c))
}

/// A non-empty word of at most `max` printable ASCII characters other than `@` and `!` (they delimit the parts of
/// `nick!user@host`), not starting with `:` (it would read as the start of a trailing parameter).
fn word_ok(word: &str, max: usize) -> bool {
    !word.is_empty()
        && !word.starts_with(':')
        && word.len() <= max
        && word
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '@' && c != '!')
}

/// Whether `name` is a channel name: `#`, then at least one character that is not a space, a comma or a control
/// character (BEL included), at most 200 bytes in all. ircu3 has no server-local `&` channels: every channel is
/// mesh-wide and starts with `#`.
pub fn valid_channel(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next() == Some('#')
        && name.len() > 1
        && name.len() <= CHANNEL_MAX
        && chars.all(|c| c != ' ' && c != ',' && !c.is_control())
}

/// Whether `name` is a [`valid_channel`] naming one channel: no `*` or `?` wildcard, so a channel G-line on it
/// cannot reach every channel (`#*`) or a whole family of them.
pub fn is_literal_channel(name: &str) -> bool {
    valid_channel(name) && !name.contains(['*', '?'])
}

/// The RFC 1459 casefolded form of `s`, the key the network compares nicks and channel names by: `A-Z` become
/// `a-z`, and `[ ] \ ~` become `{ } | ^`. Every other character is kept as it is.
///
/// ```
/// assert_eq!(rustworld_util::irc::casefold("#Chan[1]"), "#chan{1}");
/// ```
pub fn casefold(s: &str) -> String {
    casefold_rfc1459(s)
}

/// Whether `a` and `b` are the same name under RFC 1459 casefolding (see [`casefold`]).
pub fn casefold_eq(a: &str, b: &str) -> bool {
    casefold(a) == casefold(b)
}

/// The status prefix of a channel member: `@+` for op and voice, `@` for op, `+` for voice, empty for neither.
pub fn member_prefix(op: bool, voice: bool) -> &'static str {
    match (op, voice) {
        (true, true) => "@+",
        (true, false) => "@",
        (false, true) => "+",
        (false, false) => "",
    }
}

/// `nick!ident@host`, each part passed through [`sanitize`].
pub fn nick_user_host(nick: &str, ident: &str, host: &str) -> String {
    format!("{}!{}@{}", sanitize(nick), sanitize(ident), sanitize(host))
}

/// A user's modes for display: `+`, then the set letters in the order `i o w d k g R x z I c` (`"+iowz"`). `invisible`
/// and `oper` are kept outside [`UserModes`] by the network state; pass `oper` false to leave `o` out where the oper
/// status is shown on its own. Only `"+"` when no mode is set.
pub fn user_mode_string(modes: &UserModes, invisible: bool, oper: bool) -> String {
    let m = modes;
    std::iter::once('+')
        .chain(
            [
                ('i', invisible),
                ('o', oper),
                ('w', m.wallops),
                ('d', m.deaf),
                ('k', m.chserv),
                ('g', m.debug),
                ('R', m.block_unauth),
                ('x', m.hidden_host),
                ('z', m.tls),
                ('I', m.hide_idle),
                ('c', m.common_chans),
            ]
            .into_iter()
            .filter_map(|(c, on)| on.then_some(c)),
        )
        .collect()
}

/// What [`channel_mode_string`] shows in place of a channel key it does not reveal.
pub const KEY_HIDDEN: &str = "<key set>";

/// A channel's modes for display: `+`, the set letters in the order `i m n t s p k l r D R c C u M Z`, then the key and
/// limit arguments (`"+ntkl sesame 10"`). With `show_key` false the key is shown as [`KEY_HIDDEN`]. Only `"+"` when no
/// mode is set.
pub fn channel_mode_string(modes: &ChannelModes, show_key: bool) -> String {
    let m = modes;
    let mut letters = String::from("+");
    let mut args: Vec<&str> = Vec::new();
    for (letter, on) in [
        ('i', m.invite_only),
        ('m', m.moderated),
        ('n', m.no_external),
        ('t', m.topic_ops),
        ('s', m.secret),
        ('p', m.private),
    ] {
        if on {
            letters.push(letter);
        }
    }
    if let Some(key) = &m.key {
        letters.push('k');
        args.push(if show_key { key } else { KEY_HIDDEN });
    }
    let limit = m.limit.map(|l| l.to_string());
    if let Some(limit) = &limit {
        letters.push('l');
        args.push(limit);
    }
    for (letter, on) in [
        ('r', m.reg_only),
        ('D', m.del_joins),
        ('R', m.registered),
        ('c', m.no_colour),
        ('C', m.no_ctcp),
        ('u', m.no_part_msgs),
        ('M', m.moderate_noreg),
        ('Z', m.tls_only),
    ] {
        if on {
            letters.push(letter);
        }
    }
    for a in args {
        letters.push(' ');
        letters.push_str(a);
    }
    letters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_prefixes() {
        assert_eq!(member_prefix(true, true), "@+");
        assert_eq!(member_prefix(true, false), "@");
        assert_eq!(member_prefix(false, true), "+");
        assert_eq!(member_prefix(false, false), "");
    }

    #[test]
    fn nick_user_hosts() {
        assert_eq!(nick_user_host("a", "b", "c.example"), "a!b@c.example");
        assert_eq!(nick_user_host("a", "b\r\n", "c"), "a!b  @c");
    }

    #[test]
    fn user_mode_strings() {
        assert_eq!(user_mode_string(&UserModes::default(), false, false), "+");
        let all = UserModes {
            wallops: true,
            deaf: true,
            chserv: true,
            debug: true,
            block_unauth: true,
            hidden_host: true,
            tls: true,
            hide_idle: true,
            common_chans: true,
            pseudo_oper: false,
        };
        assert_eq!(user_mode_string(&all, true, true), "+iowdkgRxzIc");
        assert_eq!(user_mode_string(&all, false, false), "+wdkgRxzIc");
        let some = UserModes {
            wallops: true,
            tls: true,
            ..UserModes::default()
        };
        assert_eq!(user_mode_string(&some, false, true), "+owz");
    }

    #[test]
    fn channel_mode_strings() {
        assert_eq!(channel_mode_string(&ChannelModes::default(), true), "+");
        let modes = ChannelModes {
            invite_only: true,
            no_external: true,
            topic_ops: true,
            secret: true,
            key: Some("sesame".to_owned()),
            limit: Some(10),
            reg_only: true,
            del_joins: true,
            tls_only: true,
            ..ChannelModes::default()
        };
        assert_eq!(channel_mode_string(&modes, true), "+intsklrDZ sesame 10");
        assert_eq!(
            channel_mode_string(&modes, false),
            "+intsklrDZ <key set> 10"
        );
        let all = ChannelModes {
            moderated: true,
            private: true,
            registered: true,
            no_colour: true,
            no_ctcp: true,
            no_part_msgs: true,
            moderate_noreg: true,
            ..ChannelModes::default()
        };
        assert_eq!(channel_mode_string(&all, false), "+mpRcCuM");
        let limit_only = ChannelModes {
            limit: Some(5),
            ..ChannelModes::default()
        };
        assert_eq!(channel_mode_string(&limit_only, false), "+l 5");
    }

    #[test]
    fn nicks() {
        for bad in [
            "",
            "1abc",
            "a b",
            "a@b",
            "-a",
            "abcdefghijklmnop",
            "waytoolongnicknames",
            "a\r\n",
            "9",
        ] {
            assert!(!valid_nick(bad), "{bad:?}");
        }
        for good in ["A", "[x]", "a-1", "abcdefghijklmno", "`^{}|_", "[UWorld]-2"] {
            assert!(valid_nick(good), "{good:?}");
        }
        assert_eq!("abcdefghijklmno".len(), NICK_MAX);
    }

    #[test]
    fn idents() {
        for bad in ["", "a b", "a@b", "a!b", "elevenchars", ":a", ":x", "a\tb"] {
            assert!(!valid_ident(bad), "{bad:?}");
        }
        for good in ["a", "uworld", "~ten-chars", "a:b"] {
            assert!(valid_ident(good), "{good:?}");
        }
    }

    #[test]
    fn hosts() {
        let too_long = "h".repeat(HOST_MAX + 1);
        for bad in [
            "",
            "a b",
            "a!b",
            "a@b",
            ":h.test",
            ":host",
            "::1",
            too_long.as_str(),
        ] {
            assert!(!valid_host(bad), "{bad:?}");
        }
        let longest = "h".repeat(HOST_MAX);
        for good in ["uworld.example.net", "2001:db8::1", longest.as_str()] {
            assert!(valid_host(good), "{good:?}");
        }
    }

    #[test]
    fn channels() {
        let too_long = format!("#{}", "c".repeat(CHANNEL_MAX));
        for bad in [
            "opers",
            "",
            "#",
            "&",
            "&local",
            "#a b",
            "#a,b",
            "+opers",
            "#a\u{7}b",
            "#a\nb",
            too_long.as_str(),
        ] {
            assert!(!valid_channel(bad), "{bad:?}");
        }
        let longest = format!("#{}", "c".repeat(CHANNEL_MAX - 1));
        for good in ["#opers", "#a:b", longest.as_str()] {
            assert!(valid_channel(good), "{good:?}");
        }
    }

    #[test]
    fn literal_channels() {
        for good in ["#opers", "#a:b", "#a.b-c"] {
            assert!(is_literal_channel(good), "{good:?}");
        }
        for bad in [
            "#", "&", "#*", "#?", "#*#", "#**", "#?*", "#*,#*", "#a*", "&?x", "&local", "opers",
            "#a b",
        ] {
            assert!(!is_literal_channel(bad), "{bad:?}");
        }
    }

    #[test]
    fn accounts() {
        assert!(valid_account("alice"));
        assert!(valid_account("Bob_2"));
        for good in ["a-b", "a.b", "[x]", "{y}", "a\\b", "a|b", "a^b", "a`b"] {
            assert!(valid_account(good), "{good:?}");
        }
        for bad in [
            "*", "a*", "a?", "#chan", "&x", "a@b", "a!b", "a:b", "a,b", "a/b", "a$b", "~a", "a%b",
            "a=b",
        ] {
            assert!(!valid_account(bad), "{bad:?}");
        }
        assert!(!valid_account(""));
        assert!(!valid_account("a b"));
        assert!(!valid_account("Åsa"));
        assert!(!valid_account(&"a".repeat(ACCOUNT_MAX + 1)));
        assert!(valid_account(&"a".repeat(ACCOUNT_MAX)));
    }

    #[test]
    fn casefolding() {
        assert_eq!(casefold("#OPERS[1]"), "#opers{1}");
        assert_eq!(casefold("A[]\\~Z"), "a{}|^z");
        assert_eq!(casefold("already{lower}"), "already{lower}");
        assert_eq!(casefold(""), "");
    }

    #[test]
    fn casefold_equality() {
        assert!(casefold_eq("#OPERS", "#opers"));
        assert!(casefold_eq("A[]\\~", "a{}|^"));
        assert!(!casefold_eq("#opers", "#elsewhere"));
        assert!(!casefold_eq("a", "ab"));
    }
}
