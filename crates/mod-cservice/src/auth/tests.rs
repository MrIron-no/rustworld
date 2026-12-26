//! `authenticateUser` (cservice.cc 7025-7220) and `processAuthentication` (7223-7428) against PostgreSQL with
//! GNUWorld's schema and data, `cservice.addme.sql` and the differential seed (alice, bob, carol; `*`, `#coder-com`).

use rustworld_mesh::SessionId;

use super::*;
use crate::auth::crypto::{failed_login_checksum, password_with_salt};
use crate::testkit::{ALICE, BOB, Sent, logged, module_started, notices_to, sent, user_id};

mod counters;

/// The local and database time of the tests: long after the login delay.
pub(crate) const NOW: i64 = 1_700_000_000;

/// SQL giving alice the password `alicepass`, bob `bobpass` and carol `carolpass`, then `more`.
pub(crate) fn passwords(more: &str) -> String {
    let mut sql = String::new();
    for (name, salt) in [
        ("alice", "abcdefgh"),
        ("bob", "ABCDEFGH"),
        ("carol", "0123.$*_"),
    ] {
        let stored = password_with_salt(salt, &format!("{name}pass"));
        sql.push_str(&format!(
            "UPDATE users SET password = '{stored}' WHERE user_name = '{name}';"
        ));
    }
    sql.push_str(more);
    sql
}

/// The request LOGIN makes for `session` of the test network (LOGINCommand.cc 59-70): `user` and the words
/// `password`.
pub(crate) fn request(net: &State, session: SessionId, user: &str, password: &str) -> AuthRequest {
    let u = net.users.get(&session).unwrap();
    AuthRequest {
        kind: AuthKind::Login,
        username: user.to_owned(),
        password: password.to_owned(),
        ident: u.ident.clone(),
        ip: u.ip.clone(),
        fingerprint: String::new(),
        session: Some(session),
    }
}

/// Authenticates and processes `req` at [`NOW`].
async fn login(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &AuthRequest,
) -> (AuthResult, Processed) {
    let auth = m.authenticate(ctx, net, req, NOW, NOW).await;
    let processed = m
        .process_authentication(ctx, net, req, auth, NOW, NOW)
        .await;
    (auth.result, processed)
}

/// Each failure's result and its text as GNUWorld's (cservice.cc 7239-7385, English from the translations), sent as
/// a notice to the client; a success binds.
#[tokio::test]
async fn each_result_has_gnuworlds_text() {
    let setup = passwords(
        "UPDATE users SET flags = 1 WHERE user_name = 'bob'; \
         UPDATE users SET flags = 4096 WHERE user_name = 'carol';",
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_texts", "", &setup).await else {
        return;
    };
    let cases: [(&str, &str, AuthResult, &str); 6] = [
        (
            "nosuch",
            "x",
            AuthResult::UnknownUser,
            "I don't know who nosuch is.",
        ),
        (
            "alice",
            "wrong",
            AuthResult::InvalidPass,
            "AUTHENTICATION FAILED as alice (Invalid Password)",
        ),
        // R37 (user decision 2026-12-24): bob is suspended (7053-7056), but a wrong password is told only that.
        (
            "bob",
            "wrong",
            AuthResult::InvalidPass,
            "AUTHENTICATION FAILED as bob (Invalid Password)",
        ),
        (
            "bob",
            "bobpass",
            AuthResult::SuspendedUser,
            "AUTHENTICATION FAILED as bob (Suspended)",
        ),
        (
            "carol",
            "carolpass",
            AuthResult::CertOnly,
            "AUTHENTICATION FAILED as carol (Password login disabled and fingerprint mismatch)",
        ),
        ("ALICE", "alicepass", AuthResult::Succeeded, ""),
    ];
    for (user, pass, result, text) in cases {
        let req = request(&net, ALICE, user, pass);
        let (got, processed) = login(&mut m, &ctx, &net, &req).await;
        assert_eq!(got, result, "{user}");
        if result == AuthResult::Succeeded {
            assert_eq!(
                processed,
                Processed::Succeeded {
                    user_id: user_id(&m, "alice")
                }
            );
            assert_eq!(m.cache().bound_user(ALICE), Some(user_id(&m, "alice")));
            let _ = sent(&log).await;
        } else {
            assert_eq!(processed, Processed::Failed(text.to_owned()));
            assert_eq!(notices_to(&log, ALICE).await, [text], "{user}");
        }
    }
    // SASL EXTERNAL without a matching fingerprint (7072-7075); the text is the caller's, no notice.
    let mut req = request(&net, BOB, "alice", "");
    req.kind = AuthKind::Sasl(SaslMechanism::External);
    let (got, processed) = login(&mut m, &ctx, &net, &req).await;
    assert_eq!(got, AuthResult::InvalidFingerprint);
    assert_eq!(
        processed,
        Processed::Failed("AUTHENTICATION FAILED as alice (Invalid fingerprint)".to_owned())
    );
    assert!(sent(&log).await.is_empty());
}

