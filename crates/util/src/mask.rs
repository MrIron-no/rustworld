//! Hostmask matching helpers.

use ircu3_core::rules::casefold_char;

/// One element of a compiled glob pattern.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// `*`: any run of characters, possibly empty.
    Star,
    /// `?`: exactly one character.
    One,
    /// A literal character, already casefolded.
    Lit(char),
}

/// Splits `pattern` into tokens, resolving `\` escapes before casefolding (RFC 1459 folds `\` to `|`, so folding
/// first would lose the escape). A trailing lone `\` stands for itself.
fn tokens(pattern: &str) -> Vec<Token> {
    let mut out = Vec::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '*' => Token::Star,
            '?' => Token::One,
            '\\' => Token::Lit(casefold_char(chars.next().unwrap_or('\\'))),
            _ => Token::Lit(casefold_char(c)),
        });
    }
    out
}

/// True when `text` matches the IRC mask `pattern`, following ircu's rules: `*` matches any run of characters
/// (including none), `?` matches exactly one character, and `\` makes the next character literal (so `\*` matches
/// only a `*`). Comparison is case-insensitive under RFC 1459 casefolding, the same folding the network uses: `A-Z`
/// equal `a-z`, and `[ ] \ ~` equal `{ } | ^`.
///
/// # Examples
///
/// ```
/// use rustworld_util::mask::glob_match;
///
/// assert!(glob_match("*!*@*.example.net", "Nick!user@host.example.net"));
/// assert!(glob_match("n?ck[a]", "NICK{A}"));
/// assert!(glob_match(r"a\*", "a*"));
/// assert!(!glob_match(r"a\*", "ab"));
/// ```
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pat = tokens(pattern);
    let text: Vec<char> = text.chars().map(casefold_char).collect();
    let (mut pi, mut ti) = (0, 0);
    // The last `*` seen and the text position it currently swallows up to; on a mismatch the star takes one more
    // character and matching resumes just after it.
    let mut star: Option<(usize, usize)> = None;
    while let Some(&tc) = text.get(ti) {
        match pat.get(pi) {
            Some(Token::Star) => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(Token::One) => {
                pi += 1;
                ti += 1;
            }
            Some(&Token::Lit(c)) if c == tc => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    star = Some((sp, st + 1));
                    pi = sp + 1;
                    ti = st + 1;
                }
                None => return false,
            },
        }
    }
    pat[pi..].iter().all(|&t| t == Token::Star)
}

/// Why [`pick_by_name`] named no single entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickError {
    /// No name equals the pattern and none matches it.
    NotFound,
    /// No name equals the pattern and several match it; these, in the order given.
    Ambiguous(Vec<String>),
}

/// The name of `names` that `pattern` picks: the one equal to it (ASCII case-insensitively), else the only one it
/// matches as a mask ([`glob_match`]). A mask matching several names is refused rather than taking the first, so a
/// careless mask cannot pick an entry nobody meant; an exact name still wins even when it contains mask characters.
pub fn pick_by_name<'a>(
    pattern: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<&'a str, PickError> {
    let names: Vec<&'a str> = names.into_iter().collect();
    if let Some(name) = names.iter().find(|n| n.eq_ignore_ascii_case(pattern)) {
        return Ok(name);
    }
    let mut matching = names.into_iter().filter(|n| glob_match(pattern, n));
    match (matching.next(), matching.next()) {
        (None, _) => Err(PickError::NotFound),
        (Some(one), None) => Ok(one),
        (Some(first), Some(second)) => Err(PickError::Ambiguous(
            [first, second]
                .into_iter()
                .chain(matching)
                .map(str::to_owned)
                .collect(),
        )),
    }
}

/// The longest user (ident) part a [`UserHostMask`] may have, in characters.
pub const USER_MAX: usize = 10;

/// The longest host part a [`UserHostMask`] may have, in characters.
pub const HOST_MAX: usize = 63;

