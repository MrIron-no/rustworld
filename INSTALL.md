# Installing RustWorld

A walk-through for an operator: build RustWorld, configure it, get the network admin to let it in, run it, check
that it joined. Each step links to the reference page that has the details; this page does not repeat them.

RustWorld joins an ircu3 network as a **service member**, so two people are involved: you (the RustWorld operator)
and the network admin, who holds the key that signs the network config. Steps 3 to 5 are the hand-over between you.

## 1. What you need

From the network admin:

- Their **public** key, the one that signs the network config (64 hex digits).
- The **mesh address** (`host:port`) of one or more running members, usually hubs. These are your seeds.
- A promise to add your member to the signed network config (step 5).
- A server id and a member name for you, for example `900` and `uworld.example.net`. The name must be a hostname: it
  goes into the certificate.

On your side:

- Linux, or macOS for trying it out. The container image is Linux.
- Either a Rust toolchain (`rust-toolchain.toml` selects stable) and `git`, or Docker with BuildKit.
- Read access to the ircu3 repository, which is a build dependency (step 2).
- `openssl`, to make the certificate and the API token.
- PostgreSQL, if you run `mod.ccontrol`. `mod.debug` needs no database.
- A network path from this host to the hubs' mesh addresses. The member only dials out; nothing needs to reach it.

