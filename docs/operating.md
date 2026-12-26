# Operating RustWorld

How to run and join a RustWorld daemon; the rest of operating it is split by topic. For the config keys see
[config.md](config.md).

| Document | Covers |
|---|---|
| [api.md](api.md) | `rustworld ctl` and the HTTP API: authorisation, core and module endpoints, status codes |
| [audit.md](audit.md) | The audit log of operator actions, its PostgreSQL table and a dedicated audit role |
| [logging.md](logging.md) | Log targets, levels and sinks, including the IRC sink and modules' own log channels |
| [metrics.md](metrics.md) | The Prometheus listener, its labels and every metric family |
| [hot-upgrade.md](hot-upgrade.md) | Replacing the running daemon without the network seeing it |
| [testing.md](testing.md) | The real ircu3 mesh test (`just milestone`) and the database tests |
| [mod/debug.md](mod/debug.md) | `mod.debug`, the diagnostics module |
| [mod/s3test.md](mod/s3test.md) | `mod.s3test`, the test module for server-sourced actions |
| [mod/ccontrol.md](mod/ccontrol.md) | `mod.ccontrol`, the oper services: setup, levels, commands, importing from GNUWorld |
| [mod/cloner.md](mod/cloner.md) | `mod.cloner`, a test module that loads clones; never for production |

Writing a module is covered in [modules.md](modules.md).

## Running

```sh
rustworld run --config /etc/rustworld/rustworld.toml
```

Other commands:

