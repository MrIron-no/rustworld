# RustWorld

RustWorld is a services server for [ircu3](https://github.com/MrIron-no/ircu3), the mesh-based IRC daemon. It joins
an ircu3 network as a **service member**: a server that holds a full replica of the network state, takes no clients,
never counts toward quorum, and does only what its signed grant in the network config allows.

One daemon hosts several **modules**. Each one is a pseudo-user, a stealth name (`debug@uworld.undernet.org`), or
both, and reacts to network events and to messages sent to it. The first modules, `mod.debug` and `mod.ccontrol`,
are ported from GNUWorld, the services framework Undernet runs today, with the same commands.

- **Live network state.** Modules get an event as soon as the first hub delivers a change, without waiting for it to
  become final. When ircu3 later rewinds or reorders history, the core swaps in the corrected state silently, with no
  correction event. Modules treat the state snapshot as the truth and should not keep long-lived counters derived
  from events.
- **Isolated modules.** Modules are Rust types compiled into the binary. Each runs as its own task: a slow or
  crashing module cannot stall the core or the other modules, and a module can be reloaded on its own.
- **Checked twice.** Every action a module takes is checked against a **scope** (`pseudo`, `channel.kick`, `gline`,
  ...): by RustWorld, from the module's config, and by every ircu3 server, from the signed network config.
- **Server-sourced actions.** KICK, TOPIC, MODE, G-lines and jupes are made by RustWorld's server, so a module's
  pseudo-user needs no channel ops.
- **Operation** is through an authenticated HTTP API and a `rustworld ctl` command, besides IRC commands.

## ircu3 and GNUWorld

- **ircu3**: the mesh backend (`backend = "ircu3"`) is built on the `ircu3-service` crates, fetched from the
  [ircu3 repository](https://github.com/MrIron-no/ircu3) and **pinned to a git commit** (`rev` in the workspace
  `Cargo.toml`; currently ircu3 `33ad769`, which speaks mesh protocol 4), so a build does not change when ircu3
  moves on. RustWorld does not modify ircu3. How RustWorld maps onto ircu3 is in
  [docs/ircu3-interface-contract.md](docs/ircu3-interface-contract.md).
- **GNUWorld**: the ported modules keep GNUWorld's commands and replies (see [docs/mod/ccontrol.md](docs/mod/ccontrol.md),
  which also lists where they differ), and `ccontrol-import` copies a GNUWorld ccontrol database. RustWorld is not
  a drop-in replacement: it speaks ircu3's mesh protocol, not P10. New modules are written against the Rust module
  API ([docs/modules.md](docs/modules.md)).

## Building

Cargo fetches the pinned ircu3 commit on the first build. Git dependencies are fetched with your system `git`
(`.cargo/config.toml`), so your usual credentials apply if the ircu3 repository needs them.

To build against a local ircu3 checkout instead, for example while changing both projects at once, add a patch to
a Cargo config that is not committed: `$CARGO_HOME/config.toml`, or `.cargo/config.toml` in a directory above
this repository:

```toml
[patch."https://github.com/MrIron-no/ircu3"]
ircu3-core = { path = "../ircu3/crates/core" }
ircu3-node = { path = "../ircu3/crates/node" }
ircu3-irc = { path = "../ircu3/crates/irc" }
ircu3-service = { path = "../ircu3/crates/service" }
```

To move to a newer ircu3, change the `rev` of all five entries in `Cargo.toml`, run `cargo update -p ircu3-core`,
and run the adapter tests (`cargo test -p rustworld-mesh-ircu3`).

To build a container image, see [docs/deployment.md](docs/deployment.md).

## Status

| Area | State |
|---|---|
| Core, module host, scopes, presence, live-state events | Working. Covered by the test suite (fake mesh) and by `just milestone` on a real ircu3 network |
| ircu3 backend (`crates/mesh-ircu3`) | Working against the pinned ircu3 commit: adapter tests with an in-memory connector, and `just milestone` |
| Fake mesh backend | Working (tests and development only) |
| HTTP API, `rustworld ctl`, logging with IRC sink, database pools, SQL audit log | Working |
| Prometheus metrics (`[metrics]`) | Working: a separate listener serving `GET /metrics` only (optional bearer token), handed over by a hot upgrade; core, module, mod.ccontrol, API, database and logging families, and a metrics API on `Ctx` for modules. Tested with the fake backend, unit and process tests |
| `mod.debug` | Working, tested on a real ircu3 network |
| `mod.ccontrol` | Working, tested on a real ircu3 network (43 of 43 milestone checks). Needs PostgreSQL, and a grant with its scopes and user modes |
| `mod.cloner` | A test module (never for production): loads clones through the core's user pool. Tested in an optional stage of `just milestone`; needs a grant with room for the clones |
| Hot upgrade by process handover | Working (`rustworld ctl upgrade`, `SIGUSR2`): the old process hands its frozen core, ircu3 member and API (and metrics) listener to the new binary and exits; pseudo-users stay and modules keep their state. The member's links redial within ircu3's 2 s reachability window. Rolls back on any failure before the commit. Tested across processes with the fake backend and in-process with ircu3; `just milestone` covers it on a real network |
| Real-network test | `just milestone` runs RustWorld as a service member of an ircu3 network in Docker (see [docs/testing.md](docs/testing.md)) |

