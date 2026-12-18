# syntax=docker/dockerfile:1.7
#
# Container image for the RustWorld daemon. See docs/deployment.md for the full build and run instructions.
#
# RustWorld depends on the ircu3 service crates, pinned to one commit (`rev`) in the workspace Cargo.toml. The ircu3
# repository may need credentials, so the build can get that source in one of two ways:
#
#   (a) From a local ircu3 checkout, passed as a named build context. No credentials are needed:
#
#         docker build --build-context ircu3=/path/to/ircu3 -t rustworld .
#
#       The checkout must be at the pinned commit. The build checks this and fails on a mismatch; see the IRCU3_*
#       build arguments below.
#
#   (b) From GitHub at the pinned commit, with a credential that is mounted for the build step only and never
#       stored in a layer:
#
#         docker build --secret id=git_token,env=GITHUB_TOKEN -t rustworld .   # HTTPS with a token
#         docker build --ssh default -t rustworld .                            # SSH with your agent's key
#
# Neither the token nor the SSH key ends up in the image or in a cached layer.

ARG RUST_IMAGE=rust:1-bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim

# The ircu3 source for method (a). Empty unless replaced with `--build-context ircu3=<dir>`; an empty context selects
# method (b).
FROM scratch AS ircu3

FROM ${RUST_IMAGE} AS builder

# Method (a) only. The full commit hash the supplied checkout is at, for a context without a `.git` directory. This
# is the usual case: ircu3's own .dockerignore leaves `.git` out of the context. An `IRCU3_REV` file at the top of the
# context does the same. When the context does have a `.git` directory, `git rev-parse HEAD` is used instead, and
# uncommitted changes to the crates are refused as well.
ARG IRCU3_REV=""
# Method (a) only. Set to 1 to build from a checkout that is not at the pinned commit, or that has uncommitted changes
# to the crates. For development only: the result is not the reproducible build the pin describes.
ARG IRCU3_ALLOW_REV_MISMATCH=0
# Optional: the most compile jobs cargo runs at once (`--build-arg CARGO_BUILD_JOBS=2` on a small build host). Unset,
# cargo uses every CPU.
ARG CARGO_BUILD_JOBS

WORKDIR /src

# Only what the build needs. rust-toolchain.toml is left out on purpose: the base image already carries a stable
# toolchain, and copying the file would make rustup download another toolchain and its components during the build.
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates

# The Cargo registry and git checkouts are cache mounts: they are content-addressed, speed up rebuilds and are never
# part of a layer. The target directory is deliberately not cached: Cargo decides whether a path dependency is fresh
# by file times, so a target directory shared between builds could reuse ircu3 code compiled from a different
# checkout. It lives in /tmp/target and is removed once the binary is copied out to /out.
RUN --mount=type=bind,from=ircu3,target=/ircu3 \
    --mount=type=secret,id=git_token \
    --mount=type=ssh \
    --mount=type=cache,id=rustworld-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=rustworld-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    <<'EOF'
set -eu

fail() { echo "error: $*" >&2; exit 1; }
export CARGO_TARGET_DIR=/tmp/target

# The pinned commit. The workspace Cargo.toml lists five ircu3 crates that must share one URL and one rev.
revs=$(sed -n 's/^ircu3-[a-z]* *= *{.*rev *= *"\([0-9a-f]*\)".*/\1/p' Cargo.toml | sort -u)
[ -n "$revs" ] || fail "no ircu3 rev found in Cargo.toml"
[ "$(echo "$revs" | wc -l)" -eq 1 ] || fail "the ircu3 entries in Cargo.toml do not share one rev: $(echo $revs)"
pinned=$revs
echo "ircu3 pinned rev: $pinned"

if [ -f /ircu3/Cargo.toml ]; then
    # Method (a): build against the supplied checkout through a Cargo patch. A patch replaces the git source, so the
    # rev pin no longer applies by itself: check that the checkout is at the pinned commit.
    if [ -d /ircu3/.git ]; then
        actual=$(git -c safe.directory='*' -C /ircu3 rev-parse HEAD) || fail "ircu3 context: git rev-parse HEAD failed"
        source="git rev-parse HEAD in the ircu3 context"
        # Uncommitted changes to the crates would also make the build differ from the pinned commit.
        if ! GIT_OPTIONAL_LOCKS=0 git -c safe.directory='*' -C /ircu3 diff --quiet HEAD -- Cargo.toml Cargo.lock crates; then
            if [ "$IRCU3_ALLOW_REV_MISMATCH" = 1 ]; then
                echo "warning: the ircu3 context has uncommitted changes under crates/ or in Cargo.toml/Cargo.lock (allowed by IRCU3_ALLOW_REV_MISMATCH=1)" >&2
            else
                fail "the ircu3 context has uncommitted changes under crates/ or in Cargo.toml/Cargo.lock. Commit or stash them, or pass --build-arg IRCU3_ALLOW_REV_MISMATCH=1 for a development build"
            fi
        fi
    elif [ -f /ircu3/IRCU3_REV ]; then
        actual=$(tr -d ' \t\r\n' < /ircu3/IRCU3_REV)
        source="the IRCU3_REV file in the ircu3 context"
    elif [ -n "$IRCU3_REV" ]; then
        actual=$IRCU3_REV
        source="--build-arg IRCU3_REV"
    else
        fail "cannot tell which ircu3 commit the build context is at: it has no .git directory (ircu3's own .dockerignore leaves it out of the context) and no IRCU3_REV file. Pass --build-arg IRCU3_REV=\$(git -C <ircu3> rev-parse HEAD)"
    fi
    if [ "$actual" != "$pinned" ]; then
        if [ "$IRCU3_ALLOW_REV_MISMATCH" = 1 ]; then
            echo "warning: the ircu3 context is at $actual ($source), not at the pinned rev $pinned (allowed by IRCU3_ALLOW_REV_MISMATCH=1)" >&2
        else
            fail "the ircu3 context is at $actual ($source), but Cargo.toml pins $pinned. Check out the pinned commit (git -C <ircu3> checkout $pinned), or pass --build-arg IRCU3_ALLOW_REV_MISMATCH=1 for a development build"
        fi
    else
        echo "ircu3 context is at the pinned rev ($source)"
    fi

    cat > /tmp/ircu3-patch.toml <<'TOML'
