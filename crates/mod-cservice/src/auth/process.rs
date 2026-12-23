//! `processAuthentication` (cservice.cc 7223-7428): a result's text, the failed-login counters and alerts, and the
//! client's notice or `doCommonAuth`.
//!
//! Failure texts are in English (`getResponse(NULL, …)`, language 1) whatever the user's language. The counters of
//! the client and of the user go up for every failure but `TooEarly`, `Error` and the default case (7239-7402). The
//! alert to `priv_relay_channel` fires when a user's count is above `FAILED_LOGINS` (counted before this failure, so
//! on the 52nd with the shipped 50) and the last alert is older than `FAILED_LOGINS_RATE` seconds (900 when 0, for a
//! wrong password only).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::{AuthKind, AuthRequest, AuthResult, Authenticated, unsigned};
use crate::Cservice;
use crate::auth::crypto::failed_login_checksum;
use crate::store::texts::{Arg, fill};

/// `language::auth_failed` (responses.h 49).
pub const AUTH_FAILED: i32 = 17;
/// `language::not_registered` (responses.h 109).
pub const NOT_REGISTERED: i32 = 73;
/// `language::max_failed_logins` (responses.h 213).
pub const MAX_FAILED_LOGINS: i32 = 177;
/// `language::auth_failed_token` (responses.h 215).
pub const AUTH_FAILED_TOKEN: i32 = 179;

/// The default of the failure responses (cservice.cc 7246-7311).
const AUTH_FAILED_DEFAULT: &str = "AUTHENTICATION FAILED as %s";

/// What [`Cservice::process_authentication`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Processed {
    /// The login succeeded, as user `user_id` (for a client on the network, `doCommonAuth` has run).
    Succeeded {
        /// The user.
        user_id: i32,
    },
    /// The login failed, with GNUWorld's text (sent as a notice to a client on the network logging in by command; for
    /// SASL the caller's to send).
    Failed(String),
}

impl Cservice {
    /// The text of failure `result` for `req` (cservice.cc 7239-7385); `user_name` is the found user's (for
    /// `MlExceeded`, 7342-7344), `now_db` the database time (for `TooEarly`'s seconds).
    fn failure_text(
        &self,
        result: AuthResult,
        req: &AuthRequest,
        user_name: Option<&str>,
        now_db: i64,
    ) -> String {
        let name = req.username.as_str();
        let english = |id: i32, default: &str| {
            fill(&self.texts().response(None, id, default), &[Arg::Str(name)])
        };
        let fixed = |text: &str| format!("AUTHENTICATION FAILED as {name} {text}");
        match result {
            AuthResult::TooEarly => {
                // `%i` of an unsigned difference (7241-7243).
                let left = (self.login_time() as u32).wrapping_sub(now_db as u32) as i32;
                fixed(&format!(
                    "(Unable to login during reconnection, please try again in {left} seconds)"
                ))
            }
            AuthResult::Failed | AuthResult::InvalidPass => {
                english(AUTH_FAILED, AUTH_FAILED_DEFAULT)
            }
            AuthResult::UnknownUser => english(NOT_REGISTERED, AUTH_FAILED_DEFAULT),
            AuthResult::SuspendedUser => fixed("(Suspended)"),
            AuthResult::NoToken => fixed("(Missing TOTP token)"),
            AuthResult::InvalidFingerprint => fixed("(Invalid fingerprint)"),
            AuthResult::Error => format!(
                "AUTHENTICATION FAILED as {name} due to an error. Please contact a CService representative"
            ),
            AuthResult::InvalidToken => english(AUTH_FAILED_TOKEN, AUTH_FAILED_DEFAULT),
            AuthResult::FailedIpr => fixed("(IPR)"),
            AuthResult::CertOnly => fixed("(Password login disabled and fingerprint mismatch)"),
            AuthResult::MlExceeded => format!(
                "AUTHENTICATION FAILED as {} (Maximum concurrent logins exceeded)",
                user_name.unwrap_or(name)
            ),
            AuthResult::FailExceeded => english(
                MAX_FAILED_LOGINS,
                "AUTHENTICATION FAILED as %s (Exceeded maximum login failures for this session)",
            ),
            AuthResult::Succeeded => fixed("(due to an error)"),
        }
    }

