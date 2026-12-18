//! IP address and CIDR helpers.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// Why [`Cidr::parse`] or [`Cidr::mask`] rejected its input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CidrError {
    /// The address part is not an IPv4 or IPv6 address.
    #[error("invalid IP address: {0}")]
    InvalidAddress(String),
    /// The part after the `/` is not a decimal prefix length.
    #[error("invalid prefix length: {0}")]
    InvalidPrefix(String),
    /// The prefix length is longer than the address family allows (32 for IPv4, 128 for IPv6).
    #[error("prefix length /{bits} is too long (at most /{max})")]
    PrefixTooLong {
        /// The prefix length given.
        bits: u8,
        /// The longest prefix the address family allows.
        max: u8,
    },
}

/// The prefix length a bare IPv6 address (one without `/bits`) gets: a /64, because that is the usual size of one
/// site's network, so a single address stands for everyone on that site.
const BARE_V6_BITS: u8 = 64;

/// The bits a prefix of an IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) spends before the IPv4 part begins.
const MAPPED_PREFIX_BITS: u8 = 96;

/// The network address of the IPv4-mapped range `::ffff:0:0/96`.
const V4_MAPPED_RANGE: u128 = 0xffff_0000_0000;

/// The network address of the IPv4-compatible range `::/96`.
const V4_COMPATIBLE_RANGE: u128 = 0;

/// The number of bits in an address of `ip`'s family.
fn family_bits(ip: &IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// The prefix length a bare address (one without `/bits`) of `ip`'s family gets: /32 for IPv4 and /64 for IPv6.
fn default_bits(ip: &IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => BARE_V6_BITS,
    }
}

/// A CIDR block: a network address with its host bits zeroed, and a prefix length that fits its family.
///
/// Blocks order by address (every IPv4 block before every IPv6 block) and then by prefix length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cidr {
    addr: IpAddr,
    bits: u8,
}

