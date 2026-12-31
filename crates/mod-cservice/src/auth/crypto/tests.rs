//! The primitives against vectors made independently: Python's `hashlib`, cservice-api's tests and the RFCs.

use super::*;

/// A value of `CryptPass`'s shape (cservice.cc 8888-8925: 8 salt characters, then MD5(salt + password) in lowercase
/// hex) and cservice-api's test hash (internal/auth/password/password_test.go 16: `123qwe`) both verify.
/// `python3 -c 'import hashlib; print(hashlib.md5(b"aB3.$*_z" + b"pass word").hexdigest())'` gives
/// `911564100d8cbace44ac72befbca28e2`.
#[test]
fn gnuworld_and_cservice_api_hashes_verify() {
    assert!(password_matches(
        "1234567837a1f6fd442168ba0b6ce86006116f53",
        "123qwe"
    ));
    assert!(!password_matches(
        "1234567837a1f6fd442168ba0b6ce86006116f53",
        "123qwE"
    ));
    let gnuworld = "aB3.$*_z911564100d8cbace44ac72befbca28e2";
    assert!(password_matches(gnuworld, "pass word"));
    assert!(!password_matches(gnuworld, "pass  word"));
    // isPasswordRight compares with the lowercase hex only (cservice.cc 6694-6705): upper case or a trailing byte fails.
    assert!(!password_matches(
        "aB3.$*_z911564100D8CBACE44AC72BEFBCA28E2",
        "pass word"
    ));
    assert!(!password_matches(&format!("{gnuworld}x"), "pass word"));
}

/// A stored value under 9 bytes never matches (cservice.cc 6669-6677), not even the empty password.
#[test]
fn a_short_stored_value_fails() {
    for stored in ["", "12345678", "a"] {
        assert!(!password_matches(stored, ""));
        assert!(!password_matches(stored, "x"));
    }
    assert_eq!(failed_login_checksum("12345678", "x"), 0);
}

/// A new hash verifies, its salt is 8 characters of `CryptPass`'s alphabet (cservice.cc 8891), and two hashes of one
/// password differ.
#[test]
fn new_hashes_verify_and_use_the_alphabet() {
    let a = make_password("secret pass").unwrap();
    let b = make_password("secret pass").unwrap();
    assert_eq!(a.len(), 40);
    assert!(password_matches(&a, "secret pass"));
    assert_ne!(a, b);
    for _ in 0..200 {
        let salt = random_string(SALT_ALPHABET, 8).unwrap();
        assert_eq!(salt.len(), 8);
        assert!(salt.bytes().all(|c| SALT_ALPHABET.contains(&c)), "{salt}");
        let pass = random_string(PASSWORD_ALPHABET, 8).unwrap();
        assert!(pass.bytes().all(|c| c.is_ascii_alphanumeric()), "{pass}");
    }
    // Every character of the alphabet is reachable (GNUWorld's `1 + rand()` index never gives `a`).
    let many = random_string(SALT_ALPHABET, 20_000).unwrap();
    for c in SALT_ALPHABET {
        assert!(many.as_bytes().contains(c), "{}", char::from(*c));
    }
}

/// The alert's check digit (cservice.cc 7286-7299): `python3 -c 'import hashlib;
/// print(sum(hashlib.md5(b"12345678"+b"wrong").digest()) % 256)'` gives 44.
#[test]
fn the_failed_login_checksum() {
    assert_eq!(
        failed_login_checksum("1234567837a1f6fd442168ba0b6ce86006116f53", "wrong"),
        44
    );
}

/// PBKDF2-HMAC-SHA256: RFC 7914 section 11's first vector (P = "passwd", S = "salt", c = 1; its first 32 bytes).
#[test]
fn pbkdf2_matches_rfc_7914() {
    let out = pbkdf2_sha256(b"passwd", b"salt", 1);
    let hex: String = out.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
    );
}

