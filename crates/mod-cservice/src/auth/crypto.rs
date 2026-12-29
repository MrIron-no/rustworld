//! GNUWorld's password, SCRAM and TOTP primitives, byte for byte.
//!
//! - Passwords (`isPasswordRight`, cservice.cc 6654-6710; `CryptPass`, 8888-8925; NEWPASSCommand.cc 87-127): the
//!   stored value is 8 salt characters followed by the 32 lowercase hex digits of MD5(salt + password), over the
//!   password's bytes. cservice-api writes the same form (internal/auth/password/password_md5.go); its bcrypt read
//!   path is not GNUWorld's and is not read here. A stored value shorter than 9 bytes never matches.
//! - SCRAM records (`make_scram_sha256_record`, cservice_crypt.cc 223-268): `SCRAM-SHA-256$<iterations>:<b64
//!   salt>$<b64 StoredKey>:<b64 ServerKey>`, PBKDF2-HMAC-SHA256 over the password's raw bytes (no SASLprep), 4096
//!   iterations and a 16-byte salt (cservice_config.h 125, 131); parsed as `parse_scram_sha256_record` (138-221),
//!   and checked against a password at login to refresh a stale record (R25).
//! - TOTP (`oath_totp_validate(key, len, time(NULL), 30, 0, 1, token)`, cservice.cc 7161-7174): RFC 6238 with
//!   HMAC-SHA1, a 30-second step, one step either side, as many digits as the token has (liboath accepts 6 to 8).
//!   No replay protection, as GNUWorld.
//!
//! Salts and generated passwords come from the operating system's random source over GNUWorld's alphabets (where
//! GNUWorld uses `rand()` with an index that never picks the alphabet's first character: specs/cservice-deviations.md
//! R12). Comparisons of secrets are constant-time.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use rand::TryRng;
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// The salt alphabet of `CryptPass` and NEWPASS (cservice.cc 8891, NEWPASSCommand.cc 43).
pub const SALT_ALPHABET: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.$*_";

/// The alphabet of HELLO's generated passwords (HELLOCommand.cc 27).
pub const PASSWORD_ALPHABET: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// The salt length of a stored password (cservice.cc 6672, 8894).
pub const SALT_LEN: usize = 8;

/// `CRYPT_ITERATIONS` (cservice_config.h 125).
pub const SCRAM_ITERATIONS: u32 = 4096;

/// The most PBKDF2 iterations a parsed SCRAM record may ask for (R32: a record written by another party must not make
/// a login cost minutes; GNUWorld's parser takes any `int`).
pub const SCRAM_MAX_ITERATIONS: i32 = 100_000;

/// `CRYPT_SALT_LEN` (cservice_config.h 131).
pub const SCRAM_SALT_LEN: usize = 16;

/// The prefix of a SCRAM record (cservice_crypt.cc 167, 254).
pub const SCRAM_PREFIX: &str = "SCRAM-SHA-256$";

/// The TOTP time step, seconds (cservice.cc 7170).
pub const TOTP_STEP: u64 = 30;

/// The random source failed (GNUWorld's `RAND_bytes failed`, cservice_crypt.cc 233-234).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the random source failed: {0}")]
pub struct RandomError(String);

impl RandomError {
    /// The error with `why`.
    pub fn new(why: impl Into<String>) -> RandomError {
        RandomError(why.into())
    }
}

/// `len` bytes from the operating system's random source.
pub fn random_bytes(len: usize) -> Result<Vec<u8>, RandomError> {
    let mut buf = vec![0u8; len];
    rand::rngs::SysRng
        .try_fill_bytes(&mut buf)
        .map_err(|e| RandomError(e.to_string()))?;
    Ok(buf)
}

