//! NEWPASS (NEWPASSCommand.cc 40-159, the `USE_NEWPASS` body: D11), SUSPENDME (SUSPENDMECommand.cc 34-82) and HELLO
//! (HELLOCommand.cc, behind `allow_hello`: D13).
//!
//! Each writes the database first (column by column, R7) and changes the cache from the row read back; the notices
//! follow the writes, as GNUWorld's blocking writes do.

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};
use tracing::Level;

use crate::Cservice;
use crate::auth::crypto::{
    PASSWORD_ALPHABET, RandomError, make_password, make_scram_record, password_matches,
    random_string,
};
use crate::cache::records::{User, user_flags};
use crate::dispatch::Request;
use crate::flood::ip_key;
use crate::store::users::{self, SecHistory};

pub use super::common::NOT_LOGGED_IN;
/// `language::pass_cant_be_nick` (responses.h 118).
pub const PASS_CANT_BE_NICK: i32 = 82;
/// `language::pass_changed` (responses.h 119).
pub const PASS_CHANGED: i32 = 83;
/// NEWPASS's longest passphrase, in bytes (NEWPASSCommand.cc 75).
pub const NEWPASS_MAX: usize = 50;
/// NEWPASS's shortest passphrase, in bytes (NEWPASSCommand.cc 80).
pub const NEWPASS_MIN: usize = 6;
/// NEWPASS's answer to a failed write (NEWPASSCommand.cc 152).
pub const NEWPASS_FAILED: &str = "NEWPASS: Unable to commit to database";
/// SUSPENDME's answer to a wrong password and to every refusal before the password is checked (SUSPENDMECommand.cc
/// 53; GNUWorld's text for every refusal).
pub const SUSPENDME_FAILED: &str = "Self-suspension failed.";
/// SUSPENDME's answer to the right password from the account's only session (SUSPENDMECommand.cc 57-59: GNUWorld
/// answers [`SUSPENDME_FAILED`]; R23, user decision 2026-12-26).
pub const SUSPENDME_ONE_SESSION: &str =
    "Self-suspension failed: you must be logged in from at least two clients.";
/// SUSPENDME's answer to the right password of an account already suspended (SUSPENDMECommand.cc 62-64: GNUWorld
/// answers [`SUSPENDME_FAILED`]; R23, user decision 2026-12-26).
pub const SUSPENDME_ALREADY_SUSPENDED: &str =
    "Self-suspension failed: your account is already suspended.";
/// SUSPENDME's answer (SUSPENDMECommand.cc 71-72).
pub const SUSPENDED: &str = "You have been globally suspended and will have level 0 access in all channels until \
                             you are unsuspended by a CService administrator.";
/// `sqlUser::EV_SUSPEND` (sqlUser.h; doc/cservice.sql's `userlog.event` 1).
pub const EV_SUSPEND: i32 = 1;
/// HELLO's answer to a failed INSERT (the port's; GNUWorld ignores `Insert()`'s result, HELLOCommand.cc 171).
pub const HELLO_FAILED: &str = "HELLO: Unable to commit to database";
/// The seconds until a HELLO account may post forms (`post_forms`, sqlUser.cc 340: 5 days).
pub const POST_FORMS_AFTER: i32 = 432_000;

impl Cservice {
    /// The user `session` is logged in as.
    fn logged_in(&self, session: SessionId) -> Option<User> {
        self.cache
            .bound_user(session)
            .and_then(|id| self.cache.user(id))
            .map(|u| u.record.clone())
    }

    /// `InsertUserHistory(theClient, command)` (cservice.cc 9053-9075) for `session` logged in as `user`; a failure
    /// logged.
    pub(crate) async fn insert_history(
        &self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        user: &User,
        command: &str,
    ) {
        let (Some(pool), Some(client)) = (
            self.store.as_ref().map(|s| s.pool().clone()),
            net.users.get(&session),
        ) else {
            return;
        };
        let real = Self::mask_of(net, session, true).unwrap_or_default();
        let row = SecHistory {
            user_id: user.id,
            user_name: &user.user_name,
            command,
            ip: &client.ip,
            hostmask: &real,
            ident: &client.ident,
        };
        if let Err(e) = users::insert_sec_history(&pool, &row).await {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("user_sec_history of {}: {e}", user.user_name),
            );
        }
    }
}

