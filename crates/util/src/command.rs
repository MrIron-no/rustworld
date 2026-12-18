//! Command argument parsing helpers: whitespace tokens of a command line, a case-insensitive command table with
//! aliases, a numeric-argument check, and the account gate that decides who may use a module's commands.

use std::collections::{BTreeMap, BTreeSet};

/// The whitespace-separated tokens of one command line, keeping the line so [`Tokens::rest`] can return a trailing
/// argument with its original spacing.
///
/// # Examples
///
/// ```
/// use rustworld_util::command::Tokens;
///
/// let t = Tokens::new("  gline  *@bad.example   spamming,  go  away ");
/// assert_eq!(t.len(), 5);
/// assert_eq!(t.upper(0).as_deref(), Some("GLINE"));
/// assert_eq!(t.get(1), Some("*@bad.example"));
/// assert_eq!(t.rest(2), Some("spamming,  go  away"));
/// assert_eq!(t.get(5), None);
/// ```
#[derive(Debug, Clone)]
pub struct Tokens<'a> {
    line: &'a str,
    /// Byte range `(start, end)` of each token in `line`.
    spans: Vec<(usize, usize)>,
}

impl<'a> Tokens<'a> {
    /// `line` split on ASCII whitespace; leading, trailing and repeated whitespace yields no empty tokens.
    pub fn new(line: &'a str) -> Tokens<'a> {
        let mut spans = Vec::new();
        let mut start = None;
        for (i, b) in line.bytes().enumerate() {
            match (b.is_ascii_whitespace(), start) {
                (true, Some(s)) => {
                    spans.push((s, i));
                    start = None;
                }
                (false, None) => start = Some(i),
                _ => {}
            }
        }
        if let Some(s) = start {
            spans.push((s, line.len()));
        }
        Tokens { line, spans }
    }

    /// Number of tokens.
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// Whether the line has no tokens (it is empty or all whitespace).
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Token `i`, or `None` past the last token.
    pub fn get(&self, i: usize) -> Option<&'a str> {
        let &(start, end) = self.spans.get(i)?;
        self.line.get(start..end)
    }

    /// Token `i` in ASCII uppercase, or `None` past the last token.
    pub fn upper(&self, i: usize) -> Option<String> {
        self.get(i).map(str::to_ascii_uppercase)
    }

    /// The rest of the line from the start of token `i`, with its inner spacing kept as written and trailing
    /// whitespace dropped; `None` past the last token. Suits a free-text last argument such as a reason.
    pub fn rest(&self, i: usize) -> Option<&'a str> {
        let &(start, _) = self.spans.get(i)?;
        let &(_, end) = self.spans.last()?;
        self.line.get(start..end)
    }
}

/// One command of a [`CommandTable`]: its name, handler, argument count and help text.
#[derive(Debug, Clone)]
pub struct CommandSpec<H> {
    /// Canonical name, as listed in help.
    pub name: &'static str,
    /// What runs the command; its type is up to the module.
    pub handler: H,
    /// Fewest arguments (tokens after the command word) the command accepts.
    pub min_args: usize,
    /// Argument syntax shown in usage replies, e.g. `<nick> [reason]`.
    pub syntax: &'static str,
    /// One-line description shown in help.
    pub help: &'static str,
}

/// Commands by name, looked up ASCII case-insensitively, with optional aliases.
///
/// mod-ccontrol uses its own table instead, because its commands carry levels, rights and database aliases.
#[derive(Debug, Clone)]
pub struct CommandTable<H> {
    /// Specs by ASCII-uppercased name.
    commands: BTreeMap<String, CommandSpec<H>>,
    /// Canonical names by ASCII-uppercased alias.
    aliases: BTreeMap<String, &'static str>,
}

impl<H> Default for CommandTable<H> {
    fn default() -> Self {
        CommandTable {
            commands: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }
}

impl<H> CommandTable<H> {
    /// An empty table.
    pub fn new() -> CommandTable<H> {
        CommandTable::default()
    }

    /// Adds `spec` under its name, replacing a command of the same name.
    pub fn add(&mut self, spec: CommandSpec<H>) {
        self.commands.insert(spec.name.to_ascii_uppercase(), spec);
    }

    /// Makes `alias` look up the command `name`. The alias is not listed by [`CommandTable::iter`].
    pub fn alias(&mut self, alias: &'static str, name: &'static str) {
        self.aliases.insert(alias.to_ascii_uppercase(), name);
    }

    /// The command named `word`, or aliased by it, compared ASCII case-insensitively.
    pub fn lookup(&self, word: &str) -> Option<&CommandSpec<H>> {
        let key = word.to_ascii_uppercase();
        self.commands.get(&key).or_else(|| {
            let name = self.aliases.get(&key)?;
            self.commands.get(&name.to_ascii_uppercase())
        })
    }

    /// Every command in name order, without aliases.
    pub fn iter(&self) -> impl Iterator<Item = &CommandSpec<H>> {
        self.commands.values()
    }
}

/// The services accounts allowed to use a module, compared ASCII case-insensitively (like `strcasecmp`, so `[]\~`
/// and `{}|^` stay distinct). A sender without an account is always denied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountGate {
    /// The permitted accounts, ASCII-lowercased.
    pub permitted: BTreeSet<String>,
}

