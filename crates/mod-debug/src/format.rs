//! Formatting shared by the read-only commands (USERINFO, CHANINFO, SERVERS, SERVERINFO) and their HTTP routes: the
//! not-found error.

use std::fmt;

use rustworld_util::text::sanitize;

/// A lookup that found nothing. Its `Display` is the reply line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotFound {
    /// No user has this nick.
    Nick(String),
    /// No channel has this name.
    Channel(String),
    /// No network member matches this name or glob.
    Server(String),
    /// The state has no network config yet.
    NoConfig,
}

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotFound::Nick(n) => write!(f, "No such nick: {}", sanitize(n)),
            NotFound::Channel(c) => write!(f, "No such channel: {}", sanitize(c)),
            NotFound::Server(s) => write!(f, "No such server: {}", sanitize(s)),
            NotFound::NoConfig => f.write_str("No network config"),
        }
    }
}

impl std::error::Error for NotFound {}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn not_found_lines() {
        assert_eq!(
            NotFound::Nick("Bob".into()).to_string(),
            "No such nick: Bob"
        );
        assert_eq!(
            NotFound::Channel("#x\r\n".into()).to_string(),
            "No such channel: #x  "
        );
        assert_eq!(
            NotFound::Server("*.x\n".into()).to_string(),
            "No such server: *.x "
        );
        assert_eq!(NotFound::NoConfig.to_string(), "No network config");
    }
}