/// NEWPASSCommand.cc 133-141: the new SCRAM record, or `None` (the old record stays) with an ERROR when it could not
/// be made.
pub(crate) fn new_scram(ctx: &Ctx, made: Result<String, RandomError>) -> Option<String> {
    match made {
        Ok(r) => Some(r),
        Err(e) => {
            ctx.log_event(Level::ERROR, None, &format!("SCRAM generation error: {e}"));
            None
        }
    }
}

/// NEWPASS (NEWPASSCommand.cc 51-156): a new salted MD5 and SCRAM record of the words after NEWPASS. No check of the
/// old password, no notice to the other sessions (as GNUWorld).
pub async fn newpass(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.logged_in(req.from) else {
        m.notice(ctx, req.from, NOT_LOGGED_IN);
        return false;
    };
    let lang = Some(user.language_id);
    let first = req.words[1].to_ascii_lowercase();
    let nick = net
        .users
        .get(&req.from)
        .map(|u| u.nick.to_ascii_lowercase())
        .unwrap_or_default();
    if first == user.user_name.to_ascii_lowercase() || first == nick {
        let text = m.texts().response(
            lang,
            PASS_CANT_BE_NICK,
            "Your passphrase cannot be your username or current nick - syntax is: NEWPASS <new passphrase>",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let pass = req.words[1..].join(" ");
    if pass.len() > NEWPASS_MAX {
        m.notice(
            ctx,
            req.from,
            "Your passphrase cannot exceed 50 characters.",
        );
        return false;
    }
    if pass.len() < NEWPASS_MIN {
        m.notice(
            ctx,
            req.from,
            "Your passphrase cannot be less than 6 characters.",
        );
        return false;
    }
    let stored = match make_password(&pass) {
        Ok(p) => p,
        Err(e) => {
            ctx.log_event(Level::ERROR, None, &format!("NEWPASS: {e}"));
            m.notice(ctx, req.from, NEWPASS_FAILED);
            return true;
        }
    };
    let scram = new_scram(ctx, make_scram_record(&pass));
    let by = Cservice::mask_of(net, req.from, false).unwrap_or_default();
    let Some(pool) = m.store.as_ref().map(|s| s.pool().clone()) else {
        m.notice(ctx, req.from, NEWPASS_FAILED);
        return true;
    };
    match users::set_password(&pool, user.id, &stored, scram.as_deref(), &by).await {
        Ok(()) => {
            m.reload_user(ctx, net, user.id).await;
            let text = m
                .texts()
                .response(lang, PASS_CHANGED, "Password successfully changed.");
            m.notice(ctx, req.from, &text);
            // R35 (user decision 2026-12-24): the user's other sessions are told (GNUWorld tells none).
            let warning = format!(
                "The password of your account {} was just changed by {by}. If this was not you, your account may \
                 have been compromised; contact a CService representative.",
                user.user_name
            );
            m.notice_all_authed_except(ctx, user.id, req.from, &warning);
            m.insert_history(ctx, net, req.from, &user, "NEWPASS").await;
        }
        Err(e) => {
            ctx.log_event(
                Level::ERROR,
                None,
                &format!("NEWPASS of {}: {e}", user.user_name),
            );
            m.notice(ctx, req.from, NEWPASS_FAILED);
        }
    }
    true
}

/// SUSPENDME (SUSPENDMECommand.cc 36-79): with the right password and at least one other session, the user suspends
/// itself globally; its sessions stay logged in. Fails in every case, as GNUWorld's (`return false`). A client at
/// LOGIN's cap of failed logins (`MAX_FAILED_LOGINS`) is refused before its password is checked, and a wrong password
/// counts towards the cap (R40).
pub async fn suspendme(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.logged_in(req.from) else {
        m.notice(ctx, req.from, NOT_LOGGED_IN);
        return false;
    };
    // R40 (user decision 2026-12-23): LOGIN's cap on the client's failed logins (cs:7038-7043), checked first, so a
    // capped client has no password checked; its wrong passwords count towards it.
    let max = crate::auth::unsigned(m.texts().variable_int("MAX_FAILED_LOGINS"));
    if max > 0 && m.flood.auth(req.from).failed_logins >= max {
        m.notice(ctx, req.from, SUSPENDME_FAILED);
        return false;
    }
    let sessions = m.cache.user(user.id).map_or(0, |u| u.rt.sessions.len());
    let typed = req.words[1..].join(" ");
    if !password_matches(&user.password, &typed) {
        // R36 (user decision 2026-12-24): a wrong password counts as a failed login of the user, with LOGIN's alert
        // (processAuthentication, cservice.cc 7266-7307, 7395); GNUWorld counts nothing (SUSPENDMECommand.cc 51-55).
        let mask = Cservice::mask_of(net, req.from, true).unwrap_or_default();
        m.wrong_password_alert(ctx, net, &user, &typed, &mask, req.now);
        if let Some(u) = m.cache.user_mut(user.id) {
            u.rt.failed_logins = u.rt.failed_logins.wrapping_add(1);
        }
        let a = m.flood.auth_mut(req.from);
        a.failed_logins = a.failed_logins.wrapping_add(1);
        m.notice(ctx, req.from, SUSPENDME_FAILED);
        return false;
    }
    // R23 (user decision 2026-12-26): after the right password, each refusal says why.
    if sessions <= 1 {
        m.notice(ctx, req.from, SUSPENDME_ONE_SESSION);
        return false;
    }
    if user.has(user_flags::F_GLOBAL_SUSPEND) {
        m.notice(ctx, req.from, SUSPENDME_ALREADY_SUSPENDED);
        return false;
    }
    let shown = Cservice::mask_of(net, req.from, false).unwrap_or_default();
    let Some(pool) = m.store.as_ref().map(|s| s.pool().clone()) else {
        m.notice(ctx, req.from, SUSPENDME_FAILED);
        return false;
    };
    let flags = user.flags | user_flags::F_GLOBAL_SUSPEND;
    if let Err(e) = users::set_flags(&pool, user.id, flags, &shown).await {
        ctx.log_event(
            Level::ERROR,
            None,
            &format!("SUSPENDME of {}: {e}", user.user_name),
        );
        m.notice(ctx, req.from, SUSPENDME_FAILED);
        return false;
    }
    // The row read back: the cache's change sends the new account flags to every bound session (`sendAccountFlags`,
    // SUSPENDMECommand.cc 68).
    m.reload_user(ctx, net, user.id).await;
    m.notice(ctx, req.from, SUSPENDED);
    if let Err(e) = users::insert_userlog(
        &pool,
        user.id,
        EV_SUSPEND,
        "Self-Suspension",
        &user.user_name,
    )
    .await
    {
        ctx.log_event(
            Level::WARN,
            None,
            &format!("userlog of {}: {e}", user.user_name),
        );
    }
    m.log_admin_message(
        ctx,
        net,
        &format!(
            "{shown} ({}) has globally suspended their own account.",
            user.user_name
        ),
    );
    m.insert_history(ctx, net, req.from, &user, "SUSPENDME")
        .await;
    false
}

/// Whether `email` passes HELLO's checks (HELLOCommand.cc 100-129): an `@`, and split on `@` (empty pieces dropped,
/// as `StringTokenizer`) two pieces, the second with a `.`.
fn email_ok(email: &str) -> bool {
    let pieces: Vec<&str> = email.split('@').filter(|p| !p.is_empty()).collect();
    email.contains('@') && pieces.len() == 2 && pieces[1].contains('.')
}

/// HELLO (HELLOCommand.cc 20-189): an account for a client not logged in, with a generated password.
pub async fn hello(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 4 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    if m.logged_in(req.from).is_some() {
        m.notice(
            ctx,
            req.from,
            "You can't create another account when you already have one!",
        );
        return false;
    }
    let ip = net
        .users
        .get(&req.from)
        .map(|u| u.ip.clone())
        .unwrap_or_default();
    let block = ip_key(&ip);
    if m.hello_blocks
        .get(&block)
        .is_some_and(|until| req.now_db < *until)
    {
        let hours = m.config.hello_block_period.as_secs() / 3600;
        m.notice(
            ctx,
            req.from,
            &format!(
                "Sorry, an account has already been registered from this IP within the last {hours} hours. Please \
                 wait and try again, or contact cservice."
            ),
        );
        return false;
    }
    let (name, email, again) = (req.words[1], req.words[2], req.words[3]);
    if m.cache.user_record(name, net).is_some() {
        m.notice(ctx, req.from, "This username already exists!");
        return false;
    }
    if name.len() < 2 || name.len() > 12 || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        m.notice(ctx, req.from, "Invalid username.");
        return false;
    }
    if email.len() > 128 {
        m.notice(ctx, req.from, "E-mail address is too long.");
        return false;
    }
    if !email_ok(email) {
        m.notice(ctx, req.from, "Invalid e-mail address.");
        return false;
    }
    if !email.eq_ignore_ascii_case(again) {
        m.notice(ctx, req.from, "E-mail addresses don't match!");
        return false;
    }
    let Some(pool) = m.store.as_ref().map(|s| s.pool().clone()) else {
        return false;
    };
    // HELLOCommand.cc 137-145, comparing both sides lower case (R12).
    match users::email_used(&pool, email).await {
        Ok(false) => {}
        Ok(true) => {
            m.notice(
                ctx,
                req.from,
                "E-mail address already used by an existing user.",
            );
            return false;
        }
        Err(e) => {
            ctx.log_event(Level::WARN, None, &format!("HELLO's e-mail check: {e}"));
            return false;
        }
    }
    let made = random_string(PASSWORD_ALPHABET, 8).and_then(|plain| {
        Ok((
            plain.clone(),
            make_password(&plain)?,
            make_scram_record(&plain)?,
        ))
    });
    let (plain, stored, scram) = match made {
        Ok(m) => m,
        Err(e) => {
            ctx.log_event(Level::ERROR, None, &format!("HELLO: {e}"));
            m.notice(ctx, req.from, HELLO_FAILED);
            return true;
        }
    };
    let shown = Cservice::mask_of(net, req.from, false).unwrap_or_default();
    let new = users::NewUser {
        user_name: name,
        password: &stored,
        last_updated_by: &format!("HELLO used by: {shown}"),
        email,
        scram_record: &scram,
    };
    match users::insert_user(&pool, &new).await {
        Ok(id) => m.reload_user(ctx, net, id).await,
        Err(e) => {
            ctx.log_event(
                Level::ERROR,
                None,
                &format!("HELLO's INSERT of {name}: {e}"),
            );
            m.notice(ctx, req.from, HELLO_FAILED);
            return true;
        }
    }
    let (me, uplink) = (m.config.nick.clone(), ctx.member_name().to_owned());
    m.notice(
        ctx,
        req.from,
        &format!("I generated this password for you: \u{2}{plain}\u{2}"),
    );
    m.notice(
        ctx,
        req.from,
        &format!("Login using \u{2}/msg {me}@{uplink} LOGIN {name} {plain}\u{2}"),
    );
    m.notice(
        ctx,
        req.from,
        &format!(
            "Then change your password using \u{2}/msg {me}@{uplink} NEWPASS <new_password>\u{2}"
        ),
    );
    let period = i64::try_from(m.config.hello_block_period.as_secs()).unwrap_or(i64::MAX);
    // GNUWorld's `helloIPList` never shrinks; the ended blocks are dropped here.
    let now_db = req.now_db;
    m.hello_blocks.retain(|_, until| now_db < *until);
    m.hello_blocks.insert(block, now_db.saturating_add(period));
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