/// `len` characters drawn uniformly from `alphabet` (1 to 256 characters; any other length is an error), from the
/// random source.
pub fn random_string(alphabet: &[u8], len: usize) -> Result<String, RandomError> {
    if alphabet.is_empty() || alphabet.len() > 256 {
        return Err(RandomError(format!(
            "an alphabet of {} characters",
            alphabet.len()
        )));
    }
    let n = alphabet.len();
    // The largest multiple of `n` that fits in a byte: bytes at or above it are drawn again, so there is no bias.
    let limit = 256 - 256 % n;
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_bytes(len.saturating_mul(2))? {
            if usize::from(b) < limit && out.len() < len {
                out.push(char::from(alphabet[usize::from(b) % n]));
            }
        }
    }
    Ok(out)
}

/// The lowercase hex of MD5(`salt` + `plain`), as GNUWorld prints the digest (cservice.cc 6693-6702).
pub fn md5_hex(salt: &[u8], plain: &[u8]) -> String {
    let mut h = Md5::new();
    h.update(salt);
    h.update(plain);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `isPasswordRight` (cservice.cc 6654-6710): whether `typed` is the password of the stored value `stored`.
pub fn password_matches(stored: &str, typed: &str) -> bool {
    let stored = stored.as_bytes();
    if stored.len() < SALT_LEN + 1 {
        return false;
    }
    let (salt, digest) = stored.split_at(SALT_LEN);
    let computed = md5_hex(salt, typed.as_bytes());
    digest.ct_eq(computed.as_bytes()).into()
}

/// The stored value of `plain` with `salt` (the 8 salt characters, then the hex digest).
pub fn password_with_salt(salt: &str, plain: &str) -> String {
    format!("{salt}{}", md5_hex(salt.as_bytes(), plain.as_bytes()))
}

/// `CryptPass` (cservice.cc 8888-8925) and NEWPASS's hash (NEWPASSCommand.cc 87-127): a new 8-character salt from
/// [`SALT_ALPHABET`] and the stored value of `plain`. Without GNUWorld's `CryptPass` trailing NUL (its `ends` written
/// into the result, cservice.cc 8921-8924), which cuts the INSERT that HELLO sends at the password.
pub fn make_password(plain: &str) -> Result<String, RandomError> {
    Ok(password_with_salt(
        &random_string(SALT_ALPHABET, SALT_LEN)?,
        plain,
    ))
}

/// The check digit of the failed-login alert (cservice.cc 7281-7299): the sum, modulo 256, of the bytes of
/// MD5(the stored value's first 8 characters + `typed`); 0 when the stored value is shorter than 9 bytes.
pub fn failed_login_checksum(stored: &str, typed: &str) -> u8 {
    let stored = stored.as_bytes();
    if stored.len() < SALT_LEN + 1 {
        return 0;
    }
    let mut h = Md5::new();
    h.update(&stored[..SALT_LEN]);
    h.update(typed.as_bytes());
    h.finalize().iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

type HmacSha256 = Hmac<Sha256>;

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    // HMAC takes a key of any length; `new_from_slice` never fails for it.
    let mut mac = match HmacSha256::new_from_slice(key) {
        Ok(m) => m,
        Err(_) => return [0; 32],
    };
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// PBKDF2-HMAC-SHA256 (RFC 8018 5.2) of `password` and `salt` with `iterations`, one 32-byte block: OpenSSL's
/// `PKCS5_PBKDF2_HMAC` as `pbkdf2_sha256` calls it (cservice_crypt.cc 104-112).
///
/// `iterations` is clamped to 1 to [`SCRAM_MAX_ITERATIONS`].
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let iterations = iterations.clamp(1, SCRAM_MAX_ITERATIONS as u32);
    let mut u = hmac_sha256(password, &[salt, &1u32.to_be_bytes()]);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac_sha256(password, &[&u]);
        for (o, b) in out.iter_mut().zip(u.iter()) {
            *o ^= b;
        }
    }
    out
}

/// A parsed SCRAM record (`ScramParsed`, cservice_crypt.h). Its `Debug` shows the iterations only.
#[derive(Clone, PartialEq, Eq)]
pub struct ScramRecord {
    /// The PBKDF2 iterations.
    pub iterations: i32,
    /// The salt.
    pub salt: Vec<u8>,
    /// `StoredKey`: SHA-256 of `HMAC(SaltedPassword, "Client Key")`.
    pub stored_key: Vec<u8>,
    /// `ServerKey`: `HMAC(SaltedPassword, "Server Key")`.
    pub server_key: Vec<u8>,
}

