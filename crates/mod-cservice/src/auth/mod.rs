//! Logins: GNUWorld's login chain (specs/2026-12-24-mod-cservice-phase-3.md, "Authentication").
//!
//! [`Cservice::authenticate`] is `authenticateUser` (cservice.cc 7025-7220): the checks in GNUWorld's order, ending in
//! an [`AuthResult`]. [`Cservice::process_authentication`] is `processAuthentication` (7223-7428): the result's text,
//! the failed-login counters and alerts, and for a client on the network its notice or, on success, `doCommonAuth`
//! ([`common`]). Both take an optional session and a [`AuthKind`], so SASL (phase 11) can use them unchanged.
//!
//! LOGIN by command has no TLS fingerprint (the mesh does not carry one), so `certAuth` is always false there
//! (specs/cservice-deviations.md R4). The login delay counts from the module's load and from every `Ready` (R2).

pub mod common;
pub mod crypto;
pub mod ipr;
mod process;

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};
use tracing::Level;

use crate::Cservice;
use crate::cache::records::{User, user_flags};
use crate::dispatch::words;
use crate::flood::ip_key;

pub use self::process::Processed;

/// A SASL mechanism (`SaslMechanism`, cservice.h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaslMechanism {
    /// PLAIN.
    Plain,
    /// EXTERNAL: the TLS fingerprint.
    External,
    /// SCRAM-SHA-256.
    ScramSha256,
}

/// How a login comes (`AuthType` and `auth.sasl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    /// `/msg X@<server> LOGIN` (`AuthType::LOGIN`, `NO_SASL`).
    Login,
    /// SASL with a mechanism.
    Sasl(SaslMechanism),
}

/// A login to check (`AuthStruct`, cservice.h). Its `Debug` leaves the password and token out.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthRequest {
    /// How it comes.
    pub kind: AuthKind,
    /// The user name as given (no `=nick` lookup, R29).
    pub username: String,
    /// The password and token words as given (LOGIN's `st.assemble(2)`).
    pub password: String,
    /// The client's ident.
    pub ident: String,
    /// The client's numeric IP.
    pub ip: String,
    /// The client's TLS fingerprint, empty when none.
    pub fingerprint: String,
    /// The client's session, when it is on the network.
    pub session: Option<SessionId>,
}

impl std::fmt::Debug for AuthRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthRequest")
            .field("kind", &self.kind)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("ident", &self.ident)
            .field("ip", &self.ip)
            .field("fingerprint", &self.fingerprint)
            .field("session", &self.session)
            .finish()
    }
}

/// `cservice::AuthResult` (cservice.h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    /// `TOO_EARLY_TOLOGIN`.
    TooEarly,
    /// `AUTH_FAILED` (no check of `authenticateUser` gives it).
    Failed,
    /// `AUTH_UNKNOWN_USER`.
    UnknownUser,
    /// `AUTH_SUSPENDED_USER`.
    SuspendedUser,
    /// `AUTH_NO_TOKEN`.
    NoToken,
    /// `AUTH_INVALID_PASS`.
    InvalidPass,
    /// `AUTH_INVALID_FINGERPRINT`.
    InvalidFingerprint,
    /// `AUTH_ERROR`.
    Error,
    /// `AUTH_INVALID_TOKEN`.
    InvalidToken,
    /// `AUTH_FAILED_IPR`.
    FailedIpr,
    /// `AUTH_CERTONLY`.
    CertOnly,
    /// `AUTH_ML_EXCEEDED`.
    MlExceeded,
    /// `AUTH_FAIL_EXCEEDED`.
    FailExceeded,
    /// `AUTH_SUCCEEDED`.
    Succeeded,
}

/// What [`Cservice::authenticate`] found: the result and the user, once step 3 has found one (`auth.theUser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Authenticated {
    /// The result.
    pub result: AuthResult,
    /// The user's id.
    pub user_id: Option<i32>,
}

