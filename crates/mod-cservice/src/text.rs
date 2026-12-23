//! GNUWorld's text helpers that the read commands use: `prettyDuration` (libgnuworld/misc.cc 521-537), C's `ctime`
//! (in UTC, specs/cservice-deviations.md S10(b)), GNUWorld's `match` (libgnuworld/match.cc 32-75, 96-205) and
//! `Channel::getModeString` (src/Channel.cc 467-526).

use rustworld_mesh::ChannelModes;

/// `prettyDuration(ts)` (libgnuworld/misc.cc 521-537) at local time `now`: `Never` for 0, otherwise the time since
/// `ts` as `%i day%s, %02d:%02d:%02d`. As in C, the fields of a negative difference are negative (`%` truncates),
/// and `day` is singular only for exactly 1.
pub fn pretty_duration(ts: i64, now: i64) -> String {
    if ts == 0 {
        return "Never".to_owned();
    }
    // GNUWorld's `int` arithmetic: the columns read are `INT4`.
    let res = now.wrapping_sub(ts);
    let (secs, mins, hours, days) = (res % 60, (res / 60) % 60, (res / 3600) % 24, res / 86400);
    let plural = if days == 1 { "" } else { "s" };
    format!("{days} day{plural}, {hours:02}:{mins:02}:{secs:02}")
}