[patch."https://github.com/MrIron-no/ircu3"]
ircu3-core = { path = "/ircu3/crates/core" }
ircu3-node = { path = "/ircu3/crates/node" }
ircu3-irc = { path = "/ircu3/crates/irc" }
ircu3-service = { path = "/ircu3/crates/service" }
ircu3-platform = { path = "/ircu3/crates/platform" }
TOML
    # Not --locked: the patch changes the source of the ircu3 entries in Cargo.lock. Every other dependency keeps
    # its locked version.
    cargo build --release -p rustworld --config /tmp/ircu3-patch.toml
else
    # Method (b): Cargo fetches the pinned commit with the system git (.cargo/config.toml). The credential is
    # configured through the environment of this step only, so no git config file keeps it.
    export GIT_TERMINAL_PROMPT=0
    if [ -s /run/secrets/git_token ]; then
        echo "fetching ircu3 over HTTPS with the git_token secret"
        export GIT_CONFIG_COUNT=1
        export GIT_CONFIG_KEY_0='credential.https://github.com.helper'
        export GIT_CONFIG_VALUE_0='!f() { test "$1" = get || exit 0; echo username=x-access-token; printf "password=%s\n" "$(cat /run/secrets/git_token)"; }; f'
    # BuildKit sets SSH_AUTH_SOCK for the ssh mount even without --ssh, so ask the agent whether it holds a key.
    elif [ -n "${SSH_AUTH_SOCK:-}" ] && ssh-add -l >/dev/null 2>&1; then
        echo "fetching ircu3 over SSH with the forwarded agent"
        # GitHub's published SSH host key (https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/githubs-ssh-key-fingerprints).
        echo 'github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl' > /tmp/known_hosts
        export GIT_SSH_COMMAND='ssh -o UserKnownHostsFile=/tmp/known_hosts -o StrictHostKeyChecking=yes'
        export GIT_CONFIG_COUNT=1
        export GIT_CONFIG_KEY_0='url.ssh://git@github.com/.insteadOf'
        export GIT_CONFIG_VALUE_0='https://github.com/'
    else
        echo "no ircu3 build context, no git_token secret and no SSH agent: fetching ircu3 without credentials." >&2
        echo "If the repository is private this fails; see docs/deployment.md for --build-context, --secret and --ssh." >&2
    fi
    cargo build --release --locked -p rustworld
fi

mkdir -p /out
cp "$CARGO_TARGET_DIR/release/rustworld" /out/rustworld
rm -rf "$CARGO_TARGET_DIR"
EOF

FROM ${RUNTIME_IMAGE} AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# A fixed, unprivileged user, so file ownership on mounted volumes is predictable (uid and gid 10001).
RUN groupadd --system --gid 10001 rustworld \
    && useradd --system --uid 10001 --gid rustworld --home-dir /var/lib/rustworld --no-create-home \
        --shell /usr/sbin/nologin rustworld \
    && mkdir -p /etc/rustworld /var/lib/rustworld \
    && chown rustworld:rustworld /var/lib/rustworld

COPY --from=builder /out/rustworld /usr/local/bin/rustworld
# PID 1: starts the daemon with a pidfile, forwards SIGTERM/SIGINT to the pid in it and reaps the processes a hot
# upgrade leaves behind (see the script).
COPY --chmod=755 deploy/entrypoint.sh /usr/local/bin/entrypoint.sh

# /etc/rustworld: rustworld.toml, module files, network config, certificate and key, mounted by the operator
#                 (read-only is fine).
# /var/lib/rustworld: writable working directory, for the pidfile and a file log sink.
USER 10001:10001
WORKDIR /var/lib/rustworld

# The HTTP API (`[api] bind`). It listens on loopback by default; see docs/deployment.md before exposing it.
EXPOSE 8095
# The Prometheus metrics listener (`[metrics] bind`, off unless configured); see docs/deployment.md.
EXPOSE 9095

# Runs `rustworld run --config /etc/rustworld/rustworld.toml --pidfile /var/lib/rustworld/rustworld.pid`; a command
# of `ctl ...`, `check-config ...` or `hash-token` runs that instead.
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