impl std::fmt::Debug for ScramRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScramRecord")
            .field("iterations", &self.iterations)
            .field("salt", &"<redacted>")
            .field("stored_key", &"<redacted>")
            .field("server_key", &"<redacted>")
            .finish()
    }
}

/// The SCRAM record of `plain` with `salt` and [`SCRAM_ITERATIONS`] (cservice_crypt.cc 236-265).
pub fn scram_record_with_salt(plain: &str, salt: &[u8]) -> String {
    let salted = pbkdf2_sha256(plain.as_bytes(), salt, SCRAM_ITERATIONS);
    let client_key = hmac_sha256(&salted, &[b"Client Key"]);
    let stored_key: [u8; 32] = Sha256::digest(client_key).into();
    let server_key = hmac_sha256(&salted, &[b"Server Key"]);
    format!(
        "{SCRAM_PREFIX}{SCRAM_ITERATIONS}:{}${}:{}",
        STANDARD.encode(salt),
        STANDARD.encode(stored_key),
        STANDARD.encode(server_key)
    )
}

/// `make_scram_sha256_record` (cservice_crypt.cc 223-268): the record of `plain` with a new 16-byte salt.
pub fn make_scram_record(plain: &str) -> Result<String, RandomError> {
    Ok(scram_record_with_salt(
        plain,
        &random_bytes(SCRAM_SALT_LEN)?,
    ))
}

/// Whether SCRAM record `rec` is the record of `plain` (R25): it parses ([`parse_scram_record`]) and its `StoredKey`
/// and `ServerKey` are those of `plain` with the record's own salt and iterations, compared in constant time. An
/// empty or malformed record matches nothing.
pub fn scram_record_matches(rec: &str, plain: &str) -> bool {
    let Ok(parsed) = parse_scram_record(rec) else {
        return false;
    };
    let iterations = u32::try_from(parsed.iterations).unwrap_or(1);
    let salted = pbkdf2_sha256(plain.as_bytes(), &parsed.salt, iterations);
    let client_key = hmac_sha256(&salted, &[b"Client Key"]);
    let stored_key: [u8; 32] = Sha256::digest(client_key).into();
    let server_key = hmac_sha256(&salted, &[b"Server Key"]);
    let stored_ok: bool = parsed.stored_key.as_slice().ct_eq(&stored_key).into();
    let server_ok: bool = parsed.server_key.as_slice().ct_eq(&server_key).into();
    stored_ok & server_ok
}

/// `b64decode` (cservice_crypt.cc 45-87, without the printable check): a length that is a multiple of 4 and only
/// base64 characters, standard padding.
fn b64decode(s: &str) -> Result<Vec<u8>, &'static str> {
    if !s.len().is_multiple_of(4) {
        return Err("bad base64 length");
    }
    if !s
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'=')
    {
        return Err("invalid base64 character");
    }
    STANDARD.decode(s).map_err(|_| "bad base64")
}

/// `parse_scram_sha256_record` (cservice_crypt.cc 160-221), with its error texts.
pub fn parse_scram_record(rec: &str) -> Result<ScramRecord, &'static str> {
    let rest = rec.strip_prefix(SCRAM_PREFIX).ok_or("bad prefix")?;
    let (iterations, rest) = rest.split_once(':').ok_or("bad record (no ':')")?;
    // `std::from_chars` into an int: an optional '-' and digits, nothing else.
    let digits = iterations.strip_prefix('-').unwrap_or(iterations);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("bad iterations");
    }
    let iterations: i32 = iterations.parse().map_err(|_| "bad iterations")?;
    if !(1..=SCRAM_MAX_ITERATIONS).contains(&iterations) {
        return Err("iterations out of range");
    }
    let (salt, rest) = rest.split_once('$').ok_or("bad record (no '$')")?;
    let (stored, server) = rest.split_once(':').ok_or("bad record (no second ':')")?;
    let salt = b64decode(salt)?;
    let stored_key = b64decode(stored)?;
    let server_key = b64decode(server)?;
    if stored_key.len() != 32 {
        return Err("storedKey wrong size");
    }
    if server_key.len() != 32 {
        return Err("serverKey wrong size");
    }
    Ok(ScramRecord {
        iterations,
        salt,
        stored_key,
        server_key,
    })
}