/// The login delay (7029-7035): `TOO_EARLY_TOLOGIN` with the seconds left, counting nothing (7240-7243); not for
/// SASL; not when `USE_LOGIN_DELAY` is not 1.
#[tokio::test]
async fn too_early_counts_nothing_and_shows_the_seconds_left() {
    let Some((mut m, ctx, log, net, db)) = module_started("auth_early", "", &passwords("")).await
    else {
        return;
    };
    m.start_login_delay(NOW - 100);
    let req = request(&net, ALICE, "alice", "wrong");
    let (got, _) = login(&mut m, &ctx, &net, &req).await;
    assert_eq!(got, AuthResult::TooEarly);
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "AUTHENTICATION FAILED as alice (Unable to login during reconnection, please try again in 260 seconds)"
        ]
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, 0);
    assert_eq!(
        m.cache()
            .user(user_id(&m, "alice"))
            .unwrap()
            .rt
            .failed_logins,
        0
    );
    let mut sasl = req.clone();
    sasl.kind = AuthKind::Sasl(SaslMechanism::Plain);
    assert_eq!(
        login(&mut m, &ctx, &net, &sasl).await.0,
        AuthResult::InvalidPass
    );
    sqlx::raw_sql("UPDATE variables SET contents = '0' WHERE var_name = 'USE_LOGIN_DELAY'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.store.as_mut().unwrap().reload_texts().await.unwrap();
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::InvalidPass
    );
}

/// Wrong passwords count for the client and the user; after `MAX_FAILED_LOGINS` (20) on one client, the next login is
/// `AUTH_FAIL_EXCEEDED` (7038-7043) with 177's default text (7364-7369), still counted for the client only.
#[tokio::test]
async fn the_client_limit_stops_after_twenty_failures() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started("auth_fail_cap", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    let req = request(&net, ALICE, "alice", "wrong");
    for _ in 0..20 {
        assert_eq!(
            login(&mut m, &ctx, &net, &req).await.0,
            AuthResult::InvalidPass
        );
    }
    let _ = sent(&log).await;
    assert_eq!(m.flood().auth(ALICE).failed_logins, 20);
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, 20);
    let right = request(&net, ALICE, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &right).await.0,
        AuthResult::FailExceeded
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["AUTHENTICATION FAILED as alice (Exceeded maximum login failures for this session)"]
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, 21);
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, 20);
    // Another client is not held back.
    let bob = request(&net, BOB, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &bob).await.0,
        AuthResult::Succeeded
    );
}

