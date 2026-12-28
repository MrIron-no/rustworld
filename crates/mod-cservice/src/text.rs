//! GNUWorld's text helpers that the read commands use: `prettyDuration` (libgnuworld/misc.cc 521-537), C's `ctime`
//! (in UTC, specs/cservice-deviations.md S10(b)), GNUWorld's `match` (libgnuworld/match.cc 32-75, 96-205) and
//! `Channel::getModeString` (src/Channel.cc 467-526), and the mask checks of MODE and KICK (`IsNumeric`,
//! `validUserMask`, `validCIDRLength`: libgnuworld/misc.cc 185-192, 300-333), and SUSPEND's `IsTimeSpec` and
//! `extractTime` (198-249).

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

/// `IsNumeric(s)` (libgnuworld/misc.cc 185-192): every character an ASCII digit (so the empty string is numeric).
pub fn is_numeric(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_digit())
}

/// `IsTimeSpec(s)` (libgnuworld/misc.cc 198-219): the first character a digit, then only digits and at most one of
/// `s`, `m`, `h` and `d` (any case). The empty string is a time spec (GNUWorld's loop never runs).
pub fn is_time_spec(s: &str) -> bool {
    let mut units = 0;
    for (i, c) in s.bytes().enumerate() {
        let c = c.to_ascii_lowercase();
        if i == 0 && !c.is_ascii_digit() {
            return false;
        }
        if !c.is_ascii_digit() && !matches!(c, b's' | b'm' | b'h' | b'd') {
            return false;
        }
        if !c.is_ascii_digit() {
            units += 1;
        }
        if units > 1 {
            return false;
        }
    }
    true
}

/// `extractTime(length, defaultUnits)` (libgnuworld/misc.cc 225-249) in seconds: a last character `d`, `h`, `m` or `s`
/// (any case) is the unit and is dropped, else the unit is `default_units` (0 meaning 1); the rest is read with C's
/// `atoi` (an `int`: glibc's `strtol` narrowed) and multiplied as GNUWorld's `unsigned int`, so the result is never
/// negative. Only the last character is read as a unit: `1h30` is `atoi("1h30")` = 1 in the default unit. An empty
/// `length` is 0 (GNUWorld's `substr` would throw; IsTimeSpec keeps it from SUSPEND).
pub fn extract_time(length: &str, default_units: u32) -> i64 {
    let mut units = if default_units == 0 { 1 } else { default_units };
    let mut rest = length;
    if let Some(last) = length.bytes().last() {
        let unit = match last.to_ascii_lowercase() {
            b'd' => Some(24 * 3600),
            b'h' => Some(3600),
            b'm' => Some(60),
            b's' => Some(1),
            _ => None,
        };
        if let Some(u) = unit {
            units = u;
            rest = &length[..length.len() - 1];
        }
    }
    // C's `(int) strtol(...)`: the low 32 bits, then `int * unsigned int` in `unsigned int`.
    let n = crate::store::texts::atoi(rest) as i32 as u32;
    i64::from(n.wrapping_mul(units))
}

/// `validUserMask(mask)` (libgnuworld/misc.cc 300-321): `nick!user@host`, that is two pieces around `@` and two
/// around `!` in the first (empty pieces dropped, as `StringTokenizer` drops them), with a host of at most 255 bytes.
pub fn valid_user_mask(mask: &str) -> bool {
    match pieces(mask, '@').as_slice() {
        [nick_user, host] => pieces(nick_user, '!').len() == 2 && host.len() <= 255,
        _ => false,
    }
}

/// `validCIDRLength(address)` (libgnuworld/misc.cc 323-333): the host of `nick!user@host` (`extractHostIP`), when
/// ircu's `ipmask_parse` (include/Numeric.h 437-592) reads it as an address, is not a block of 1 to 31 bits. An IPv4
/// address counts 96 bits more than its block (it is held IPv4-mapped), so only an IPv6 block or glob can fail.
pub fn valid_cidr_length(address: &str) -> bool {
    let (_, _, host) = nick_user_host(address);
    !ipv6_mask_bits(host).is_some_and(|bits| bits > 0 && bits < 32)
}

/// The bits `ipmask_parse` gives an IPv6 `host` (include/Numeric.h 447-562; a `:` before any `.`), `None` when it
/// does not parse as one or holds an IPv4 tail (which counts 96 bits more, so never under 32):
/// - a glob, `<groups>*` with only `*` and `:` after it and no `::` before it: 16 for each group a `:` ends, and 16
///   for a last group that is not 0;
/// - a block, `<address>/<bits>`: its leading digits after the `/`, at most 128;
/// - an address: 128.
fn ipv6_mask_bits(host: &str) -> Option<u32> {
    if !host.contains(':') || host.contains('.') {
        return None;
    }
    if let Some(star) = host.find('*') {
        let (prefix, rest) = host.split_at(star);
        if !rest.bytes().all(|c| c == b'*' || c == b':')
            || prefix.starts_with(':')
            || prefix.contains("::")
        {
            return None;
        }
        let groups: Vec<&str> = prefix.split(':').collect();
        let mut bits = 0;
        for (i, group) in groups.iter().enumerate() {
            let last = i + 1 == groups.len();
            if !group.bytes().all(|c| c.is_ascii_hexdigit()) || (!last && group.is_empty()) {
                return None;
            }
            let value = if group.is_empty() {
                0
            } else {
                u32::from_str_radix(group, 16).ok()?
            };
            if value > 0xffff {
                return None;
            }
            if !last || value != 0 {
                bits += 16;
            }
        }
        return (bits <= 128).then_some(bits);
    }
    if let Some((addr, after)) = host.split_once('/') {
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() || addr.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let bits: u32 = digits.parse().ok()?;
        return (bits <= 128).then_some(bits);
    }
    host.parse::<std::net::Ipv6Addr>().ok().map(|_| 128)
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
