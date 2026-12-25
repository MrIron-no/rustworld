//! The failed-login counters and the IPR relay: the user's decisions of 2026-12-23 (R27, R30, R38).

use super::*;

/// The setup restricting alice to 198.51.100.1, so that her logins from 192.0.2.1 fail the IPR check.
const ALICE_IPR: &str = "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
                         SELECT id, 5, 1, 1, '198.51.100.1', 0 FROM users WHERE user_name = 'alice';";

/// R27: a successful login resets the client's own failure count as well as the user's (GNUWorld resets only the
/// user's, cservice.cc 8469-8470), so a client's earlier failures do not count towards `MAX_FAILED_LOGINS` after it.
#[tokio::test]
async fn a_login_resets_the_clients_count() {
    let Some((mut m, ctx, _log, net, _db)) = module_started("auth_r27", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    for _ in 0..3 {
        let req = request(&net, ALICE, "alice", "wrong");
        assert_eq!(
            login(&mut m, &ctx, &net, &req).await.0,
            AuthResult::InvalidPass
        );
    }
    assert_eq!(m.flood().auth(ALICE).failed_logins, 3);
    let right = request(&net, ALICE, "alice", "alicepass");
    assert_eq!(
        login(&mut m, &ctx, &net, &right).await.0,
        AuthResult::Succeeded
    );
    assert_eq!(m.flood().auth(ALICE).failed_logins, 0);
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, 0);
}

/// R30 and R38: with `FAILED_LOGINS_RATE` 0 the IPR alert uses the wrong-password alert's 900 s (GNUWorld's IPR
/// alert then fires on every attempt above `FAILED_LOGINS`), and the `failed IPR check` relay line follows the same
/// rate on a time of its own: once, then not again until 901 s later.
#[tokio::test]
async fn the_ipr_alert_and_relay_line_are_rate_limited() {
    let setup = passwords(&format!(
        "{ALICE_IPR} UPDATE variables SET contents = '0' WHERE var_name = 'FAILED_LOGINS_RATE';"
    ));
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_r30", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    m.cache.user_mut(alice).unwrap().rt.failed_logins = 50;
    let req = request(&net, ALICE, "alice", "alicepass");
    let auth = Authenticated {
        result: AuthResult::FailedIpr,
        user_id: Some(alice),
    };
    let relay = Sent::ToChannel(
        "#coder-com".into(),
        "[X] alice!~al@host.example (alice) failed IPR check.".into(),
    );
    let failed = Sent::ToUser(ALICE, "AUTHENTICATION FAILED as alice (IPR)".into());
    let alert = |count: u32| {
        Sent::ToChannel(
            "#coder-com".into(),
            format!(
                "[X] {count} failed logins for alice (last attempt by alice!~al@host.example)."
            ),
        )
    };
    m.process_authentication(&ctx, &net, &req, auth, NOW, NOW)
        .await;
    assert_eq!(sent(&log).await, [relay.clone(), alert(51), failed.clone()]);
    for at in [NOW + 1, NOW + 900] {
        m.process_authentication(&ctx, &net, &req, auth, at, at)
            .await;
        assert_eq!(sent(&log).await, std::slice::from_ref(&failed), "at {at}");
    }
    m.process_authentication(&ctx, &net, &req, auth, NOW + 901, NOW + 901)
        .await;
    assert_eq!(sent(&log).await, [relay, alert(54), failed]);
}

/// R38: below `FAILED_LOGINS` the relay line alone is rate-limited, by `FAILED_LOGINS_RATE` (900 s in the seed); a
/// successful login clears its time, as it clears the alert's, so the next failure is relayed at once.
#[tokio::test]
async fn the_ipr_relay_line_starts_again_after_a_login() {
    let setup = passwords(ALICE_IPR);
    let Some((mut m, ctx, log, net, _db)) = module_started("auth_r38", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    let req = request(&net, ALICE, "alice", "alicepass");
    let auth = |result| Authenticated {
        result,
        user_id: Some(alice),
    };
    let relays = |sent: &[Sent]| {
        sent.iter()
            .filter(|s| matches!(s, Sent::ToChannel(_, t) if t.ends_with("failed IPR check.")))
            .count()
    };
    m.process_authentication(&ctx, &net, &req, auth(AuthResult::FailedIpr), NOW, NOW)
        .await;
    assert_eq!(relays(&sent(&log).await), 1);
    m.process_authentication(
        &ctx,
        &net,
        &req,
        auth(AuthResult::FailedIpr),
        NOW + 60,
        NOW + 60,
    )
    .await;
    assert_eq!(relays(&sent(&log).await), 0);
    m.process_authentication(
        &ctx,
        &net,
        &req,
        auth(AuthResult::Succeeded),
        NOW + 61,
        NOW + 61,
    )
    .await;
    m.cache.unbind(ALICE);
    let _ = sent(&log).await;
    m.process_authentication(
        &ctx,
        &net,
        &req,
        auth(AuthResult::FailedIpr),
        NOW + 62,
        NOW + 62,
    )
    .await;
    assert_eq!(relays(&sent(&log).await), 1);
}
