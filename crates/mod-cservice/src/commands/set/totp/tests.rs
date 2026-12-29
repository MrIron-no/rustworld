//! SET TOTP against GNUWorld's commented-out block (SETCommand.cc 349-435) with the changes of V3, V4, V6 and V13d,
//! on the fixture of the user options ([`super::super::user::tests`]): `allow_irc_totp` and `enable_totp` on, alice a
//! plain logged-in user (no admin level, no `F_OPER`, not an IRC operator), carol with two sessions for the account
//! flags.

use crate::auth::crypto::{base32_decode, hotp};
use crate::cache::records::user_flags;
use crate::commands::chantest::{notice, run};
use crate::commands::set::user::tests::{
    GUS, INVALID, account, cached_flags, started_with, user_row,
};
use crate::testkit::{ALICE, ASK_NOW, CAROL, logged};

const ON: &str = "allow_irc_totp = true\nenable_totp = true";
const QR: &str = "totp_qr_url = \"https://qr.example/gen?code=%s&name=Test\"";
/// RFC 6238's key.
const KEY: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

const ALREADY: &str = "TOTP is already enabled for your account";
const FAILED: &str =
    "Failed to enable TOTP authentication, please contact a cservice representative";
const NOTE: &str =
    "Please note, this key will never be presented to you again.  NEVER GIVE YOUR KEY TO ANYONE!";
const TO_CONFIRM: &str = "To confirm TOTP activation please configure your device with the above key and type /msg X \
                          set TOTP confirm <token>";
const USAGE: &str = "Usage: /msg X set totp CONFIRM <token>";
const ENABLE_FIRST: &str = "Before confirming TOTP it must be enabled using /msg X set TOTP on";
const KEY_ERROR: &str =
    "TOTP key validation failed due to an error, please contact a CService representative";
const BAD_TOKEN: &str = "TOTP validation failed, invalid key, please make sure your device is configured properly with the correct key";
const WARNING: &str = "WARNING:  This will enable time-based OTP (one time passwords).  Once enabled, in order to \
                       login you will require a device to generate the OTP token which has the stored secret key.  \
                       If you are sure, type: /msg X set totp CONFIRM <token> -force";

/// The token of `key` at [`ASK_NOW`] plus `steps` steps of 30 s.
fn token(key: &str, steps: i64) -> String {
    let counter = u64::try_from(ASK_NOW / 30 + steps).unwrap();
    hotp(&base32_decode(key).unwrap(), counter, 6).unwrap()
}

/// The texts of the notices of `acts` (every act a notice to `to`).
fn texts(acts: &[rustworld_mesh::Action], to: rustworld_mesh::SessionId) -> Vec<String> {
    acts.iter()
        .map(|a| match a {
            rustworld_mesh::Action::Message {
                target: rustworld_mesh::MsgTarget::User(t),
                text,
                ..
            } if *t == to => text.clone(),
            other => panic!("unexpected act {other:?}"),
        })
        .collect()
}

/// V3: with either switch off SET TOTP is an invalid option, as GNUWorld's build answers it, and writes nothing.
#[tokio::test]
async fn either_switch_off_is_invalid() {
    for (test, config) in [
        ("set_totp_off_both", ""),
        ("set_totp_off_irc", "enable_totp = true"),
        ("set_totp_off_enable", "allow_irc_totp = true"),
    ] {
        let Some((mut m, ctx, log, net, db)) = started_with(test, config, "").await else {
            return;
        };
        for text in ["SET TOTP ON", "SET TOTP CONFIRM 123456 -force"] {
            assert_eq!(
                run(&mut m, &ctx, &log, &net, ALICE, text).await,
                (true, vec![notice(ALICE, INVALID)]),
                "{config}: {text}"
            );
        }
        assert_eq!(user_row(&db.pool, "alice").await.3, "", "{config}");
    }
}