The network must run the same ircu3 commit this RustWorld build is pinned to (see `rev` in `Cargo.toml`), and a
protocol-4 mesh. [operating.md](docs/operating.md#joining-a-real-ircu3-network) has the compatibility notes.

## 2. Build

Pick one: the binary, or the container image.

### The binary

With [`just`](https://github.com/casey/just) (`cargo install just`, or your distribution's package), on Linux with
systemd:

```sh
git clone <rustworld repository> rustworld && cd rustworld
just build                          # as yourself: cargo build --release --locked
sudo "$(command -v just)" install   # as root; command -v because sudo's PATH may not have ~/.cargo/bin
```

`just install` only copies what `just build` made, so cargo never runs as root. It does steps 2, 4 and 7's set-up for
you:
- **The binary:** installs it to `/usr/local/bin`, root-owned.
- **The service user:** creates the system user `rustworld`, with home `/var/lib/rustworld` and no login shell.
- **The state directory:** creates `/var/lib/rustworld` (0750, owned by `rustworld`). It holds the network cache and
  the log file.
- **The config:** creates `/etc/rustworld` and `/etc/rustworld/modules` (0750, `root:rustworld`). It copies in the
  example configs (0640, `root:rustworld`) and never overwrites a file that is already there.
- **The unit:** installs the systemd unit `/etc/systemd/system/rustworld.service`, from `deploy/systemd/` with this
  install's paths.
- **The check:** runs `check-config` as `rustworld`.

`/run/rustworld`, for the pidfile, is made by systemd at each start (`RuntimeDirectory=`). The member's certificate and
key (step 3) are yours to add. Run the same two commands after `git pull` to update: the config is kept, and the
install says how to move a running daemon to the new binary. `PREFIX`, `CONFDIR`, `STATEDIR`, `UNITDIR` and
`SERVICE_USER` change the paths (`sudo PREFIX=/opt/rustworld just install`). `DESTDIR` stages the tree for a package,
with no user, no chown and no systemd. `BIN` installs another build of the binary, such as one with private modules
([docs/private-modules.md](docs/private-modules.md)). `just uninstall` removes the binary and the unit and keeps the
config, the state and the user.

Without `just`, by hand:

```sh
cargo build --release --locked -p rustworld
sudo install -m 0755 target/release/rustworld /usr/local/bin/rustworld
```

The first build fetches the pinned ircu3 commit from GitHub with your system `git` (`.cargo/config.toml`), so your
usual credentials apply if the repository is private. To build against a local ircu3 checkout, add a `[patch]` to an
uncommitted Cargo config; the snippet is in the [README](README.md#building).

Install it somewhere root owns and others cannot write: a hot upgrade refuses a binary that is not.

### The container image

The build needs the ircu3 source, which it gets one of two ways. Run both from the root of this repository.

From a local ircu3 checkout, brought to the pinned commit first:

```sh
IRCU3=/path/to/ircu3
PIN=$(sed -n 's/^ircu3-core = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)
git -C "$IRCU3" fetch && git -C "$IRCU3" checkout "$PIN"
docker build \
  --build-context ircu3="$IRCU3" \
  --build-arg IRCU3_REV="$(git -C "$IRCU3" rev-parse HEAD)" \
  -t rustworld:latest .
```

Or fetched from GitHub, with a credential that exists for the build step only:

```sh
export GIT_TOKEN="$(gh auth token)"      # or any token with read access to the ircu3 repository
docker build --secret id=git_token,env=GIT_TOKEN -t rustworld:latest .
# or, with your SSH agent:
docker build --ssh default -t rustworld:latest .
```

On a small build host, cap the compile jobs with `--build-arg CARGO_BUILD_JOBS=2`. If you change the base images, the
builder and the runtime image **must share a glibc**: `--build-arg RUST_IMAGE=rust:1-trixie` goes with
`--build-arg RUNTIME_IMAGE=debian:trixie-slim`, and the default `rust:1-bookworm` with `debian:bookworm-slim`.

The mismatch rules, the `IRCU3_REV` checks and the other build arguments are in
[deployment.md](docs/deployment.md#building-the-image).

## 3. Make the member's certificate and key

The certificate's subject alternative name (SAN) must be the member name. Mesh links use it, and the network config
pins it.

```sh
NAME=uworld.example.net
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj "/CN=$NAME" -addext "subjectAltName=DNS:$NAME" -keyout member.key -out member.crt
chmod 600 member.key
```

The network admin pins the certificate, so you give them one of two pins (or both):

```sh
openssl x509 -in member.crt -outform der | sha256sum                                     # cert_sha256
openssl x509 -in member.crt -pubkey -noout | openssl pkey -pubin -outform der | sha256sum  # key_sha256
```

`cert_sha256` pins this exact certificate; `key_sha256` pins its public key, so a renewal with the same key needs no
new network config. `ircd pin member.crt` prints both if you have ircu3's `ircd`. Keep the key file private: it is
the member's identity.

## 4. Write `rustworld.toml` and the module files

`just install` has done this section's directories, copies, user and permissions; edit the copies and add the key.
By hand: use a directory such as `/etc/rustworld` and start from the examples. The example config assumes that directory and
`/var/lib/rustworld` for state.

```sh
sudo mkdir -p /etc/rustworld/modules /var/lib/rustworld
sudo cp examples/rustworld.toml /etc/rustworld/
sudo cp examples/modules/debug.toml /etc/rustworld/modules/     # and ccontrol.toml, if you run it
sudo cp member.crt member.key /etc/rustworld/
```

Under systemd the daemon runs as its own user. Create it now, so that `check-config` (step 6) can run as that user and
see what the daemon will see. It owns the state directory and can read, but not change, the config and the key:

```sh
sudo useradd --system --home /var/lib/rustworld --shell /usr/sbin/nologin rustworld
sudo chown -R rustworld: /var/lib/rustworld
sudo chown -R root:rustworld /etc/rustworld && sudo chmod -R o-rwx /etc/rustworld
sudo chmod 640 /etc/rustworld/member.key
```

The config files hold the API token hashes and database passwords, so others get no access. For a container, see
step 7 instead.

Every key is in [config.md](docs/config.md). Unknown keys are errors, so `check-config` (step 6) catches typos.
The example has more than you need: a file sink in `/var/lib/rustworld`, a commented-out `irc` log sink, a commented-out audit database and a metrics section. Delete what you do not use.
`deploy/dev/rustworld.toml` is a shorter template with angle-bracket placeholders, made for the container.

### The member

Join in **seed mode**: RustWorld fetches the signed network config from a seed, checks it against the admin key and
caches it. Nothing is copied by hand.

```toml
[member]
backend = "ircu3"
name = "uworld.example.net"       # the certificate's SAN
id = 900
cert = "/etc/rustworld/member.crt"
key = "/etc/rustworld/member.key"
network_admin_key = "<64 hex digits: the network admin public key>"
network_cache = "/var/lib/rustworld/network-cache.json"   # RustWorld writes it: a writable directory that exists

[[member.seed]]
address = "<hub1 mesh address, host:port>"
name = "<hub1 member name>"       # optional: the member the seed must authenticate as

# One per further hub that the network config lists without an address (each seed is dialled as the hub it
# authenticated as):
# [[member.peer]]
# name = "<hub2 member name>"
# address = "<hub2 mesh address, host:port>"
```

The first start fetches and caches the config. Later starts, restarts and hot upgrades read the cache and contact no
seed, so keep the cache directory. Delete the cache to fetch afresh, for example after the admin key changed.

Instead of seeds you can start from a copy of the signed `network.toml` that the admin hands you: set
`network_config = "/etc/rustworld/network.toml"` and leave out `network_cache` and every `[[member.seed]]`.
`network_admin_key` is still required. Details: [config.md](docs/config.md#member-required).

### The modules

One `[[module]]` entry per module, each with its own file; the entry says only what runs.

```toml
[[module]]
instance = "debug"
kind = "debug"
config = "modules/debug.toml"
```

| Module | Entry | Setup |
|---|---|---|
| `mod.debug` | `kind = "debug"` | Set `permit_user` in `modules/debug.toml` to your account. Stealth by default: `/msg debug@<member name>`. [mod/debug.md](docs/mod/debug.md) |
| `mod.ccontrol` | `kind = "ccontrol"` | Oper services from GNUWorld. Needs PostgreSQL, see below. [mod/ccontrol.md](docs/mod/ccontrol.md#setup) |
| `mod.cloner` | `kind = "cloner"` | Test module that loads clones. Never on a production network. [mod/cloner.md](docs/mod/cloner.md) |
| `mod.s3test` | `kind = "s3test"` | Test module for server-sourced actions. Never on a production network. [mod/s3test.md](docs/mod/s3test.md) |

The example config lists `s3test` and `cloner` with `enabled = false` and `ccontrol` commented out. Enable only what
you need: the grant (step 5) is computed from the enabled modules.

### mod.ccontrol and its database

Create a PostgreSQL role and database for it. The role has the daemon's user name (step 4's `rustworld`), so with
PostgreSQL on the same host the daemon logs in over the local socket with no password (peer authentication, the
default `local ... peer` line in Debian's and most distributions' `pg_hba.conf`):

```sh
sudo -u postgres createuser rustworld
sudo -u postgres createdb -O rustworld ccontrol
```

Uncomment the `[[module]]` entry in `rustworld.toml`, then in `modules/ccontrol.toml` set `nick`, `host`, the oper
`channels`, `msgchan`, `limitschan`, and the database in the module's own `[core.database]`:

```toml
[core.database]
url = "postgres://rustworld@localhost/ccontrol?host=/var/run/postgresql"   # the socket directory: peer authentication
max_connections = 4
```

Peer authentication checks the OS user, so it works for the daemon and for `sudo -u rustworld rustworld ...`, not for
`root`. With PostgreSQL on another host, or over TCP, the role needs a password instead: create it with
`createuser --pwprompt rustworld` (or `ALTER ROLE rustworld PASSWORD '...'` in `psql`) and use
`postgres://rustworld:<password>@<host>/ccontrol`, percent-encoding any `@`, `:`, `/` or `%` in the password. The file
then holds a password: keep it unreadable by others (step 4). `password authentication failed for user "rustworld"`
at start means the role has no password, or another one, for a TCP login.

The module creates its schema and runs its migrations on load; the load fails if the database is unreachable.

The first oper: a fresh install has none, and opers are added by opers. Set `bootstrap_coder` to your **services
account** so that account becomes a CODER at the first load:

```toml
bootstrap_coder = "<your services account>"
```

Start, log in as that account, and add the other opers with `ADDUSER`. Then **remove `bootstrap_coder`** from the file.
It does nothing once any oper exists, but there is no reason to leave it. Coming from GNUWorld? Import the database
instead ([mod/ccontrol.md](docs/mod/ccontrol.md#importing-from-gnuworld)) and skip the key. Operator audit records
can go to PostgreSQL too: [audit.md](docs/audit.md).

### Logging, API and metrics

Logging is optional: without `[logging]` RustWorld logs at `info` to the console, which journald or `docker logs`
collects. For files, JSON, per-target levels or an IRC channel, see [logging.md](docs/logging.md).

The API serves `rustworld ctl` and the probes. Make a token, keep it, and put its hash in `rustworld.toml`:

```sh
openssl rand -base64 32 | tee token.txt | rustworld hash-token
```

```toml
[api]
bind = "127.0.0.1:8095"

[[api.token]]
name = "ops"
hash = "<the $argon2id$... string printed above>"
modules = ["*", "core"]      # "*" does not include core: list it for `ctl`
access = "write"
```

Keep the API on loopback, or set `tls_cert` and `tls_key`; plain HTTP on a public address sends the token in the
clear. See [api.md](docs/api.md#authorisation).

Prometheus metrics are off until you add a section. They reveal the network's size and operator activity, so keep
the listener private:

```toml
[metrics]
bind = "127.0.0.1:9095"
```

[metrics.md](docs/metrics.md) has the scrape config and every metric family.

## 5. The grant

A **grant** is the `[[service]]` entry in the signed network config that says what your member may do: which scopes
(`gline`, `channel.kick`, `pseudo`, ...), which pseudo-user nicks, how many pseudo-users, which user modes. Every
ircu3 server enforces it, and it is signed by the admin, so RustWorld cannot widen it. Each module declares what it
needs; the grant must cover the union of the enabled modules.

Print it from your finished config:

```sh
rustworld grant --config /etc/rustworld/rustworld.toml
```

Every value comes with a comment naming the module that needs it. Warnings (a user mode ircu3 cannot grant, for
example) go to stderr. `--json` prints the same data as JSON. Run it again whenever you enable a module or change its
nick, user modes or `[oper_classes]`. How the modules combine is in
[operating.md](docs/operating.md#the-grant-rustworld-grant).

Send the network admin:

1. the grant that command printed;
2. the pin from step 3 (`cert_sha256` or `key_sha256`);
3. your member name and id;
4. the hub or hubs you will dial.

They add this to the network config, sign the next version with `ircd network sign`, and roll it out:

```toml
[[member]]
name = "uworld.example.net"       # = [member] name
id = 900                          # = [member] id
role = "service"                  # zero votes, no address
cert_sha256 = "<the pin>"         # or key_sha256

[[link]]                          # one per hub you dial
a = "uworld.example.net"
b = "hub1.example.net"

# plus the [[service]] grant from `rustworld grant`
```

You can run through steps 6 and 7 before they finish. A member that joins from a seed waits, retrying, until a seed
serves a config that lists it.

## 6. Check the config

```sh
sudo -u rustworld rustworld check-config --config /etc/rustworld/rustworld.toml
```

Run it as the daemon's user: as root it would pass a cache directory, or a log file, that the daemon cannot write.
It validates the core file, every enabled module's file and `[logging]`, checks the form of the admin key and seed
addresses, and checks that the network cache's directory exists and is writable. It prints warnings, then
`config ok` (exit 0) or the error (exit 1). It contacts no seed and does not read the certificate or key, so a wrong
file there shows only at start. In the container image the same command runs as `check-config --config ...`
([deployment.md](docs/deployment.md#what-the-operator-provides)).

## 7. Run

### Under systemd

`just install` has installed this unit. By hand: with the user from step 4, write
`/etc/systemd/system/rustworld.service` (the same text is in `deploy/systemd/rustworld.service`):

```ini
[Unit]
Description=RustWorld services
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=notify
NotifyAccess=main
User=rustworld
ExecStart=/usr/local/bin/rustworld run --config /etc/rustworld/rustworld.toml --pidfile /run/rustworld/rustworld.pid
RuntimeDirectory=rustworld
ExecReload=/bin/kill -HUP $MAINPID
ExecStop=/bin/sh -c 'kill -TERM $MAINPID; while kill -0 $MAINPID 2>/dev/null; do sleep 0.1; done'
KillMode=mixed
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now rustworld
```

`Type=notify` with a pidfile lets systemd follow the daemon across a hot upgrade. Keep the `ExecStop` line: after a hot
upgrade, systemd does not wait for the daemon to exit by itself, and `systemctl stop` would kill it at once with
SIGKILL instead of letting it shut down. While the member waits for a seed,
it sets the unit's status (`waiting for a network config from a seed`) and keeps extending the start timeout, so the
default 90 s does not kill it. `TimeoutStartSec=infinity` does the same for every start. Why each line is there:
[deployment.md](docs/deployment.md#under-systemd).

### In a container

Put the files in one host directory, say `/srv/rustworld/etc`, as in step 4 (`deploy/dev/` has a template). Paths in
the config are the container's: `/etc/rustworld/...` and `network_cache = "/var/lib/rustworld/network-cache.json"`.
The container runs as uid 10001, which must read the key:

```sh
sudo chown -R 10001:10001 /srv/rustworld/etc && sudo chmod 600 /srv/rustworld/etc/member.key
```

```sh
docker run --rm -v /srv/rustworld/etc:/etc/rustworld:ro rustworld:latest \
  check-config --config /etc/rustworld/rustworld.toml

docker run -d --name rustworld --restart unless-stopped \
  -v /srv/rustworld/etc:/etc/rustworld:ro \
  -v rustworld-data:/var/lib/rustworld \
  rustworld:latest
```

- `/etc/rustworld` is read-only; `/var/lib/rustworld` is a **volume you keep**. It holds the network cache and the
  pidfile (`/var/lib/rustworld/rustworld.pid`, which the image's entry point writes and uses to forward signals and to
  survive a hot upgrade).
- No port is needed for the mesh: the member dials out. The API listens on 8095 and metrics on 9095 inside the
  container, both on loopback unless you change `bind`; publish them on a private interface only, see
  [deployment.md](docs/deployment.md#exposing-the-api).
- The container must reach the hubs. If they are containers too, join their Docker network with `--network`.
- `rustworld grant`, `hash-token` and `ctl` run the same way as `check-config`: give them as the container command.

## 8. Verify that it joined

Follow the log (`journalctl -u rustworld -f`, or `docker logs -f rustworld`). A first start with a seed shows:

```
no network cache yet: fetching the signed network config from a seed (retried until one answers)
network config fetched from a seed, verified and cached
mesh linked
```

If the first line repeats with `no seed gave a verified network config`, see [Troubleshooting](#10-troubleshooting).

Then ask the daemon. `/readyz` is 200 once the mesh is linked and the first state has arrived:

```sh
curl -i http://127.0.0.1:8095/readyz
export RUSTWORLD_TOKEN="$(cat token.txt)"
rustworld ctl status
```

In a container: `docker exec -e RUSTWORLD_TOKEN rustworld rustworld ctl status`. Look for `"linked": true`,
`"ready": true`, a `seq` that grows as the network changes, and each module in state `running`.

From IRC, logged in to an account in `permit_user`:

```
/msg debug@uworld.example.net SERVERS
```

It answers with NOTICEs listing every member, yours included. With `presence = "pseudo"` the user is real: `/whois`
its nick. The same goes for `mod.ccontrol`'s pseudo-user: `/whois UWorld`, then `/msg UWorld COMMANDS` as an oper.
`mod.debug` also has `STATUS`, `NETCONFIG scopes` (shows your grant as the network sees it), `DBSTATUS` and
`LOGLEVEL`; see [mod/debug.md](docs/mod/debug.md).

## 9. Day 2

**Config changes.** `SIGHUP` (`systemctl reload rustworld`, `docker kill --signal HUP rustworld`) or
`rustworld ctl rehash` re-reads the config, logging levels, API tokens and every module's file. It does not change
`[member]`, `[database.*]`, `[audit]`, the API address or the set of log sinks: those need a hot upgrade or a restart.
A module's own file is applied with `rustworld ctl reload-config <instance>`, or `reload <instance>` when its keys
need a reload. See [operating.md](docs/operating.md#signals) and [api.md](docs/api.md#rustworld-ctl).

**A new RustWorld version.** Build it (step 2), then either restart, which is a new incarnation (the pseudo-users
quit and come back), or hot-upgrade so they stay.

- Binary: install the new file next to the old one, then `rustworld ctl upgrade`. The daemon starts `[upgrade]
  binary` (default: its own path) and hands over its state and listeners. It rolls back on any failure before the
  commit. Use the pidfile with a supervisor, as in step 7.
- Container: `docker exec -e RUSTWORLD_TOKEN rustworld rustworld ctl upgrade` restarts the process inside the container.
  A new binary goes in through `docker cp` and `[upgrade] binary`, or you replace the container.

Both are in [hot-upgrade.md](docs/hot-upgrade.md) and [deployment.md](docs/deployment.md#upgrading). When ircu3
releases a new rules version, upgrade service members **before** the hubs.

**The network config.** It follows the mesh: when the admin signs a new version, it reaches your member over its
links, and RustWorld rewrites the network cache with the version the network applies, so the next start pins the
current members. You do nothing. Change the grant by asking the admin for a new signed version; a changed module nick
or scope means a new `rustworld grant`. If the admin key changes, set the new `network_admin_key` and delete the cache.

**Logs and metrics.** Raise a level at run time with `rustworld ctl log set rustworld::mesh debug` (a rehash resets
it). Log sinks and targets: [logging.md](docs/logging.md). Scrape `/metrics` as in [metrics.md](docs/metrics.md).
Watch `/readyz`.

**Backups.** The network cache needs none: delete it and the next start fetches it again from a seed. Back up the
member's certificate and key, `/etc/rustworld`, and the `mod.ccontrol` database, which holds the opers, G-lines,
limits and settings:

```sh
pg_dump -Fc -f ccontrol-$(date +%F).dump ccontrol
```

If you keep the audit log in PostgreSQL, dump that database too ([audit.md](docs/audit.md)).

## 10. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| The log repeats `no seed gave a verified network config`, after a WARN `bootstrap: seed <address>: ... received fatal alert: AccessDenied` | The seed refused this member's certificate in the TLS handshake: no member of the network config it runs pins it. Either the member is not in the signed network config yet (the admin has not added `[[member]]`, `[[link]]` and the `[[service]]` grant to `network.toml`, signed and rolled out the next version: step 5; the hub's own `node.toml` is not the place), or its `cert_sha256` / `key_sha256` is of another certificate (one made before `member.crt` was regenerated: compare with step 3's commands). The daemon keeps retrying and joins once the seed runs a version that pins it. SIGTERM stops the wait |
| The log repeats `no seed gave a verified network config`, and other `bootstrap:` WARNs name the reason. `systemctl status` shows `waiting for a network config from a seed` | The admin has not rolled out a signed config that lists this member yet: `this server (<name>, id <id>) is not a member of network config v<n>`. Send them the grant and pin (step 5) and wait. Other reasons name your side: `rooted at admin key ..., not the pinned network_admin_key` (wrong `network_admin_key`), `pins <name> to ..., but this server's certificate is ...` (the pin is not your certificate, or `cert` points to another file), `lists <name> with id ..., but this server's config says server_id = ...` (wrong `[member] id`: the message uses ircu3's name for it), `the seed's certificate ... is not pinned by any member` (wrong seed address or a member the config does not know), `the seed authenticated as member ..., but its [[seed]] names ...` (wrong `name` on the seed). SIGTERM stops the wait |
| `error: ... member.network_cache: <dir>: the directory does not exist` or `the network cache cannot be written there` (from `check-config` or at start) | The directory of `network_cache` must exist and be writable by the daemon's user. Create it and `chown` it; in a container, put the file under the writable volume `/var/lib/rustworld`, not `/etc/rustworld`. Relative paths resolve against the directory of `rustworld.toml` |
| WARN `a module scope is not in the ircu3 grant`, with `scope=<name>` | The signed grant lacks a scope an enabled module asks for, and the network refuses those actions. Run `rustworld grant`, send the admin the result, and wait for the next signed version. Check what the network has with `NETCONFIG scopes` |
| WARN `pseudo-user nick collision; retrying with <nick>_`, and the module shows as `UWorld_` | Someone else holds the module's nick. The module retries once as `<nick>_`. Get the nick released and reload the module (`rustworld ctl reload <instance>`); if the retry is refused as well the module fails with `pseudo-user introduce refused` |
| `rustworld: ... libc.so.6: version 'GLIBC_2.nn' not found` when the container starts | A custom image whose builder and runtime image have different glibc versions. Build with a matching pair: `RUST_IMAGE=rust:1-trixie` with `RUNTIME_IMAGE=debian:trixie-slim` (the default pair is bookworm and bookworm-slim) |
| `could not read Username for 'https://github.com'` during the image build | The ircu3 repository is private and the build had no credential. Pass `--secret id=git_token,env=GIT_TOKEN`, `--ssh default`, or a local checkout as `--build-context ircu3=...` (step 2) |
| `error: cannot start the "ircu3" mesh backend: bootstrap from a seed: /etc/rustworld/member.crt: ...` | The certificate or key file is missing, unreadable by the daemon's user or still a placeholder. Fix the path or its owner, see step 4 |
| `error: ... invalid field network_cache: ...: cannot read: ...` at start | The network cache is damaged. Delete it: the next start fetches the network config from a seed again. An empty cache (its last write lost to a crash or power loss) is removed and fetched again at start by itself, with a WARN |

More: the config reference for every key is [config.md](docs/config.md); the operating index is
[operating.md](docs/operating.md).
