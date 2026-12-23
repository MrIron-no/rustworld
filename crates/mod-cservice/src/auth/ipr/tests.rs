//! `needIPRcheck` (cservice.cc 1833-1863), `checkIPR` (1715-1799), `updateIPRlast_used` (1653-1663) and the check
//! before a command (845-860).

use super::*;
use crate::access::tests::{put, star, user};
use crate::cache::Row;
use crate::cache::records::IpRestrict;
use crate::dispatch::IPR_REFUSED;
use crate::testkit::{ALICE, module, module_started, notices_to, send, user_id};

/// `ipmask_parse`/`ipmask_check` (Numeric.h 437-592, match.cc 499-512): addresses, CIDR blocks, IPv6, IPv4-mapped.
#[test]
fn values_match_as_ircu_masks() {
    for (value, ip, want) in [
        ("192.0.2.1", "192.0.2.1", true),
        ("192.0.2.1", "192.0.2.2", false),
        ("192.0.2.0/24", "192.0.2.200", true),
        ("192.0.2.0/24", "192.0.3.1", false),
        ("10.0.0.0/8", "10.255.0.1", true),
        ("0.0.0.0/0", "203.0.113.9", true),
        ("0.0.0.0/0", "2001:db8::1", false),
        ("2001:db8::1", "2001:db8::1", true),
        ("2001:db8::1", "2001:db8::2", false),
        ("2001:db8::/32", "2001:db8:1::5", true),
        ("2001:db8::/32", "2001:db9::5", false),
        ("::ffff:192.0.2.1", "192.0.2.1", true),
        ("192.0.2.1", "::ffff:192.0.2.1", true),
        ("::/0", "2001:db8::1", true),
    ] {
        assert_eq!(ip_mask_matches(value, ip), want, "{value} {ip}");
    }
}

/// Every branch of `needIPRcheck`, in GNUWorld's order.
#[tokio::test]
async fn need_ipr_check_branches() {
    use crate::cache::records::user_flags::*;
    let (mut m, _ctx, _log, _net) = module("enable_totp = true");
    star(&mut m, 2, 1, 0);
    let row = |id: i32, kind: i32| {
        Row::IpRestrict(IpRestrict {
            id,
            user_id: 3,
            kind,
            value: "192.0.2.1".into(),
            ..IpRestrict::default()
        })
    };
    // 1835-1836: an alumnus never, even on `*`.
    assert!(!m.need_ipr_check(None, &user(2, "a", F_ALUMNI)));
    // 1849-1850: TOTP without TOTP_REQ_IPR never, even on `*`, while TOTP is checked; with `enable_totp` off (the
    // user logs in by password alone) it is checked as any admin (R31).
    assert!(!m.need_ipr_check(None, &user(2, "a", F_TOTP_ENABLED)));
    let (mut off, _ctx, _log, _net) = module("");
    star(&mut off, 2, 1, 0);
    assert!(off.need_ipr_check(None, &user(2, "a", F_TOTP_ENABLED)));
    // 1851-1852: a level above 0 on `*` (also when suspended there).
    assert!(m.need_ipr_check(None, &user(2, "a", 0)));
    star(&mut m, 2, 1, i64::MAX);
    assert!(m.need_ipr_check(None, &user(2, "a", F_NOADMIN)));
    star(&mut m, 2, 0, 0);
    assert!(!m.need_ipr_check(None, &user(2, "a", 0)));
    // 1853-1854: TOTP_REQ_IPR, with or without TOTP.
    assert!(m.need_ipr_check(None, &user(3, "b", F_TOTP_REQ_IPR)));
    assert!(m.need_ipr_check(None, &user(3, "b", F_TOTP_REQ_IPR | F_TOTP_ENABLED)));
    // 1855-1859: a type-1 row (`hasIPR`); a row of another type is not one.
    assert!(!m.need_ipr_check(None, &user(3, "b", 0)));
    put(&mut m, row(5, 0));
    assert!(!m.need_ipr_check(None, &user(3, "b", 0)));
    put(&mut m, row(6, 1));
    assert!(m.need_ipr_check(None, &user(3, "b", 0)));
}

/// The rows of `checkIPR` for alice: `rows` as `(type, value, added, expiry)`.
fn setup(rows: &[(i32, &str, i32, i32)]) -> String {
    rows.iter()
        .map(|(kind, value, added, expiry)| {
            format!(
                "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
                 SELECT id, {added}, 1, {kind}, '{value}', {expiry} FROM users WHERE user_name = 'alice';"
            )
        })
        .collect()
}