/// V13d: a plain user may SET TOTP (GNUWorld's gate, SETCommand.cc 353-355, is dropped); a value other than ON and
/// CONFIRM leaves the branch and is `invalid_option` (437-439). V3, V4: ON writes a key of 32 base32 characters (20
/// bytes from the system's random source), shown with its hex (40 lower-case digits), the QR line only with
/// `totp_qr_url` (its `%s` the key), the note and the confirm line with X's nick, all true; the key is never logged;
/// two ONs give two keys.
#[tokio::test]
async fn on_writes_a_new_key() {
    let config = format!("{ON}\n{QR}");
    let Some((mut m, ctx, log, net, db)) = started_with("set_totp_on", &config, "").await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP OFF").await,
        (true, vec![notice(ALICE, INVALID)])
    );
    let _ = logged();
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "SET totp on").await;
    assert!(ok);
    let lines = texts(&acts, ALICE);
    let row = user_row(&db.pool, "alice").await;
    let key = row.3.clone();
    assert_eq!(key.len(), 32);
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
    );
    let bytes = base32_decode(&key).unwrap();
    assert_eq!(bytes.len(), 20);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        lines,
        [
            format!("TOTP key set.  Your base 32 encoded secret key is: {key}"),
            format!("Your key in hex string: {hex}"),
            format!(
                "For QR representation of your key, visit : https://qr.example/gen?code={key}&name=Test"
            ),
            NOTE.to_owned(),
            TO_CONFIRM.to_owned(),
        ]
    );
    assert_eq!(row.4, "alice!~al@host.example");
    assert_eq!(
        row.0 as u32 & user_flags::F_TOTP_ENABLED,
        0,
        "not enabled yet"
    );
    assert_eq!(m.cache.user_by_name("alice").unwrap().record.totp_key, key);
    assert!(
        logged()
            .iter()
            .all(|(_, t)| !t.contains(&key) && !t.contains(&hex)),
        "the key is never logged"
    );
    let (_, again) = run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP ON").await;
    let second = user_row(&db.pool, "alice").await.3;
    assert_ne!(second, key);
    assert_eq!(
        texts(&again, ALICE)[0],
        format!("TOTP key set.  Your base 32 encoded secret key is: {second}")
    );
}

/// V3: without `totp_qr_url` the QR line is left out; with TOTP enabled ON is 1043, true; a failed write is 1044,
/// true, the cache unchanged.
#[tokio::test]
async fn on_without_qr_enabled_and_failed() {
    let setup = "UPDATE users SET flags = flags | 1024 WHERE user_name = 'bob';";
    let Some((mut m, ctx, log, net, db)) = started_with("set_totp_on_plain", ON, setup).await
    else {
        return;
    };
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP ON").await;
    assert!(ok);
    let lines = texts(&acts, ALICE);
    assert_eq!(lines.len(), 4);
    assert!(lines[1].starts_with("Your key in hex string: "));
    assert_eq!(lines[2], NOTE);
    assert_eq!(lines[3], TO_CONFIRM);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, crate::testkit::BOB, "SET TOTP ON").await,
        (true, vec![notice(crate::testkit::BOB, ALREADY)])
    );
    assert_eq!(user_row(&db.pool, "bob").await.3, "");
    let key = user_row(&db.pool, "alice").await.3;
    sqlx::query("ALTER TABLE users RENAME COLUMN totp_key TO totp_key_gone")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP ON").await,
        (true, vec![notice(ALICE, FAILED)])
    );
    assert_eq!(m.cache.user_by_name("alice").unwrap().record.totp_key, key);
}

/// SETCommand.cc 401-433, V13e: CONFIRM with TOTP enabled is 1043; with 3 words the usage (1050); without a stored key
/// 1051 (all true); a key that is not base32 is 1052 and false, logged at ERROR with the user's name and not the
/// token; a wrong token 1053, false; a right token (the step of the local time or one either side) with 4 words is the
/// warning (1054), true, nothing written; `-force` (any case) sets `F_TOTP_ENABLED` (1055) and pushes the account
/// flags (V6); another fifth word is "Invalid option %s" (1056) with it as typed.
#[tokio::test]
async fn confirm() {
    let setup = format!(
        "UPDATE users SET totp_key = '{KEY}' WHERE user_name IN ('alice', 'carol'); \
         UPDATE users SET totp_key = '0189' WHERE user_name = 'bob';"
    );
    let Some((mut m, ctx, log, net, db)) = started_with("set_totp_confirm", ON, &setup).await
    else {
        return;
    };
    let bob = crate::testkit::BOB;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP CONFIRM").await,
        (true, vec![notice(ALICE, USAGE)])
    );
    let _ = logged();
    assert_eq!(
        run(&mut m, &ctx, &log, &net, bob, "SET TOTP CONFIRM 123456").await,
        (false, vec![notice(bob, KEY_ERROR)])
    );
    let errors = logged();
    assert!(
        errors
            .iter()
            .any(|(_, t)| t.contains("bob") && !t.contains("123456")),
        "{errors:?}"
    );
    let wrong = token(KEY, 5);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET TOTP CONFIRM {wrong}")
        )
        .await,
        (false, vec![notice(ALICE, BAD_TOKEN)])
    );
    for steps in [-1, 0, 1] {
        let t = token(KEY, steps);
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET totp confirm {t}")
            )
            .await,
            (true, vec![notice(ALICE, WARNING)]),
            "{steps}"
        );
    }
    assert_eq!(
        user_row(&db.pool, "alice").await.0 as u32 & user_flags::F_TOTP_ENABLED,
        0
    );
    let t = token(KEY, 0);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET TOTP CONFIRM {t} -Other")
        )
        .await,
        (true, vec![notice(ALICE, "Invalid option -Other")])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET TOTP CONFIRM {t} -force")
        )
        .await,
        (true, vec![notice(ALICE, "TOTP Authentication is ENABLED")])
    );
    let row = user_row(&db.pool, "alice").await;
    assert_eq!(
        row.0 as u32 & user_flags::F_TOTP_ENABLED,
        user_flags::F_TOTP_ENABLED
    );
    assert_eq!(row.4, "alice!~al@host.example");
    assert_eq!(
        cached_flags(&m, "alice") & user_flags::F_TOTP_ENABLED,
        user_flags::F_TOTP_ENABLED
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            &format!("SET TOTP CONFIRM {t} -force")
        )
        .await,
        (true, vec![notice(ALICE, ALREADY)])
    );
    // carol: `-FORCE`, the account flags (`X_TOTP`, 0x001) pushed to both sessions before the reply.
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            &format!("SET TOTP CONFIRM {t} -FORCE")
        )
        .await,
        (
            true,
            vec![
                account(CAROL, 0x001),
                account(GUS, 0x001),
                notice(CAROL, "TOTP Authentication is ENABLED")
            ]
        )
    );
}