/// The alert (7274-7307), R26 (the user's decision of 2026-12-23): with `FAILED_LOGINS` 50, the 51st wrong password,
/// the first that takes the user's count above it, alerts `priv_relay_channel` with that count (51) and the check
/// digit (GNUWorld: the 52nd, with the count before it); the next ones do not while the last alert is not older than
/// `FAILED_LOGINS_RATE` (900 s: 900 s after it still not, 901 s after it does).
#[tokio::test]
async fn the_alert_fires_on_the_fifty_first_failure() {
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_alert", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    m.cache.user_mut(alice).unwrap().rt.failed_logins = 49;
    let req = request(&net, BOB, "alice", "wrong guess");
    let auth = Authenticated {
        result: AuthResult::InvalidPass,
        user_id: Some(alice),
    };
    let failed = Sent::ToUser(
        BOB,
        "AUTHENTICATION FAILED as alice (Invalid Password)".into(),
    );
    m.process_authentication(&ctx, &net, &req, auth, NOW, NOW)
        .await;
    assert_eq!(sent(&log).await, std::slice::from_ref(&failed), "the 50th");
    m.process_authentication(&ctx, &net, &req, auth, NOW, NOW)
        .await;
    let stored = m.cache().user(alice).unwrap().record.password.clone();
    let checksum = failed_login_checksum(&stored, "wrong guess");
    let alert = format!(
        "[X] 51 failed logins for alice (last attempt by bob!bob@oper.example, checksum {checksum})."
    );
    assert_eq!(
        sent(&log).await,
        [Sent::ToChannel("#coder-com".into(), alert), failed.clone()]
    );
    m.process_authentication(&ctx, &net, &req, auth, NOW + 900, NOW + 900)
        .await;
    assert_eq!(sent(&log).await, [failed]);
    m.process_authentication(&ctx, &net, &req, auth, NOW + 901, NOW + 901)
        .await;
    assert_eq!(sent(&log).await.len(), 2);
}

/// R39 (the user's decision of 2026-12-26): with TOTP on, the alert's check digit is taken over the password alone,
/// the words before the token (GNUWorld: over every word after the user name, the token included, cs:7290).
#[tokio::test]
async fn the_alert_checksum_leaves_the_token_out() {
    let setup = passwords(
        "UPDATE users SET flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, log, net, _db)) =
        module_started("auth_alert_totp", "enable_totp = true", &setup).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    m.cache.user_mut(alice).unwrap().rt.failed_logins = 50;
    let req = request(&net, BOB, "alice", "wrong guess 123456");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::InvalidPass
    );
    let stored = m.cache().user(alice).unwrap().record.password.clone();
    let checksum = failed_login_checksum(&stored, "wrong guess");
    assert_ne!(
        checksum,
        failed_login_checksum(&stored, "wrong guess 123456")
    );
    let alert = format!(
        "[X] 51 failed logins for alice (last attempt by bob!bob@oper.example, checksum {checksum})."
    );
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToChannel("#coder-com".into(), alert),
            Sent::ToUser(
                BOB,
                "AUTHENTICATION FAILED as alice (Invalid Password)".into()
            ),
        ]
    );
}

