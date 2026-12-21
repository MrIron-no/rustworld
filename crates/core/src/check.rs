//! Registration checks, typed.
//!
//! ircu3 asks a service member to vet every client before it completes registration. The question arrives as one
//! line, `CHECK <nick> <user> <ip> <host> [<certfp>] <account|*> :<realname>` (iauthd-c's `dronecheck`); the
//! certificate fingerprint is there only for a client with a TLS certificate. Other check kinds (iauthd-c's `verify`,
//! sending `VERIFY`, or a `custom` template) are not for RustWorld: no module answers them, so the core answers them
//! `OK` itself (fail-open) and warns that the network routes a check kind RustWorld does not handle. The
//! answer goes back as one line in the
//! iauthd grammar (`OK [text]`, `NO <reason>`, `AGAIN <text>`, ...). Modules never see or build either line: the core
//! parses the question into a [`RegCheck`] (delivered as [`crate::NetEvent::RegCheck`]) and a module answers with a
//! [`CheckAnswer`] through [`crate::Ctx::answer_check`], which renders the reply text.

use std::net::IpAddr;

use rustworld_mesh::ServerId;

/// One registration check: the client ircu3 asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegCheck {
    /// ircu3's key for the client; the matching [`crate::NetEvent::RegCheckDone`] carries the same key.
    pub key: u64,
    /// The nick the client registers with.
    pub nick: String,
    /// The user name (ident) the client sent.
    pub ident: String,
    /// The client's address.
    pub ip: IpAddr,
    /// The client's host name (the address itself when it did not resolve).
    pub host: String,
    /// The account the client authenticated to before registering, if any.
    pub account: Option<String>,
    /// The real name ("gecos"); may be empty and may contain spaces.
    pub realname: String,
    /// The server that asks: the one the client is connecting to. `None` when unknown ([`RegCheck::parse`] leaves it
    /// unset; the core fills it in from the query before delivering the check).
    pub server: Option<ServerId>,
}

/// Why a check line could not be parsed. Carries no part of the line: it may hold user data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckParseError {
    /// The line does not start with `CHECK`: a check kind RustWorld does not handle (only `dronecheck` is).
    #[error("not a CHECK line; only dronecheck checks are handled")]
    WrongVerb,
    /// More words between the host and the real name than a fingerprint and an account.
    #[error("unexpected field")]
    ExtraField,
    /// A field is missing or empty.
    #[error("missing field: {0}")]
    MissingField(&'static str),
    /// The address field is not an IPv4 or IPv6 address.
    #[error("bad ip address")]
    BadIp,
}

impl RegCheck {
    /// Parses the check line `line` of client `key`.
    ///
    /// The verb and the four fields after it are single space-separated words. Then come the certificate fingerprint
    /// (only for a client with one) and the account, and the real name is everything after the ` :` that follows the
    /// account (so it may contain spaces, and may be empty). The account is the word before the real name; `*` means
    /// none. As in GNUWorld's iauthd check (`ddd.cc` 1968-2010), the account may be left out (`... <host> :<real
    /// name>`, older iauthd senders: no account), and a line with no ` :` at all takes the rest after the host as the
    /// real name, with no account.
    pub fn parse(key: u64, line: &str) -> Result<RegCheck, CheckParseError> {
        // `splitn` keeps the rest in one piece. The host may be an IPv6 address starting with `:`, so the fields up to
        // it are taken by position; after it, no word but the real name starts with `:`.
        let mut parts = line.splitn(6, ' ');
        let mut field = |name: &'static str| {
            parts
                .next()
                .filter(|p| !p.is_empty())
                .ok_or(CheckParseError::MissingField(name))
        };
        if field("verb")? != "CHECK" {
            return Err(CheckParseError::WrongVerb);
        }
        let nick = field("nick")?;
        let ident = field("user")?;
        let ip = field("ip")?;
        let host = field("host")?;
        let rest = field("realname")?;
        // No account: the real name follows the host at once, or (no ` :` at all) is the rest of the line.
        let bare = match rest.strip_prefix(':') {
            Some(realname) => Some(realname),
            None if !rest.contains(" :") => Some(rest),
            None => None,
        };
        if let Some(realname) = bare {
            let ip = ip.parse().map_err(|_| CheckParseError::BadIp)?;
            return Ok(RegCheck {
                key,
                nick: nick.to_owned(),
                ident: ident.to_owned(),
                ip,
                host: host.to_owned(),
                account: None,
                realname: realname.to_owned(),
                server: None,
            });
        }
        let (words, realname) = rest
            .split_once(" :")
            .ok_or(CheckParseError::MissingField("realname"))?;
        let words: Vec<&str> = words.split(' ').collect();
        let account = match words[..] {
            [account] | [_, account] if !account.is_empty() => account,
            [_, _, _, ..] => return Err(CheckParseError::ExtraField),
            _ => return Err(CheckParseError::MissingField("account")),
        };
        let ip = ip.parse().map_err(|_| CheckParseError::BadIp)?;
        Ok(RegCheck {
            key,
            nick: nick.to_owned(),
            ident: ident.to_owned(),
            ip,
            host: host.to_owned(),
            account: (account != "*").then(|| account.to_owned()),
            realname: realname.to_owned(),
            server: None,
        })
    }
}