/// CONFIRM without a stored key is 1051, true; a failed flag write after `-force` is 1044, true.
#[tokio::test]
async fn confirm_without_key_and_failed() {
    let setup = format!("UPDATE users SET totp_key = '{KEY}' WHERE user_name = 'carol';");
    let Some((mut m, ctx, log, net, _db)) = started_with("set_totp_confirm_fail", ON, &setup).await
    else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET TOTP CONFIRM 123456").await,
        (true, vec![notice(ALICE, ENABLE_FIRST)])
    );
    m.store = None;
    let t = token(KEY, 0);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            &format!("SET TOTP CONFIRM {t} -force")
        )
        .await,
        (true, vec![notice(CAROL, FAILED)])
    );
    assert_eq!(cached_flags(&m, "carol") & user_flags::F_TOTP_ENABLED, 0);
}

/// The token of CONFIRM is never logged: an admin's CONFIRM, with and without `-force` (any case), gets its command
/// log record and its `adminlog` row with `***` for the token (GNUWorld's commented-out block would have logged it in
/// both, cservice.cc 866-904); another SET is logged as typed.
#[tokio::test]
async fn confirm_token_is_never_logged() {
    use crate::commands::acltest::ERIN;
    use crate::commands::chantest::adminlog;
    use crate::dispatch::COMMAND_TARGET;

    let setup = format!("UPDATE users SET totp_key = '{KEY}' WHERE id = 1;");
    let Some((mut m, ctx, log, net, db)) = started_with("set_totp_confirm_log", ON, &setup).await
    else {
        return;
    };
    let t = token(KEY, 0);
    let _ = logged();
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            &format!("set totp confirm {t}")
        )
        .await,
        (true, vec![notice(ERIN, WARNING)])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            &format!("SET TOTP CONFIRM {t} -force")
        )
        .await,
        (true, vec![notice(ERIN, "TOTP Authentication is ENABLED")])
    );
    let (ok, _) = run(&mut m, &ctx, &log, &net, ERIN, "SET INVISIBLE on").await;
    assert!(ok);
    let records = logged();
    assert!(
        records.iter().all(|(_, text)| !text.contains(&t)),
        "{records:?}"
    );
    let commands: Vec<&str> = records
        .iter()
        .filter(|(target, _)| *target == format!("module::cservice::{COMMAND_TARGET}"))
        .map(|(_, text)| text.as_str())
        .collect();
    assert_eq!(
        commands,
        [
            "SET totp confirm *** by erin!er@plain.example",
            "SET TOTP CONFIRM *** -force by erin!er@plain.example",
            "SET INVISIBLE on by erin!er@plain.example",
        ]
    );
    let rows = adminlog(&db.pool).await;
    assert!(
        rows.iter().all(|(_, _, args)| !args.contains(&t)),
        "{rows:?}"
    );
    assert_eq!(
        rows,
        [
            (1, "SET".into(), "totp confirm ***".into()),
            (1, "SET".into(), "TOTP CONFIRM *** -force".into()),
            (1, "SET".into(), "INVISIBLE on".into()),
        ]
    );
}