/// TOTP (7094-7114, 7161-7174) with `enable_totp` on: the last word is the token; one word only is
/// `AUTH_NO_TOKEN`; a wrong token `AUTH_INVALID_TOKEN` (179), the SCRAM record already written (7141-7158, before
/// step 10) with `last_updated_by` the client's mask; a bad key `AUTH_ERROR`, counting nothing; the right token
/// logs in.
#[tokio::test]
async fn totp_tokens() {
    let setup = passwords(
        "UPDATE users SET flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, log, net, db)) =
        module_started("auth_totp", "enable_totp = true", &setup).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    let req = |p: &str| request(&net, ALICE, "alice", p);
    assert_eq!(
        login(&mut m, &ctx, &net, &req("alicepass")).await.0,
        AuthResult::NoToken
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["AUTHENTICATION FAILED as alice (Missing TOTP token)"]
    );
    let (scram, by): (String, String) = sqlx::query_as(
        "SELECT COALESCE(scram_record, ''), COALESCE(last_updated_by, '') FROM users WHERE id = $1",
    )
    .bind(alice)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(scram.is_empty() && by != "alice!~al@host.example");
    assert_eq!(
        login(&mut m, &ctx, &net, &req("alicepass 000000")).await.0,
        AuthResult::InvalidToken
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["AUTHENTICATION FAILED as alice (Invalid Token)"]
    );
    let (scram, by): (String, String) = sqlx::query_as(
        "SELECT COALESCE(scram_record, ''), COALESCE(last_updated_by, '') FROM users WHERE id = $1",
    )
    .bind(alice)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(scram.starts_with("SCRAM-SHA-256$4096:"), "{scram}");
    assert_eq!(by, "alice!~al@host.example");
    assert_eq!(m.cache().user(alice).unwrap().record.scram_record, scram);
    let flags: i32 = sqlx::query_scalar("SELECT flags FROM users WHERE id = $1")
        .bind(alice)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(flags, 1024, "no F_LOGGEDIN written (R7)");
    let token = crate::auth::crypto::hotp(
        &crate::auth::crypto::base32_decode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(),
        (NOW / 30) as u64,
        6,
    )
    .unwrap();
    let failed = m.flood().auth(ALICE).failed_logins;
    m.cache.user_mut(alice).unwrap().record.totp_key = "1!".into();
    assert_eq!(
        login(&mut m, &ctx, &net, &req(&format!("alicepass {token}")))
            .await
            .0,
        AuthResult::Error
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "AUTHENTICATION FAILED as alice due to an error. Please contact a CService representative"
        ]
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, failed);
    m.cache.user_mut(alice).unwrap().record.totp_key = String::new();
    assert_eq!(
        login(&mut m, &ctx, &net, &req(&format!("alicepass {token}")))
            .await
            .0,
        AuthResult::Error
    );
    let _ = sent(&log).await;
    m.cache.user_mut(alice).unwrap().record.totp_key = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into();
    assert_eq!(
        login(&mut m, &ctx, &net, &req(&format!("alicepass {token}")))
            .await
            .0,
        AuthResult::Succeeded
    );
}

/// R25 (the user's decision of 2026-12-23): a right password refreshes a SCRAM record that is not its own (made
/// before a password change on the web), where GNUWorld writes one only when there is none (7141-7158); a record that
/// matches is left as it is.
#[tokio::test]
async fn a_stale_scram_record_is_refreshed() {
    let old = crate::auth::crypto::scram_record_with_salt("oldpass", &[7; 16]);
    let setup = passwords(&format!(
        "UPDATE users SET scram_record = '{old}', last_updated_by = 'web' WHERE user_name = 'alice';"
    ));
    let Some((mut m, ctx, _log, net, db)) = module_started("auth_r25", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    let row = async || -> (String, String) {
        sqlx::query_as("SELECT scram_record, last_updated_by FROM users WHERE id = $1")
            .bind(alice)
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    let req = request(&net, ALICE, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::Succeeded
    );
    let (scram, by) = row().await;
    assert!(crate::auth::crypto::scram_record_matches(
        &scram,
        "alicepass"
    ));
    assert_eq!(by, "alice!~al@host.example");
    assert_eq!(m.cache().user(alice).unwrap().record.scram_record, scram);
    m.cache.unbind(ALICE);
    sqlx::raw_sql("UPDATE users SET last_updated_by = 'web' WHERE user_name = 'alice'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::Succeeded
    );
    assert_eq!(
        row().await,
        (scram, "web".to_owned()),
        "a matching record is kept"
    );
}

/// With `enable_totp` off (port decision 6, R11) a TOTP user logs in with the password alone, and a token is part of
/// the password; the load warns once that such users exist.
#[tokio::test]
async fn enable_totp_off_ignores_the_token() {
    let setup = passwords(
        "UPDATE users SET flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, _log, net, _db)) = module_started("auth_totp_off", "", &setup).await
    else {
        return;
    };
    let _ = logged();
    m.warn_totp_switch(&ctx);
    let warnings = logged();
    assert_eq!(
        warnings
            .iter()
            .filter(|(_, t)| t.contains("1 user(s) have TOTP enabled but enable_totp is off"))
            .count(),
        1,
        "{warnings:?}"
    );
    let token = request(&net, ALICE, "alice", "alicepass 123456");
    assert_eq!(
        login(&mut m, &ctx, &net, &token).await.0,
        AuthResult::InvalidPass
    );
    let plain = request(&net, ALICE, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &plain).await.0,
        AuthResult::Succeeded
    );
}

/// MAXLOGINS (7177-7213, 7340-7360): over `maxlogins` (1) the client gets "Current Sessions: …" (displayed masks, in
/// binding order) before the failure, named with the user's own name; 0 refuses every login.
#[tokio::test]
async fn maxlogins_lists_the_sessions_first() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started("auth_maxlogins", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(BOB, alice, 1));
    let req = request(&net, ALICE, "ALICE", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::MlExceeded
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "Current Sessions: bob!bob@oper.example",
            "AUTHENTICATION FAILED as alice (Maximum concurrent logins exceeded)"
        ]
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, 1);
    m.cache.unbind(BOB);
    m.cache.user_mut(alice).unwrap().record.maxlogins = 0;
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::MlExceeded
    );
}

