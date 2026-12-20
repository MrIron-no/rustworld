//! C's `atoi` and `atof`, as GNUWorld reads the numbers of its commands: the longest leading number, 0 without one.

/// C's `atoi` on a word: an optional sign and the leading digits, 0 without any; out of range it saturates to
/// `i64::MAX` or `i64::MIN`, as glibc's `strtol` (which its `atoi` calls) does to `LONG_MAX` and `LONG_MIN`.
pub(crate) fn atoi(word: &str) -> i64 {
    let (negative, digits) = match word.as_bytes().first() {
        Some(b'-') => (true, &word[1..]),
        Some(b'+') => (false, &word[1..]),
        _ => (false, word),
    };
    // Accumulated towards the sign, so a negative overflow saturates to i64::MIN as glibc's strtol does to LONG_MIN.
    digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, d| {
            let d = i64::from(d - b'0');
            let n = n.saturating_mul(10);
            if negative {
                n.saturating_sub(d)
            } else {
                n.saturating_add(d)
            }
        })
}

/// C's `atoi` into an `int`, as the SPAM commands read their numbers: leading blanks skipped, the `long` glibc's
/// `strtol` saturates to reduced to its low 32 bits.
pub(crate) fn atoi_i32(word: &str) -> i32 {
    // `as` keeps the low bits, as C's conversion from `long` to `int` does.
    atoi(word.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c'])) as i32
}

/// C's `atoi` stored in an `unsigned short` (GNUWorld's `realCutoff` and `maxChans`): the `int` reduced modulo 2^16.
pub(crate) fn atoi_u16(word: &str) -> u16 {
    // `as` keeps the low bits, as C's conversions to `int` and then to `unsigned short` do.
    atoi(word) as i32 as u16
}

/// C's `atoi` stored in an `unsigned int` (GNUWorld's `channelCutoff`): the `int` reduced modulo 2^32.
pub(crate) fn atoi_u32(word: &str) -> u32 {
    atoi(word) as i32 as u32
}

/// C's `atof` on a word: the longest leading decimal number (sign, digits, a fraction, an exponent), or `inf`,
/// `infinity` or `nan` in any case; 0 without any. Hexadecimal floats are not read.
pub(crate) fn atof(word: &str) -> f64 {
    let b = word.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let rest = word[i..].to_ascii_lowercase();
    for special in ["infinity", "inf", "nan"] {
        if rest.starts_with(special) {
            let v = if special == "nan" {
                f64::NAN
            } else {
                f64::INFINITY
            };
            return if b.first() == Some(&b'-') { -v } else { v };
        }
    }
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - start
    };
    let mut mantissa = digits(&mut i);
    if b.get(i) == Some(&b'.') {
        i += 1;
        mantissa += digits(&mut i);
    }
    if mantissa == 0 {
        return 0.0;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if digits(&mut j) > 0 {
            i = j;
        }
    }
    word[..i].parse().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atoi_reads_like_c() {
        for (word, n) in [
            ("300", 300),
            ("300abc", 300),
            ("abc", 0),
            ("", 0),
            ("-5", -5),
            ("+7", 7),
            ("99999999999999999999999", i64::MAX),
            ("-99999999999999999999999", i64::MIN),
            ("-9223372036854775808", i64::MIN),
        ] {
            assert_eq!(atoi(word), n, "{word}");
        }
        assert_eq!(atoi_u16("-1"), 65_535);
        assert_eq!(atoi_u16("70000"), 4464);
        assert_eq!(atoi_u16("x"), 0);
        assert_eq!(atoi_u32("-1"), u32::MAX);
        assert_eq!(atoi_u32("12"), 12);
    }

    /// The SPAM commands' `atoi` into an `int` (SPAMCommand.cc): leading blanks skipped, as C's; glibc's `strtol`
    /// saturates and the `int` keeps the low 32 bits.
    #[test]
    fn atoi_i32_reads_like_c() {
        for (word, n) in [
            ("60", 60),
            (" 5", 5),
            ("-3x", -3),
            ("x", 0),
            ("4294967297", 1),
            ("99999999999999999999", -1),
            // strtol saturates a negative overflow to LONG_MIN, whose low 32 bits are 0.
            ("-99999999999999999999", 0),
            ("-9223372036854775808", 0),
            ("-9223372036854775807", 1),
        ] {
            assert_eq!(atoi_i32(word), n, "{word}");
        }
    }

    #[test]
    fn atof_reads_like_c() {
        for (word, v) in [
            ("0.75", 0.75),
            ("1", 1.0),
            (".5x", 0.5),
            ("2.", 2.0),
            ("-0.25", -0.25),
            ("+3e2", 300.0),
            ("1e", 1.0),
            ("1e+", 1.0),
            ("7E-1z", 0.7),
            ("abc", 0.0),
            ("", 0.0),
            (".", 0.0),
            ("-", 0.0),
            ("INF", f64::INFINITY),
            ("-infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(atof(word).to_bits(), v.to_bits(), "{word}");
        }
        assert!(atof("nan").is_nan() && atof("-NaN").is_nan());
    }
}