impl Cidr {
    /// Parses `addr/bits` or a bare `addr`, for IPv4 or IPv6 (`1.2.3.4/24`, `1.2.3.4`, `2001:db8::/32`,
    /// `2001:db8::1`). A bare IPv4 address is a /32 and a bare IPv6 address a /64. Host bits are zeroed, so
    /// `1.2.3.4/24` becomes `1.2.3.0/24`.
    ///
    /// An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) is treated as the IPv4 address it carries: bare, it is the
    /// IPv4 /32 `a.b.c.d/32`; with a prefix of 96 bits or more, `::ffff:a.b.c.d/N` is the IPv4 block
    /// `a.b.c.d/(N-96)`. A prefix shorter than 96 reaches beyond the mapped range, so that block stays IPv6.
    ///
    /// # Errors
    ///
    /// [`CidrError::InvalidAddress`] when the address part is not an IP address, [`CidrError::InvalidPrefix`] when
    /// the part after `/` is not a decimal number, and [`CidrError::PrefixTooLong`] when it exceeds the family.
    ///
    /// # Examples
    ///
    /// ```
    /// use rustworld_util::ip::Cidr;
    ///
    /// let block = Cidr::parse("192.0.2.77/24")?;
    /// assert_eq!(block.to_string(), "192.0.2.0/24");
    /// assert_eq!(Cidr::parse("2001:db8::1")?.to_string(), "2001:db8::/64");
    /// assert_eq!(Cidr::parse("::ffff:192.0.2.1")?.to_string(), "192.0.2.1/32");
    /// assert!(Cidr::parse("192.0.2.0/33").is_err());
    /// # Ok::<(), rustworld_util::ip::CidrError>(())
    /// ```
    pub fn parse(s: &str) -> Result<Self, CidrError> {
        let (addr, bits) = match s.split_once('/') {
            Some((addr, bits)) => (addr, Some(bits)),
            None => (s, None),
        };
        let ip = IpAddr::from_str(addr).map_err(|_| CidrError::InvalidAddress(addr.to_owned()))?;
        let canonical = ip.to_canonical();
        let bits = match bits {
            // `u8::from_str` alone would also accept a leading `+`.
            Some(b) if !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()) => b
                .parse::<u8>()
                .map_err(|_| CidrError::InvalidPrefix(b.to_owned()))?,
            Some(b) => return Err(CidrError::InvalidPrefix(b.to_owned())),
            None => return Self::mask_exact(canonical, default_bits(&canonical)),
        };
        if canonical != ip && (MAPPED_PREFIX_BITS..=128).contains(&bits) {
            return Self::mask_exact(canonical, bits - MAPPED_PREFIX_BITS);
        }
        Self::mask_exact(ip, bits)
    }

    /// Parses the host of a ban or G-line mask as an IRC server reads it when it is an address: an `addr/bits` block
    /// (as [`Cidr::parse`]), a whole address (a /32 for IPv4, a /128 for IPv6, an IPv4-mapped address as its IPv4
    /// /32), or a glob of whole leading parts followed by `*`: `10.1.*` (or `10.1.*.*`) is `10.1.0.0/16`, and
    /// `2001:db8:*` is `2001:db8::/32`. A glob takes one to three IPv4 octets, or one to seven IPv6 groups written
    /// without `::`.
    ///
    /// # Errors
    ///
    /// [`CidrError::InvalidAddress`] for anything else: a host name, a glob elsewhere than at the end (`10.*.1.2`,
    /// `10.1*`), or a malformed address; and the errors of [`Cidr::parse`] for a block.
    ///
    /// # Examples
    ///
    /// ```
    /// use rustworld_util::ip::Cidr;
    ///
    /// assert_eq!(Cidr::parse_ip_mask("10.1.*")?.to_string(), "10.1.0.0/16");
    /// assert_eq!(Cidr::parse_ip_mask("2001:db8:*")?.to_string(), "2001:db8::/32");
    /// assert_eq!(Cidr::parse_ip_mask("2001:db8::1")?.to_string(), "2001:db8::1/128");
    /// assert!(Cidr::parse_ip_mask("*.example.com").is_err());
    /// # Ok::<(), rustworld_util::ip::CidrError>(())
    /// ```
    pub fn parse_ip_mask(s: &str) -> Result<Self, CidrError> {
        let invalid = || CidrError::InvalidAddress(s.to_owned());
        if s.contains('/') {
            return Self::parse(s);
        }
        if !s.contains('*') {
            let ip = IpAddr::from_str(s).map_err(|_| invalid())?.to_canonical();
            return Self::mask_exact(ip, family_bits(&ip));
        }
        let v6 = s.contains(':');
        let (sep, radix, max_parts, part_bits) = if v6 {
            (':', 16, 7, 16)
        } else {
            ('.', 10, 3, 8)
        };
        // The glob is a run of `*` and separators ending the mask, starting with one separator and a `*`.
        let head = s.trim_end_matches(['*', sep]);
        let tail = s.get(head.len()..).unwrap_or_default();
        if !tail.starts_with(sep)
            || !tail.get(1..).is_some_and(|t| t.starts_with('*'))
            || head.is_empty()
        {
            return Err(invalid());
        }
        let parts: Vec<&str> = head.split(sep).collect();
        let max_digits = if v6 { 4 } else { 3 };
        if parts.len() > max_parts
            || parts.iter().any(|p| {
                p.is_empty() || p.len() > max_digits || !p.chars().all(|c| c.is_digit(radix))
            })
        {
            return Err(invalid());
        }
        let mut value: u128 = 0;
        for part in &parts {
            let n = u128::from_str_radix(part, radix).map_err(|_| invalid())?;
            if n >= 1 << part_bits {
                return Err(invalid());
            }
            value = (value << part_bits) | n;
        }
        let count = u32::try_from(parts.len()).map_err(|_| invalid())?;
        let bits = u8::try_from(count * part_bits).map_err(|_| invalid())?;
        let ip = if v6 {
            IpAddr::V6(Ipv6Addr::from(value << (128 - u32::from(bits))))
        } else {
            let v4 = u32::try_from(value << (32 - u32::from(bits))).map_err(|_| invalid())?;
            IpAddr::V4(Ipv4Addr::from(v4))
        };
        Self::mask_exact(ip, bits)
    }

    /// The block of `bits` leading bits around `ip`: `ip` with its host bits zeroed. Fails when `bits` is longer
    /// than the address family (32 for IPv4, 128 for IPv6).
    ///
    /// An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) is first turned into the IPv4 address it carries, and `bits`
    /// counts IPv4 bits: `Cidr::mask(::ffff:1.2.3.4, 24)` is `1.2.3.0/24`.
    pub fn mask(ip: IpAddr, bits: u8) -> Result<Self, CidrError> {
        Self::mask_exact(ip.to_canonical(), bits)
    }

    /// [`Cidr::mask`] without the IPv4-mapped conversion.
    fn mask_exact(ip: IpAddr, bits: u8) -> Result<Self, CidrError> {
        let max = family_bits(&ip);
        if bits > max {
            return Err(CidrError::PrefixTooLong { bits, max });
        }
        let addr = match ip {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(u32::from(v4) & v4_netmask(bits))),
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & v6_netmask(bits))),
        };
        Ok(Self { addr, bits })
    }

    /// The network address, host bits zeroed.
    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    /// The prefix length.
    pub fn bits(&self) -> u8 {
        self.bits
    }

    /// True when `ip` lies inside this block. Addresses of the other family never match, except that an
    /// IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) is also tried as the IPv4 address it carries.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::net::IpAddr;
    /// use rustworld_util::ip::Cidr;
    ///
    /// let block = Cidr::parse("192.0.2.0/24")?;
    /// assert!(block.contains("192.0.2.200".parse::<IpAddr>()?));
    /// assert!(block.contains("::ffff:192.0.2.200".parse::<IpAddr>()?));
    /// assert!(!block.contains("198.51.100.1".parse::<IpAddr>()?));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.contains_exact(ip)
            || (ip.to_canonical() != ip && self.contains_exact(ip.to_canonical()))
    }

    /// The prefix length, counted in IPv4 bits, of the IPv4 addresses this block covers; `None` when it covers none.
    ///
    /// An IPv4 block covers its own prefix. An IPv6 block covers IPv4 addresses when it overlaps the IPv4-mapped
    /// range `::ffff:0:0/96` or the IPv4-compatible range `::/96` (IRC servers read `::a.b.c.d` as the IPv4 address
    /// `a.b.c.d` too): a block inside such a range covers the IPv4 block of its bits past 96, and a block of fewer
    /// than 96 bits holding such a range covers every IPv4 address (`Some(0)`). So `::/64` and `::ffff:0:0/80`,
    /// narrow as IPv6 blocks go, both cover all of IPv4.
    pub fn ipv4_coverage(&self) -> Option<u8> {
        let IpAddr::V6(addr) = self.addr else {
            return Some(self.bits);
        };
        let addr = u128::from(addr);
        let overlaps = |range: u128| {
            let bits = self.bits.min(MAPPED_PREFIX_BITS);
            addr & v6_netmask(bits) == range & v6_netmask(bits)
        };
        (overlaps(V4_MAPPED_RANGE) || overlaps(V4_COMPATIBLE_RANGE))
            .then(|| self.bits.saturating_sub(MAPPED_PREFIX_BITS))
    }

    /// [`Cidr::contains`] without the IPv4-mapped conversion.
    fn contains_exact(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                u32::from(ip) & v4_netmask(self.bits) == u32::from(net)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                u128::from(ip) & v6_netmask(self.bits) == u128::from(net)
            }
            _ => false,
        }
    }
}

