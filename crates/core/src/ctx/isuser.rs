//! The `XQUERY ISUSER +<account>` of GNUWorld's channel service (mod.cservice `doXQIsCheck`) and its reply lines.
//!
//! The service answers with `ISUSER YES <name>:<id>:<flags> ...` for the accounts it has (name first, as it spells
//! it), `ISUSER NO <name> ...` for those it has not (the first one with the `+` it was asked with), and a final
//! `ISUSER EOL`.

/// The query for `account`.
pub(crate) fn query(account: &str) -> String {
    format!("ISUSER +{account}")
}

/// What one reply line says about one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    /// The account exists, with this ID (`> 0`).
    Found(u64),
    /// The account exists but its ID is no positive number.
    BadId,
    /// No such account.
    NotFound,
    /// The last line.
    Eol,
    /// Nothing about this account.
    Other,
}

/// Reads reply line `text` for `account` (names compared ASCII case-insensitively).
pub(crate) fn line(account: &str, text: &str) -> Line {
    let mut words = text.split_ascii_whitespace();
    if !words
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("ISUSER"))
    {
        return Line::Other;
    }
    let Some(verdict) = words.next() else {
        return Line::Other;
    };
    if verdict.eq_ignore_ascii_case("EOL") {
        return Line::Eol;
    }
    if verdict.eq_ignore_ascii_case("YES") {
        for word in words {
            let mut fields = word.split(':');
            if fields
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(account))
            {
                return match fields.next().and_then(|id| id.parse::<u64>().ok()) {
                    Some(id) if id > 0 => Line::Found(id),
                    _ => Line::BadId,
                };
            }
        }
    } else if verdict.eq_ignore_ascii_case("NO")
        && words.any(|w| {
            w.strip_prefix('+')
                .unwrap_or(w)
                .eq_ignore_ascii_case(account)
        })
    {
        return Line::NotFound;
    }
    Line::Other
}

#[cfg(test)]
mod tests {
    use super::{Line, line, query};

    #[test]
    fn the_query_names_the_account_with_a_plus() {
        assert_eq!(query("Alice"), "ISUSER +Alice");
    }

    #[test]
    fn yes_gives_the_id_of_the_account_named_first() {
        assert_eq!(line("alice", "ISUSER YES Alice:42:3 "), Line::Found(42));
        assert_eq!(
            line("ALICE", "ISUSER YES bob:7:0 alice:42:0"),
            Line::Found(42)
        );
        assert_eq!(line("alice", "isuser yes alice:9"), Line::Found(9));
        // Another account's answer says nothing about this one.
        assert_eq!(line("alice", "ISUSER YES bob:7:0"), Line::Other);
        // The name comes first: an ID equal to the name does not match.
        assert_eq!(line("42", "ISUSER YES alice:42:0"), Line::Other);
    }

    #[test]
    fn yes_without_a_positive_id_is_bad() {
        assert_eq!(line("alice", "ISUSER YES alice:0:0"), Line::BadId);
        assert_eq!(line("alice", "ISUSER YES alice:x:0"), Line::BadId);
        assert_eq!(line("alice", "ISUSER YES alice"), Line::BadId);
        assert_eq!(line("alice", "ISUSER YES alice:-1:0"), Line::BadId);
    }

    #[test]
    fn no_names_the_account_with_or_without_its_plus() {
        assert_eq!(line("alice", "ISUSER NO +Alice "), Line::NotFound);
        assert_eq!(line("alice", "ISUSER NO bob alice"), Line::NotFound);
        assert_eq!(line("alice", "ISUSER NO +bob"), Line::Other);
    }

    #[test]
    fn eol_ends_and_anything_else_is_other() {
        assert_eq!(line("alice", "ISUSER EOL"), Line::Eol);
        assert_eq!(line("alice", "ISCHAN YES #a:1"), Line::Other);
        assert_eq!(line("alice", "ISUSER"), Line::Other);
        assert_eq!(line("alice", ""), Line::Other);
        assert_eq!(line("alice", "ISUSER MAYBE alice:1:0"), Line::Other);
    }
}
