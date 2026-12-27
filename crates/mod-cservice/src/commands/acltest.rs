//! The fixtures of the access-list commands' tests (phase 6), on top of phase 5's ([`super::chantest`]): `#cs-a` with
//! alice 500, bob 200 (autoop), carol 100 (autovoice) and Admin 75; `#cs-b` with bob 500, alice 100, carol 50 and Admin
//! 400 suspended; Admin 1000 on `*`. The users added here have no level: dan, eve (French) and frank (NOADDUSER).

use sqlx::PgPool;

use rustworld_mesh::SessionId;

/// `erin!er@plain.example`, on the network but not in `#cs-a`: bound by the tests to a user they need online.
pub(crate) const ERIN: SessionId = SessionId(5);

/// The phase 6 users (no level anywhere), Admin's IP restriction ([`crate::testkit::ADMIN_IPR`]) and a French text
/// for the notes to eve (responses 185-189: GNUWorld's French rows are English).
pub(crate) const SETUP: &str = "\
    INSERT INTO users (user_name, password, email, language_id, flags, last_updated, last_updated_by) VALUES \
      ('dan', 'x', 'dan@example.test', 1, 0, 1, 'test'), \
      ('eve', 'x', 'eve@example.test', 2, 0, 1, 'test'), \
      ('frank', 'x', 'frank@example.test', 1, 512, 1, 'test'); \
    UPDATE translations SET text = 'Ajoute a %s au niveau %i' WHERE language_id = 2 AND response_id = 187; \
    UPDATE translations SET text = 'Retire de %s' WHERE language_id = 2 AND response_id = 189; \
    UPDATE translations SET text = 'Modifie sur %s de %i a %i' WHERE language_id = 2 AND response_id = 188; \
    UPDATE translations SET text = 'Suspendu sur %s' WHERE language_id = 2 AND response_id = 185; \
    UPDATE translations SET text = 'Fin de suspension sur %s' WHERE language_id = 2 AND response_id = 186; \
    INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, last_used, expiry, description) \
      VALUES (1, 1, 1, 1, '0.0.0.0/0', 1, 0, 0, 'test');";

/// The saved notices of user `name`, oldest first.
pub(crate) async fn saved(pool: &PgPool, name: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT n.message FROM notices n JOIN users u ON u.id = n.user_id WHERE lower(u.user_name) = lower($1) \
         ORDER BY n.last_updated, n.message_id",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The `levels` row of user `user` on channel `chan` in the database: access, flags, added_by, last_modif,
/// last_modif_by, suspend_expires, suspend_level, suspend_by, suspend_reason.
pub(crate) type LevelRow = (i32, i16, String, i32, String, i32, i32, String, String);

/// [`LevelRow`] of user `user` on channel `chan`, if any.
pub(crate) async fn level_row(pool: &PgPool, chan: &str, user: &str) -> Option<LevelRow> {
    sqlx::query_as(
        "SELECT l.access, l.flags, COALESCE(l.added_by, ''), COALESCE(l.last_modif, 0), \
         COALESCE(l.last_modif_by, ''), COALESCE(l.suspend_expires, 0), COALESCE(l.suspend_level, 0), \
         COALESCE(l.suspend_by, ''), COALESCE(l.suspend_reason, '') FROM levels l \
         JOIN channels c ON c.id = l.channel_id JOIN users u ON u.id = l.user_id \
         WHERE lower(c.name) = lower($1) AND lower(u.user_name) = lower($2)",
    )
    .bind(chan)
    .bind(user)
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// `users.flags` of user `name`.
pub(crate) async fn user_flags(pool: &PgPool, name: &str) -> i32 {
    sqlx::query_scalar("SELECT flags FROM users WHERE lower(user_name) = lower($1)")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The `userlog` rows of user `name`: event and message.
pub(crate) async fn userlog(pool: &PgPool, name: &str) -> Vec<(i32, String)> {
    sqlx::query_as(
        "SELECT l.event, l.message FROM userlog l JOIN users u ON u.id = l.user_id WHERE lower(u.user_name) = lower($1) \
         ORDER BY l.ts, l.message",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .unwrap()
}