/// `make_scram_sha256_record`'s output for a given salt, computed independently:
/// ```text
/// python3 -I -c 'import hashlib, hmac, base64; s = bytes(range(16));
///   k = hashlib.pbkdf2_hmac("sha256", b"pencil", s, 4096, 32);
///   c = hmac.new(k, b"Client Key", "sha256").digest(); v = hmac.new(k, b"Server Key", "sha256").digest();
///   print("SCRAM-SHA-256$4096:" + base64.b64encode(s).decode() + "$" +
///         base64.b64encode(hashlib.sha256(c).digest()).decode() + ":" + base64.b64encode(v).decode())'
/// ```
#[test]
fn a_scram_record_matches_an_independent_computation() {
    let salt: Vec<u8> = (0..16).collect();
    assert_eq!(
        scram_record_with_salt("pencil", &salt),
        "SCRAM-SHA-256$4096:AAECAwQFBgcICQoLDA0ODw==$zHCdol2044/ZyWzPLi7oxApCkamKw9Z+E4U/QApd/5Y=:\
         dd5peBOitVnLNFu7VmwP+HiDaaw4OUCv396eVCWhYiE="
    );
}

/// A new record parses back (cservice_crypt.cc 160-221) with 4096 iterations and a 16-byte salt; malformed ones are
/// refused with GNUWorld's reasons.
#[test]
fn scram_records_round_trip() {
    let rec = make_scram_record("pencil").unwrap();
    let parsed = parse_scram_record(&rec).unwrap();
    assert_eq!(parsed.iterations, 4096);
    assert_eq!(parsed.salt.len(), 16);
    assert_eq!(scram_record_with_salt("pencil", &parsed.salt), rec);
    assert_ne!(make_scram_record("pencil").unwrap(), rec);
    for (bad, why) in [
        ("SCRAM-SHA-1$4096:AAAA$AAAA:AAAA", "bad prefix"),
        ("SCRAM-SHA-256$4096", "bad record (no ':')"),
        ("SCRAM-SHA-256$+4096:AAAA$AAAA:AAAA", "bad iterations"),
        ("SCRAM-SHA-256$4096:AAAA", "bad record (no '$')"),
        ("SCRAM-SHA-256$4096:AAAA$AAAA", "bad record (no second ':')"),
        ("SCRAM-SHA-256$4096:AAA$AAAA:AAAA", "bad base64 length"),
        ("SCRAM-SHA-256$4096:AAAA$AAAA:AAAA", "storedKey wrong size"),
    ] {
        assert_eq!(parse_scram_record(bad), Err(why), "{bad}");
    }
}

/// R25 (the user's decision of 2026-12-23): a record matches the password it was made from, with its own salt and
/// iterations; another password, a malformed record or none does not.
#[test]
fn scram_records_match_their_password() {
    let rec = make_scram_record("pencil").unwrap();
    assert!(scram_record_matches(&rec, "pencil"));
    assert!(!scram_record_matches(&rec, "pencil2"));
    assert!(!scram_record_matches("", "pencil"));
    assert!(!scram_record_matches("SCRAM-SHA-256$4096:AAAA", "pencil"));
    let salt: Vec<u8> = (0u8..16).collect();
    let fewer = scram_record_with_salt("pencil", &salt).replacen("$4096:", "$4095:", 1);
    assert!(
        !scram_record_matches(&fewer, "pencil"),
        "the iterations count"
    );
}

/// RFC 6238 appendix B (SHA-1, key `12345678901234567890`, base32 `GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ`), 8 digits; the
/// 6-digit values are the same codes modulo 10^6 (Python's `hmac` gives each).
#[test]
fn totp_matches_rfc_6238() {
    let key = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    for (t, eight, six) in [
        (59u64, "94287082", "287082"),
        (1_111_111_109, "07081804", "081804"),
        (1_111_111_111, "14050471", "050471"),
        (1_234_567_890, "89005924", "005924"),
        (2_000_000_000, "69279037", "279037"),
        (20_000_000_000, "65353130", "353130"),
    ] {
        assert_eq!(totp_valid(key, eight, t), Ok(true), "{t}");
        assert_eq!(totp_valid(key, six, t), Ok(true), "{t}");
    }
    // Lower case and spaces in the key are read as liboath reads them.
    assert_eq!(
        totp_valid("gezd gnbv gy3t qojq gezd gnbv gy3t qojq", "287082", 59),
        Ok(true)
    );
}