/// A login's typed words split by [`Cservice::typed`].
pub(crate) struct Typed {
    /// Whether the client's fingerprint is the account's.
    pub cert: bool,
    /// The words TOTP needs (the password and the token, or the token alone), `None` when no token is needed.
    pub need: Option<usize>,
    /// The password: the words before the token, or every word when there is no token.
    pub password: String,
    /// The TOTP token: the last word, when one is needed and given.
    pub token: Option<String>,
}

/// `variables` as GNUWorld's `unsigned int` reads them (`asInt()` into an unsigned variable).
pub(crate) fn unsigned(v: i64) -> u32 {
    v as i32 as u32
}

impl Cservice {
    /// The database time from which logins are taken (R2: the load and every `Ready`, where GNUWorld has its
    /// uplink's link time, cservice.cc 7032, libircu/msg_Server.cc 88-92) plus `login_delay`.
    pub fn login_time(&self) -> i64 {
        let delay = i64::try_from(self.config.login_delay.as_secs()).unwrap_or(i64::MAX);
        self.login_anchor.saturating_add(delay)
    }

    /// Starts the login delay at database time `now_db` (the load, a `Ready`).
    pub(crate) fn start_login_delay(&mut self, now_db: i64) {
        self.login_anchor = now_db;
    }

    /// R11: with `enable_totp` off, the users with TOTP enabled log in with their password alone; one warning at load
    /// says how many there are.
    pub(crate) fn warn_totp_switch(&self, ctx: &Ctx) {
        if self.config.enable_totp {
            return;
        }
        let n = self
            .cache
            .users()
            .filter(|u| u.record.has(user_flags::F_TOTP_ENABLED))
            .count();
        if n > 0 {
            ctx.log_event(
                Level::WARN,
                None,
                &format!(
                    "{n} user(s) have TOTP enabled but enable_totp is off: they log in with their password alone, \
                     and their IP restrictions are checked as for users without TOTP"
                ),
            );
        }
    }

    /// `nick!ident@host` of `session` in `net`: the displayed host (`getNickUserHost()`), or with `real` the real
    /// host (`getRealNickUserHost()`).
    pub(crate) fn mask_of(net: &State, session: SessionId, real: bool) -> Option<String> {
        let u = net.users.get(&session)?;
        let host = if real {
            u.host.clone()
        } else {
            rustworld_core::query::displayed_host(net, u)
        };
        Some(format!("{}!{}@{host}", u.nick, u.ident))
    }

    /// The words of `req.password` split for user `user` (cservice.cc 7059-7115): whether the client has the
    /// account's fingerprint, how many words TOTP needs, the password (the words before the token) and the token (the
    /// last word, when TOTP is needed and there are enough words).
    pub(crate) fn typed(&self, req: &AuthRequest, user: &User) -> Typed {
        let cert = !req.fingerprint.is_empty()
            && self.cache.fingerprint_user(&req.fingerprint) == Some(user.id);
        let scram = req.kind == AuthKind::Sasl(SaslMechanism::ScramSha256);
        let st = words(&req.password);
        let need = if self.config.enable_totp && user.has(user_flags::F_TOTP_ENABLED) {
            if (cert && !user.has(user_flags::F_CERT_DISABLE_TOTP)) || scram {
                Some(1)
            } else if !cert {
                Some(2)
            } else {
                None
            }
        } else {
            None
        };
        let totp = need.is_some_and(|n| st.len() >= n);
        let pass_end = if totp { st.len() - 1 } else { st.len() };
        Typed {
            cert,
            need,
            password: st[..pass_end].join(" "),
            token: totp.then(|| st[pass_end].to_owned()),
        }
    }

