//! Random clone identities, as GNUWorld draws them: a nick of random length from `'A'..'z'`, an ident from
//! `fakeuser` (with `~` for `-i`), a host from `fakehost`, an account from `fakeaccount` (for `-r`).
//!
//! Every draw takes the module's [`StdRng`], seeded from the wall clock in production ([`seed`]) and fixed in tests,
//! so a test sees the same identities on every run.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::ops::RangeInclusive;

use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use rustworld_core::UserSpec;
use rustworld_mesh::State;
use rustworld_util::irc::{casefold, valid_nick};

use crate::commands::CloneSettings;
use crate::config::Config;

/// The characters of a clone nick: ASCII 65 (`A`) to 121 (`y`), GNUWorld's `randomChar` (`'A' + rand() % ('z' -
/// 'A')`). Every one is a valid nick character, the first included.
pub const NICK_CHARS: RangeInclusive<u8> = b'A'..=b'y';

/// How many nicks [`nick`] draws at most looking for one that is valid and not taken; the last is kept
/// whatever it is (the core refuses a nick in use, and the clone comes back `Refused`).
pub const NICK_ATTEMPTS: usize = 16;

/// The seed of the production RNG: the wall clock in unix ms.
pub fn seed() -> u64 {
    rustworld_util::time::now_unix_ms()
}

/// An RNG seeded with `seed`.
pub fn rng(seed: u64) -> StdRng {
    StdRng::seed_from_u64(seed)
}

/// A nick of random length `min..=max` (`max` raised to `min` when smaller) of [`NICK_CHARS`] (GNUWorld's
/// `randomNick`).
pub fn random_nick(rng: &mut StdRng, min: usize, max: usize) -> String {
    let len = rng.random_range(min..=max.max(min));
    (0..len)
        .map(|_| char::from(rng.random_range(NICK_CHARS)))
        .collect()
}

/// A clone nick of `cfg`'s length bounds, drawn again while it is not a valid IRC nick, is a nick in `state` or is in
/// `taken` (casefolded nicks already drawn for the same burst), at most [`NICK_ATTEMPTS`] times.
pub fn nick(rng: &mut StdRng, cfg: &Config, state: &State, taken: &BTreeSet<String>) -> String {
    let mut nick = String::new();
    for _ in 0..NICK_ATTEMPTS {
        nick = random_nick(rng, cfg.minnicklength, cfg.maxnicklength);
        let folded = casefold(&nick);
        if valid_nick(&nick) && !state.nicks.contains_key(&folded) && !taken.contains(&folded) {
            break;
        }
    }
    nick
}

/// The user modes of a clone introduced as `settings`: `clonemode` (with a `+` added when it has none) then `k`,
/// `o` and `x` for `-k`, `-o` and `-x`, as GNUWorld appends them, each letter once.
pub fn umodes(cfg: &Config, settings: &CloneSettings) -> String {
    let mut modes = if cfg.clonemode.starts_with('+') {
        cfg.clonemode.clone()
    } else {
        format!("+{}", cfg.clonemode)
    };
    for (on, letter) in [
        (settings.mode_k, 'k'),
        (settings.mode_o, 'o'),
        (settings.mode_x, 'x'),
    ] {
        if on && !modes.contains(letter) {
            modes.push(letter);
        }
    }
    modes
}

/// A random IPv4 address for a clone whose host is a name, as GNUWorld gives its clones a random IP: the clones of
/// one load spread over many addresses, so connection limits (mod.ccontrol's, or other services') do not see them as
/// one host. Drawn from 198.18.0.0/15, the range set aside for benchmarking (RFC 2544), so that no clone shares a
/// limit group with a real user and no service G-lines a real range for them; never ending in `.0` or `.255`.
fn random_ip(rng: &mut StdRng) -> IpAddr {
    let [b, c] = rng.random::<[u8; 2]>();
    let d = rng.random_range(1..=254);
    IpAddr::V4(Ipv4Addr::new(198, 18 | (b & 1), c, d))
}

/// One of `values` at random; empty when there are none (the config requires at least one).
fn pick(rng: &mut StdRng, values: &[String]) -> String {
    values.choose(rng).cloned().unwrap_or_default()
}

