# Deploying RustWorld in a container

How to build the RustWorld container image and run it as a service member of an ircu3 network. What a service member
is, and what the network operator has to set up for one, is in [operating.md](operating.md#joining-a-real-ircu3-network).
Every config key is in [config.md](config.md).

The pieces:

| Path | What it is |
|---|---|
| `Dockerfile` | Multi-stage build: compiles the `rustworld` binary (release profile) on `rust:1-bookworm`, runs it on `debian:bookworm-slim` |
| `deploy/dev/rustworld.toml` | Config template for one service member running `mod.debug` |
| `deploy/dev/modules/debug.toml` | `mod.debug` with a stealth presence (`debug@<member name>`) |
| `deploy/dev/modules/ccontrol.toml` | `mod.ccontrol`, off by default: its pseudo-user, channels, database and log channels, all in this one file |
| `deploy/entrypoint.sh` | The image's entry point (PID 1): starts the daemon with a pidfile, forwards stop signals, reaps upgraded-away processes |

The image:

| | |
|---|---|
| Entry point | `/usr/local/bin/entrypoint.sh` (`deploy/entrypoint.sh`): runs `rustworld run --config /etc/rustworld/rustworld.toml --pidfile /var/lib/rustworld/rustworld.pid` as a child and stays PID 1 (see [Hot upgrade in a container](#hot-upgrade-in-a-container)). A command of `ctl ...`, `check-config ...`, `grant ...` or `hash-token` runs `rustworld` with it instead |
| User | `rustworld`, uid and gid 10001, not root |
| `/etc/rustworld` | Config, module files, network config, certificate and key. You mount it, read-only is fine |
| `/var/lib/rustworld` | Writable working directory: the pidfile, and log files if you add a file sink |
| Port | 8095 (the API), exposed but bound to loopback by the template |

No database is needed: `mod.debug` uses none.

## Building the image

RustWorld depends on the ircu3 service crates, pinned to one commit by `rev` in the workspace `Cargo.toml`. The build
gets that source in one of two ways. Both are run from the root of this repository and need BuildKit, the default
builder of current Docker (`docker build` is `docker buildx build`).

### (a) From a local ircu3 checkout

Recommended when you already have ircu3 checked out, for example on a development network. No credentials are needed
inside the build: the checkout is passed as a named build context, and the build points Cargo at it with a
`[patch]` instead of fetching from GitHub.

Bring the checkout to the pinned commit first:

```sh
IRCU3=/path/to/ircu3
PIN=$(sed -n 's/^ircu3-core = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)
git -C "$IRCU3" fetch && git -C "$IRCU3" checkout "$PIN"
git -C "$IRCU3" status --short crates Cargo.toml Cargo.lock     # must print nothing
```

Then build:

```sh
docker build \
  --build-context ircu3="$IRCU3" \
  --build-arg IRCU3_REV="$(git -C "$IRCU3" rev-parse HEAD)" \
  -t rustworld:latest .
```

A patch replaces the git source, so the pin no longer holds by itself. The build therefore checks that the context is
at the pinned commit and stops with an error if it is not:

```
error: the ircu3 context is at 74f3d6f... (--build-arg IRCU3_REV), but Cargo.toml pins 889ee330.... Check out the
pinned commit (git -C <ircu3> checkout 889ee330...), or pass --build-arg IRCU3_ALLOW_REV_MISMATCH=1 for a development build
```

How the build learns the commit of the context, first match wins:

1. A `.git` directory in the context: `git rev-parse HEAD`. Uncommitted changes under `crates/` or to `Cargo.toml` or
   `Cargo.lock` of ircu3 are refused too. ircu3's own `.dockerignore` leaves `.git` out of the context, so with a
   plain ircu3 checkout this does not apply.
2. A file named `IRCU3_REV` at the top of the context, holding the full commit hash. Useful for a source export
   without git.
3. `--build-arg IRCU3_REV=<full commit hash>`, as in the command above. With 2 and 3 the build trusts the value it is
   given, so check that the tree is clean yourself (the `git status` line above).

`--build-arg IRCU3_ALLOW_REV_MISMATCH=1` turns the mismatch (and the uncommitted-changes check) into a warning. Use it
only for development builds against an ircu3 that is ahead of the pin: such an image is not the build the pin
describes.

The rest of `Cargo.lock` still applies: every other dependency is built at its locked version.

### (b) Fetched from GitHub

The build fetches the pinned commit itself. If the ircu3 repository is private, give it a credential as a BuildKit
secret or a forwarded SSH agent. Either is available to the build step only, and is not stored in the image or in
any cached layer.

With a token (a GitHub personal access token with read access to the repository):

```sh
export GIT_TOKEN=...          # or: export GIT_TOKEN="$(gh auth token)"
docker build --secret id=git_token,env=GIT_TOKEN -t rustworld:latest .
```

With your SSH agent (a key loaded with `ssh-add` that GitHub accepts):

```sh
docker build --ssh default -t rustworld:latest .
```

GitHub's host key is built into the Dockerfile, so the fetch over SSH does not trust the first key it sees. This mode
builds with `--locked`: `Cargo.lock` is used exactly as committed.

Without a context, a secret or an agent, the build tries to fetch without credentials, which fails for a private
repository with `could not read Username for 'https://github.com'`.

### Build notes

- `rust-toolchain.toml` is not copied into the build: the `rust:1-bookworm` image already has a current stable
  toolchain. To pin one, pass `--build-arg RUST_IMAGE=rust:1.xx-bookworm`.
- The Cargo registry and git cache are BuildKit cache mounts, so a rebuild downloads nothing it already has
  (`docker builder prune` removes them). The compile itself always starts from a clean target directory, so an image
  never reuses ircu3 code compiled from another checkout; when nothing changed, Docker's layer cache skips it.
- `--build-arg CARGO_BUILD_JOBS=2` caps the compile jobs on a small build host; unset, cargo uses every CPU.
- The builder and the runtime image must have the same glibc: with `RUST_IMAGE=rust:1-trixie` pass
  `RUNTIME_IMAGE=debian:trixie-slim` too.
- Tag images by what they contain, for example `rustworld:$(git rev-parse --short HEAD)`, so a running container
  can be traced back to a RustWorld commit and, through its `Cargo.toml`, to an ircu3 commit.

## What the operator provides

The image holds no network-specific data. Put these in one directory on the host, say `/srv/rustworld/etc`, which is
mounted as `/etc/rustworld`:

| File | Where it comes from |
|---|---|
| `rustworld.toml` | `deploy/dev/rustworld.toml`, with the placeholders in angle brackets filled in |
| `modules/debug.toml` | `deploy/dev/modules/debug.toml`, with your account in `permit_user` |
| `modules/ccontrol.toml` | Only to run mod.ccontrol: `deploy/dev/modules/ccontrol.toml` with its nick, channels and database URL filled in, and its `[[module]]` entry uncommented in `rustworld.toml` ([mod/ccontrol.md](mod/ccontrol.md#setup)) |
| `network.toml` | Only to start from a copy (`network_config`): the network config the network admin signed with this member in it, from the network operator. Joining from a seed (the template's way) needs no file: the member fetches the config itself |
| `member.crt`, `member.key` | The member's TLS certificate and key (PEM). The certificate's subject alternative name (SAN) must be the member name |
| `network_admin_key` | Not a file: the network admin public key (64 hex digits), a value in `rustworld.toml` |
| Seeds | Not a file: one `[[member.seed]]` with the mesh address of each running member (hub) to fetch the signed network config from |
| Hub addresses | Not a file: one `[[member.peer]]` per hub that the network config lists without an address (each seed is dialled as the hub it authenticated as) |

The template joins from a seed: at its first start the member fetches the signed network config from a seed, verifies
it against `network_admin_key` and writes it to `network_cache`, `/var/lib/rustworld/network-cache.json` in the
writable volume (`/etc/rustworld` is mounted read-only). It retries until a seed answers with a config that lists this
member, so it can be started before the network operator has rolled the member in. Later starts, and hot upgrades,
read the cache and contact no seed, so keep the volume. To start from a copy instead, put the signed file at
`/etc/rustworld/network.toml`, set `network_config` to it, and remove `network_cache` and the seeds.

A certificate and key for the member name, and the pin the network operator needs: `cert_sha256` (SHA-256 of the
certificate) or `key_sha256` (SHA-256 of its public key, the SubjectPublicKeyInfo DER, which a renewal with the same
key keeps). `ircd pin member.crt` prints both; with openssl:

```sh
NAME=uworld.example.net
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj "/CN=$NAME" -addext "subjectAltName=DNS:$NAME" \
  -keyout member.key -out member.crt
openssl x509 -in member.crt -outform der | sha256sum                                     # cert_sha256
openssl x509 -in member.crt -pubkey -noout | openssl pkey -pubin -outform der | sha256sum  # key_sha256
```

The container runs as uid 10001, which must be able to read the key:

```sh
chown -R 10001:10001 /srv/rustworld/etc
chmod 600 /srv/rustworld/etc/member.key
```

`rustworld.toml` and module files that hold a database `url` should not be readable by others either (`chmod 600`,
or 640 with the daemon's group); the daemon warns about one that others can read.

An API token: generate it, keep the token, and put the hash in `[[api.token]] hash`:

```sh
openssl rand -base64 32 | tee token.txt | docker run --rm -i rustworld:latest hash-token
```

Check the config before starting:

```sh
docker run --rm -v /srv/rustworld/etc:/etc/rustworld:ro rustworld:latest \
  check-config --config /etc/rustworld/rustworld.toml
```

`check-config` checks the syntax and schema of every file, the form of the member name, the admin key and the seed
addresses, and that the network cache's directory exists and is writable (it creates a probe file there and removes it
again; the daemon checks the same at start, before it contacts a seed). It contacts no seed and does not read the
certificate, key, network config or network cache; until the cache exists it notes that the network config is fetched
at start. It does not notice most placeholders left in a string value: those
are checked when the daemon starts, which then stops with a message naming the file or key, for example
`error: cannot start the "ircu3" mesh backend: bootstrap from a seed: /etc/rustworld/member.crt: ...`.

## The grant the network needs

The network operator adds the member to the network config and signs the next version (`ircd network sign`). Print
the `[[service]]` grant (and any `[[registration.check]]`) your enabled modules need, with a comment saying why for
every value, and hand it to them:

```sh
docker run --rm -v /srv/rustworld/etc:/etc/rustworld:ro rustworld:latest \
  grant --config /etc/rustworld/rustworld.toml
```

([Joining a real ircu3 network](operating.md#the-grant-rustworld-grant) says how several modules combine.) For the
template's config, a stealth `mod.debug` and nothing else:

```toml
[[member]]
name = "uworld.example.net"         # = [member] name, and the certificate's SAN
id = 900                            # = [member] id
role = "service"                    # zero votes; no address, no client_address
cert_sha256 = "<64 hex digits>"     # the pin printed above (or key_sha256)

[[link]]                            # one per hub the member dials
a = "uworld.example.net"
b = "hub1.example.net"

[[service]]
member = "uworld.example.net"
scopes = ["server.notice"]          # replies as server NOTICEs; all a stealth mod.debug needs
```

A service member has zero votes: leave `votes` out or set it to 0, as ircu3 refuses a service member with votes. To
run `mod.debug` as a pseudo-user instead (`presence = "pseudo"`), the grant also needs `pseudo`, a `nicks` pattern that
matches the module's `nick`, and the module's user modes in `umodes` (the module then asks for `pseudo` too; nothing
changes in `rustworld.toml`): run `grant` again after such a change.
RustWorld logs a WARN at start for scopes the grant lacks, and every ircu3 server refuses actions outside it.

## Running

```sh
docker run -d --name rustworld \
  --restart unless-stopped \
  --network <network that reaches the hubs> \
  -v /srv/rustworld/etc:/etc/rustworld:ro \
  -v rustworld-data:/var/lib/rustworld \
  rustworld:latest
```

- **Network**: the member only dials out, to its hubs' mesh addresses. The default bridge network works when the
  hubs are reachable from it; if they run as containers, join their Docker network instead. No port needs publishing
  for the mesh.
- **Restart policy**: `unless-stopped` brings the member back after a crash or a host reboot. A restart is a new
  incarnation: the network removes the old pseudo-users and the module introduces them again.
- **Stopping**: `docker stop` sends `SIGTERM` to the entry point, which forwards it to the daemon (the pid in the
  pidfile): a graceful shutdown (modules say goodbye, pseudo-users quit). It takes a few seconds at most, well inside
  Docker's default 10 s.
- **Rehash**: after editing the config, `docker kill --signal HUP rustworld` reloads it (the entry point forwards
  `SIGHUP`, and `SIGUSR2` for a hot upgrade, to the daemon) (see
  [operating.md](operating.md#signals) for what a rehash changes and what needs a restart).
- **Logs**: the template logs to the console, so `docker logs -f rustworld`.

### Exposing the API

The template binds the API to `127.0.0.1:8095` inside the container: only `docker exec` reaches it. To reach it from
outside the container, set `bind = "0.0.0.0:8095"` and publish the port, and do one of:

- set `tls_cert` and `tls_key` in `[api]` (TLS 1.3), put the files in `/etc/rustworld`, and use `https://` URLs; or
- publish it on a private interface only, for example `-p 127.0.0.1:8095:8095` for the host alone.

Plain HTTP on a public address sends bearer tokens in the clear; RustWorld logs a WARN when it binds a non-loopback
address without TLS.

### Exposing the metrics

The image declares port 9095 for the Prometheus metrics listener (`[metrics]`, see
[metrics.md](metrics.md#metrics)); it is off unless the config has the section, and the template leaves it
commented out. For Prometheus outside the container, bind `0.0.0.0:9095` and publish the port:

```sh
docker run -d --name rustworld ... -p 10.0.0.5:9095:9095 rustworld:latest
```

or, with compose:

```yaml
services:
  rustworld:
    image: rustworld:latest
    ports:
      - "10.0.0.5:9095:9095"   # a private interface the Prometheus server reaches
```

The listener serves `GET /metrics` and nothing else, over plain HTTP. Metrics reveal the network's size, the modules'
health and operator activity counts, so:

- publish it on a private interface only, and firewall it to the Prometheus server (for example
  `iptables -A INPUT -p tcp --dport 9095 ! -s <prometheus address> -j DROP`, or the cloud provider's security group);
- or set `token_hash` and give Prometheus the token (`authorization` with `credentials_file`); the token travels in
  the clear too, so this complements the firewall rather than replacing it on a public network;
- when Prometheus runs on the same Docker network, skip publishing: bind `0.0.0.0:9095` and scrape
  `rustworld:9095` from inside that network.

A hot upgrade inside the container keeps the port open (the listener is handed to the new process); the counters
restart from zero in the new process.

## Checking that it joined

`GET /readyz` answers 200 once the mesh is linked and the first state has arrived. With a token that has
`core` read access:

```sh
export RUSTWORLD_TOKEN="$(cat token.txt)"
docker exec -e RUSTWORLD_TOKEN rustworld rustworld ctl status
```

`-e RUSTWORLD_TOKEN` without a value passes the variable from your shell, so the token does not appear on the command
line. Look for `"linked": true`, `"ready": true`, a `"seq"` that grows as the network changes and the `debug` module in
state `running` (`"final_frontier"` is diagnostic only; see [api.md](api.md#core-endpoints)). Until then the log shows
the backend dialing the hubs.

From IRC, logged in to an account listed in `permit_user`:

```
/msg debug@uworld.example.net SERVERS
```

It answers with NOTICEs listing every member with its role, votes and link state, this one included. Anyone else
gets no answer.

## Upgrading

The ircu3 crates are compiled into the binary, so moving to a new ircu3 means a new image:

1. Change the `rev` of all five ircu3 entries in `Cargo.toml`, run `cargo update -p ircu3-core`, and run the
   adapter tests (`cargo test -p rustworld-mesh-ircu3`). Commit the result.
2. Bring the ircu3 checkout to the new commit (`git -C "$IRCU3" checkout <new rev>`) and build with (a), or build
   with (b).
3. Replace the container: `docker stop rustworld && docker rm rustworld`, then the same `docker run` with the new
   tag. A new container is a new incarnation: pseudo-users quit and are introduced again. To keep them, hot-upgrade
   the running container instead (below).

### Hot upgrade in a container

A hot upgrade ([hot-upgrade.md](hot-upgrade.md#hot-upgrade)) replaces the daemon process inside the running container:

```sh
docker exec -e RUSTWORLD_TOKEN rustworld rustworld ctl upgrade
```

With no `[upgrade] binary` this starts the image's own binary again: useful to apply settings a rehash does not (the
API address, `[database.*]`, `[member]` paths) while the pseudo-users stay. To move to a new build without a new
container, copy the new binary in, owned by the daemon's user and not writable by others (the upgrade refuses it
otherwise), and point `[upgrade] binary` at it:

```sh
docker cp rustworld-new rustworld:/var/lib/rustworld/rustworld-next
docker exec -u 0 rustworld chown 10001:10001 /var/lib/rustworld/rustworld-next
docker exec -u 0 rustworld chmod 755 /var/lib/rustworld/rustworld-next
# [upgrade] binary = "/var/lib/rustworld/rustworld-next"
docker exec -e RUSTWORLD_TOKEN rustworld rustworld ctl upgrade
```

The entry point is what makes this safe: the new daemon is started by the old one and outlives it, so the container's
PID 1 cannot be the daemon. `entrypoint.sh` starts the daemon with `--pidfile`, forwards `SIGTERM` and `SIGINT` to the
pid in the pidfile (every successor rewrites it; a stop that arrives during an upgrade is sent again to the new pid),
reaps the old processes re-parented to it, and exits once no daemon is left. It sends signals only to a pid whose
process is a `rustworld*` one, and counts as daemons only `rustworld* ... run ...` processes (a `rustworld ctl` run by
`docker exec` is not one). Its exit status is 0 when the last daemon stopped cleanly (a daemon that stops writes `0` to
`<pidfile>.status`; one upgraded away writes nothing) or a stop signal was forwarded, and non-zero otherwise: a new
daemon that crashes after an upgrade fails the container, so the restart policy applies. `RUSTWORLD_CONFIG`,
`RUSTWORLD_PIDFILE` and `RUSTWORLD_BINARY` override its paths; arguments after the image name go to `rustworld run` (a
leading `run` is dropped, and `--config` or `--pidfile` among them replace the defaults). The next `docker run` starts
from the image's binary again, as a new incarnation.

### Under systemd

Run the daemon with a pidfile and let systemd follow the pid across upgrades:

```ini
[Service]
Type=notify
NotifyAccess=main
ExecStart=/usr/local/bin/rustworld run --config /etc/rustworld/rustworld.toml --pidfile /run/rustworld/rustworld.pid
RuntimeDirectory=rustworld
ExecReload=/bin/kill -HUP $MAINPID
ExecStop=/bin/sh -c 'kill -TERM $MAINPID; while kill -0 $MAINPID 2>/dev/null; do sleep 0.1; done'
KillMode=mixed
Restart=on-failure
```

A fresh start sends `READY=1`. A member that joins from a seed and has no network cache yet first waits for a seed,
which lasts until a seed answers with a config that lists it, possibly long after systemd's start timeout
(`TimeoutStartSec`, 90 s by default). Meanwhile it sets the unit's status (`STATUS=waiting for a network config from a
seed`, shown by `systemctl status`) and extends the start timeout every 10 s (`EXTEND_TIMEOUT_USEC`), so systemd does
not stop the wait. Setting `TimeoutStartSec=infinity` in `[Service]` does the same for every start. In an upgrade the old process, still the main one, sends `MAINPID=<new pid>` right after
the commit and waits (at most 5 s) until the new process says it runs before it exits, so systemd's main pid moves to
the new process before the old one is gone; `NotifyAccess=main` is enough. The new process then sends `MAINPID` and
`READY=1` itself.

Stopping needs the `ExecStop` line. When the main pid moves to the new process, that process is still the old one's
child, so systemd records it as "not our child" (it logs `Supervising process ... which is not our child`) and never
re-checks, even after the old process has exited and the new one is systemd's child. For such a main pid systemd
sends the stop signal but does not wait for the exit: without `ExecStop`, `systemctl stop` or `restart` after a hot
upgrade sends SIGKILL right after SIGTERM and the daemon gets no shutdown. `ExecStop` sends SIGTERM and waits until the
daemon has exited (at most `TimeoutStopSec`), so the stop is graceful whether or not the daemon was upgraded; one
during an upgrade, before its commit, calls the upgrade off first. `KillMode=mixed` then kills only what is left over.
A crash of an upgraded daemon is still seen: by then it is systemd's child, and `Restart=on-failure` restarts it.

The new binary must be started by the old process directly (`[upgrade] binary` may be a script only if it `exec`s the
real binary): the new process declines a handover offered by any process other than its parent.

When ircu3 releases a new rules version, upgrade service members **before** the hubs: a service member never holds
activation back, and stops on a rules version it does not support. Set `max_rules_version` in `[member]` to hold it
back on purpose.