/// `last_used` of alice's rows, by value and type, in id order.
async fn last_used(pool: &sqlx::PgPool) -> Vec<(String, i32, i32)> {
    sqlx::query_as(
        "SELECT host(value) || '/' || masklen(value), type, last_used FROM ip_restrict r JOIN users u \
         ON u.id = r.user_id WHERE u.user_name = 'alice' ORDER BY r.id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// `checkIPR` (1715-1799) for alice from `ip` at database time 1000 over `rows`.
async fn check(
    test: &str,
    rows: &[(i32, &str, i32, i32)],
    ip: &str,
) -> (IprCheck, Vec<(String, i32, i32)>) {
    let Some((m, ctx, _log, _net, db)) = module_started(test, "", &setup(rows)).await else {
        return (
            IprCheck {
                passed: false,
                ipr_ts: u32::MAX,
            },
            Vec::new(),
        );
    };
    let alice = m.cache().user(user_id(&m, "alice")).unwrap().record.clone();
    let result = m.check_ipr(&ctx, ip, &alice, 1000).await;
    (result, last_used(&db.pool).await)
}

/// A matching permanent row passes with its `added` as `ipr_ts` and sets `last_used` on every row of the user with
/// that value, whatever its type (1660: `WHERE user_id = … AND value = …`); a non-matching one refuses.
#[tokio::test]
async fn permanent_rows() {
    let rows = [
        (1, "192.0.2.1", 50, 0),
        (0, "192.0.2.1", 60, 0),
        (1, "198.51.100.0/24", 70, 0),
    ];
    let (got, used) = check("ipr_permanent", &rows, "192.0.2.1").await;
    if got.ipr_ts == u32::MAX {
        return;
    }
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 50
        }
    );
    assert!(used[0].2 > 0 && used[1].2 > 0, "{used:?}");
    assert_eq!(used[2].2, 0);
    let (got, used) = check("ipr_permanent_miss", &rows, "203.0.113.5").await;
    assert_eq!(
        got,
        IprCheck {
            passed: false,
            ipr_ts: 70
        }
    );
    assert!(used.iter().all(|u| u.2 == 0));
    let (got, _) = check("ipr_cidr", &rows, "198.51.100.77").await;
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 70
        }
    );
}

/// Rows that expire are tried first; an expired one (`expiry < currentTime()`, 1752-1753) is skipped but still gives
/// its `added` as `ipr_ts`. Mixed: an expired match does not pass when a permanent row refuses.
#[tokio::test]
async fn expiring_and_mixed_rows() {
    let (got, used) = check("ipr_expiring", &[(1, "192.0.2.1", 40, 2000)], "192.0.2.1").await;
    if got.ipr_ts == u32::MAX {
        return;
    }
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 40
        }
    );
    assert!(used[0].2 > 0);
    let mixed = [(1, "192.0.2.1", 40, 900), (1, "198.51.100.1", 80, 0)];
    let (got, used) = check("ipr_mixed", &mixed, "192.0.2.1").await;
    assert_eq!(
        got,
        IprCheck {
            passed: false,
            ipr_ts: 80
        }
    );
    assert!(used.iter().all(|u| u.2 == 0));
    let (got, _) = check("ipr_mixed_ok", &mixed, "198.51.100.1").await;
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 80
        }
    );
}

/// R22 (user decision 2026-12-24): only rows in force count for IPR_DEFAULT_REJECT (GNUWorld counts expired ones too,
/// 1745-1798). A non-admin whose only rows have expired passes, `ipr_ts` the last one's `added`; one with no row passes
/// with 0. An admin (`getAdminAccessLevel(theUser, true) > 0`, 1777-1784) with no row is refused, an alumnus admin too
/// (`verify`), and so is an admin whose rows have all expired.
#[tokio::test]
async fn expired_only_rows_and_no_rows() {
    let expired = [(1, "198.51.100.1", 40, 900), (1, "198.51.100.2", 45, 999)];
    let (got, _) = check("ipr_expired_only", &expired, "192.0.2.1").await;
    if got.ipr_ts == u32::MAX {
        return;
    }
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 45
        }
    );
    let (got, _) = check("ipr_none", &[], "192.0.2.1").await;
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 0
        }
    );
    let Some((m, ctx, _log, _net, _db)) = module_started(
        "ipr_admin_none",
        "",
        "UPDATE users SET flags = 128 WHERE user_name = 'Admin';",
    )
    .await
    else {
        return;
    };
    let admin = m.cache().user_by_name("Admin").unwrap().record.clone();
    assert_eq!(
        m.check_ipr(&ctx, "192.0.2.1", &admin, 1000).await,
        IprCheck {
            passed: false,
            ipr_ts: 0
        }
    );
    let Some((m, ctx, _log, _net, _db)) = module_started(
        "ipr_admin_expired",
        "",
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, last_used, expiry, description) \
         VALUES (1, 40, 1, 1, '192.0.2.1', 1, 0, 900, 'expired'), (1, 45, 1, 1, '198.51.100.2', 1, 0, 999, 'expired');",
    )
    .await
    else {
        return;
    };
    let admin = m.cache().user_by_name("Admin").unwrap().record.clone();
    assert_eq!(
        m.check_ipr(&ctx, "192.0.2.1", &admin, 1000).await,
        IprCheck {
            passed: false,
            ipr_ts: 45
        },
        "an admin whose rows have all expired is refused, even from an expired row's address"
    );
}