/// The user to ask of the core for a clone introduced as `settings`, under `tag`: a random [`nick`] not in `taken`
/// (added to it, casefolded), ident (`~` first for `-i`), host (also its IP when it parses as one, else a random IPv4
/// address, as GNUWorld gives its clones) and, for `-r`, account; [`umodes`]; `clonedescription` as real name.
pub fn identity(
    rng: &mut StdRng,
    cfg: &Config,
    settings: &CloneSettings,
    state: &State,
    taken: &mut BTreeSet<String>,
    tag: u64,
) -> UserSpec {
    let nick = nick(rng, cfg, state, taken);
    taken.insert(casefold(&nick));
    let user = pick(rng, &cfg.fakeuser);
    let ident = if settings.ident {
        format!("~{user}")
    } else {
        user
    };
    let host = pick(rng, &cfg.fakehost);
    let ip = host.parse::<IpAddr>().unwrap_or_else(|_| random_ip(rng));
    let account = settings.mode_r.then(|| pick(rng, &cfg.fakeaccount));
    UserSpec {
        tls: true,
        tag,
        nick,
        ident,
        host,
        ip: Some(ip),
        realname: cfg.clonedescription.clone(),
        umodes: umodes(cfg, settings),
        account,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    fn config(extra: &str) -> Config {
        let lists = "fakehost = [\"clone.example\", \"10.9.8.7\", \"2001:db8::1\"]\n\
                     fakeuser = [\"bill\", \"ted\"]\nfakeaccount = [\"rwclone1\", \"rwclone2\"]\n";
        Config::parse(&toml::from_str(&format!("{lists}{extra}")).unwrap()).unwrap()
    }

    #[test]
    fn nicks_respect_the_length_bounds_and_are_valid() {
        let cfg = config("minnicklength = 3\nmaxnicklength = 15");
        let mut rng = rng(1);
        let mut lengths = std::collections::BTreeSet::new();
        for _ in 0..2000 {
            let n = nick(&mut rng, &cfg, &State::new(), &BTreeSet::new());
            assert!((3..=15).contains(&n.len()), "{n}");
            assert!(valid_nick(&n), "{n}");
            assert!(n.bytes().all(|b| NICK_CHARS.contains(&b)), "{n}");
            lengths.insert(n.len());
        }
        assert_eq!(lengths, (3..=15).collect());
    }

    #[test]
    fn every_nick_character_is_drawn() {
        let mut rng = rng(2);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..500 {
            seen.extend(random_nick(&mut rng, 9, 9).bytes());
        }
        assert_eq!(seen, NICK_CHARS.collect());
    }

    #[test]
    fn a_nick_in_the_state_is_drawn_again() {
        let cfg = config("minnicklength = 1\nmaxnicklength = 2");
        // The nick the seed draws first, then a state holding it.
        let first = random_nick(&mut rng(3), 1, 2);
        let state = StateBuilder::new()
            .user(1, &first.to_ascii_lowercase(), "u", "h.example", "10.0.0.1")
            .build();
        let again = nick(&mut rng(3), &cfg, &state, &BTreeSet::new());
        assert_ne!(casefold(&again), casefold(&first));
    }

    #[test]
    fn a_nick_already_taken_is_drawn_again() {
        let cfg = config("minnicklength = 1\nmaxnicklength = 2");
        let first = random_nick(&mut rng(3), 1, 2);
        let taken = BTreeSet::from([casefold(&first)]);
        let again = nick(&mut rng(3), &cfg, &State::new(), &taken);
        assert_ne!(casefold(&again), casefold(&first));
    }

    #[test]
    fn identities_add_their_nick_to_the_taken_ones() {
        let cfg = config("minnicklength = 1\nmaxnicklength = 2");
        let mut r = rng(8);
        let mut taken = BTreeSet::new();
        let nicks: Vec<String> = (0..20)
            .map(|t| {
                identity(
                    &mut r,
                    &cfg,
                    &CloneSettings::default(),
                    &State::new(),
                    &mut taken,
                    t,
                )
                .nick
            })
            .collect();
        let distinct: BTreeSet<String> = nicks.iter().map(|n| casefold(n)).collect();
        assert_eq!(distinct.len(), 20, "{nicks:?}");
        assert_eq!(taken, distinct);
    }

    #[test]
    fn the_same_seed_draws_the_same_identities() {
        let cfg = config("");
        let s = CloneSettings {
            mode_r: true,
            ..CloneSettings::default()
        };
        let draw = |seed| {
            let mut r = rng(seed);
            (0..20)
                .map(|t| identity(&mut r, &cfg, &s, &State::new(), &mut BTreeSet::new(), t))
                .collect::<Vec<_>>()
        };
        assert_eq!(draw(42), draw(42));
        assert_ne!(draw(42), draw(43));
    }

    #[test]
    fn identities_come_from_the_config_lists() {
        let cfg = config("clonedescription = \"a clone\"");
        let mut r = rng(4);
        let plain = CloneSettings::default();
        let tilde = CloneSettings {
            ident: true,
            mode_r: true,
            ..CloneSettings::default()
        };
        for tag in 0..200 {
            let u = identity(
                &mut r,
                &cfg,
                &plain,
                &State::new(),
                &mut BTreeSet::new(),
                tag,
            );
            assert_eq!(u.tag, tag);
            assert!(cfg.fakeuser.contains(&u.ident), "{}", u.ident);
            assert!(cfg.fakehost.contains(&u.host), "{}", u.host);
            assert_eq!(u.account, None);
            assert_eq!(u.realname, "a clone");
            let t = identity(
                &mut r,
                &cfg,
                &tilde,
                &State::new(),
                &mut BTreeSet::new(),
                tag,
            );
            let user = t.ident.strip_prefix('~').unwrap();
            assert!(cfg.fakeuser.iter().any(|f| f == user));
            assert!(cfg.fakeaccount.contains(t.account.as_ref().unwrap()));
        }
    }

    #[test]
    fn a_host_that_is_an_ip_is_also_the_ip_and_a_name_gets_a_random_one() {
        let cfg = config("");
        let mut r = rng(5);
        let mut seen = std::collections::BTreeSet::new();
        let mut random = std::collections::BTreeSet::new();
        for tag in 0..200 {
            let u = identity(
                &mut r,
                &cfg,
                &CloneSettings::default(),
                &State::new(),
                &mut BTreeSet::new(),
                tag,
            );
            match u.host.as_str() {
                "clone.example" => {
                    let Some(IpAddr::V4(ip)) = u.ip else {
                        panic!("no random IPv4 for {u:?}");
                    };
                    let [a, b, _, d] = ip.octets();
                    assert!(
                        a == 198 && (b == 18 || b == 19),
                        "{ip} not in 198.18.0.0/15"
                    );
                    assert!(d != 0 && d != 255, "{ip}");
                    random.insert(ip);
                }
                ip => assert_eq!(u.ip, Some(ip.parse().unwrap())),
            }
            seen.insert(u.host);
        }
        assert_eq!(seen.len(), 3);
        // The clones with a name for a host do not share one address, and spread over the whole range.
        assert!(random.len() > 50, "{}", random.len());
        for b in [18, 19] {
            assert!(
                random.iter().any(|ip| ip.octets()[1] == b),
                "none in 198.{b}"
            );
        }
    }

    #[test]
    fn flags_add_their_user_modes() {
        let cfg = config("clonemode = \"+iw\"");
        let flags = |k, o, x| CloneSettings {
            mode_k: k,
            mode_o: o,
            mode_x: x,
            mode_r: true,
            ..CloneSettings::default()
        };
        assert_eq!(umodes(&cfg, &CloneSettings::default()), "+iw");
        assert_eq!(umodes(&cfg, &flags(true, false, false)), "+iwk");
        assert_eq!(umodes(&cfg, &flags(true, true, true)), "+iwkox");
        assert_eq!(umodes(&cfg, &flags(false, true, true)), "+iwox");
        assert_eq!(
            umodes(&config("clonemode = \"\""), &flags(false, false, true)),
            "+x"
        );
        assert_eq!(
            umodes(&config("clonemode = \"+dx\""), &flags(false, false, true)),
            "+dx"
        );
        let mut r = rng(6);
        let u = identity(
            &mut r,
            &cfg,
            &flags(true, false, true),
            &State::new(),
            &mut BTreeSet::new(),
            0,
        );
        assert_eq!(u.umodes, "+iwkx");
    }
}