    /// `processAuthentication` (cservice.cc 7223-7428) of `req` with `auth` (from [`Cservice::authenticate`]) at local
    /// time `now` and database time `now_db`.
    pub async fn process_authentication(
        &mut self,
        ctx: &Ctx,
        net: &State,
        req: &AuthRequest,
        auth: Authenticated,
        now: i64,
        now_db: i64,
    ) -> Processed {
        let client_mask = req
            .session
            .and_then(|s| Self::mask_of(net, s, true))
            .unwrap_or_else(|| format!("{}@{}", req.ident, req.ip));
        let user = auth
            .user_id
            .and_then(|id| self.cache.user(id))
            .map(|u| u.record.clone());
        if auth.result == AuthResult::Succeeded
            && let Some(user) = &user
        {
            if let Some(session) = req.session {
                self.do_common_auth(ctx, net, session, user.id, now, now_db)
                    .await;
            }
            return Processed::Succeeded { user_id: user.id };
        }
        let text = self.failure_text(
            auth.result,
            req,
            user.as_ref().map(|u| u.user_name.as_str()),
            now_db,
        );
        let max_failed = unsigned(self.texts().variable_int("FAILED_LOGINS"));
        let rate = i64::from(unsigned(self.texts().variable_int("FAILED_LOGINS_RATE")));
        match (auth.result, &user) {
            (AuthResult::InvalidPass, Some(user)) => {
                self.wrong_password_alert(ctx, net, user, &req.password, &client_mask, now);
            }
            (AuthResult::FailedIpr, Some(user)) => {
                self.log_admin_message(
                    ctx,
                    net,
                    &format!("{client_mask} ({}) failed IPR check.", req.username),
                );
                if self.alert_due(user.id, max_failed, rate, now) {
                    let failed = self.cache.user(user.id).map_or(0, |u| u.rt.failed_logins);
                    self.log_priv_admin_message(
                        ctx,
                        net,
                        &format!(
                            "{failed} failed logins for {} (last attempt by {client_mask}).",
                            user.user_name
                        ),
                    );
                }
            }
            (AuthResult::MlExceeded, Some(user)) => {
                if let Some(session) = req.session {
                    let list: Vec<String> = self
                        .cache
                        .user(user.id)
                        .map(|u| u.rt.sessions.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|s| Self::mask_of(net, s, false))
                        .collect();
                    self.notice(
                        ctx,
                        session,
                        &format!("Current Sessions: {}", list.join(", ")),
                    );
                }
            }
            _ => {}
        }
        if !matches!(
            auth.result,
            AuthResult::TooEarly | AuthResult::Error | AuthResult::Succeeded
        ) {
            if let Some(session) = req.session {
                let a = self.flood.auth_mut(session);
                a.failed_logins = a.failed_logins.wrapping_add(1);
            }
            if let Some(u) = auth.user_id.and_then(|id| self.cache.user_mut(id)) {
                u.rt.failed_logins = u.rt.failed_logins.wrapping_add(1);
            }
        }
        if let Some(session) = req.session
            && req.kind == AuthKind::Login
        {
            self.notice(ctx, session, &text);
        }
        Processed::Failed(text)
    }

    /// The failed-login alert of a wrong password (cservice.cc 7266-7307): to `priv_relay_channel` when user `user`'s
    /// count (before this failure) is above `FAILED_LOGINS` and the last alert is older than `FAILED_LOGINS_RATE`
    /// seconds (900 when 0), with the check digit of `typed`; `client_mask` is the client's real mask.
    pub(crate) fn wrong_password_alert(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user: &crate::cache::records::User,
        typed: &str,
        client_mask: &str,
        now: i64,
    ) {
        let max_failed = unsigned(self.texts().variable_int("FAILED_LOGINS"));
        let mut rate = i64::from(unsigned(self.texts().variable_int("FAILED_LOGINS_RATE")));
        if rate == 0 {
            rate = 900;
        }
        if self.alert_due(user.id, max_failed, rate, now) {
            let failed = self.cache.user(user.id).map_or(0, |u| u.rt.failed_logins);
            let checksum = failed_login_checksum(&user.password, typed);
            self.log_priv_admin_message(
                ctx,
                net,
                &format!(
                    "{failed} failed logins for {} (last attempt by {client_mask}, checksum {checksum}).",
                    user.user_name
                ),
            );
        }
    }

    /// Whether the failed-login alert of user `user_id` is due (cservice.cc 7274-7276, 7335-7336): its count is above
    /// `max` (when `max` > 0) and its last alert older than `rate` seconds before local time `now`; when it is, the
    /// alert's time is set to `now`.
    fn alert_due(&mut self, user_id: i32, max: u32, rate: i64, now: i64) -> bool {
        let Some(u) = self.cache.user_mut(user_id) else {
            return false;
        };
        if max > 0 && u.rt.failed_logins > max && u.rt.failed_login_ts < now - rate {
            u.rt.failed_login_ts = now;
            return true;
        }
        false
    }
}