/// Why [`UserHostMask::parse`] or [`NickUserHost::parse`] rejected its input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MaskError {
    /// The input does not contain exactly one `@`.
    #[error("mask must contain exactly one '@'")]
    AtCount,
    /// A `nick!user@host` does not contain exactly one `!`.
    #[error("mask must contain exactly one '!'")]
    BangCount,
    /// A `nick!user@host` has its `!` after the `@`.
    #[error("the '!' must come before the '@'")]
    BangAfterAt,
    /// A `user@host` mask contains a `!`: it looks like a `nick!user@host`, which is not accepted here.
    #[error("mask must be user@host, without a nick or '!'")]
    Bang,
    /// The input contains whitespace.
    #[error("mask must not contain whitespace")]
    Whitespace,
    /// The input contains a control character (`char::is_control`: C0 controls, DEL and C1 controls) that is not
    /// whitespace.
    #[error("mask must not contain control characters")]
    Control,
    /// The nick part is empty.
    #[error("the nick part of the mask is empty")]
    EmptyNick,
    /// The user part is empty.
    #[error("the user part of the mask is empty")]
    EmptyUser,
    /// The host part is empty.
    #[error("the host part of the mask is empty")]
    EmptyHost,
    /// The user part is longer than `max` characters.
    #[error("the user part of the mask is longer than {max} characters")]
    UserTooLong {
        /// The longest accepted user part.
        max: usize,
    },
    /// The host part is longer than `max` characters.
    #[error("the host part of the mask is longer than {max} characters")]
    HostTooLong {
        /// The longest accepted host part.
        max: usize,
    },
}

/// Splits `s` at its only `@`, or fails with [`MaskError::AtCount`].
fn split_at_sign(s: &str) -> Result<(&str, &str), MaskError> {
    match s.split_once('@') {
        Some((left, right)) if !right.contains('@') => Ok((left, right)),
        _ => Err(MaskError::AtCount),
    }
}

/// Fails with [`MaskError::Whitespace`] when `s` contains any whitespace, else with [`MaskError::Control`] when it
/// contains a control character (DEL included): neither may reach a G-line or a protocol line.
fn reject_whitespace_and_controls(s: &str) -> Result<(), MaskError> {
    if s.chars().any(char::is_whitespace) {
        Err(MaskError::Whitespace)
    } else if s.chars().any(char::is_control) {
        Err(MaskError::Control)
    } else {
        Ok(())
    }
}

/// A `user@host` mask, as used by G-lines and access lists. Either part may hold `*`/`?` wildcards, matched with
/// [`glob_match`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UserHostMask {
    /// The user (ident) part, before the `@`.
    pub user: String,
    /// The host part, after the `@`.
    pub host: String,
}

impl UserHostMask {
    /// Parses `user@host`. The input needs exactly one `@` with non-empty parts on both sides, no whitespace, no
    /// control characters and no `!`; the user part may be at most [`USER_MAX`] characters and the host part at
    /// most [`HOST_MAX`].
    ///
    /// Whitespace and `!` are checked before the `@` count, so `n!u@h@x` fails with [`MaskError::Bang`] rather than
    /// [`MaskError::AtCount`].
    pub fn parse(s: &str) -> Result<Self, MaskError> {
        reject_whitespace_and_controls(s)?;
        if s.contains('!') {
            return Err(MaskError::Bang);
        }
        let (user, host) = split_at_sign(s)?;
        if user.is_empty() {
            return Err(MaskError::EmptyUser);
        }
        if host.is_empty() {
            return Err(MaskError::EmptyHost);
        }
        if user.chars().count() > USER_MAX {
            return Err(MaskError::UserTooLong { max: USER_MAX });
        }
        if host.chars().count() > HOST_MAX {
            return Err(MaskError::HostTooLong { max: HOST_MAX });
        }
        Ok(Self {
            user: user.to_owned(),
            host: host.to_owned(),
        })
    }

    /// True when the mask is made only of `*`, `?` and `.` characters (besides the `@`), such as `*@*` or `*@*.*`:
    /// a mask that matches (nearly) everyone, which callers usually refuse.
    pub fn is_all_wildcards(&self) -> bool {
        self.user
            .chars()
            .chain(self.host.chars())
            .all(|c| matches!(c, '*' | '?' | '.' | '@'))
    }
}

impl std::fmt::Display for UserHostMask {
    /// Writes `user@host`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.user, self.host)
    }
}

/// A full `nick!user@host` client prefix or mask.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NickUserHost {
    /// The nick, before the `!`.
    pub nick: String,
    /// The user (ident), between the `!` and the `@`.
    pub user: String,
    /// The host, after the `@`.
    pub host: String,
}