/// IPv6 rows and an IPv6 client.
#[tokio::test]
async fn ipv6_rows() {
    let rows = [(1, "2001:db8::/48", 10, 0)];
    let (got, used) = check("ipr_v6", &rows, "2001:db8:0:1::99").await;
    if got.ipr_ts == u32::MAX {
        return;
    }
    assert_eq!(
        got,
        IprCheck {
            passed: true,
            ipr_ts: 10
        }
    );
    assert!(used[0].2 > 0);
    let (got, _) = check("ipr_v6_miss", &rows, "2001:db8:1::99").await;
    assert!(!got.passed);
}

/// The check before a command (845-860): a logged-in client whose user is IP-restricted and has not passed is
/// checked; a failure is GNUWorld's notice and the command is not run; a pass is kept, so the next command is not
/// checked again (`passedIPR`, 1640-1651).
#[tokio::test]
async fn commands_are_checked_until_the_client_passes() {
    let Some((mut m, ctx, log, net, db)) =
        module_started("ipr_command", "", &setup(&[(1, "198.51.100.1", 10, 0)])).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, [IPR_REFUSED]);
    assert_eq!(m.flood().auth(ALICE).ipr_ts, 0);
    sqlx::raw_sql("UPDATE ip_restrict SET value = '192.0.2.0/24'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.reconcile(&ctx, &net).await;
    let _ = log.take().await;
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_ne!(notices_to(&log, ALICE).await, [IPR_REFUSED]);
    assert_eq!(m.flood().auth(ALICE).ipr_ts, 10);
    sqlx::raw_sql("UPDATE ip_restrict SET value = '198.51.100.1'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.reconcile(&ctx, &net).await;
    let _ = log.take().await;
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_ne!(notices_to(&log, ALICE).await, [IPR_REFUSED]);
}

/// L6: a pass is kept with the user it was earned for; the client bound to another IP-restricted user since is
/// checked again.
#[tokio::test]
async fn a_pass_is_for_one_user() {
    let setup = format!(
        "{}{}",
        setup(&[(1, "192.0.2.0/24", 10, 0)]),
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
         SELECT id, 20, 1, 1, '198.51.100.1', 0 FROM users WHERE user_name = 'bob';"
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("ipr_one_user", "", &setup).await else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_ne!(notices_to(&log, ALICE).await, [IPR_REFUSED]);
    assert!(m.cache.bind(ALICE, user_id(&m, "bob"), 1));
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 200).await;
    assert_eq!(notices_to(&log, ALICE).await, [IPR_REFUSED]);
}

/// R22: a row whose `expiry` equals the database time is still in force (`expiry < currentTime()` skips, 1752-1753):
/// an admin with only that row passes from its address at that time and is refused a second later.
#[tokio::test]
async fn a_row_expiring_now_is_in_force() {
    let Some((m, ctx, _log, _net, _db)) = module_started(
        "ipr_expiry_now",
        "",
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, last_used, expiry, description) \
         VALUES (1, 40, 1, 1, '192.0.2.1', 1, 0, 1000, 'now');",
    )
    .await
    else {
        return;
    };
    let admin = m.cache().user_by_name("Admin").unwrap().record.clone();
    assert!(m.check_ipr(&ctx, "192.0.2.1", &admin, 1000).await.passed);
    assert!(!m.check_ipr(&ctx, "192.0.2.1", &admin, 1001).await.passed);
}