/// The IPv4 netmask of a `bits`-long prefix (`bits` at most 32).
fn v4_netmask(bits: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0)
}

/// The IPv6 netmask of a `bits`-long prefix (`bits` at most 128).
fn v6_netmask(bits: u8) -> u128 {
    u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0)
}

impl FromStr for Cidr {
    type Err = CidrError;

    /// Same as [`Cidr::parse`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for Cidr {
    /// Writes the canonical `addr/bits`, such as `1.2.3.0/24` or `2001:db8::/32`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.bits)
    }
}

/// The shortest prefix length a G-line on an address of `ip`'s family may use: 16 for IPv4 and 32 for IPv6. Callers
/// refuse wider (shorter-prefix) masks, which would cover too much of the network. An IPv4-mapped IPv6 address
/// (`::ffff:a.b.c.d`) counts as IPv4, matching how [`Cidr::mask`] reads it.
pub fn min_bits(ip: &IpAddr) -> u8 {
    match ip.to_canonical() {
        IpAddr::V4(_) => 16,
        IpAddr::V6(_) => 32,
    }
}

/// Whether a G-line on `cidr` would be wider than [`min_bits`] allows: its prefix is shorter than its family's
/// minimum, or it covers IPv4 addresses ([`Cidr::ipv4_coverage`]) through a block wider than the IPv4 minimum. An
/// IPv6 block that holds the IPv4-mapped range is as wide as the IPv4 block it covers, however long its prefix.
pub fn wider_than_min_bits(cidr: &Cidr) -> bool {
    let v4_min = min_bits(&IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    cidr.bits() < min_bits(&cidr.addr()) || cidr.ipv4_coverage().is_some_and(|bits| bits < v4_min)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn cidr(s: &str) -> Cidr {
        Cidr::parse(s).unwrap()
    }

    #[test]
    fn parse_v4() {
        let c = cidr("1.2.3.4/24");
        assert_eq!((c.addr(), c.bits()), (ip("1.2.3.0"), 24));
        assert_eq!(c.to_string(), "1.2.3.0/24");
        assert_eq!(cidr("1.2.3.4").to_string(), "1.2.3.4/32");
        assert_eq!(cidr("10.0.0.0/8").to_string(), "10.0.0.0/8");
        assert_eq!(cidr("1.2.3.4/0").to_string(), "0.0.0.0/0");
        assert_eq!(cidr("1.2.3.4/32").to_string(), "1.2.3.4/32");
        assert_eq!(
            "1.2.3.4/16".parse::<Cidr>().unwrap().to_string(),
            "1.2.0.0/16"
        );
    }

    #[test]
    fn parse_v6() {
        assert_eq!(cidr("2001:db8::/32").to_string(), "2001:db8::/32");
        assert_eq!(cidr("2001:db8:ffff::1/32").to_string(), "2001:db8::/32");
        let bare = cidr("2001:db8::1");
        assert_eq!(bare.bits(), 64);
        assert_eq!(bare.to_string(), "2001:db8::/64");
        assert_eq!(cidr("2001:db8::1/128").to_string(), "2001:db8::1/128");
    }

    #[test]
    fn parse_rejects() {
        assert_eq!(
            Cidr::parse("1.2.3.4/33"),
            Err(CidrError::PrefixTooLong { bits: 33, max: 32 })
        );
        assert_eq!(
            Cidr::parse("2001:db8::/129"),
            Err(CidrError::PrefixTooLong {
                bits: 129,
                max: 128
            })
        );
        for bad in [
            "",
            "garbage",
            "1.2.3",
            "1.2.3.4/",
            "1.2.3.4/x",
            "1.2.3.4/+8",
            "1.2.3.4/-1",
            "1.2.3.4/24/8",
            "/24",
            "1.2.3.4 /24",
            "1.2.3.4/999",
            "2001:db8::/32x",
            "*.example.com",
        ] {
            assert!(Cidr::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            Cidr::parse("garbage").unwrap_err().to_string(),
            "invalid IP address: garbage"
        );
    }

    #[test]
    fn mask_constructor() {
        assert_eq!(
            Cidr::mask(ip("192.168.77.9"), 20).unwrap().to_string(),
            "192.168.64.0/20"
        );
        assert_eq!(
            Cidr::mask(ip("2001:db8::1"), 129),
            Err(CidrError::PrefixTooLong {
                bits: 129,
                max: 128
            })
        );
        assert_eq!(
            Cidr::mask(ip("1.2.3.4"), 33),
            Err(CidrError::PrefixTooLong { bits: 33, max: 32 })
        );
    }

    #[test]
    fn contains() {
        let c = cidr("1.2.3.0/24");
        assert!(c.contains(ip("1.2.3.255")));
        assert!(!c.contains(ip("1.2.4.0")));
        assert!(!c.contains(ip("2001:db8::1")));
        assert!(c.contains(ip("::ffff:1.2.3.4")));
        assert!(!c.contains(ip("::ffff:1.2.4.4")));
        assert!(cidr("0.0.0.0/0").contains(ip("255.255.255.255")));
        let v6 = cidr("2001:db8::/32");
        assert!(v6.contains(ip("2001:db8:1::5")));
        assert!(!v6.contains(ip("2001:db9::")));
        assert!(!v6.contains(ip("1.2.3.4")));
        // A mapped /96 is the whole IPv4 space.
        let all_v4 = cidr("::ffff:0.0.0.0/96");
        assert_eq!(all_v4.to_string(), "0.0.0.0/0");
        assert!(all_v4.contains(ip("::ffff:1.2.3.4")));
        assert!(all_v4.contains(ip("1.2.3.4")));
        // Below /96 the block stays IPv6 and still holds mapped addresses.
        assert!(cidr("::ffff:0.0.0.0/95").contains(ip("::ffff:1.2.3.4")));
        assert!(cidr("2001:db8::1").contains(ip("2001:db8::ffff")));
    }

    #[test]
    fn parse_v4_mapped() {
        let bare = cidr("::ffff:1.2.3.4");
        assert_eq!((bare.addr(), bare.bits()), (ip("1.2.3.4"), 32));
        assert_eq!(bare.to_string(), "1.2.3.4/32");
        assert_eq!(cidr("::ffff:1.2.3.4/120").to_string(), "1.2.3.0/24");
        assert_eq!(cidr("::ffff:1.2.3.4/128").to_string(), "1.2.3.4/32");
        assert_eq!(cidr("::ffff:1.2.3.4/96").to_string(), "0.0.0.0/0");
        let v6 = cidr("::ffff:1.2.3.4/95");
        assert!(v6.addr().is_ipv6());
        assert_eq!(v6.bits(), 95);
        assert_eq!(v6.to_string(), "::fffe:0:0/95");
        assert_eq!(cidr("::ffff:1.2.3.4/80").to_string(), "::/80");
        assert_eq!(
            Cidr::parse("::ffff:1.2.3.4/129"),
            Err(CidrError::PrefixTooLong {
                bits: 129,
                max: 128
            })
        );
    }

    #[test]
    fn mask_v4_mapped() {
        assert_eq!(
            Cidr::mask(ip("::ffff:1.2.3.4"), 24).unwrap().to_string(),
            "1.2.3.0/24"
        );
        assert_eq!(
            Cidr::mask(ip("::ffff:1.2.3.4"), 32).unwrap().to_string(),
            "1.2.3.4/32"
        );
        assert_eq!(
            Cidr::mask(ip("::ffff:1.2.3.4"), 33),
            Err(CidrError::PrefixTooLong { bits: 33, max: 32 })
        );
    }

    #[test]
    fn ordering() {
        let mut v = [
            cidr("2001:db8::/32"),
            cidr("10.0.0.0/8"),
            cidr("1.2.3.0/24"),
            cidr("1.2.3.0/16"),
        ];
        v.sort();
        let s: Vec<String> = v.iter().map(ToString::to_string).collect();
        assert_eq!(
            s,
            ["1.2.0.0/16", "1.2.3.0/24", "10.0.0.0/8", "2001:db8::/32"]
        );
    }

    #[test]
    fn ipv4_coverage_of_blocks() {
        assert_eq!(cidr("10.0.0.0/8").ipv4_coverage(), Some(8));
        assert_eq!(cidr("1.2.3.4").ipv4_coverage(), Some(32));
        // Blocks holding the whole IPv4-mapped (or IPv4-compatible) range cover all of IPv4.
        for wide in [
            "::/0",
            "::/32",
            "::/48",
            "::/64",
            "::/80",
            "::ffff:0:0/80",
            "::ffff:0:0/95",
            "::/95",
            "::/96",
        ] {
            assert_eq!(cidr(wide).ipv4_coverage(), Some(0), "{wide}");
        }
        // Inside the IPv4-compatible range, the bits past 96 are IPv4 bits.
        assert_eq!(cidr("::10.0.0.0/104").ipv4_coverage(), Some(8));
        assert_eq!(cidr("::1.2.3.0/120").ipv4_coverage(), Some(24));
        // Blocks outside both ranges cover no IPv4 address.
        for none in ["2001:db8::/32", "2000::/8", "::1:0:0:0/80", "::fffe:0:0/96"] {
            assert_eq!(cidr(none).ipv4_coverage(), None, "{none}");
        }
    }

    #[test]
    fn blocks_wider_than_min_bits() {
        for wide in [
            "10.0.0.0/15",
            "0.0.0.0/0",
            "2001:db8::/31",
            "::/32",
            "::/64",
            "::ffff:0:0/80",
            "::ffff:0:0/95",
            "::/95",
            "::10.0.0.0/104",
        ] {
            assert!(wider_than_min_bits(&cidr(wide)), "{wide}");
        }
        for ok in [
            "10.0.0.0/16",
            "1.2.3.4",
            "2001:db8::/32",
            "2001:db8::1",
            "::1.2.0.0/112",
            "::ffff:1.2.3.0/120",
        ] {
            assert!(!wider_than_min_bits(&cidr(ok)), "{ok}");
        }
    }

    #[test]
    fn parse_ip_mask_reads_globs_and_whole_addresses() {
        for (mask, block) in [
            ("10.1.2.3", "10.1.2.3/32"),
            ("10.1.2.*", "10.1.2.0/24"),
            ("10.1.*", "10.1.0.0/16"),
            ("10.1.*.*", "10.1.0.0/16"),
            ("10.*", "10.0.0.0/8"),
            ("10.**.*", "10.0.0.0/8"),
            ("10.1.2.0/23", "10.1.2.0/23"),
            ("2001:db8::1", "2001:db8::1/128"),
            ("2001:db8::/48", "2001:db8::/48"),
            ("2001:db8:*", "2001:db8::/32"),
            ("2001:db8:1:*:*", "2001:db8:1::/48"),
            ("::ffff:10.1.2.3", "10.1.2.3/32"),
        ] {
            assert_eq!(
                Cidr::parse_ip_mask(mask).unwrap().to_string(),
                block,
                "{mask}"
            );
        }
        for bad in [
            "*",
            "*.*",
            "10.1*",
            "10.1**",
            "10..*",
            "10.*.1.2",
            "10.1.2.3.*",
            "10.1.2.3*",
            "256.*",
            "1.2.3",
            "2001::*",
            "2001:db8*",
            "*:*",
            "1:2:3:4:5:6:7:8:*",
            "host.example",
            "*.example",
            "10.1.2.3/33",
            "",
        ] {
            assert!(Cidr::parse_ip_mask(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn min_bits_per_family() {
        assert_eq!(min_bits(&ip("1.2.3.4")), 16);
        assert_eq!(min_bits(&ip("2001:db8::1")), 32);
        assert_eq!(min_bits(&ip("::ffff:1.2.3.4")), 16);
    }
}
