# Where `just install` puts things. Override from the environment, e.g. `sudo PREFIX=/opt/rustworld just install`.
# DESTDIR stages the whole tree under another root (for packaging): then no user is created, nothing is chowned and
# systemd is not touched.
prefix := env_var_or_default("PREFIX", "/usr/local")
destdir := env_var_or_default("DESTDIR", "")
confdir := env_var_or_default("CONFDIR", "/etc/rustworld")
statedir := env_var_or_default("STATEDIR", "/var/lib/rustworld")
unitdir := env_var_or_default("UNITDIR", "/etc/systemd/system")
service_user := env_var_or_default("SERVICE_USER", "rustworld")
# The binary to install: a private build's (docs/private-modules.md) in place of this repository's.
bin := env_var_or_default("BIN", "target/release/rustworld")

# Run it as yourself, not as root: `just install` only copies what it built.
# Build the release binary (target/release/rustworld).
build:
    cargo build --release --locked -p rustworld

# Linux with systemd. Installs the binary, the service user, the state and config directories, the example configs
# (never over existing files) and the systemd unit, then checks the config as the service user. Run again after a new
# build to replace the binary; the config is kept.
# Install as a systemd service (after `just build`, as root).
install:
    #!/usr/bin/env bash
    set -euo pipefail
    bin="{{bin}}"
    if [ ! -x "$bin" ]; then
        echo "error: $bin not found: run \`just build\` first (as yourself, not as root)" >&2
        exit 1
    fi
    dest="{{destdir}}"
    staged=false
    [ -n "$dest" ] && staged=true
    if ! $staged; then
        if [ "$(uname -s)" != Linux ]; then
            echo "error: just install sets up a Linux systemd service; elsewhere copy $bin yourself" >&2
            exit 1
        fi
        if [ "$(id -u)" -ne 0 ]; then
            echo "error: run as root: sudo just install" >&2
            exit 1
        fi
    fi
    bindir="$dest{{prefix}}/bin"
    conf="$dest{{confdir}}"
    state="$dest{{statedir}}"
    units="$dest{{unitdir}}"
    user="{{service_user}}"

    # The binary: root-owned and not writable by others, as a hot upgrade requires.
    install -d -m 0755 "$bindir"
    install -m 0755 "$bin" "$bindir/rustworld.new"
    mv -f "$bindir/rustworld.new" "$bindir/rustworld"
    echo "installed $bindir/rustworld"

    if ! $staged && ! id -u "$user" >/dev/null 2>&1; then
        useradd --system --home "{{statedir}}" --shell /usr/sbin/nologin "$user"
        echo "created system user $user"
    fi

    # State: the daemon's own. Config: root's, readable by the service user, nothing for others.
    install -d -m 0750 "$state" "$conf" "$conf/modules"
    if ! $staged; then
        chown "$user:" "$state"
        chown root:"$user" "$conf" "$conf/modules"
    fi
    copy_example() {
        if [ -e "$2" ]; then
            echo "kept $2"
        else
            install -m 0640 "$1" "$2"
            $staged || chown root:"$user" "$2"
            echo "installed $2 (an example: edit it)"
        fi
    }
    fresh=false
    [ -e "$conf/rustworld.toml" ] || fresh=true
    copy_example examples/rustworld.toml "$conf/rustworld.toml"
    for f in examples/modules/*.toml; do
        copy_example "$f" "$conf/modules/$(basename "$f")"
    done

    # The unit, with this install's paths.
    install -d -m 0755 "$units"
    sed -e "s|/usr/local/bin/rustworld|{{prefix}}/bin/rustworld|" \
        -e "s|/etc/rustworld/|{{confdir}}/|" \
        -e "s|^User=rustworld$|User=$user|" \
        deploy/systemd/rustworld.service > "$units/rustworld.service.new"
    chmod 0644 "$units/rustworld.service.new"
    mv -f "$units/rustworld.service.new" "$units/rustworld.service"
    echo "installed $units/rustworld.service"
    if $staged; then
        exit 0
    fi
    systemctl daemon-reload

    echo
    if runuser -u "$user" -- "{{prefix}}/bin/rustworld" check-config --config "{{confdir}}/rustworld.toml"; then
        :
    else
        echo "(check-config failed: fix the config before you start the service)"
    fi
    echo
    if systemctl is-active --quiet rustworld; then
        echo "rustworld is running the previous binary: \`rustworld ctl upgrade\` (no restart) or \`systemctl restart rustworld\`"
    elif $fresh; then
        echo "next: the member's certificate and key in {{confdir}} (INSTALL.md step 3), the config (step 4), the"
        echo "grant (step 5), then: systemctl enable --now rustworld"
    else
        echo "the config was kept; a copy made from an older example may need its paths updated (see check-config"
        echo "above). Start it with: systemctl enable --now rustworld (or systemctl restart rustworld)"
    fi

# The config, the state and the service user are kept.
# Remove the binary and the systemd unit that `just install` installed.
uninstall:
    #!/usr/bin/env bash
    set -euo pipefail
    dest="{{destdir}}"
    if [ -z "$dest" ] && systemctl is-active --quiet rustworld 2>/dev/null; then
        echo "error: rustworld is running: systemctl disable --now rustworld first" >&2
        exit 1
    fi
    if [ -z "$dest" ] && [ -e "{{unitdir}}/rustworld.service" ]; then
        systemctl disable rustworld 2>/dev/null || true
    fi
    rm -f "$dest{{prefix}}/bin/rustworld" "$dest{{unitdir}}/rustworld.service"
    if [ -z "$dest" ]; then
        systemctl daemon-reload
    fi
    echo "removed the binary and the unit; kept {{confdir}}, {{statedir}} and the user {{service_user}}"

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