/// The same-IP exception (7183-7207): with `maxlogins` 1 and `LOGINS_FROM_SAME_IP` 2, a second session from the
/// first session's IP is allowed; with `LOGINS_FROM_SAME_IP_AND_IDENT` 1 only if the first session's ident is
/// unverified (`~`) or the same.
#[tokio::test]
async fn the_same_ip_exception() {
    let setup =
        passwords("UPDATE variables SET contents = '2' WHERE var_name = 'LOGINS_FROM_SAME_IP';");
    let Some((mut m, ctx, _log, net, db)) = module_started("auth_same_ip", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    // bob (ident `bob`) and alice share 192.0.2.1.
    assert!(m.cache.bind(BOB, alice, 1));
    let req = request(&net, ALICE, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::Succeeded
    );
    m.cache.unbind(ALICE);
    sqlx::raw_sql(
        "UPDATE variables SET contents = '1' WHERE var_name = 'LOGINS_FROM_SAME_IP_AND_IDENT'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    m.store.as_mut().unwrap().reload_texts().await.unwrap();
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::MlExceeded
    );
    // The first session unverified: allowed.
    m.cache.unbind(BOB);
    assert!(m.cache.bind(ALICE, alice, 1));
    let from_bob = request(&net, BOB, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &from_bob).await.0,
        AuthResult::Succeeded
    );
    // `LOGINS_FROM_SAME_IP` is a cap (7185): with ALICE and BOB bound, a third session from the same IP is refused.
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions, [ALICE, BOB]);
    let mut third = request(&net, crate::testkit::CAROL, "alice", "alicepass");
    third.ip = "192.0.2.1".into();
    assert_eq!(
        login(&mut m, &ctx, &net, &third).await.0,
        AuthResult::MlExceeded
    );
}

/// Failure texts are English whatever the user's language (`getResponse(NULL, …)`, cservice.cc 7246-7247): alice of
/// language 2 (French has response 17) gets the English text.
#[tokio::test]
async fn failure_texts_are_english() {
    let setup = passwords("UPDATE users SET language_id = 2 WHERE user_name = 'alice';");
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_english", "", &setup).await else {
        return;
    };
    assert!(
        m.texts()
            .response(Some(2), 17, "")
            .starts_with("AUTHENTIFICATION")
    );
    let req = request(&net, ALICE, "alice", "wrong");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::InvalidPass
    );
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["AUTHENTICATION FAILED as alice (Invalid Password)"]
    );
}