/// liboath's `oath_base32_decode` of a TOTP key: spaces dropped, letters upper-cased, the padding `=` optional; the
/// bits of a last partial byte are dropped. `None` for any other character or an impossible length.
pub fn base32_decode(key: &str) -> Option<Vec<u8>> {
    let chars: Vec<u8> = key
        .bytes()
        .filter(|b| *b != b' ')
        .map(|b| b.to_ascii_uppercase())
        .collect();
    let body = chars
        .iter()
        .rposition(|b| *b != b'=')
        .map_or(&chars[..0], |last| &chars[..=last]);
    let padded = chars.len() - body.len();
    if padded > 6
        || (padded > 0 && !chars.len().is_multiple_of(8))
        || matches!(body.len() % 8, 1 | 3 | 6)
    {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in body {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        acc = (acc << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// RFC 4648 base32 of `bytes` (`oath_base32_encode`): upper case, `=` padding only past the last whole 5-byte group
/// (none for SET TOTP's 20 bytes, V4).
pub fn base32_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    for group in bytes.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..group.len()].copy_from_slice(group);
        let n = buf.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
        // The characters that carry a bit of the group: 8 for 5 bytes, 2, 4, 5, 7 for 1 to 4.
        let used = (group.len() * 8).div_ceil(5);
        for i in 0..8 {
            if i < used {
                let v = (n >> (35 - 5 * i)) & 0x1f;
                out.push(char::from(ALPHABET[v as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The RFC 4226 HOTP value of `key` at `counter` with `digits` digits (HMAC-SHA1, dynamic truncation); `None` for
/// other than 6 to 8 digits (liboath's `OATH_INVALID_DIGITS`).
pub fn hotp(key: &[u8], counter: u64, digits: u32) -> Option<String> {
    if !(6..=8).contains(&digits) {
        return None;
    }
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(key).ok()?;
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let offset = usize::from(h[19] & 0x0f);
    let code =
        u32::from_be_bytes([h[offset], h[offset + 1], h[offset + 2], h[offset + 3]]) & 0x7fff_ffff;
    let modulus = 10u32.checked_pow(digits)?;
    Some(format!(
        "{:0width$}",
        code % modulus,
        width = digits as usize
    ))
}

/// Why a TOTP key cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TotpKeyError {
    /// The key is empty (cservice-api refuses it too; specs/cservice-deviations.md R11).
    #[error("the TOTP key is empty")]
    Empty,
    /// The key is not base32 (`oath_base32_decode` fails: GNUWorld's `AUTH_ERROR`, cservice.cc 7164-7166).
    #[error("the TOTP key is not base32")]
    NotBase32,
}

/// `oath_totp_validate(key, len, now, 30, 0, 1, token)` (cservice.cc 7161-7174) for the base32 key `key`: whether
/// `token` is the TOTP of the step of `unix_now` or of the one before or after it. A token of other than 6 to 8
/// digits never is (liboath's `OATH_INVALID_DIGITS`). An unusable key is an error.
pub fn totp_valid(key: &str, token: &str, unix_now: u64) -> Result<bool, TotpKeyError> {
    let secret = base32_decode(key).ok_or(TotpKeyError::NotBase32)?;
    if secret.is_empty() {
        return Err(TotpKeyError::Empty);
    }
    let digits = token.len();
    if !(6..=8).contains(&digits) {
        return Ok(false);
    }
    let step = unix_now / TOTP_STEP;
    let mut ok = false;
    for counter in [step.checked_sub(1), Some(step), step.checked_add(1)]
        .into_iter()
        .flatten()
    {
        if let Some(expected) = hotp(&secret, counter, digits as u32) {
            ok |= bool::from(expected.as_bytes().ct_eq(token.as_bytes()));
        }
    }
    Ok(ok)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