/// A module's answer to a [`RegCheck`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckAnswer {
    /// Let the client register.
    Allow,
    /// Refuse the client, with the reason it is shown.
    Deny(String),
    /// Ask the client to try again later, with the text it is shown.
    Again(String),
}

impl CheckAnswer {
    /// The reply line: `OK`, `NO <reason>` (`NO Denied` for an empty reason) or `AGAIN <text>` (`AGAIN` for an empty
    /// text). CR, LF and NUL in the text become spaces and the text is trimmed, so it can never end the line early.
    pub(crate) fn reply_text(&self) -> String {
        match self {
            CheckAnswer::Allow => "OK".to_owned(),
            CheckAnswer::Deny(reason) => match clean(reason) {
                r if r.is_empty() => "NO Denied".to_owned(),
                r => format!("NO {r}"),
            },
            CheckAnswer::Again(text) => match clean(text) {
                t if t.is_empty() => "AGAIN".to_owned(),
                t => format!("AGAIN {t}"),
            },
        }
    }
}

/// `text` with CR, LF and NUL replaced by spaces, trimmed.
fn clean(text: &str) -> String {
    text.replace(['\r', '\n', '\0'], " ").trim().to_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipv4_with_account_and_spaced_realname() {
        let c = RegCheck::parse(
            7,
            "CHECK alice ~al 192.0.2.1 host.example acc :Alice in Wonderland",
        )
        .unwrap();
        assert_eq!(
            c,
            RegCheck {
                key: 7,
                nick: "alice".into(),
                ident: "~al".into(),
                ip: "192.0.2.1".parse().unwrap(),
                host: "host.example".into(),
                account: Some("acc".into()),
                realname: "Alice in Wonderland".into(),
                server: None,
            }
        );
    }

    /// `VERIFY` (iauthd-c's `verify`) is not ccontrol's check: it is refused, so the core answers it fail-open.
    #[test]
    fn refuses_verify_lines() {
        assert_eq!(
            RegCheck::parse(3, "VERIFY alice ~al 192.0.2.7 host.example acc :Alice"),
            Err(CheckParseError::WrongVerb)
        );
    }

    /// A client with a TLS certificate: its fingerprint comes before the account, which stays the word before the
    /// real name.
    #[test]
    fn parses_a_certificate_fingerprint_before_the_account() {
        let fp = "ab".repeat(32);
        {
            let verb = "CHECK";
            let line =
                format!("{verb} alice ~al 192.0.2.7 host.example {fp} Alice :Alice in :Wonderland");
            let c = RegCheck::parse(1, &line).unwrap();
            assert_eq!(c.account.as_deref(), Some("Alice"), "{line}");
            assert_eq!(c.realname, "Alice in :Wonderland");
            assert_eq!(c.host, "host.example");
            let line = format!("{verb} bob b 2001:db8::1 ::1 {fp} * :Bob");
            let c = RegCheck::parse(1, &line).unwrap();
            assert_eq!(c.account, None, "{line}");
            assert_eq!(c.host, "::1");
            assert_eq!(c.realname, "Bob");
        }
    }

    #[test]
    fn parses_ipv6_without_account() {
        let c = RegCheck::parse(1, "CHECK bob b 2001:db8::1 ::1 * :Bob").unwrap();
        assert_eq!(c.ip, "2001:db8::1".parse::<IpAddr>().unwrap());
        assert_eq!(c.host, "::1");
        assert_eq!(c.account, None);
        assert_eq!(c.realname, "Bob");
    }

    #[test]
    fn parses_empty_realname_and_keeps_colons_in_it() {
        assert_eq!(
            RegCheck::parse(1, "CHECK n u 10.0.0.1 h * :")
                .unwrap()
                .realname,
            ""
        );
        assert_eq!(
            RegCheck::parse(1, "CHECK n u 10.0.0.1 h * ::a : b ")
                .unwrap()
                .realname,
            ":a : b "
        );
    }

    /// GNUWorld's iauthd check (ddd.cc 1968-2010): the account may be left out, and a line without ` :` takes the
    /// rest as the real name.
    #[test]
    fn the_account_may_be_left_out_as_gnuworld_reads_iauthd() {
        let c =
            RegCheck::parse(1, "CHECK Telac ~telac 10.1.2.3 h.example :Modern IRC BABY!").unwrap();
        assert_eq!(c.account, None);
        assert_eq!(c.realname, "Modern IRC BABY!");
        assert_eq!(c.host, "h.example");
        let c = RegCheck::parse(1, "CHECK n u 10.0.0.1 h :").unwrap();
        assert_eq!((c.account, c.realname.as_str()), (None, ""));
        let c = RegCheck::parse(1, "CHECK n u 10.0.0.1 h * realname words").unwrap();
        assert_eq!((c.account, c.realname.as_str()), (None, "* realname words"));
        let c = RegCheck::parse(1, "CHECK n u 10.0.0.1 h acct :real").unwrap();
        assert_eq!(
            (c.account.as_deref(), c.realname.as_str()),
            (Some("acct"), "real")
        );
        assert_eq!(
            RegCheck::parse(1, "CHECK n u 999.1.1.1 h :real"),
            Err(CheckParseError::BadIp)
        );
    }

    #[test]
    fn rejects_malformed_lines() {
        use CheckParseError::*;
        let cases = [
            ("", MissingField("verb")),
            ("CHECK", MissingField("nick")),
            ("CHECK n u 10.0.0.1 h", MissingField("realname")),
            ("CHECK n u 10.0.0.1 h fp acc more :real", ExtraField),
            ("CHECK n  u 10.0.0.1 h * :r", MissingField("user")),
            ("CHECK n u 999.0.0.1 h * :r", BadIp),
            ("CHECK n u host.example h * :r", BadIp),
            ("check n u 10.0.0.1 h * :r", WrongVerb),
            ("DONE n u 10.0.0.1 h * :r", WrongVerb),
            ("verify n u 10.0.0.1 h * :r", WrongVerb),
        ];
        for (line, want) in cases {
            assert_eq!(RegCheck::parse(1, line), Err(want), "{line:?}");
        }
    }

    #[test]
    fn reply_texts() {
        assert_eq!(CheckAnswer::Allow.reply_text(), "OK");
        assert_eq!(CheckAnswer::Deny("banned".into()).reply_text(), "NO banned");
        assert_eq!(CheckAnswer::Deny("  ".into()).reply_text(), "NO Denied");
        assert_eq!(CheckAnswer::Deny(String::new()).reply_text(), "NO Denied");
        assert_eq!(
            CheckAnswer::Again("later".into()).reply_text(),
            "AGAIN later"
        );
    }

    #[test]
    fn reply_text_strips_line_breaks_and_nul() {
        assert_eq!(
            CheckAnswer::Deny("bad\r\nQUIT\0x\n".into()).reply_text(),
            "NO bad  QUIT x"
        );
        assert_eq!(CheckAnswer::Deny("\r\n\0".into()).reply_text(), "NO Denied");
        assert_eq!(
            CheckAnswer::Again("\nwait\r".into()).reply_text(),
            "AGAIN wait"
        );
    }
}