    /// `authenticateUser` (cservice.cc 7025-7220) of `req` at local time `now` and database time `now_db`.
    ///
    /// For `Sasl(ScramSha256)` and `Sasl(External)` no password is checked: the caller must have verified the SCRAM
    /// proof, or that the fingerprint is the client's own, before calling this.
    pub async fn authenticate(
        &mut self,
        ctx: &Ctx,
        net: &State,
        req: &AuthRequest,
        now: i64,
        now_db: i64,
    ) -> Authenticated {
        let fail = |result, user_id| Authenticated { result, user_id };
        let sasl = match req.kind {
            AuthKind::Login => None,
            AuthKind::Sasl(m) => Some(m),
        };
        // 1 (7029-7035): the login delay, not for SASL. GNUWorld compares unsigned values.
        if self.texts().variable_int("USE_LOGIN_DELAY") == 1
            && sasl.is_none()
            && self.login_time() as u32 >= now_db as u32
        {
            return fail(AuthResult::TooEarly, None);
        }
        // 2 (7038-7043): the client's failed logins.
        if let Some(session) = req.session {
            let max = unsigned(self.texts().variable_int("MAX_FAILED_LOGINS"));
            if max > 0 && self.flood.auth(session).failed_logins >= max {
                return fail(AuthResult::FailExceeded, None);
            }
        }
        // 3 (7045-7052). R29 (the user's decision of 2026-12-26): by user name only; GNUWorld's `getUserRecord` also
        // takes `=nick` (cs:1443-1456), the user the nick is logged in as, which is meant for looking up a target.
        let Some(user) = self
            .cache
            .user_by_name(&req.username)
            .map(|u| u.record.clone())
        else {
            return fail(AuthResult::UnknownUser, None);
        };
        let found = Some(user.id);
        // The fingerprint (step 5's), the token's place (step 7's) and so the typed password, worked out with no
        // effect, for R37's check before the refusals that would name the account's state.
        let Typed {
            cert,
            need,
            password,
            token,
        } = self.typed(req, &user);
        let scram = sasl == Some(SaslMechanism::ScramSha256);
        let totp = token.is_some();
        let by_password = !cert && !scram && sasl != Some(SaslMechanism::External);
        let wrong_password =
            by_password && !crate::auth::crypto::password_matches(&user.password, &password);
        // R37 (user decision 2026-12-24): a refusal that tells the account's state (suspended, CERTONLY, TOTP on, IP
        // restricted) is given only to the right credential. A wrong password is INVALID_PASS at once, with its text,
        // counters and alert, before the IP restriction check (so no `last_used` is written and no query shows in the
        // reply's time); every refusal of steps 4-9 would have been that for it. GNUWorld tells the state first. SASL
        // EXTERNAL without the account's fingerprint is INVALID_FINGERPRINT likewise (step 5 before step 4). SCRAM,
        // whose proof the caller checked, keeps the reasons (phase 11).
        if wrong_password {
            return fail(AuthResult::InvalidPass, found);
        }
        // 5 (7059-7077): the fingerprint.
        if sasl == Some(SaslMechanism::External) && !cert {
            return fail(AuthResult::InvalidFingerprint, found);
        }
        // 4 (7054-7057).
        if user.has(user_flags::F_GLOBAL_SUSPEND) {
            return fail(AuthResult::SuspendedUser, found);
        }
        // 6 (7079-7082).
        if user.has(user_flags::F_CERTONLY) && !cert {
            return fail(AuthResult::CertOnly, found);
        }
        // 7 (7084-7115): where the TOTP token is.
        if need.is_some() && !totp {
            return fail(AuthResult::NoToken, found);
        }
        // 8 (7117-7125).
        let mut ipr_ts = 0;
        if self.need_ipr_check(Some(ctx), &user) {
            let check = self.check_ipr(ctx, &req.ip, &user, now_db).await;
            if !check.passed {
                return fail(AuthResult::FailedIpr, found);
            }
            ipr_ts = check.ipr_ts;
        }
        // 9 (7127-7137): the password, the words before the token, was checked above.
        // 9b (7138-7158): the SCRAM record, made when there is none; R25 (the user's decision of 2026-12-23): also
        // when it is not the password's (a password changed on the web), where GNUWorld keeps a stale record.
        if by_password && !crate::auth::crypto::scram_record_matches(&user.scram_record, &password)
        {
            self.write_scram_record(ctx, net, req, &user, &password)
                .await;
        }
        // 10 (7160-7174): the token, at the local time (`time(NULL)`).
        if let Some(token) = &token {
            match crate::auth::crypto::totp_valid(&user.totp_key, token, now.max(0) as u64) {
                Err(_) => return fail(AuthResult::Error, found),
                Ok(false) => return fail(AuthResult::InvalidToken, found),
                Ok(true) => {}
            }
        }
        // 12 (7177-7213): MAXLOGINS.
        if !self.maxlogins_allow(net, req, user.id) {
            return fail(AuthResult::MlExceeded, found);
        }
        if let Some(session) = req.session {
            let a = self.flood.auth_mut(session);
            a.ipr_ts = ipr_ts;
            a.ipr_user = user.id;
        }
        Authenticated {
            result: AuthResult::Succeeded,
            user_id: found,
        }
    }