## Quick start: link RustWorld to an ircu3 network

RustWorld joins a network as a service member, so linking it takes two sides: the network operator adds it to the
signed network config, and you configure and start it. These steps bring up a stealth `mod.debug`, the smallest
useful setup. [docs/deployment.md](docs/deployment.md) does the same with the container image, and
[docs/operating.md](docs/operating.md#joining-a-real-ircu3-network) covers the details.

**1. Build.** You need a Rust toolchain (`rust-toolchain.toml` selects stable). The build fetches the pinned ircu3
commit; the network must run a build of the same ircu3 commit.

```sh
cargo build --release -p rustworld
```

**2. Make the member's certificate.** Its subject alternative name is the member name. Give a pin to the network
operator: `cert_sha256` (SHA-256 of the certificate) or `key_sha256` (SHA-256 of its public key, the
SubjectPublicKeyInfo DER, which a renewal with the same key keeps). `ircd pin member.crt` prints both; with openssl:

```sh
NAME=uworld.example.net
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj "/CN=$NAME" -addext "subjectAltName=DNS:$NAME" -keyout member.key -out member.crt
openssl x509 -in member.crt -outform der | sha256sum                                     # cert_sha256
openssl x509 -in member.crt -pubkey -noout | openssl pkey -pubin -outform der | sha256sum  # key_sha256
```

**3. Have the network operator add the member.** They add it to the network config, link it to the hubs, give it a
grant, sign the next version with the network admin key (`ircd network sign`) and roll it out. The grant is what the
enabled modules need: once RustWorld is configured (step 4), `rustworld grant --config rustworld.toml` prints it,
with the reason for every value; for a stealth mod.debug alone it is the `[[service]]` below:

```toml
[[member]]
name = "uworld.example.net"         # = [member] name and the certificate's SAN
id = 900                            # = [member] id
role = "service"                    # zero votes, no address
cert_sha256 = "<the pin from step 2>"  # or key_sha256

[[link]]                            # one per hub the member dials
a = "uworld.example.net"
b = "hub1.example.net"

[[service]]
member = "uworld.example.net"
scopes = ["server.notice"]          # all a stealth mod.debug needs
```

Ask them for the network admin **public** key and the mesh address of one or more running members (hubs) to join
from: the seeds. (Or, to start from a copy instead, the signed config file `network.toml`.)

**4. Configure RustWorld.** Copy `examples/` and edit `rustworld.toml`:

- `[member]`: `name` and `id` as in the network config, `cert` and `key` from step 2, `network_admin_key` the admin
  public key, `network_cache` a file in a writable directory, a `[[member.seed]]` with the `address` of each seed, and
  `backend = "ircu3"`. At its first start RustWorld fetches the signed network config from a seed, verifies it against
  `network_admin_key` and keeps it in `network_cache`; later starts read the cache. (To start from a copy instead, set
  `network_config` to the signed file and leave `network_cache` and the seeds out.) Add a `[[member.peer]]` with
  `address` for each other hub the network config lists without one (each seed is dialled as the hub it authenticated
  as).
- `[[module]] debug`: as in the example, `instance`, `kind` and `config` only. mod.debug asks for `server.notice`
  (stealth) itself; the grant must give it. Its settings, `[core]` table included, are in `modules/debug.toml`.
- `[[api.token]]`: the hash of a token of your own (`echo 'a-long-random-token' | target/release/rustworld
  hash-token`).
- `modules/debug.toml`: your account in `permit_user`.

**5. Check and start.**

```sh
target/release/rustworld check-config --config rustworld.toml
target/release/rustworld run --config rustworld.toml
```

At the first start the log shows the network config being fetched from a seed (retried until a seed answers with a
config that lists this member: until the operator's step 3 is rolled out, it waits), then the backend dialing the
hubs, then `mesh linked`. `GET /readyz` answers 200 once the first network
state has arrived:

```sh
curl -i http://127.0.0.1:8095/readyz
RUSTWORLD_TOKEN='a-long-random-token' target/release/rustworld ctl status
```

**6. Talk to it.** From IRC, logged in to an account in `permit_user`:

```
/msg debug@uworld.example.net SERVERS
```

It answers with NOTICEs listing every member, this one included. Anyone else gets no answer.

**No network at hand?** ircu3's `just irc-up` starts a test network in Docker with a service member already granted,
and `just milestone` runs RustWorld against it ([docs/testing.md](docs/testing.md#testing-against-a-real-ircu3-mesh)).
For module development without any network there is an in-process fake mesh
([docs/operating.md](docs/operating.md#the-fake-backend)).

## Development

```sh
just test      # cargo nextest run --workspace
just lint      # clippy, warnings are errors
just fmt       # rustfmt check
just ci        # fmt, lint, test
just db-up     # PostgreSQL for the database tests (see docs/testing.md)
```

## Documentation

| Document | For |
|---|---|
| [docs/modules.md](docs/modules.md) | Writing a module |
| [docs/config.md](docs/config.md) | Every config key, defaults and validation |
| [docs/operating.md](docs/operating.md) | Running, signals, joining an ircu3 network, and the index of the operating documents below |
| [docs/api.md](docs/api.md) | `rustworld ctl` and the HTTP API |
| [docs/audit.md](docs/audit.md) | The audit log and a dedicated audit role |
| [docs/logging.md](docs/logging.md) | Log targets, levels and sinks, including IRC |
| [docs/metrics.md](docs/metrics.md) | The Prometheus listener and every metric family |
| [docs/hot-upgrade.md](docs/hot-upgrade.md) | Replacing the running daemon without the network seeing it |
| [docs/testing.md](docs/testing.md) | The real ircu3 mesh test (`just milestone`) and the database tests |
| [docs/mod/debug.md](docs/mod/debug.md), [docs/mod/s3test.md](docs/mod/s3test.md), [docs/mod/ccontrol.md](docs/mod/ccontrol.md), [docs/mod/cloner.md](docs/mod/cloner.md) | The ported modules: setup, commands, differences from GNUWorld |
| [docs/deployment.md](docs/deployment.md) | Building the container image and running it as a service member |
| [docs/ircu3-interface-contract.md](docs/ircu3-interface-contract.md) | How the ircu3 adapter maps onto `ircu3-service` |

## Repository layout

| Path | Crate | Contents |
|---|---|---|
| `crates/rustworld` | `rustworld` | The binary: `run`, `ctl`, `hash-token`, `check-config`; startup, signals, API wiring, module registry |
| `crates/core` | `rustworld-core` | Config schema and validation, `Module` trait and `Ctx`, module host, event derivation, scopes, presence routing, the core actor, upgrade handover state |
| `crates/mesh` | `rustworld-mesh` | The interface between core and a mesh backend (`Action`, `MeshUpdate`, `MeshCommand`), and the in-process fake backend |
| `crates/mesh-ircu3` | `rustworld-mesh-ircu3` | The ircu3 backend: maps the mesh interface onto `ircu3-service` |
| `crates/api` | `rustworld-api` | HTTP engine: bearer-token auth (argon2), TLS, core routes, module route mounting, the metrics listener |
| `crates/db` | `rustworld-db` | Named PostgreSQL pools, LISTEN/NOTIFY, migrations |
| `crates/log` | `rustworld-log` | Logging: per-target levels, console, file and IRC sinks, live reload |
| `crates/metrics` | `rustworld-metrics` | The Prometheus registry, the core's metric families, the scrape-time view, module families |
| `crates/util` | `rustworld-util` | Helpers shared by modules: time, masks, IP blocks, IRC names, text and command parsing |
| `crates/mod-ccontrol` | `rustworld-mod-ccontrol` | `mod.ccontrol`, the oper service ported from GNUWorld, and the `ccontrol-import` tool |
| `crates/mod-cloner` | `rustworld-mod-cloner` | `mod.cloner`, the clone loader ported from GNUWorld, for load and behaviour tests only |
| `crates/mod-debug` | `rustworld-mod-debug` | `mod.debug`, the diagnostics module ported from GNUWorld |
| `crates/mod-s3test` | `rustworld-mod-s3test` | `mod.s3test`, a test-only module for server-sourced actions |
| `examples/` | | `rustworld.toml` and module config files |
| `deploy/dev/` | | Config template for running the container image as a service member |
| `docs/` | | Documentation |

## How RustWorld is made

RustWorld is designed by people: its architecture, its module model and the behaviour of its services are human
decisions. The code is written with the assistance of AI coding tools, under human direction and review.

## License

GPL-2.0-or-later.
