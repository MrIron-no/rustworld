//! LOGIN (LOGINCommand.cc 40-77).
//!
//! `LOGIN <user> <password> [token]`: fewer than two words is the usage; a client already logged in is told as whom
//! (response 1, its user's language) and the command fails; otherwise the login chain runs
//! ([`Cservice::authenticate`], [`Cservice::process_authentication`]). There is no fingerprint (R4).
//!
//! Before any check that writes, a client the network will not give the account to gets GNUWorld's `AUTH_ERROR`
//! text and counts nothing (R5): one that has a network account already (ircu3 never changes a session's account,
//! apply_user.rs 240-275), or whose user's name the mesh refuses as an account (`valid_account`: 12 characters of
//! `[A-Za-z0-9-_.[]\`^{}|]`).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::auth::{AuthKind, AuthRequest};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `language::already_authed` (responses.h 33).
pub const ALREADY_AUTHED: i32 = 1;

/// ircu3's `ACCOUNTLEN` (ircu3 crates/core/src/rules.rs 63-66; ircu2's, include/ircd_defs.h 71).
pub const ACCOUNTLEN: usize = 12;

/// ircu3's `rules::valid_account` (rules.rs 67-75): an account name the network takes, 1 to 12 bytes of ASCII
/// letters, digits and ``-_.[]\`^{}|``.
pub fn mesh_account_ok(name: &str) -> bool {
    (1..=ACCOUNTLEN).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.[]\\`^{}|".contains(c))
}

/// The `AUTH_ERROR` text (cservice.cc 7319-7322) of R5.
pub fn auth_error(name: &str) -> String {
    format!(
        "AUTHENTICATION FAILED as {name} due to an error. Please contact a CService representative"
    )
}

/// LOGIN.
pub async fn login(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let (Some(name), Some(client)) = (req.words.get(1), net.users.get(&req.from)) else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    if let Some(user) = m
        .cache
        .bound_user(req.from)
        .and_then(|id| m.cache.user(id))
        .map(|u| u.record.clone())
    {
        let text = m
            .texts()
            .response(Some(user.language_id), ALREADY_AUTHED, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&user.user_name)]));
        return false;
    }
    let refused_name = m
        .cache
        .user_record(name, net)
        .is_some_and(|u| !mesh_account_ok(&u.record.user_name));
    if client.account.is_some() || refused_name {
        m.notice(ctx, req.from, &auth_error(name));
        return true;
    }
    let auth = AuthRequest {
        kind: AuthKind::Login,
        username: (*name).to_owned(),
        password: req.words.get(2..).map(|w| w.join(" ")).unwrap_or_default(),
        ident: client.ident.clone(),
        ip: client.ip.clone(),
        fingerprint: String::new(),
        session: Some(req.from),
    };
    let now = req.now;
    let result = m.authenticate(ctx, net, &auth, now, req.now_db).await;
    m.process_authentication(ctx, net, &auth, result, now, req.now_db)
        .await;
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