impl NickUserHost {
    /// Parses `nick!user@host`: exactly one `!`, followed later by exactly one `@`, with all three parts non-empty
    /// and no whitespace or control characters anywhere.
    pub fn parse(s: &str) -> Result<Self, MaskError> {
        reject_whitespace_and_controls(s)?;
        if s.matches('!').count() != 1 {
            return Err(MaskError::BangCount);
        }
        let (left, host) = split_at_sign(s)?;
        let Some((nick, user)) = left.split_once('!') else {
            return Err(MaskError::BangAfterAt);
        };
        if nick.is_empty() {
            return Err(MaskError::EmptyNick);
        }
        if user.is_empty() {
            return Err(MaskError::EmptyUser);
        }
        if host.is_empty() {
            return Err(MaskError::EmptyHost);
        }
        Ok(Self {
            nick: nick.to_owned(),
            user: user.to_owned(),
            host: host.to_owned(),
        })
    }
}

impl std::fmt::Display for NickUserHost {
    /// Writes `nick!user@host`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}!{}@{}", self.nick, self.user, self.host)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn pick_by_name_prefers_an_exact_match_and_refuses_ambiguity() {
        let names = ["a*b.net", "axb.net", "srv1.net", "srv2.net"];
        // The exact name wins over the other names its mask matches.
        assert_eq!(pick_by_name("A*B.NET", names), Ok("a*b.net"));
        assert_eq!(pick_by_name("SRV1*", names), Ok("srv1.net"));
        assert_eq!(
            pick_by_name("srv*", names),
            Err(PickError::Ambiguous(vec![
                "srv1.net".to_owned(),
                "srv2.net".to_owned()
            ]))
        );
        assert_eq!(pick_by_name("x*", names), Err(PickError::NotFound));
        assert_eq!(pick_by_name("srv1.net", []), Err(PickError::NotFound));
    }

    #[test]
    fn glob_star_and_question() {
        assert!(glob_match("hub?", "HUB1"));
        assert!(!glob_match("hub?", "hub"));
        assert!(!glob_match("hub?", "hub12"));
        assert!(glob_match("*.net", "a.b.NET"));
        assert!(!glob_match("*.net", "a.net.org"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYbZc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("**?", "x"));
        assert!(glob_match("*@*.example.com", "foo@irc.example.com"));
    }

    #[test]
    fn glob_backtracking() {
        assert!(glob_match("*ab*", "aab"));
        assert!(glob_match("*a*b", "aXb"));
        assert!(glob_match("a*b*c", "abbbc"));
        assert!(!glob_match("a*b*c", "abbb"));
    }

    #[test]
    fn glob_pathological_pattern_is_fast() {
        // Exponential backtracking would never finish here; the matcher must stay polynomial.
        assert!(!glob_match("*a*a*a*a*a*a*a*a*b", &"a".repeat(5000)));
    }

    #[test]
    fn glob_escapes() {
        assert!(glob_match(r"\*", "*"));
        assert!(!glob_match(r"\*", "x"));
        assert!(glob_match(r"a\?b", "a?b"));
        assert!(!glob_match(r"a\?b", "axb"));
        assert!(glob_match(r"*\*", "abc*"));
        assert!(!glob_match(r"*\*", "abc"));
        assert!(glob_match(r"\\", "\\"));
        assert!(glob_match(r"\a", "A"));
    }

    #[test]
    fn glob_casefold_rfc1459() {
        assert!(glob_match("A", "a"));
        assert!(glob_match("a", "A"));
        assert!(glob_match("[x]", "{X}"));
        assert!(glob_match("{x}", "[x]"));
        assert!(glob_match("a~", "A^"));
        assert!(glob_match(r"a\|", "A\\"));
        assert!(!glob_match("a", "b"));
    }

    #[test]
    fn glob_empty() {
        assert!(glob_match("", ""));
        assert!(!glob_match("", "x"));
        assert!(!glob_match("x", ""));
        assert!(!glob_match("?", ""));
    }

    #[test]
    fn glob_non_ascii() {
        assert!(glob_match("h?llo", "hällo"));
        assert!(glob_match("*ö", "zzö"));
    }

    #[test]
    fn user_host_valid() {
        let m = UserHostMask::parse("*@*").unwrap();
        assert_eq!((m.user.as_str(), m.host.as_str()), ("*", "*"));
        let m = UserHostMask::parse("~foo@1.2.3.*").unwrap();
        assert_eq!((m.user.as_str(), m.host.as_str()), ("~foo", "1.2.3.*"));
        assert_eq!(m.to_string(), "~foo@1.2.3.*");
        assert!(UserHostMask::parse(&format!("{}@{}", "u".repeat(10), "h".repeat(63))).is_ok());
    }

    #[test]
    fn user_host_invalid() {
        assert_eq!(UserHostMask::parse("foo"), Err(MaskError::AtCount));
        assert_eq!(UserHostMask::parse("a@b@c"), Err(MaskError::AtCount));
        assert_eq!(UserHostMask::parse("@host"), Err(MaskError::EmptyUser));
        assert_eq!(UserHostMask::parse("user@"), Err(MaskError::EmptyHost));
        assert_eq!(UserHostMask::parse("a b@c"), Err(MaskError::Whitespace));
        assert_eq!(UserHostMask::parse("a@c\u{9}"), Err(MaskError::Whitespace));
        assert_eq!(UserHostMask::parse("n!u@h"), Err(MaskError::Bang));
        assert_eq!(
            UserHostMask::parse(&format!("{}@h", "u".repeat(11))),
            Err(MaskError::UserTooLong { max: USER_MAX })
        );
        assert_eq!(
            UserHostMask::parse(&format!("u@{}", "h".repeat(64))),
            Err(MaskError::HostTooLong { max: HOST_MAX })
        );
        assert_eq!(
            UserHostMask::parse("foo").unwrap_err().to_string(),
            "mask must contain exactly one '@'"
        );
    }

    #[test]
    fn user_host_all_wildcards() {
        for m in ["*@*", "*@*.*", "?@*", "*@*.?", "**@*..*"] {
            assert!(UserHostMask::parse(m).unwrap().is_all_wildcards(), "{m}");
        }
        for m in ["*@*.net", "~*@*", "*@1.*", "a@*"] {
            assert!(!UserHostMask::parse(m).unwrap().is_all_wildcards(), "{m}");
        }
    }

    #[test]
    fn nick_user_host() {
        let n = NickUserHost::parse("nick!~user@host.example").unwrap();
        assert_eq!(
            n,
            NickUserHost {
                nick: "nick".into(),
                user: "~user".into(),
                host: "host.example".into()
            }
        );
        assert_eq!(n.to_string(), "nick!~user@host.example");
        assert_eq!(NickUserHost::parse("nick@host"), Err(MaskError::BangCount));
        assert_eq!(NickUserHost::parse("a!b!c@d"), Err(MaskError::BangCount));
        assert_eq!(NickUserHost::parse("n@u!h"), Err(MaskError::BangAfterAt));
        assert_eq!(NickUserHost::parse("n!u"), Err(MaskError::AtCount));
        assert_eq!(NickUserHost::parse("n!u@h@i"), Err(MaskError::AtCount));
        assert_eq!(NickUserHost::parse("!u@h"), Err(MaskError::EmptyNick));
        assert_eq!(NickUserHost::parse("n!@h"), Err(MaskError::EmptyUser));
        assert_eq!(NickUserHost::parse("n!u@"), Err(MaskError::EmptyHost));
        assert_eq!(NickUserHost::parse("n k!u@h"), Err(MaskError::Whitespace));
    }

    #[test]
    fn control_characters_are_refused() {
        for bad in [
            "*@host\u{1}",
            "*@ho\0st",
            "*@host\u{7f}",
            "*@host\u{1b}[2J",
            "u\u{3}4@host",
        ] {
            assert_eq!(UserHostMask::parse(bad), Err(MaskError::Control), "{bad:?}");
            let full = format!("n!{bad}");
            assert_eq!(
                NickUserHost::parse(&full),
                Err(MaskError::Control),
                "{full:?}"
            );
        }
        assert_eq!(NickUserHost::parse("n\u{2}!u@h"), Err(MaskError::Control));
        assert_eq!(
            UserHostMask::parse("*@h\u{0}").unwrap_err().to_string(),
            "mask must not contain control characters"
        );
    }
}