impl AccountGate {
    /// A gate permitting `accounts`. An empty list denies everyone.
    pub fn new(accounts: impl IntoIterator<Item = impl AsRef<str>>) -> AccountGate {
        AccountGate {
            permitted: accounts
                .into_iter()
                .map(|a| a.as_ref().to_ascii_lowercase())
                .collect(),
        }
    }

    /// Whether `account` (the sender's services account, `None` when not logged in) may use the module.
    pub fn allows(&self, account: Option<&str>) -> bool {
        account.is_some_and(|a| self.permitted.contains(&a.to_ascii_lowercase()))
    }
}

/// Whether `s` consists of ASCII digits only (GNUWorld's `IsNumeric`, true for an empty string).
pub fn is_numeric(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn tokens_split_on_whitespace() {
        let t = Tokens::new("  kick\t#chan  nick \r\n");
        assert_eq!(t.len(), 3);
        assert!(!t.is_empty());
        assert_eq!(t.get(0), Some("kick"));
        assert_eq!(t.get(1), Some("#chan"));
        assert_eq!(t.get(2), Some("nick"));
        assert_eq!(t.upper(0).as_deref(), Some("KICK"));
    }

    #[test]
    fn empty_and_blank_lines_have_no_tokens() {
        for line in ["", "   ", "\t \n"] {
            let t = Tokens::new(line);
            assert!(t.is_empty());
            assert_eq!(t.len(), 0);
            assert_eq!(t.get(0), None);
            assert_eq!(t.rest(0), None);
        }
    }

    #[test]
    fn rest_keeps_inner_spacing() {
        let t = Tokens::new("a  b   c");
        assert_eq!(t.rest(0), Some("a  b   c"));
        assert_eq!(t.rest(1), Some("b   c"));
        assert_eq!(t.rest(2), Some("c"));
    }

    #[test]
    fn rest_trims_trailing_but_starts_at_the_token() {
        let t = Tokens::new("   ban  *!*@x   being  rude \t ");
        assert_eq!(t.rest(0), Some("ban  *!*@x   being  rude"));
        assert_eq!(t.rest(2), Some("being  rude"));
    }

    #[test]
    fn out_of_range_is_none() {
        let t = Tokens::new("one two");
        assert_eq!(t.get(2), None);
        assert_eq!(t.upper(2), None);
        assert_eq!(t.rest(2), None);
        assert_eq!(t.rest(usize::MAX), None);
    }

    fn spec(name: &'static str) -> CommandSpec<u8> {
        CommandSpec {
            name,
            handler: 0,
            min_args: 1,
            syntax: "<x>",
            help: "does x",
        }
    }

    fn table() -> CommandTable<u8> {
        let mut t = CommandTable::new();
        t.add(spec("WHOIS"));
        t.add(spec("ACCESS"));
        t.add(spec("BAN"));
        t.alias("KB", "BAN");
        t
    }

    #[test]
    fn lookup_is_case_insensitive() {
        let t = table();
        assert_eq!(t.lookup("whois").unwrap().name, "WHOIS");
        assert_eq!(t.lookup("WhoIs").unwrap().name, "WHOIS");
        assert_eq!(t.lookup("ACCESS").unwrap().min_args, 1);
        assert!(t.lookup("nope").is_none());
        assert!(t.lookup("").is_none());
    }

    #[test]
    fn lookup_follows_aliases() {
        let t = table();
        assert_eq!(t.lookup("kb").unwrap().name, "BAN");
        assert_eq!(t.lookup("KB").unwrap().name, "BAN");
    }

    #[test]
    fn alias_to_unknown_command_finds_nothing() {
        let mut t = table();
        t.alias("ghost", "MISSING");
        assert!(t.lookup("GHOST").is_none());
    }

    #[test]
    fn iter_is_in_name_order_without_aliases() {
        let names: Vec<&str> = table().iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["ACCESS", "BAN", "WHOIS"]);
    }

    #[test]
    fn gate_is_ascii_case_insensitive() {
        let g = AccountGate::new(["MrIron", "admin2"]);
        assert_eq!(
            g.permitted,
            BTreeSet::from(["mriron".to_owned(), "admin2".to_owned()])
        );
        assert!(g.allows(Some("mriron")));
        assert!(g.allows(Some("MRIRON")));
        assert!(g.allows(Some("Admin2")));
        assert!(!g.allows(Some("other")));
    }

    #[test]
    fn gate_keeps_rfc1459_specials_distinct() {
        let g = AccountGate::new(vec!["a[b]".to_owned()]);
        assert!(g.allows(Some("A[B]")));
        assert!(!g.allows(Some("a{b}")));
    }

    #[test]
    fn gate_denies_anonymous_senders() {
        assert!(!AccountGate::new(["mriron"]).allows(None));
    }

    #[test]
    fn empty_gate_denies_everyone() {
        let g = AccountGate::new(Vec::<String>::new());
        assert!(!g.allows(Some("mriron")));
        assert!(!g.allows(Some("")));
        assert!(!g.allows(None));
    }

    #[test]
    fn is_numeric_is_digits_only() {
        assert!(is_numeric("042"));
        assert!(is_numeric(""));
        assert!(!is_numeric("4x"));
        assert!(!is_numeric("-4"));
    }
}