/// The day names `asctime` uses, Sunday first.
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The month names `asctime` uses.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// C's `ctime(&secs)` without its newline (cservice.cc 5929-5930 erase it), in UTC (S10(b)): `Www Mmm dd hh:mm:ss
/// yyyy`, the day of the month padded with a space. Times before 1970 are shown as 1970-01-01 00:00:00.
pub fn ctime(secs: i64) -> String {
    let secs = u64::try_from(secs).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 was a Thursday.
    let weekday = DAYS[usize::try_from((days + 4) % 7).unwrap_or(0)];
    let month = MONTHS[usize::try_from(m.saturating_sub(1)).unwrap_or(0)];
    format!(
        "{weekday} {month} {d:>2} {:02}:{:02}:{:02} {y}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

/// ircu's `ToLower` (libgnuworld/ircd_chattr.h 72, match_table.h `ToLowerTab_8859_1`): ASCII letters, `[\]^` to
/// `{|}~`, and the Latin-1 capitals (but `×`) to their small letters.
fn to_lower(c: char) -> char {
    match c {
        'A'..='Z' => c.to_ascii_lowercase(),
        '[' => '{',
        '\\' => '|',
        ']' => '}',
        '^' => '~',
        '\u{c0}'..='\u{de}' if c != '\u{d7}' => char::from_u32(u32::from(c) + 0x20).unwrap_or(c),
        _ => c,
    }
}

/// Nemesi's `match(mask, string)` (libgnuworld/match.cc 96-205) as a test: two addresses compare as an address and a
/// block (`ipmask_parse`, `ipmask_check`); otherwise `*` and `?` are wildcards, `\` escapes only a following `*` or
/// `?` (any other `\` is itself), and characters compare through ircu's `ToLower`. GNUWorld works on bytes, the port
/// on characters: they differ only for a non-ASCII name (a `?` takes one character, not one byte; S16).
fn nemesi(mask: &str, string: &str) -> bool {
    if let Some(inside) = crate::auth::ipr::block_match(mask, string) {
        return inside;
    }
    // The mask as tokens: `None` a `*`, `Some(None)` a `?`, `Some(Some(c))` a literal.
    let mut tokens: Vec<Option<Option<char>>> = Vec::new();
    let mut chars = mask.chars().peekable();
    while let Some(c) = chars.next() {
        tokens.push(match c {
            '*' => None,
            '?' => Some(None),
            '\\' => match chars.peek() {
                Some(&e @ ('*' | '?')) => {
                    chars.next();
                    Some(Some(e))
                }
                _ => Some(Some('\\')),
            },
            _ => Some(Some(c)),
        });
    }
    let text: Vec<char> = string.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < text.len() {
        match tokens.get(pi) {
            Some(None) => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(Some(None)) => {
                pi += 1;
                ti += 1;
            }
            Some(Some(Some(c))) if to_lower(*c) == to_lower(text[ti]) => {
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
    tokens[pi..].iter().all(Option::is_none)
}

/// GNUWorld's `StringTokenizer` split of `s` on `delimiter` (empty pieces dropped).
fn pieces(s: &str, delimiter: char) -> Vec<&str> {
    s.split(delimiter).filter(|p| !p.is_empty()).collect()
}

/// `extractNick`, `extractUser` and `extractHostIP` (libgnuworld/misc.cc 261-298): the parts of `nick!user@host`,
/// each empty when its split does not give exactly two pieces.
fn nick_user_host(address: &str) -> (&str, &str, &str) {
    let at = pieces(address, '@');
    let (nick_user, host) = match at.as_slice() {
        [a, b] => (*a, *b),
        _ => ("", ""),
    };
    let nick = match pieces(address, '!').as_slice() {
        [n, _] => *n,
        _ => "",
    };
    let user = match pieces(nick_user, '!').as_slice() {
        [_, u] => *u,
        _ => "",
    };
    (nick, user, host)
}

/// GNUWorld's `match(const string&, const string&) == 0` (libgnuworld/match.cc 32-57): whether `mask` matches `s`.
/// An empty one matches nothing; two plain names (no `@`) match as Nemesi's `match`; two `nick!user@host` addresses match
/// part by part; a plain name and an address never match.
pub fn gnuworld_match(mask: &str, s: &str) -> bool {
    if mask.is_empty() || s.is_empty() {
        return false;
    }
    match (mask.contains('@'), s.contains('@')) {
        (false, false) => nemesi(mask, s),
        (true, true) => {
            let (mn, mu, mh) = nick_user_host(mask);
            let (sn, su, sh) = nick_user_host(s);
            nemesi(mn, sn) && nemesi(mu, su) && nemesi(mh, sh)
        }
        _ => false,
    }
}

/// GNUWorld's `match(const string& mask, const iClient*) == 0` (libgnuworld/match.cc 59-75): whether `mask` matches a
/// client with `nick` and `ident` and any of `hosts` (GNUWorld's real host, shown host and numeric IP, in that order).
/// A mask without `@` matches nothing; its nick and ident must match as Nemesi's `match`, and its host one of `hosts`
/// (an address and a block compare as such).
pub fn match_client(mask: &str, nick: &str, ident: &str, hosts: &[&str]) -> bool {
    if !mask.contains('@') {
        return false;
    }
    let (mn, mu, mh) = nick_user_host(mask);
    nemesi(mn, nick) && nemesi(mu, ident) && hosts.iter().any(|h| nemesi(mh, h))
}

/// `Channel::getModeString` (src/Channel.cc 467-526) of `modes`: `+`, the letters in GNUWorld's order
/// `t n s p m i r R D c C u M Z`, `k` and `l`, then a space and the arguments: the key in clear followed by a space,
/// the limit with none. GNUWorld's `A` and `U` (the Apass and Upass) do not exist on the mesh, so they are never
/// shown. A channel with no mode gives `"+ "`.
pub fn mode_string(modes: &ChannelModes) -> String {
    let m = modes;
    let mut letters = String::from("+");
    let mut args = String::new();
    for (letter, on) in [
        ('t', m.topic_ops),
        ('n', m.no_external),
        ('s', m.secret),
        ('p', m.private),
        ('m', m.moderated),
        ('i', m.invite_only),
        ('r', m.reg_only),
        ('R', m.registered),
        ('D', m.del_joins),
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
    if let Some(key) = &m.key {
        letters.push('k');
        args.push_str(key);
        args.push(' ');
    }
    if let Some(limit) = m.limit {
        letters.push('l');
        args.push_str(&limit.to_string());
    }
    format!("{letters} {args}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