/// IPR at login (7120-7125, 7313-7333): `(IPR)`, the relay line with the real mask and the name as typed, counted.
#[tokio::test]
async fn a_failed_ipr_check_is_relayed() {
    let setup = passwords(
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
         SELECT id, 5, 1, 1, '198.51.100.1', 0 FROM users WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_ipr", "", &setup).await else {
        return;
    };
    let req = request(&net, ALICE, "Alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &req).await.0,
        AuthResult::FailedIpr
    );
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToChannel(
                "#coder-com".into(),
                "[X] alice!~al@host.example (Alice) failed IPR check.".into()
            ),
            Sent::ToUser(ALICE, "AUTHENTICATION FAILED as Alice (IPR)".into()),
        ]
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, 1);
}

/// R37 (user decision 2026-12-24): the four refusals that tell an account's state (Suspended, CERTONLY, Missing TOTP
/// token, IPR; cservice.cc 7053-7125) are given only to the right password. A wrong one is INVALID_PASS: its text,
/// the client's and the user's counts, and no IPR relay line (7313-7333).
#[tokio::test]
async fn a_wrong_password_reveals_no_account_state() {
    let setup = passwords(
        "UPDATE users SET flags = 1 WHERE user_name = 'bob'; \
         UPDATE users SET flags = 4096 WHERE user_name = 'carol'; \
         UPDATE users SET flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' WHERE user_name = 'alice'; \
         UPDATE users SET password = (SELECT password FROM users WHERE user_name = 'alice') WHERE id = 1;",
    );
    let Some((mut m, ctx, log, net, _db)) =
        module_started("auth_r37", "enable_totp = true", &setup).await
    else {
        return;
    };
    // Admin (id 1, `*` 1000) has no IP restriction row: IPR_DEFAULT_REJECT refuses it.
    for (user, right, reason) in [
        ("bob", "bobpass", "Suspended"),
        (
            "carol",
            "carolpass",
            "Password login disabled and fingerprint mismatch",
        ),
        ("alice", "alicepass", "Missing TOTP token"),
        ("Admin", "alicepass", "IPR"),
    ] {
        let id = user_id(&m, user);
        let before = m.cache().user(id).unwrap().rt.failed_logins;
        let client_before = m.flood().auth(BOB).failed_logins;
        let (got, _) = login(&mut m, &ctx, &net, &request(&net, BOB, user, "wrong")).await;
        assert_eq!(got, AuthResult::InvalidPass, "{user}");
        assert_eq!(
            sent(&log).await,
            [Sent::ToUser(
                BOB,
                format!("AUTHENTICATION FAILED as {user} (Invalid Password)")
            )],
            "{user}: no relay line"
        );
        assert_eq!(m.cache().user(id).unwrap().rt.failed_logins, before + 1);
        assert_eq!(m.flood().auth(BOB).failed_logins, client_before + 1);
        let (got, _) = login(&mut m, &ctx, &net, &request(&net, BOB, user, right)).await;
        assert_ne!(got, AuthResult::InvalidPass, "{user}");
        let notices: Vec<String> = sent(&log)
            .await
            .into_iter()
            .filter_map(|s| match s {
                Sent::ToUser(_, t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(
            notices,
            [format!("AUTHENTICATION FAILED as {user} ({reason})")]
        );
    }
    // MAX_FAILED_LOGINS is 20: the client's eight failures do not reach it.
    assert!(m.flood().auth(BOB).failed_logins < 20);
}

/// R37: a wrong password is refused before the IP restriction check, so a matching row's `last_used` is not written
/// (cservice.cc 1653-1663 runs only for a right password); the right one writes it.
#[tokio::test]
async fn a_wrong_password_writes_no_ipr_last_used() {
    let setup = passwords(
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry, last_used) \
         SELECT id, 5, 1, 1, '192.0.2.1', 0, 0 FROM users WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, _log, net, db)) = module_started("auth_r37_ipr", "", &setup).await else {
        return;
    };
    let used = async || -> i32 {
        sqlx::query_scalar("SELECT last_used FROM ip_restrict")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    let (got, _) = login(&mut m, &ctx, &net, &request(&net, ALICE, "alice", "wrong")).await;
    assert_eq!(got, AuthResult::InvalidPass);
    assert_eq!(used().await, 0);
    let (got, _) = login(
        &mut m,
        &ctx,
        &net,
        &request(&net, BOB, "alice", "alicepass"),
    )
    .await;
    assert_eq!(got, AuthResult::Succeeded);
    assert!(used().await > 0);
}

/// R37 with TOTP on (cservice.cc 7094-7114): a right two-word password and a token logs in; the same password
/// without its token has its last word read as the token and the rest as the password, which is wrong: INVALID_PASS
/// (as in GNUWorld, whose password check comes before the token's); a right one-word password without a token is
/// `Missing TOTP token`.
#[tokio::test]
async fn r37_with_totp_on() {
    let stored = crate::auth::crypto::password_with_salt("abcdefgh", "two words");
    let setup = format!(
        "UPDATE users SET password = '{stored}', flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' \
         WHERE user_name = 'alice'; \
         UPDATE users SET password = '{}', flags = 1024, totp_key = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ' \
         WHERE user_name = 'bob';",
        crate::auth::crypto::password_with_salt("ABCDEFGH", "bobpass")
    );
    let Some((mut m, ctx, _log, net, _db)) =
        module_started("auth_r37_totp", "enable_totp = true", &setup).await
    else {
        return;
    };
    let token = crate::auth::crypto::hotp(
        &crate::auth::crypto::base32_decode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(),
        (NOW / 30) as u64,
        6,
    )
    .unwrap();
    let mut try_login = async |user: &str, pass: &str| {
        let req = request(&net, ALICE, user, pass);
        login(&mut m, &ctx, &net, &req).await.0
    };
    assert_eq!(
        try_login("alice", "two words").await,
        AuthResult::InvalidPass
    );
    assert_eq!(try_login("bob", "bobpass").await, AuthResult::NoToken);
    assert_eq!(try_login("bob", "nope").await, AuthResult::InvalidPass);
    assert_eq!(
        try_login("alice", &format!("two words {token}")).await,
        AuthResult::Succeeded
    );
}

/// The SASL kinds (R37, phase 11): EXTERNAL without the account's fingerprint is INVALID_FINGERPRINT before any
/// refusal that tells the account's state (a suspended user here), and with it the reason; SCRAM-SHA-256, whose
/// proof the caller checked, keeps the reasons.
#[tokio::test]
async fn sasl_kinds_and_account_state() {
    let setup = passwords(
        "UPDATE users SET flags = 1 WHERE user_name = 'bob'; \
         INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by) SELECT id, 'AB:CD', 0, 'test' FROM users WHERE user_name = 'bob';",
    );
    let Some((mut m, ctx, _log, net, _db)) = module_started("auth_r37_sasl", "", &setup).await
    else {
        return;
    };
    let sasl = |mech, fingerprint: &str| {
        let mut req = request(&net, ALICE, "bob", "");
        req.kind = AuthKind::Sasl(mech);
        req.fingerprint = fingerprint.to_owned();
        req
    };
    let mut result =
        async |req: AuthRequest| m.authenticate(&ctx, &net, &req, NOW, NOW).await.result;
    assert_eq!(
        result(sasl(SaslMechanism::External, "")).await,
        AuthResult::InvalidFingerprint
    );
    assert_eq!(
        result(sasl(SaslMechanism::External, "EF:01")).await,
        AuthResult::InvalidFingerprint
    );
    assert_eq!(
        result(sasl(SaslMechanism::External, "AB:CD")).await,
        AuthResult::SuspendedUser
    );
    assert_eq!(
        result(sasl(SaslMechanism::ScramSha256, "")).await,
        AuthResult::SuspendedUser
    );
}