/// One step either side (`window = 1`, cservice.cc 7170): at t = 59 (step 1) the codes of steps 0 and 2 are taken,
/// step 3's is not. A token of 5 or 9 digits, or with a letter, never is.
#[test]
fn the_totp_window_is_one_step() {
    let key = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    assert_eq!(totp_valid(key, "755224", 59), Ok(true)); // step 0
    assert_eq!(totp_valid(key, "359152", 59), Ok(true)); // step 2
    assert_eq!(totp_valid(key, "969429", 59), Ok(false)); // step 3
    assert_eq!(totp_valid(key, "87082", 59), Ok(false));
    assert_eq!(totp_valid(key, "942870820", 59), Ok(false));
    assert_eq!(totp_valid(key, "28708x", 59), Ok(false));
}

/// An empty key and a key that is not base32 are errors (GNUWorld's `AUTH_ERROR`, cservice.cc 7164-7166; R11).
#[test]
fn bad_totp_keys_are_errors() {
    assert_eq!(totp_valid("", "123456", 59), Err(TotpKeyError::Empty));
    assert_eq!(
        totp_valid("ABC1", "123456", 59),
        Err(TotpKeyError::NotBase32)
    );
    assert_eq!(totp_valid("A", "123456", 59), Err(TotpKeyError::NotBase32));
    assert_eq!(base32_decode("MZXW6==="), Some(b"foo".to_vec()));
    assert_eq!(base32_decode("MZXW6"), Some(b"foo".to_vec()));
}

/// L8, L1: an empty alphabet is an error, not a panic; HOTP of other than 6-8 digits is none; a parsed record's
/// iterations stay within 1 to 100 000 (R32).
#[test]
fn bounds_are_errors_not_panics() {
    assert!(random_string(b"", 8).is_err());
    assert!(
        hotp(b"k", 1, 5).is_none() && hotp(b"k", 1, 10).is_none() && hotp(b"k", 1, 6).is_some()
    );
    let rec = scram_record_with_salt("p", b"salt");
    let tail = rec.strip_prefix("SCRAM-SHA-256$4096").unwrap();
    for bad in ["0", "-1", "100001"] {
        assert_eq!(
            parse_scram_record(&format!("SCRAM-SHA-256${bad}{tail}")),
            Err("iterations out of range")
        );
    }
    assert!(parse_scram_record(&format!("SCRAM-SHA-256$100000{tail}")).is_ok());
}

/// RFC 4648 section 10's base32 vectors (upper case, `=` padding past the last whole 5-byte group), as
/// `oath_base32_encode` gives them; 20 bytes (SET TOTP's key, V4) are 32 characters with no padding.
#[test]
fn base32_encode_matches_rfc_4648() {
    for (plain, encoded) in [
        ("", ""),
        ("f", "MY======"),
        ("fo", "MZXQ===="),
        ("foo", "MZXW6==="),
        ("foob", "MZXW6YQ="),
        ("fooba", "MZXW6YTB"),
        ("foobar", "MZXW6YTBOI======"),
    ] {
        assert_eq!(base32_encode(plain.as_bytes()), encoded, "{plain}");
    }
    assert_eq!(
        base32_encode(b"12345678901234567890"),
        "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
    );
}

/// `base32_decode` reads back what `base32_encode` writes, for every length up to 41 bytes and every byte value.
#[test]
fn base32_round_trips() {
    let bytes: Vec<u8> = (0..=255u8).collect();
    for len in 0..=41 {
        let data: Vec<u8> = bytes
            .iter()
            .cycle()
            .skip(len * 7)
            .take(len)
            .copied()
            .collect();
        assert_eq!(base32_decode(&base32_encode(&data)), Some(data), "{len}");
    }
    let all = base32_encode(&bytes);
    assert_eq!(base32_decode(&all), Some(bytes));
}
