//! Patterns and masks: the events' regular expressions (decision 1: `fancy-regex` with a backtrack limit, where
//! GNUWorld compiles PCRE2) and GNUWorld's `match()` for the exclusions.
//!
//! GNUWorld's PCRE2 runs without UTF or UCP on the text's bytes: `\d`, `\w`, `\s` and `\b` are ASCII, `.` is one byte
//! and `(?i)` folds ASCII only. The patterns here are compiled the same way (`fancy-regex`'s ASCII bytes mode) and
//! matched on the text's UTF-8 bytes, so a character outside ASCII is several bytes to a pattern, as it is to
//! GNUWorld's when its clients send UTF-8.

use fancy_regex::{BytesMode, Regex, RegexBuilder};
use rustworld_util::ip::Cidr;
use rustworld_util::mask::glob_match;

/// How many backtracking steps one match may take before it gives up (and counts as no match, as a PCRE2 error does
/// in GNUWorld's `pcre2_match`, `dronescan.cc` 3021-3024). A pattern without lookaround or backreferences never
/// backtracks: `fancy-regex` hands it to the `regex` crate, which runs in linear time.
pub const BACKTRACK_LIMIT: usize = 100_000;

/// A compiled event pattern.
#[derive(Debug, Clone)]
pub struct Pattern(Regex);

impl Pattern {
    /// Compiles `source`, without case when `caseless` (GNUWorld's `PCRE2_CASELESS`, `dronescan.cc` 2524); the
    /// error text when it does not compile.
    pub fn compile(source: &str, caseless: bool) -> Result<Pattern, String> {
        RegexBuilder::new(source)
            .bytes_mode(BytesMode::Ascii)
            .case_insensitive(caseless)
            .backtrack_limit(BACKTRACK_LIMIT)
            .build()
            .map(Pattern)
            .map_err(|e| e.to_string())
    }

    /// Whether `text` matches anywhere in it; a match that runs out of backtracking is no match.
    pub fn is_match(&self, text: &str) -> bool {
        self.0.is_match(text.as_bytes()).unwrap_or(false)
    }
}

/// GNUWorld's `match(mask, text)` (`libgnuworld/match.cc` 32-57, 96-114) for an exclusion: whether `text` (a nick, an
/// IP or a channel, none of which has an `@`) matches `mask`.
///
/// - An empty mask or text matches nothing.
/// - A mask with an `@` is a `user@host` mask and matches no such text.
/// - When both parse as addresses (ircu's `ipmask_parse`: an address, a block `addr/bits`, or a glob of whole leading
///   parts such as `10.1.*`), the text matches when the mask's block holds it, and never by glob.
/// - Otherwise it is an IRC glob without case.
pub fn gnu_match(mask: &str, text: &str) -> bool {
    if mask.is_empty() || text.is_empty() || mask.contains('@') || text.contains('@') {
        return false;
    }
    if let (Ok(block), Ok(addr)) = (Cidr::parse_ip_mask(mask), Cidr::parse_ip_mask(text)) {
        return block.contains(addr.addr());
    }
    glob_match(mask, text)
}