| Command | Does |
|---|---|
| `rustworld run --config <file> [--pidfile <path>]` | Runs the daemon in the foreground until a signal, a shutdown request, a hot upgrade or a fatal error. `--pidfile` writes the pid there (atomically) once it serves; every process a [hot upgrade](hot-upgrade.md#hot-upgrade) starts rewrites it |
| `rustworld check-config --config <file>` | Validates the core file, every enabled module file (its `[core]` table included) and `[logging]`; prints the warnings (old `[[module]]` keys, irc sinks a module's own log channels make unneeded, unsafe choices), then `config ok` (exit 0) or the error (exit 1) |
| `rustworld hash-token` | Reads one line (the token) from stdin and prints its argon2 PHC string for `[[api.token]] hash` |
| `rustworld ctl ...` | Controls a running daemon through its HTTP API, see [`rustworld ctl`](api.md#rustworld-ctl) |

Create a token like this (the token stays out of your shell history and the process list when piped):

```sh
openssl rand -base64 32 | tee token.txt | rustworld hash-token
```

Put the printed `$argon2id$...` string into `hash`, and keep `token.txt` for `ctl` or `curl`.

On start the daemon installs its signal handlers first, loads and validates the config, starts logging, starts the
mesh backend, opens the shared database pools (lazily), starts the core with every enabled module (each with its own
database pool and log channels, if it has them), and then serves the API.
`GET /readyz` answers 200 once the mesh is linked and the first state is in; `GET /healthz` answers 200 as long
as the process serves requests. Both need no token.

The daemon exits 0 after a signal, a shutdown request or a committed hot upgrade, and 1 after a fatal error (bad
config, API cannot bind, an upgrade that could not be rolled back). With `--pidfile`, a daemon that stops (not one
upgraded away) writes its exit status (`0` or `1`) to `<pidfile>.status`.

### The fake backend

`backend = "fake"` runs an in-process mesh that links at once, with no ircu3 at all. It is for development and
tests, and refuses to start unless the environment has `RUSTWORLD_ALLOW_FAKE=1`. The example config is set up for
`ircu3`; set `backend = "fake"` in a copy of it, then:

```sh
RUSTWORLD_ALLOW_FAKE=1 rustworld run --config rustworld.toml
```

On the fake mesh the network is empty: nothing talks to your modules, so exercise them through the tests
(`just test`) or by driving the fake from a test with `rustworld_mesh::fake::FakeControl`. For real behavior, join an
ircu3 mesh (below).

## Signals

| Signal | Effect |
|---|---|
| `SIGHUP` | **Rehash**: re-read `rustworld.toml` and every module file, apply `[logging]`, call `reload_config` on each running module and reload the `[[api.token]]` list. A bad config changes nothing and is logged at WARN |
| `SIGTERM`, `SIGINT` | **Graceful shutdown**: the API stops accepting connections (requests in flight finish, at most 5 s), every module gets `Shutdown` and may say goodbye, pseudo-users quit with reason `Terminated`, the mesh backend closes. Exit code 0 |
| `SIGUSR2` | **Hot upgrade**: as `POST /api/core/upgrade`, see [Hot upgrade](hot-upgrade.md#hot-upgrade). Ignored with a WARN while one runs |

`SIGHUP`, the `ctl rehash` request and mod.debug's `REHASH` all do the same rehash, API tokens included.

A rehash does not change `[database.*]`, the API listen address or TLS files, `[member]`, or the sink set of
`[logging]`; a [hot upgrade](hot-upgrade.md#hot-upgrade) (to the same binary, if need be) or a restart applies them. `[upgrade]` is
read again by every upgrade. It does not start modules; see [config.md](config.md#module-any-number).


## Joining a real ircu3 network

RustWorld is a **service member**: a mesh member with `role = "service"`, zero votes, and no client listener. It dials
its hubs; nobody dials it. What it may do is exactly its grant in the **signed network config**. The ircu3 side is
described in ircu3's `docs/operating.md`, section "Service members" (in the ircu3 repository), and how RustWorld maps
onto the `ircu3-service` API is in [ircu3-interface-contract.md](ircu3-interface-contract.md).

**Protocol version.** This build is pinned to ircu3 `1d128923`, which speaks mesh protocols 2 and 3 (ircu3 renumbered
its protocol at `c9a9f0f5`; 2 adds each server's version to its topology report, 3 a joining node's message
positions). It links to networks of protocols 2 and 3 and no longer to a member that speaks only protocol 1: move the
network to ircu3 `16b9b068` or later (the last build that speaks 1 to 3) first, then RustWorld. It cannot link to
builds of the old numbering (3, 4 or 5 before `c9a9f0f5`): a hub of such a network closes the link after the preamble
and RustWorld never becomes ready.

**Rules version.** This build runs rules versions 1 and 2. A network starts on 1 and activates 2 by itself, one-way,
once every server advertises it; service members do not count towards activation, so upgrade RustWorld (and every
other service member) **before** the hubs: a RustWorld on an earlier pin halts (`unsupported rules version 2`) when the
network activates 2, and so does one held at `max_rules_version = 1`. To keep the network on rules 1, set
`max_rules_version = 1` on a server, not on RustWorld. Rules 2 adds the scopes `channel.ts`, which no module
uses yet, and `user.tls.fingerprint` (ccontrol's WHOIS shows TLS certificate fingerprints with it), and lets a `user.opmode` grant list no `oper_classes`; put the new
scopes in the signed config only once every member runs a build that knows them.

What the network operator must add to the signed network config:

```toml
[[member]]
name = "uworld.undernet.org"      # = [member] name; the SAN of RustWorld's certificate
id = 900                          # = [member] id
role = "service"                  # votes 0; no address, no client_address
cert_sha256 = "<64 hex digits>"   # pin of RustWorld's certificate (or key_sha256: of its public key)

[[link]]                          # to hubs only
a = "uworld.undernet.org"
b = "hub1.undernet.org"

[[service]]                       # exactly one per service member: print it with `rustworld grant`
                                  # (see "The grant" below)
member = "uworld.undernet.org"
scopes = ["server.notice"]
```

Then re-sign the config with the network admin key (`ircd network sign`) and roll it out. The member **needs a
`[[service]]` grant**: without one its pseudo-users are ordinary users and its server-sourced actions are refused.
Narrowing a grant later takes effect from that config on; pseudo-users that no longer fit stay.

On the RustWorld side:

1. Create a certificate and key for the member name (a SAN equal to `[member] name`) and give the network operator a
   pin of it: `cert_sha256` (SHA-256 of the certificate) or `key_sha256` (SHA-256 of its public key, the
   SubjectPublicKeyInfo DER; a renewal with the same key keeps it). `ircd pin <cert.pem>` prints both.
2. Choose where the network config comes from (see [config.md](config.md#member-required)):
   - **From a seed** (recommended): set `network_admin_key` (the admin **public** key, 64 hex digits),
     `network_cache` (a file in an existing, writable directory) and a `[[member.seed]]` with the mesh `address` of each running
     member to fetch from. Nothing is copied to the host: at its first start RustWorld fetches the signed config from a
     seed, verifies it against `network_admin_key` (it must list this member as a service with its id and
     certificate, and the seed's certificate must be pinned in it) and writes it to `network_cache`, retrying until a
     seed answers with such a config. Later starts, and the new process of a hot upgrade, read the cache and contact
     no seed; while it runs, RustWorld keeps the cache at the config the network applies. Delete the cache to fetch afresh (for example after the admin key
     changed).
   - **From a copy**: copy the signed network config to the host and set `network_config` to it, and
     `network_admin_key` (without it no signed config ever applies).
3. Set the rest of `[member]`: `name`, `id`, `cert`, `key`, `backend = "ircu3"`.
4. If the network config gives a hub no address, add a `[[member.peer]]` for it (each seed is dialled as the hub it
   authenticated as).
5. Add a `[[module]]` entry (`instance`, `kind`, `config`) for each module to run, and set up its own file, database
   and log channels included ([config.md](config.md#module-any-number)). Each module asks for the scopes it needs
   ([config.md](config.md#module-files) lists them per module): the grant must give them. `rustworld grant` prints the
   grant they need for the network operator. RustWorld logs a WARN at start for scopes the grant lacks, and ircu3
   refuses actions that are outside it.
6. `rustworld check-config`, then `rustworld run`.

Upgrade services **before** the hubs when ircu3 releases a new rules version: a service never holds activation back,
and halts on a rules version it does not support. To hold the network back, set `max_rules_version` on a server:
on RustWorld it only makes RustWorld halt when the network moves on. Set `allow_unreleased_rules` only on test
networks.

`GET /readyz` is `503` until the mesh is linked and the first state has arrived.

### The grant: `rustworld grant`

Each module states in its manifest what it needs from the network: its scopes and why, its pseudo-user's nick and
user modes, a temporary user's nicks, operator classes, a registration check. `rustworld grant` loads the config as
`check-config` does (every enabled module and its file; a config error exits 1) and prints the `[[service]]` grant
for all the enabled modules together, ready to paste into the network config, with a comment on every value saying
which module needs it and why. `--json` prints the same as JSON (the values, the reasons under `why`, and the
warnings).

```sh
rustworld grant --config /etc/rustworld/rustworld.toml
```

How the modules combine (one `[[service]]` per member, whatever the number of modules):

- `scopes`: the union of every enabled module's scopes (an old `scopes` key of a `[[module]]` entry still limits its
  module's), sorted.
- `nicks`: every pseudo-user's nick (`nick` of a module with a pseudo-user), every temporary user's nick (mod.ccontrol's
  `announce_nick`), and the globs of modules that introduce further pseudo-users (`"*"`: any nick).
- `max_pseudo_users`: the sum: one per module with a pseudo-user, one per module with a temporary user, and the
  further pseudo-users a module declares. At least 1, the lowest ircu3 takes.
- `umodes`: the union of the letters of every pseudo-user's user modes (a temporary user carries `+ik`), in ircu3's
  order. A letter ircu3 cannot grant (only `oiwdkgRxIc`; `+z` never) is left out, with a warning on stderr: ircu3
  refuses to introduce a pseudo-user carrying it. `o` shows a pseudo-user as an IRC operator and gives it no
  privilege.
- `oper_classes`: only when a module needs `user.opmode`: the classes it names, the first the grant's default.
- `[[registration.check]]`: one per module that answers registration checks (it needs `query.answer`), named
  `rustworld-<instance>`, asking this member.

For the example config with mod.ccontrol enabled (mod.debug in stealth, mod.ccontrol with its example file):

<!-- rustworld grant: debug+ccontrol -->
```toml
# RustWorld service member uworld.undernet.org (id 900): the grant its enabled modules need.
# Generated by `rustworld grant`; add it to the network config and sign the next version.
[[service]]
member = "uworld.undernet.org"
scopes = [
    "account.lookup",        # ccontrol: ADDUSER of an account nobody is logged in to: its ID from the policy backend
    "broadcast",             # ccontrol: ANNOUNCE's notice to every user
    "channel.burst",         # ccontrol: its pseudo-user burst-joins its channels opped, with +isn
    "channel.clearmode",     # ccontrol: CLEARCHAN and REOP
    "channel.invite",        # ccontrol: INVITE
    "channel.kick",          # ccontrol: KICK and CLEARCHAN -d
    "channel.mode",          # ccontrol: MODE, OP, DEOP, MODERATE, UNMODERATE and opping IRC operators in the oper channels
    "channel.opmode",        # ccontrol: REOP
    "channel.topic",         # ccontrol: TOPIC by the server
    "gline",                 # ccontrol: GLINE, FORCEGLINE, REMGLINE, channel G-lines and the connection limits' automatic G-lines
    "jupe",                  # ccontrol: JUPE and UNJUPE
    "pseudo",                # ccontrol: its pseudo-user and ANNOUNCE's temporary user
    "query.answer",          # ccontrol: answers the registration checks (connection limits)
    "query.xquery",          # ccontrol: ADDUSER of an account nobody is logged in to: its ID from the channel service (XQUERY ISUSER)
    "server.notice",         # debug: replies sent by the server; ccontrol: SAY -s and DO -s, sent by the server
    "user.opmode",           # ccontrol: remote oper (auto_op)
    "user.tls.fingerprint",  # ccontrol: WHOIS shows TLS certificate fingerprints (optional: without it WHOIS leaves them out)
]
nicks = [
    "A",                     # ccontrol: its temporary user (ANNOUNCE speaks as it)
    "UWorld",                # ccontrol: its pseudo-user
]
max_pseudo_users = 2         # ccontrol: 1 pseudo-user + 1 temporary user
umodes = "oiwdk"             # ccontrol: +iodkw on its pseudo-user, +ik on its temporary user
oper_classes = [
    "oper",                  # ccontrol: auto_op; [oper_classes] names none, so every oper gets this default class
]

[[registration.check]]       # ccontrol: connection limits; fails open
name = "rustworld-ccontrol"
server = "uworld.undernet.org"
kind = "dronecheck"
hold = "soft"
timeout_ms = 5000
on_unreachable = "accept"
```

The page of each module ([mod.debug](mod/debug.md#network-grant), [mod.s3test](mod/s3test.md#network-grant),
[mod.ccontrol](mod/ccontrol.md#network-grant)) shows its block alone and explains every value. Run the command again
whenever you enable a module or change a module's nick, user modes or `[oper_classes]`, and update the grant with the
next signed config version.
