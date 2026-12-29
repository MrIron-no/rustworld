//! SET TOTP ON and CONFIRM (SETCommand.cc 349-435, commented out in GNUWorld; specs/cservice-deviations.md V3),
//! behind `allow_irc_totp` and `enable_totp` ([`super::user_route`]). Changed from the commented-out block: no gate,
//! every logged-in user on its own account (V13d); the key 20 bytes of the system's random source (V4, CS-67); the QR
//! line from `totp_qr_url`, left out when it is unset; the texts as response ids 1043-1056 with their typos corrected;
//! the decode error logged without the token; the account flags pushed when TOTP is enabled (V6). As written: the
//! token checked before the `-force` warning, the `false` of the decode error and of a wrong token (V13e).

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use super::invalid_option;
use crate::Cservice;
use crate::auth::crypto::{base32_encode, random_bytes, totp_valid};
use crate::cache::records::{User, user_flags};
use crate::commands::responses::{self, Response};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// The key's length in bytes (SETCommand.cc 359-367: 20).
pub const KEY_BYTES: usize = 20;

/// SET TOTP with `value` (word 2, upper case) for `user`, the sender's: ON or CONFIRM; any other value leaves the
/// branch, `invalid_option` (437-439).
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    value: &str,
) -> bool {
    match value {
        "ON" => on(m, ctx, net, req, user).await,
        "CONFIRM" => confirm(m, ctx, net, req, user).await,
        _ => invalid_option(m, ctx, req),
    }
}

/// RustWorld's response `r` to the sender in its language, its conversions filled with `args`.
fn own(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, r: Response, args: &[Arg<'_>]) {
    let text = m.own_response(req.language, r);
    m.notice(ctx, req.from, &fill(&text, args));
}

/// ON (SETCommand.cc 356-399): enabled already is 1043; else a new key written to `totp_key` (a failure 1044), then
/// the key in base32 (1045) and hex (1046), the QR line (1047) with `totp_qr_url`, the note (1048) and how to confirm
/// (1049, X's nick). All true; the key is never logged.
async fn on(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>, user: &User) -> bool {
    if user.has(user_flags::F_TOTP_ENABLED) {
        own(m, ctx, req, responses::TOTP_ALREADY_ENABLED, &[]);
        return true;
    }
    let bytes = match random_bytes(KEY_BYTES) {
        Ok(b) => b,
        Err(e) => {
            ctx.log_event(
                LogLevel::ERROR,
                None,
                &format!("SET TOTP ON for {}: no random key: {e}", user.user_name),
            );
            own(m, ctx, req, responses::TOTP_ENABLE_FAILED, &[]);
            return true;
        }
    };
    let key = base32_encode(&bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if !m
        .write_user_totp_key(ctx, net, user.id, &key, &req.nick_user_host)
        .await
        .ok()
    {
        own(m, ctx, req, responses::TOTP_ENABLE_FAILED, &[]);
        return true;
    }
    own(m, ctx, req, responses::TOTP_KEY_SET, &[Arg::Str(&key)]);
    own(m, ctx, req, responses::TOTP_KEY_HEX, &[Arg::Str(&hex)]);
    if let Some(url) = m.config.totp_qr_url.clone() {
        let url = url.replacen("%s", &key, 1);
        own(m, ctx, req, responses::TOTP_QR, &[Arg::Str(&url)]);
    }
    own(m, ctx, req, responses::TOTP_KEY_NOTE, &[]);
    let nick = m.config.nick.clone();
    own(m, ctx, req, responses::TOTP_TO_CONFIRM, &[Arg::Str(&nick)]);
    true
}

/// CONFIRM (SETCommand.cc 400-432): enabled already 1043; 3 words the usage 1050; no key 1051 (true); the token (word
/// 3) checked at the local time as LOGIN checks it (an unusable key 1052, a wrong token 1053: false); 4 words the
/// warning 1054; `-force` (any case) sets `F_TOTP_ENABLED` (1055; a failed write 1044); another word 1056 with it as
/// typed. True but for the two.
async fn confirm(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>, user: &User) -> bool {
    let nick = m.config.nick.clone();
    if user.has(user_flags::F_TOTP_ENABLED) {
        own(m, ctx, req, responses::TOTP_ALREADY_ENABLED, &[]);
        return true;
    }
    let Some(token) = req.words.get(3) else {
        own(
            m,
            ctx,
            req,
            responses::TOTP_CONFIRM_USAGE,
            &[Arg::Str(&nick)],
        );
        return true;
    };
    if user.totp_key.is_empty() {
        own(
            m,
            ctx,
            req,
            responses::TOTP_ENABLE_FIRST,
            &[Arg::Str(&nick)],
        );
        return true;
    }
    match totp_valid(&user.totp_key, token, req.now.max(0) as u64) {
        Err(e) => {
            ctx.log_event(
                LogLevel::ERROR,
                None,
                &format!(
                    "SET TOTP CONFIRM: the TOTP key of user {} cannot be decoded: {e}",
                    user.user_name
                ),
            );
            own(m, ctx, req, responses::TOTP_VALIDATION_ERROR, &[]);
            return false;
        }
        Ok(false) => {
            own(m, ctx, req, responses::TOTP_INVALID_TOKEN, &[]);
            return false;
        }
        Ok(true) => {}
    }
    let Some(force) = req.words.get(4) else {
        own(
            m,
            ctx,
            req,
            responses::TOTP_CONFIRM_WARNING,
            &[Arg::Str(&nick)],
        );
        return true;
    };
    if !force.eq_ignore_ascii_case("-FORCE") {
        own(
            m,
            ctx,
            req,
            responses::TOTP_INVALID_OPTION,
            &[Arg::Str(force)],
        );
        return true;
    }
    let written = m
        .write_user_flags(
            ctx,
            net,
            user.id,
            user_flags::F_TOTP_ENABLED,
            0,
            &req.nick_user_host,
        )
        .await;
    if written.ok() {
        own(m, ctx, req, responses::TOTP_ENABLED, &[]);
    } else {
        own(m, ctx, req, responses::TOTP_ENABLE_FAILED, &[]);
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
