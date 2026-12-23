//! Test databases with GNUWorld's schema and data: a database of one test on the server `RUSTWORLD_TEST_PG` names,
//! with a random name, loaded from GNUWorld's SQL files in `CSERVICE_SQL_DIR` (default [`DEFAULT_SQL_DIR`]) and
//! dropped (its connections closed by force) when the guard goes, passed or failed.
//!
//! The files are loaded unchanged: plain SQL is run as written, and each `COPY … FROM stdin;` block is sent as COPY
//! data. Their lines are UTF-8, except some of the help and translation lines, which are Latin-1: a `UTF8` database
//! gets them converted, a `SQL_ASCII` one ([`Encoding::SqlAscii`]) gets the bytes as they are.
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

/// `line` as text: UTF-8 if it is, else Latin-1.
fn decode(line: &[u8]) -> String {
    crate::store::texts::decode(line)
}

/// The encoding a test database is made with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    /// `UTF8`: every COPY line is sent as UTF-8 (a Latin-1 line converted).
    Utf8,
    /// `SQL_ASCII`: every COPY line is sent as the file's bytes, as GNUWorld's databases often hold them.
    SqlAscii,
}

/// Runs the SQL file `bytes` on `conn`: the plain SQL as a batch, each COPY block as COPY data.
async fn run_file(conn: &mut PgConnection, bytes: &[u8], encoding: Encoding) {
    let mut sql = String::new();
    let mut lines = bytes.split(|b| *b == b'\n');
    while let Some(raw) = lines.next() {
        let line = decode(raw);
        let trimmed = line.trim_end();
        if trimmed.starts_with("COPY ") && trimmed.ends_with("FROM stdin;") {
            if !sql.trim().is_empty() {
                sqlx::raw_sql(&sql).execute(&mut *conn).await.unwrap();
            }
            sql.clear();
            let mut data: Vec<u8> = Vec::new();
            for row in lines.by_ref() {
                if row == b"\\." {
                    break;
                }
                match encoding {
                    Encoding::Utf8 => data.extend_from_slice(decode(row).as_bytes()),
                    Encoding::SqlAscii => data.extend_from_slice(row),
                }
                data.push(b'\n');
            }
            let statement = trimmed.trim_end_matches(';').replace("stdin", "STDIN");
            let mut copy = conn.copy_in_raw(&statement).await.unwrap();
            copy.send(data).await.unwrap();
            copy.finish().await.unwrap();
        } else {
            sql.push_str(&line);
            sql.push('\n');
        }
    }
    if !sql.trim().is_empty() {
        sqlx::raw_sql(&sql).execute(&mut *conn).await.unwrap();
    }
}

/// [`gnuworld_database_in`] a `UTF8` database.
pub(crate) async fn gnuworld_database(test: &str) -> Option<TestDb> {
    gnuworld_database_in(test, Encoding::Utf8).await
}

/// Where the differential login stage's generated block starts in `seed.sql`.
const LOGIN_SEED: &[u8] = b"-- BEGIN login seed";

/// [`gnuworld_database`] plus GNUWorld's `cservice.addme.sql` (the channels `*` and `#coder-com`, the user Admin) and
/// the differential run's seed (`tools/cservice-diff/seed.sql`: alice, bob, carol, `#cs-a`, `#cs-b` and their levels),
/// up to its generated login block (`-- BEGIN login seed`, the differential login stage's users and lowered limits,
/// which the unit tests do not use).
pub(crate) async fn seeded_database(test: &str) -> Option<TestDb> {
    let addme = sql_dir().join("cservice.addme.sql");
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/cservice-diff/seed.sql");
    let (Ok(addme), Ok(seed)) = (std::fs::read(&addme), std::fs::read(&seed)) else {
        eprintln!("skipping {test}: cservice.addme.sql or seed.sql not readable");
        return None;
    };
    let seed = match seed.windows(LOGIN_SEED.len()).position(|w| w == LOGIN_SEED) {
        Some(at) => seed[..at].to_vec(),
        None => seed,
    };
    let db = gnuworld_database(test).await?;
    let mut conn = db.pool.acquire().await.unwrap();
    for text in [addme, seed] {
        run_file(&mut conn, &text, Encoding::Utf8).await;
    }
    drop(conn);
    Some(db)
}

/// A database with GNUWorld's schema and data for `test`, or `None` (with a note) when `RUSTWORLD_TEST_PG` is not
/// set or GNUWorld's files are missing.
pub(crate) async fn gnuworld_database_in(test: &str, encoding: Encoding) -> Option<TestDb> {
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
            Ok(bytes) => texts.push(bytes),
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
    let encoding_name = match encoding {
        Encoding::Utf8 => "UTF8",
        Encoding::SqlAscii => "SQL_ASCII",
    };
    sqlx::query(&format!(
        "CREATE DATABASE {name} ENCODING '{encoding_name}' LC_COLLATE 'C' LC_CTYPE 'C' TEMPLATE template0"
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
    if encoding == Encoding::SqlAscii {
        // As psql loading the files with no client encoding: the bytes go in unchecked.
        sqlx::raw_sql("SET client_encoding TO 'SQL_ASCII'")
            .execute(&mut conn)
            .await
            .unwrap();
    }
    for text in &texts {
        run_file(&mut conn, text, encoding).await;
    }
    conn.close().await.unwrap();
    Some(guard)
}

/// A role of the test server, dropped (after the databases it may use) when the guard goes.
pub(crate) struct Role {
    admin_url: String,
    /// The role's name.
    pub(crate) name: String,
}

impl Drop for Role {
    fn drop(&mut self) {
        let (admin, name) = (self.admin_url.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(mut conn) = PgConnection::connect(&admin).await {
                    let _ = sqlx::query(&format!("DROP ROLE IF EXISTS {name}"))
                        .execute(&mut conn)
                        .await;
                }
            });
        })
        .join();
    }
}

/// A login role `rw_cs_<tag>_<pid>` with password `pw`.
pub(crate) async fn role(tag: &str) -> Option<Role> {
    let url = std::env::var("RUSTWORLD_TEST_PG").ok()?;
    let name = format!("rw_cs_{tag}_{}", std::process::id());
    let mut conn = PgConnection::connect(&url).await.unwrap();
    sqlx::query(&format!("DROP ROLE IF EXISTS {name}"))
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE ROLE {name} LOGIN PASSWORD 'pw'"))
        .execute(&mut conn)
        .await
        .unwrap();
    Some(Role {
        admin_url: url,
        name,
    })
}

/// A pool on the database of `db` as `role`.
pub(crate) fn pool_as(db: &PgPool, role: &Role) -> PgPool {
    let opts = db.connect_options();
    let opts = (*opts).clone().username(&role.name).password("pw");
    PgPool::connect_lazy_with(opts)
}
