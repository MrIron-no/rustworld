//! Test databases with GNUWorld's schema and data: a database of one test on the server `RUSTWORLD_TEST_PG` names,
//! with a random name, loaded from GNUWorld's SQL files in `CSERVICE_SQL_DIR` (default [`DEFAULT_SQL_DIR`]) and
//! dropped (its connections closed by force) when the guard goes, passed or failed.
//!
//! The files are loaded unchanged: plain SQL is run as written, and each `COPY … FROM stdin;` block is sent as COPY
//! data. Their lines are UTF-8, except some of the help and translation lines, which are Latin-1 and are read as such.
//! Loaded: `cservice.sql`, `cservice.languages.sql`, `cservice.translations.sql`, `cservice.help.sql` and
//! `cservice.config.sql` (the `variables` rows). `cservice.update.sql` is not: `cservice.sql` already has what it
//! adds, and running it again fails.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use sqlx::{Connection, PgConnection, PgPool};

/// Where GNUWorld's SQL files are read from when `CSERVICE_SQL_DIR` is not set.
pub(crate) const DEFAULT_SQL_DIR: &str = "/Users/erik/Code/gnuworld/doc";

/// The files loaded, in order.
pub(crate) const FILES: [&str; 5] = [
    "cservice.sql",
    "cservice.languages.sql",
    "cservice.translations.sql",
    "cservice.help.sql",
    "cservice.config.sql",
];

/// A test database, dropped with the guard.
pub(crate) struct TestDb {
    /// A pool on it.
    pub(crate) pool: PgPool,
    admin_url: String,
    name: String,
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let (admin, name) = (self.admin_url.clone(), self.name.clone());
        // A fresh thread with its own runtime: `drop` may run while the test's runtime is shutting down.
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(mut conn) = PgConnection::connect(&admin).await {
                    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                        .execute(&mut conn)
                        .await;
                }
            });
        })
        .join();
    }
}

/// A name no other test, process or earlier run picks: the pid, a counter and 64 random bits.
fn unique_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    // `RandomState` is seeded from the OS's randomness.
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u32(n);
    format!("rw_cservice_{}_{n}_{:016x}", std::process::id(), h.finish())
}

/// The directory of GNUWorld's SQL files.
pub(crate) fn sql_dir() -> PathBuf {
    std::env::var_os("CSERVICE_SQL_DIR")
        .map_or_else(|| PathBuf::from(DEFAULT_SQL_DIR), PathBuf::from)
}

/// `bytes` as text, each line UTF-8 if it is, else Latin-1.
fn decode(bytes: &[u8]) -> String {
    bytes
        .split_inclusive(|b| *b == b'\n')
        .map(|line| match std::str::from_utf8(line) {
            Ok(s) => s.to_owned(),
            Err(_) => line.iter().map(|b| char::from(*b)).collect(),
        })
        .collect()
}

/// Runs the SQL file `text` on `conn`: the plain SQL as a batch, each COPY block as COPY data.
async fn run_file(conn: &mut PgConnection, text: &str) {
    let mut sql = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed.starts_with("COPY ") && trimmed.ends_with("FROM stdin;") {
            if !sql.trim().is_empty() {
                sqlx::raw_sql(&sql).execute(&mut *conn).await.unwrap();
            }
            sql.clear();
            let mut data = String::new();
            for row in lines.by_ref() {
                if row == "\\." {
                    break;
                }
                data.push_str(row);
                data.push('\n');
            }
            let statement = trimmed.trim_end_matches(';').replace("stdin", "STDIN");
            let mut copy = conn.copy_in_raw(&statement).await.unwrap();
            copy.send(data.as_bytes()).await.unwrap();
            copy.finish().await.unwrap();
        } else {
            sql.push_str(line);
            sql.push('\n');
        }
    }
    if !sql.trim().is_empty() {
        sqlx::raw_sql(&sql).execute(&mut *conn).await.unwrap();
    }
}

/// A database with GNUWorld's schema and data for `test`, or `None` (with a note) when `RUSTWORLD_TEST_PG` is not
/// set or GNUWorld's files are missing.
pub(crate) async fn gnuworld_database(test: &str) -> Option<TestDb> {
    let url = match std::env::var("RUSTWORLD_TEST_PG") {
        Ok(url) if !url.is_empty() => url,
        _ => {
            eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
            return None;
        }
    };
    let dir = sql_dir();
    let mut texts = Vec::new();
    for file in FILES {
        let path = dir.join(file);
        match std::fs::read(&path) {
            Ok(bytes) => texts.push(decode(&bytes)),
            Err(e) => {
                eprintln!(
                    "skipping {test}: {} not readable ({e}); set CSERVICE_SQL_DIR to GNUWorld's doc directory",
                    path.display()
                );
                return None;
            }
        }
    }
    let name = unique_name();
    let mut admin = PgConnection::connect(&url).await.unwrap();
    sqlx::query(&format!(
        "CREATE DATABASE {name} ENCODING 'UTF8' TEMPLATE template0"
    ))
    .execute(&mut admin)
    .await
    .unwrap();
    admin.close().await.unwrap();
    let base = url.rsplit_once('/').unwrap().0;
    let db_url = format!("{base}/{name}");
    let guard = TestDb {
        pool: PgPool::connect_lazy(&db_url).unwrap(),
        admin_url: url,
        name,
    };
    let mut conn = PgConnection::connect(&db_url).await.unwrap();
    for text in &texts {
        run_file(&mut conn, text).await;
    }
    conn.close().await.unwrap();
    Some(guard)
}
