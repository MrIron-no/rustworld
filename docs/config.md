# Configuration reference

RustWorld reads one core file, `rustworld.toml`, and one file per enabled module instance. `examples/rustworld.toml`
and `examples/modules/` are working starting points.

What goes where:

- `rustworld.toml` holds what is the daemon's own (who it is on the mesh, logging, shared database pools, the API,
  metrics, upgrades) and, per module instance, a `[[module]]` entry saying which module runs: `instance`, `kind`,
  `config`, `enabled`.
- A module's own file holds everything about that instance: the module's settings, and in its reserved
  [`[core]` table](#the-core-table-of-a-module-file) what the core handles for it (inbox, its database, the level and
  rate of its log channels).
- What a module needs from the core (scopes, core control, nicks for a temporary pseudo-user, log channels) it declares
  itself, in its manifest ([modules.md](modules.md#manifest)). A module someone runs is trusted with what it declares;
  the network's signed grant, which every ircu3 server enforces, decides what its actions may do. The daemon warns at
  start about scopes the grant lacks.

Check a configuration without starting the daemon:

```sh
rustworld check-config --config rustworld.toml
```

It loads the core file, every **enabled** module's file (its [`[core]` table](#the-core-table-of-a-module-file) and the
module's own keys, by building the module from it) and `[logging]`, prints any warnings, then `config ok` or the first
error, and exits 0 or 1. Nothing is connected or started.

General rules:

- **Unknown keys are errors** in the core file (every table), in `[logging]`, in the `[core]` table of every module
  file, and in the module files of `mod.debug`, `mod.s3test` and `mod.ccontrol`. The error names the line and column, never the offending text, since that could be a secret.
- **A value of the wrong type** is an error that names the key and the type expected, never the value: a database URL
  put in `max_connections` reads `database.main.max_connections: invalid type: a string, expected u32`. The same
  holds for an unknown choice (``unknown variant, expected `read` or `write` ``), in the core file and in module files.
- Relative paths: module `config` paths resolve against the directory of `rustworld.toml`. The `[member]` paths
  (`cert`, `key`, `network_config`, `network_cache`) are also resolved against that directory by the ircu3 backend. `[api]` TLS paths
  are used as written (relative to the working directory), so use absolute paths for them; `[upgrade] binary` must be
  absolute.
- `SIGHUP` / `REHASH` re-read the files; what applies live is listed per section below.

## `rustworld.toml`

Sections: `[member]`, `[logging]`, `[database.<name>]`, `[api]`, `[upgrade]`, `[[module]]`.

### `[member]` (required)

Who RustWorld is on the mesh, and where it gets the signed network config. That comes one of two ways:

- **Joining from a seed** (recommended): leave `network_config` out and set `network_admin_key`, `network_cache` and
  one or more `[[member.seed]]`. At its first start RustWorld fetches the signed network config from a seed (a running
  member of the network), adopts it only if it is signed under `network_admin_key`, lists this member as
  `role = "service"` with this `id` and certificate, and the seed's certificate is pinned in it; then it writes it to
  `network_cache`. Until a seed answers with such a config it retries (1 s, doubling to 30 s), logging each seed's
  reason at WARN; `SIGTERM` / `SIGINT` stop it meanwhile. Later starts read the cache and contact no seed, so a restart
  works while the seeds are down. While it runs, RustWorld rewrites the cache whenever the network applies a newer
  config that still lists it, so the next start pins the members of the config it runs then.
- **A copied network config**: set `network_config` to the signed `network.toml` the network operator hands out. Then
  `network_cache` and `[[member.seed]]` are refused (set one or the other).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | required | Member name. Must match a `role = "service"` member of the signed network config, and the SAN of the certificate |
| `id` | integer (u32) | required | Server id. Must match the network config |
| `cert` | path | required | TLS certificate (PEM) for the mesh |
| `key` | path | required | Private key of `cert` |
| `network_config` | path | unset | A copy of the signed network config (the initial one; later versions arrive over the mesh). Unset: the member joins from a seed |
| `network_cache` | path | required without `network_config` | Where the network config fetched from a seed is kept (JSON, written owner-only). RustWorld writes it, so its directory must exist and be writable: in the container, under `/var/lib/rustworld`. The daemon checks that at start, before it contacts a seed, and `check-config` checks it too: a missing or read-only directory is fatal at start, even when the cache already exists (the daemon rewrites it as the network config changes). A fresh start removes the `.rustworld-service-*.toml` files a killed daemon left there; those of another daemon sharing the directory are locked by it and kept |
| `[[member.seed]]` | array of tables | none | Without `network_config`: running members to fetch the signed network config from. At least one while `network_cache` does not exist; once it does, they may be left out |
| `backend` | `"ircu3"` or `"fake"` | `"ircu3"` | Mesh backend. `"fake"` is for tests and development and refuses to start unless the environment has `RUSTWORLD_ALLOW_FAKE=1` |
| `allow_unreleased_rules` | bool | `false` | `true` only on test networks that run an unreleased ircu3 rules version |
| `network_admin_key` | string, 64 hex digits | unset | The network admin **public** key the signed network configs must carry. Required without `network_config` (the config fetched from a seed is verified against it). With `network_config` it is still **required to become a service member**: without it no signed config ever applies |
| `max_rules_version` | integer (u16) | unset | Highest rules version to run. Unset means the highest ircu3 can run (unreleased ones only with `allow_unreleased_rules`) |
| `[[member.peer]]` | array of tables | none | Dial addresses for hubs the network config gives no address |
| `channel_service` | string | unset | The P10 server name of the network's channel service (GNUWorld with mod.cservice), e.g. `"channels.undernet.org"`. A module's account ID lookup ([`ctx.account_id`](modules.md#account-ids), mod.ccontrol's ADDUSER) asks it `XQUERY ISUSER +<account>` when the policy backend cannot answer. Unset: it is not asked. 1 to 63 letters, digits, `.`, `-` and `_`. Read at start |

With `backend = "fake"` the keys `cert` and `key` must still be present (they are required by the schema), and one of
the two ways above set, but nothing is read.

`[[member.seed]]`:

| Key | Type | Meaning |
|---|---|---|
| `address` | string | The seed's mesh address, `host:port` (an ircd's mesh listener) |
| `name` | string, optional | The member the seed must authenticate as. Unset: any member whose pin in the fetched config its certificate matches |

Every seed that verified becomes a dial address for the member it authenticated as, unless a `[[member.peer]]` names
that member.

`[[member.peer]]`:

| Key | Type | Meaning |
|---|---|---|
| `name` | string | The hub's member name in the network config |
| `address` | string | Its mesh address, `host:port` |

A service member dials its hubs and nobody dials it, so every hub the network config lists without an address needs
a `[[member.peer]]` (or a seed that names it). It dials only the hubs the network config links it to (`[[link]]`
between the hub and this member): with no such link it dials nobody. A member with no hub link for 30 s warns on
`rustworld::mesh` (`no hub link for <n> s; dialling hub1 at …`, or `… and no hub to dial`), and again every 5 minutes
while it still has none; why a dial fails (TLS pin, address, firewall) is logged by `ircu3_service` at debug.

Validation: the core file checks the schema and that exactly one of the two ways is set, with its keys (the error
names the key, such as `member.network_cache`). `check-config` also checks the form of `network_admin_key` and of
the seed addresses as ircu3 does, without contacting a seed, checks that the network cache's directory exists and is
writable (with a probe file it removes again), and says when the network cache does not exist yet (it is fetched at
start). `network_admin_key` (with `network_config`), `max_rules_version`, the network cache's
signatures, the member's role and id, and the certificate are validated by ircu3 when the backend starts
(`backend = "ircu3"`); a problem makes startup fail with a message naming the key or file. Mesh links use TLS 1.3 against the certificate pins of the network config.

### `[logging]` (optional)

The whole table is optional. Without it: level `info`, one console sink in text format. Validation happens in
`check-config` and at start.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `default` | level | `"info"` | Level for every target not listed in `targets` |
| `targets` | table `target = level` | empty | Per-target levels. A level for a target applies to everything below it (`"rustworld::mesh"`, `"module::debug"`) |
| `[[logging.sink]]` | array of tables | one console sink | Where records go |

Levels: `off`, `error`, `warn`, `info`, `debug`, `trace`.

Targets form a hierarchy with `::`: `rustworld::<area>` for the core (`core`, `mesh`, `api`, `host`, `db`, `log`,
...), `module::<instance>` for modules, `module::<instance>::sql` for their queries.

`[[logging.sink]]`:

| Key | Sinks | Type | Default | Meaning |
|---|---|---|---|---|
| `kind` | all | `"console"`, `"file"`, `"irc"` | required | Sink type |
| `level` | all | level | no cap; `"info"` for irc | Cap for this sink: nothing more verbose passes |
| `format` | console, file | `"text"`, `"json"` | `"text"` | Output format |
| `path` | file | path | required for file | Log file; rotated files get a date suffix |
| `rotation` | file | `"daily"`, `"hourly"`, `"never"` | `"daily"` | File rotation |
| `channel` | irc | string | required for irc | Channel to post to |
| `via` | irc | string | required for irc | Module instance whose pseudo-user posts; it should be on `channel`. While the instance has no pseudo-user (a stealth module, or its pseudo-user is off the network) the lines are server notices, which need `server.notice` in the grant ([logging.md](logging.md#irc-sink)) |
| `targets` | irc | array of strings | empty = everything | Target prefixes forwarded. A prefix matches at `::` boundaries only (`"module"` matches `module::debug`, not `modules`) |
| `exclude` | irc | array of strings | empty | Target prefixes never forwarded, matched like `targets`. An excluded target is dropped even when a `targets` prefix matches it |
| `rate` | irc | `{ lines, per_secs, burst }` | `{ lines = 5, per_secs = 2, burst = 10 }` | Token-bucket limit |

Validation:

- Any number of `irc` sinks, but no two with the same `channel` and `via`.
- Every level string must be valid.
- An `irc` sink's `lines`, `per_secs` and `burst` must each be at least 1, and `lines` at most `per_secs * 1000`
  (1000 lines per second).
- A `file` sink needs `path`; an `irc` sink needs `channel` and `via`.
- `rustworld::log` and everything below it is never forwarded to an irc sink, so a sink cannot log about itself.

Each irc sink has its own queue, rate limit and drop count. To split a log over two channels, give each sink its own
`targets` and `exclude`:

```toml
[[logging.sink]]
kind = "irc"
channel = "#ops"
via = "debug"
targets = ["rustworld", "module"]
exclude = ["module::debug"]

[[logging.sink]]
kind = "irc"
channel = "#debug-log"
via = "debug"
targets = ["module::debug"]
```

These are for channels the operator defines. A module that names its own log channels (mod.ccontrol's `msgchan` and
`limitschan`) posts them itself and needs no sink here ([logging.md](logging.md#module-log-channels)). An irc sink with
the same `channel` and `via` as one of those still works (it posts the channel instead of the module's own log
channel, never both), and is warned about at start and by `check-config`: remove it.

A rehash changes levels and, for each irc sink, `targets`, `exclude`, `level` and `rate`, live; sinks are matched by
position. It cannot add, remove or change sinks (count, kind, format, path, rotation, channel or `via`): that logs a
WARN and needs a restart. Runtime levels set with `ctl log set` or `LOGLEVEL` are dropped by the next rehash. See
[logging.md](logging.md#logging) for the irc sinks.

### `[database.<name>]` (optional, any number)

Named, shared PostgreSQL pools: the one `[audit]` names, and any that several users deliberately share. A module uses
one by naming it in its own file (`database = "<name>"` in its [`[core]` table](#the-core-table-of-a-module-file)); a
module's own database goes in its file, not here.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `url` | string | required | `postgres://user:password@host/db`. Never shown by `DBSTATUS` |
| `max_connections` | integer | `8` | Pool maximum |
| `min_connections` | integer | `1` | Pool minimum |
| `connect_timeout_secs` | integer | `5` | Connect timeout, also for `LISTEN` reconnects |

Pools are created lazily and a database that is down never prevents startup: it is reported unhealthy and retried.
Pools are checked every 30 s. `[database.*]` is read at start; changing it needs a restart (a module's own pool, in its
file, changes on a reload of the module).

### `[audit]` (optional)

Where the shared audit log is stored (see [modules.md](modules.md#audit-log) and
[audit.md](audit.md#audit-log)).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `database` | string | required | Name of a `[database.<name>]` pool; any other name is a config error (`audit.database: names no [database.*] pool (the value is not shown)`). A pool that some module also uses (its `[core] database`, or an old `databases` list) is allowed but logs a WARN: use a dedicated pool ([audit.md](audit.md#a-dedicated-audit-role)) |

```toml
[audit]
database = "audit"
```

At start the daemon creates the table `rustworld_audit.audit` (in its own schema `rustworld_audit`) with migrations
compiled into the binary. While the database cannot be reached the migration is retried (every 0.5 s, doubling up to
30 s), records wait in memory and `GET /api/core/audit` answers 503 `audit log not ready`. If the migration fails for
good (an applied audit migration was changed or is missing, or the database rejects it) the daemon logs an ERROR and
keeps running; audit records are then only logged until the next restart, and the audit read answers 503
`audit log disabled`. Without `[audit]` records are only logged, and `GET /api/core/audit` answers 503
`audit log not configured`. The section is read at start only: adding, removing or changing it (including the pool it
names) needs a restart; `rehash` does not apply it.

### `[api]` (optional)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `bind` | string | `"127.0.0.1:8095"` | Listen address |
| `tls_cert` | path | `""` | PEM certificate chain. Empty with `tls_key` empty means plain HTTP |
| `tls_key` | path | `""` | PEM private key |
| `[[api.token]]` | array of tables | none | Bearer tokens |

**TLS pairing.** `tls_cert` and `tls_key` must be **both set or both empty**; one without the other is a config
error (`api: tls_cert and tls_key must both be set or both be empty`). With both set the API serves HTTPS (HTTP/2 and
HTTP/1.1) and the files are loaded at start; a bad file stops startup naming the file. Without TLS the API serves
plain HTTP, and the daemon logs a WARN when `bind` is not a loopback address, because bearer tokens would travel in
the clear. The TLS files are read at start only.

**TLS versions.** The API accepts TLS 1.3 only, like the mesh links; a TLS 1.2 client fails the handshake.

**HTTPS connections.** Over TLS the API keeps at most 256 connections open, and 32 from one address (one more is
closed at once). The TLS handshake must finish within 10 s and the first request follow within 10 s. A connection that
makes no progress for 30 s (no request starting or ending, no part of a response taken), while no request is being
handled, is asked to close and dropped 5 s later. An HTTP/2 connection has at most 32 streams open. On shutdown the
API stops accepting and gives requests in flight 5 s.

`[[api.token]]`:

| Key | Type | Meaning |
|---|---|---|
| `name` | string | Label, used in logs |
| `hash` | string | argon2 PHC string of the token. Make it with `rustworld hash-token` |
| `modules` | array of strings | Instance names the token may reach, `"*"` for every module, and `"core"` for `/api/core`. `"*"` **never** covers `core`; list `"core"` explicitly |
| `access` | `"read"` or `"write"` | `read` allows `GET` and `HEAD` only; `write` allows every method |

A hash that is not a valid argon2 PHC string is logged at WARN and the token can never match (the example file ships
such a placeholder on purpose). The token list is reloaded by every rehash (`SIGHUP`, `ctl rehash` and `REHASH`)
once the re-read config is applied; a config that does not load or a bad `[logging]` changes nothing, tokens
included.

### `[metrics]` (optional)

The Prometheus metrics listener ([metrics.md](metrics.md#metrics)). Without the section no metrics are served.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `bind` | string | required | Listen address, `host:port` (e.g. `"127.0.0.1:9095"`). Plain HTTP serving `GET /metrics` only: none of the admin API is reachable on it |
| `token_hash` | string | none | argon2 PHC string of a bearer token (make it with `rustworld hash-token`). Set: every scrape needs `Authorization: Bearer <token>` and gets 401 without it. Unset: anyone who reaches the address may scrape |

`bind` must not be empty and must differ from `[api] bind`; an empty `token_hash` is an error (leave the key out for
no token). A `bind` that is not a loopback address without a `token_hash` is warned about at start and by
`check-config`. `token_hash` is reloaded by every rehash, like the API tokens; `bind` changes with a restart or a hot
upgrade (the new process binds the new address, see [metrics.md](metrics.md#metrics)).

### `[upgrade]` (optional)

Hot upgrade by process handover ([hot-upgrade.md](hot-upgrade.md#hot-upgrade)).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `binary` | absolute path | the running binary | The binary an upgrade starts. Unset: the daemon's own `argv[0]`, made absolute at start (a bare name found on `PATH` becomes the running executable's path). Symlinks are resolved and the resolved path is started. It must be a file owned by root or the daemon's user and not writable by group or others, and so must every directory on its path (a group- or world-writable one only if root owns it and it is sticky, such as `/tmp`); an upgrade refuses it otherwise. It must `exec` the daemon directly, not start it as a child |
| `max_freeze_ms` | integer | `500` | Longest from freezing the core until the new process is ready, the core's and the mesh member's freeze included, in milliseconds (1 to 10000). An upgrade that takes longer is rolled back (a mesh member that does not freeze within it stops the daemon). Keep it well under ircu3's reachability timeout (2 s): the member's links are down from the freeze until the new process has redialled; above 2000 is warned about at start and by `check-config` |
| `socket` | path | none | No longer used and ignored, with a warning at start and from `check-config`; accepted so that older configs still load. Remove it |

Every upgrade reads `[upgrade]` from the config file again, so a changed `binary` or `max_freeze_ms` needs no rehash.
Since `rustworld.toml` names a binary the daemon executes, a `rustworld.toml` that is writable by group or others, or
owned by someone other than root or the daemon's user, is warned about at start and by `check-config`. So is the file
of every enabled module. A file that holds a database `url` (`rustworld.toml` with a `[database.*]` pool, a module
file with `[core.database]`) is also warned about when others can read it (`chmod o-r`; group read, such as
`root:rustworld` mode 640, is fine). These are warnings: the files still load.

### `[[module]]` (any number)

One entry per module instance: which module runs. Everything else about the instance is in its own file.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `instance` | string | required | Unique name. API prefix `/api/<instance>`, log target `module::<instance>`, and the name of the module's own database pool |
| `kind` | string | required | Factory name compiled into the binary (`debug`, `s3test`, `cloner`, `ccontrol`, `dronescan`) |
| `config` | path | required | The instance's own file, relative to `rustworld.toml`'s directory unless absolute |
| `enabled` | bool | `true` | A disabled entry is not loaded and its file is not read by `check-config`. `ctl load` can load a configured instance |

Validation:

- `instance` must match `^[a-z][a-z0-9_-]{0,31}$` and be unique. The name `core` is reserved for the API.
- Stealth names (see the module files) must be claimed by exactly one instance. They are compared with rfc1459
  casefolding, so `Debug` and `debug`, or `a[b` and `a{b`, collide.
- A module with `presence = "pseudo"` whose manifest lacks the `pseudo` scope is not loaded.

#### Old keys

Older configs set more in `[[module]]`. These keys still load, each with a warning at start and from `check-config`
naming where the setting lives now, and keep their effect while present:

| Old key | Now | Effect while present |
|---|---|---|
| `scopes` | The module's manifest | Limits the module to the scopes listed (an unknown name is ignored with a WARN; a scope it needs that is left out is logged at WARN at load) |
| `inbox` | `inbox` in the `[core]` table of the module's file | The inbox capacity, unless the module's file sets one (`1..=1_000_000`) |
| `databases` | `[core.database]` (a pool of its own) or `[core] database = "<name>"` (a shared pool) in the module's file | The module may use the `[database.*]` pools listed (each must exist) |
| `control` | The module's manifest | `true` grants core control |
| `temp_nicks` | The module's manifest | These nick globs are allowed too (each non-empty, without whitespace) |

A `[database.<name>]` pool that only one module's old `databases` list names keeps working the same way.

#### Rehash, reload and upgrade

A rehash applies the logging section and calls `reload_config` on every running module with its re-read file (without
its `[core]` table). It does **not** start modules: an enabled instance that is not running (for example one that
failed) stays down until `ctl load <instance>`, and a running instance that was disabled or removed is left as it is.

What needs what:

| Change | Applied by |
|---|---|
| `[logging]` levels, irc sink `targets`, `exclude`, `level`, `rate` | Rehash |
| A module's own settings | Rehash, if the module applies them live (`reload_config`); otherwise a reload of the instance |
| `[[module]]` `kind`, `config`; the `[core]` table of a module's file (inbox, database, log channel level and rate); old `[[module]]` keys | A reload of the instance (`ctl reload <instance>`: unload, then load). A rehash that finds them changed for a running instance logs a WARN saying so |
| A module's own database URL or pool settings (`[core.database]`) | A reload of the instance: the pool named after it is replaced on load when its settings changed, and kept when they did not |
| `[database.*]`, `[audit]`, the set of irc sinks, `[api] bind`, `[metrics] bind` | A restart, or a hot upgrade (which reads every file again) |

A hot upgrade starts the new process from the files as they are then: it reads `rustworld.toml` and every module file
again, opens the shared pools and, as each module loads, its own pool and log channels.

## The `[core]` table of a module file

A module's file may hold one reserved table, `[core]`, with the settings the core handles for that instance. The core
takes it out before the module sees the file, so every module has the same shape and its own keys stay its own. Every
key is optional.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `inbox` | integer | `1024` | Bounded inbox capacity, `1..=1_000_000`. When full, events are dropped and the module resyncs |
| `database` | string or table | unset | The module's database. A **table** (`[core.database]`, with the keys of [`[database.<name>]`](#databasename-optional-any-number): `url`, `max_connections`, `min_connections`, `connect_timeout_secs`) is a pool of the module's own, named after the instance (in `DBSTATUS` and the metrics). A **string** names a shared `[database.<name>]` pool of `rustworld.toml` |
| `log.level` | string | `"info"` | `[core.log]`: no record more verbose than this is posted to the module's log channels |
| `log.rate` | table | `{ lines = 5, per_secs = 2, burst = 10 }` | `[core.log]`: the token-bucket limit of each of the module's log channels, with the limits of an irc sink's `rate` |
| `log.channel."<channel>"` | table | unset | `[core.log.channel."<channel>"]`: `level` and/or `rate` for one of the module's log channels instead of the table's; an unset key falls back to `log.level` or `log.rate`. The channel is one the module declares as a log channel, matched case-insensitively (RFC 1459, as channel names are) |

```toml
# modules/ccontrol.toml (end of file)
[core]
inbox = 1024

[core.database]
url = "postgres://rustworld@localhost/ccontrol"
max_connections = 4

[core.log]
level = "info"
rate = { lines = 5, per_secs = 2, burst = 10 }

# One channel's own rate, another's own level; unset keys are the table's.
[core.log.channel."#excessfood"]
rate = { lines = 20, per_secs = 2, burst = 40 }

[core.log.channel."#ddd.console"]
level = "warn"
```

Validation, each error naming the module's file and the key (`core.database`, `core.inbox`, ...): unknown keys are
errors; a string `database` must name a `[database.*]` pool; a module's own pool must not share its instance's name
with a `[database.*]` pool (remove one of them, or name the shared one); `log.level` and `log.rate` follow the rules of
an irc sink, and so do the `level` and `rate` of each `[core.log.channel."<channel>"]` (an error names the channel's
key, as `core.log.channel."#excessfood".rate`), which takes no other key; two overrides of the same channel in
different case are an error. An override naming a channel the module does not declare as a log channel does nothing: it
is warned about when the module loads and by `check-config`, not refused, since a module's channels come from its own
config and may change. Like the rest of `[core]`, the overrides apply when the module is reloaded, not on rehash. A database URL is never echoed in an error, nor is a value that names no pool (it may be a URL put
where a pool name goes). A module file with `[core.database]` holds a URL: one that others can read is warned
about (see [`[upgrade]`](#upgrade-optional)).

A module's own pool is created lazily when the module loads, like any pool (a database that is down never prevents
it), health-checked every 30 s and shown by `DBSTATUS` and the metrics under the instance name. It stays open while the
daemon runs; a reload with changed pool settings replaces it.

## Module files

Each module parses its own file. These are the modules in the repository.

### `modules/debug.toml` (`kind = "debug"`)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `presence` | `"stealth"` or `"pseudo"` | `"stealth"` | How the module appears |
| `stealth_names` | array of strings | `["debug"]` | Names reachable as `name@<member>` (stealth only) |
| `nick` | string | none | Nickname. **Required** when `presence = "pseudo"`: 1 to 15 characters, a letter or one of ``[]\`^{}\|_`` first, then also digits and `-` |
| `ident` | string | the nick | Ident of the pseudo-user: 1 to 10 printable ASCII characters other than `@` and `!`, not starting with `:`. A nick longer than 10 characters needs an explicit `ident` |
| `host` | string | `"uworld.undernet.org"` | Hostname of the pseudo-user: 1 to 63 printable ASCII characters other than `@` and `!`, not starting with `:`. The default is deployment specific: set your own |
| `realname` | string | `"RustWorld debug"` | Real name of the pseudo-user |
| `umodes` | string | `"+ik"` | User modes of the pseudo-user. Empty or `+` followed by letters from `i k d w g I o` |
| `channels` | array of strings | `[]` | Channels the pseudo-user joins. The **first** one receives "Network config changed to version N" notices |
| `permit_user` | array of strings | `[]` | Accounts allowed to give commands, compared ASCII case-insensitively. Empty means nobody |
| `migrations` | any | unset | Reserved, unused |

The pseudo-only keys (`nick`, `ident`, `host`, `realname`, `umodes`, `channels`) are ignored in stealth mode. The
module asks for `server.notice`, and `pseudo` too with a pseudo presence; it declares core control (for `STATUS`,
`REHASH`, `SHUTDOWN`, `LOGLEVEL <target> <level>` and `DBSTATUS`), so every account in `permit_user` can stop the
daemon. Only `permit_user` changes on `reload-config`; the rest needs `reload`.

### `modules/s3test.toml` (`kind = "s3test"`)

**Test and development only. Never enable it on a production network.**

| Key | Type | Default | Meaning |
|---|---|---|---|
| `presence` | `"stealth"` | `"stealth"` | Stealth only. Any other value is an error |
| `stealth_names` | array of strings | `["s3test"]` | Names reachable as `name@<member>` |
| `permit_user` | array of strings | `[]` | Accounts allowed to give commands, compared ASCII case-insensitively |

The module asks for `server.notice`, `channel.mode`, `channel.opmode`, `channel.clearmode`, `wallops` and `broadcast`.
A scope the network's grant lacks is warned about at start, and the network refuses the command's action.

### `modules/ccontrol.toml` (`kind = "ccontrol"`)

Oper services, ported from GNUWorld's `mod.ccontrol`. Unknown keys are errors. Durations are strings such as
`"90"` (seconds), `"5m"` or `"1h30m"` and must be longer than zero. GNUWorld's `url_install_identd` is not
accepted: it only went into G-lines of unidented clients, which are reported here and never G-lined.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `nick` | string | none | **Required.** Nick of the pseudo-user |
| `ident` | string | none | **Required.** Ident of the pseudo-user |
| `host` | string | none | **Required.** Hostname of the pseudo-user |
| `realname` | string | none | **Required.** Real name of the pseudo-user; non-empty, no control characters |
| `umodes` | string | `"+iodkw"` | User modes of the pseudo-user, GNUWorld's: invisible, shown as an IRC operator, deaf (it does not receive channel messages), network service and wallops. The network's `[[service]]` grant must allow them (`umodes = "oiwdk"`) |
| `channels` | array of strings | `[]` | Oper channels the pseudo-user joins |
| `oper_channel_modes` | string | `"+isn"` | Modes the pseudo-user burst-joins the oper channels with, opped (GNUWorld's `operchanmodes`): `+` and channel flags, no key or limit. Needs `channel.burst` in the grant; without it the channels are joined plainly |
| `msgchan` | string | none | **Required.** The log channel; must be one of `channels`. The module posts its log records (`module::<instance>` and below, except the limits reports) there itself, through its pseudo-user |
| `limitschan` | string | `""` | Channel for the connection-limit refusal reports (log target `module::<instance>::limits`); must be one of `channels`. The module posts them there itself. Empty turns them off. The excesses reported after connect go to the msgchan |
| `database` | string | unset | Old key: a `[database.*]` pool listed in an old `databases` key of the instance's entry, warned about at load. Put the database in the `[core]` table instead |
| `announce_nick` | string | `"A"` | Nick of the temporary user ANNOUNCE speaks as; the module declares it, and the network's grant must allow it |
| `default_gline` | duration | `"1h"` | Length of a G-line set without an explicit duration (CONFIG `-GTime` sets the automatic G-lines' length, not this) |
| `maintenance_interval` | duration | `"60s"` | Interval of the expiry timer |
| `excess_report_interval` | duration | `"8h"` | Shortest interval between two reports of the same excess (by limit group and mask) that is not G-lined: a `no_gline` group's excess, an unidented client, or a user that is not a new connection. A report also goes out when the count grew by 100 since the last one |
| `show_changline_ips` | boolean | `false` | Whether the IPs a channel G-line hits are logged |
| `url_excessive_conn` | string | `""` | Appended to the reason of automatic G-lines for excessive connections |
| `bootstrap_coder` | table | unset | `{ account = "<services account>", id = <its account ID> }`: the account (printable ASCII, no spaces, at most 64 characters) and its ID above 0 (ircu2's `acc_id`). While no oper has an account ID when the instance loads, this account is made a CODER with that ID (or that ID is stored with the account's row), so a fresh install has an oper to run ADDUSER. Once an oper has an ID it is ignored. The account alone is refused |
| `[oper_classes]` | table | empty | The IRC operator class remote oper (`auto_op`) gives each oper level: keys `uhs`, `oper`, `admin`, `smt`, `coder` (any case), values class names (one word, at most 32 characters). A level without an entry gets `oper`, ircu3's default class; `rustworld grant` lists the classes, `oper` first (the grant's default) whenever some level has no entry |

Its database and the level and rate of its log channels go in the [`[core]` table](#the-core-table-of-a-module-file):
`[core.database]` with the `url` of its own pool (or `[core] database = "<name>"` for a shared one); the module fails
to load without one. Its tables live in the schema `ccontrol` of that database.

Opers are added by opers, so a new install needs `bootstrap_coder` once: load the instance, check the WARN
"made <account> (account ID <id>) the first CODER from bootstrap_coder; remove the key", then remove the key. Left in place it does
nothing (an INFO line at each load says so), but removing it keeps a later empty table from silently getting a CODER.

No key is applied live: `reload-config` accepts an unchanged file and refuses any change; reload the instance to apply
it.