    /// Step 9b (cservice.cc 7138-7158; R25): the SCRAM record of `password` written for `user`, `last_updated_by` the
    /// client's `nick!ident@host` (as `commit(theClient)`, sqlUser.cc 142-147) or `ident@ip`; the cache reloaded. A
    /// failure is logged and the login goes on, as GNUWorld's.
    async fn write_scram_record(
        &mut self,
        ctx: &Ctx,
        net: &State,
        req: &AuthRequest,
        user: &User,
        password: &str,
    ) {
        let record = match crate::auth::crypto::make_scram_record(password) {
            Ok(r) => r,
            Err(e) => {
                ctx.log_event(
                    Level::ERROR,
                    None,
                    &format!("[SCRAM] Record generation error: {e}"),
                );
                return;
            }
        };
        let by = req
            .session
            .and_then(|s| Self::mask_of(net, s, false))
            .unwrap_or_else(|| format!("{}@{}", req.ident, req.ip));
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        match crate::store::users::set_scram_record(&pool, user.id, &record, &by).await {
            Ok(()) => self.reload_user(ctx, net, user.id).await,
            Err(e) => ctx.log_event(
                Level::ERROR,
                None,
                &format!("writing the SCRAM record of {}: {e}", user.user_name),
            ),
        }
    }

    /// Reloads user `id` from the database into the cache (after a write: R7).
    pub(crate) async fn reload_user(&mut self, ctx: &Ctx, net: &State, id: i32) {
        let keys = std::iter::once(crate::cache::Key::User(id)).collect();
        self.reload(ctx, net, keys).await;
    }

    /// Step 12 (cservice.cc 7177-7213): whether one more session of user `user_id` is allowed. Over `maxlogins`
    /// (`unsigned`, so 0 refuses every login) only a user with `maxlogins` 1, when `LOGINS_FROM_SAME_IP` is above 1
    /// and not reached, logs in from the /64 of its first session (with `LOGINS_FROM_SAME_IP_AND_IDENT` 1: and that
    /// session's ident unverified or the same).
    fn maxlogins_allow(&self, net: &State, req: &AuthRequest, user_id: i32) -> bool {
        let Some(u) = self.cache.user(user_id) else {
            return false;
        };
        let maxlogins = u.record.maxlogins as u32;
        let count = u32::try_from(u.rt.sessions.len()).unwrap_or(u32::MAX);
        if count.saturating_add(1) <= maxlogins {
            return true;
        }
        let iplogins = unsigned(self.texts().variable_int("LOGINS_FROM_SAME_IP"));
        let ident_too = unsigned(self.texts().variable_int("LOGINS_FROM_SAME_IP_AND_IDENT"));
        if maxlogins != 1 || iplogins <= 1 || count.saturating_add(1) > iplogins {
            return false;
        }
        let Some(first) = u.rt.sessions.first().and_then(|s| net.users.get(s)) else {
            return false;
        };
        if ip_key(&req.ip) != ip_key(&first.ip) {
            return false;
        }
        ident_too != 1 || first.ident.starts_with('~') || first.ident == req.ident
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests;
