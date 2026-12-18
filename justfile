# Run the workspace tests. Tests that need PostgreSQL are skipped unless RUSTWORLD_TEST_PG is set (see `db-up`).
test:
    cargo nextest run --workspace

# Clippy over all targets; warnings are errors.
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Check formatting without changing files.
fmt:
    cargo fmt --all -- --check

# Everything CI runs: format check, lint, tests.
ci:
    just fmt lint test

# Start a throwaway PostgreSQL 17 on 127.0.0.1:55432 (user, password and database all `rw`) for the database tests.
# Then: export RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw
db-up:
    docker run -d --rm --name rustworld-pg -e POSTGRES_PASSWORD=rw -e POSTGRES_USER=rw -e POSTGRES_DB=rw -p 127.0.0.1:55432:5432 postgres:17

# Stop the container started by `db-up`; it was run with --rm, so it is removed too.
db-down:
    docker stop rustworld-pg

# The milestone test against a real ircu3 mesh. Start the mesh first in the ircu3 repository with
# `IRCU3_SERVICE=x.testnet just irc-up`; this reads its output from IRCU3_IRCUP_DIR, by default
# `$IRCU3_REPO/tests-output/irc-up` with IRCU3_REPO defaulting to ../ircu3. See docs/testing.md.
milestone:
    RUSTWORLD_MILESTONE=1 IRCU3_IRCUP_DIR="${IRCU3_IRCUP_DIR:-${IRCU3_REPO:-{{justfile_directory()}}/../ircu3}/tests-output/irc-up}" \
        cargo test -p rustworld --test milestone -- --ignored --nocapture
