# The `rustworld ctl` client and the HTTP API

The command-line client and the HTTP API of a running daemon. How to run the daemon is in
[operating.md](operating.md).

## `rustworld ctl`

`ctl` is a thin client for the [API](#api). Each command makes one request.

```sh
export RUSTWORLD_TOKEN='...'
rustworld ctl [--url http://127.0.0.1:8095] [--token-env RUSTWORLD_TOKEN] <command>
```

| Option | Default | |
|---|---|---|
| `--url` | `http://127.0.0.1:8095` | Base URL of the API (use `https://` when TLS is on) |
| `--token-env` | `RUSTWORLD_TOKEN` | Name of the environment variable holding the token |

The token comes from the environment, never from an argument, so it does not show in `ps`. A 2xx answer is printed as
pretty JSON with exit code 0. Anything else prints `error: <status> <message>` to stderr with exit code 1. Each request
times out after 30 s.

| Command | API call | Token needs |
|---|---|---|
| `status` | `GET /api/core/status` | `core`, read |
| `modules` | `GET /api/core/modules` | `core`, read |
| `load <instance>` | `POST /api/core/modules/<instance>/load` | `core`, write |
| `unload <instance>` | `POST .../unload` | `core`, write |
| `reload <instance>` | `POST .../reload`: unload, then load again, re-reading its file | `core`, write |
| `reload-config <instance>` | `POST .../reload-config`: re-read its file and apply it in place | `core`, write |
| `rehash` | `POST /api/core/rehash` | `core`, write |
| `log levels` | `GET /api/core/log/levels` | `core`, read |
| `log set <target> <level>` | `PUT /api/core/log/levels/<target>` with `{"level": "..."}` | `core`, write |
| `upgrade [--timeout <s>]` | `POST /api/core/upgrade`, then `GET /api/core/upgrade/status` every 200 ms until the upgrade it started succeeded (exit 0, printing `upgrade <id> succeeded: pid <old> -> <new> (<build>), frozen <n> ms`) or failed (exit 1, `upgrade <id> failed (<phase>): <reason>; pid <old> runs on`), at most `--timeout` (default 60 s). Requests that fail while the processes change hands are retried | `core`, write (the status read needs `core` read) |
| `shutdown [reason]` | `POST /api/core/shutdown` with `{"reason": "..."}` (default `Shutdown requested`) | `core`, write |

`log set` takes `rustworld::mesh`, `module::debug` and so on, and a level of `trace`, `debug`, `info`, `warn`, `error`
or `off`. It is a runtime override, not saved to the config, and the next rehash drops it.

## API

The API serves JSON over HTTP (or HTTPS, see `[api]` in [config.md](config.md#api-optional)). Every request except
`/healthz` and `/readyz` needs `Authorization: Bearer <token>`.

### Authorisation

A token has a list of `modules` and an `access` level:

- The path decides the target. `/api/<instance>/...` targets `<instance>`; all core routes are `/api/core/...`.
  `"*"` in a token's `modules` covers every module instance but **never `core`**; grant `"core"` explicitly.
- `access = "read"` allows `GET` and `HEAD`; `write` allows everything.
- This is the **only** access control on the HTTP side. A module's `permit_user` governs IRC commands, not routes.

Tokens are checked against their argon2 hash. A successful check is cached for 60 s, so a token removed from the
config can keep working for up to a minute, unless you rehash (`SIGHUP`, `ctl rehash` or `REHASH`), which swaps the token list and clears the cache
at once. At most 4 hash verifications run at the same time; beyond that the answer is 503 `busy`.

### Core endpoints

| Method and path | Needs | Answer |
|---|---|---|
| `GET /healthz` | nothing | `200 ok` |
| `GET /readyz` | nothing | `200 ready` when linked and ready, else `503 not ready`. The flag refreshes once a second |
| `GET /api/core/status` | `core` read | Core status (below) |
| `GET /api/core/modules` | `core` read | JSON array of module statuses |
| `POST /api/core/modules/{instance}/load` | `core` write | `{"ok":true,"instance":...,"op":"load"}` |
| `POST /api/core/modules/{instance}/unload` | `core` write | same, `op: unload` |
| `POST /api/core/modules/{instance}/reload` | `core` write | same, `op: reload` |
| `POST /api/core/modules/{instance}/reload-config` | `core` write | same, `op: reload-config` |
| `POST /api/core/rehash` | `core` write | `{"ok":true}` |
| `GET /api/core/log/levels` | `core` read | Object of target to level; `""` is the default level |
| `PUT /api/core/log/levels/{target}` | `core` write | Body `{"level":"debug"}`; answers `{"ok":true,"target":...,"level":...}` |
| `GET /api/core/audit?instance=<i>&limit=<n>` | `core` read, and `<i>` (or `"*"`) in the token's `modules` | JSON array of `<i>`'s audit records, newest first; see [Audit log](audit.md#audit-log) |
| `POST /api/core/upgrade` | `core` write | Starts a [hot upgrade](hot-upgrade.md#hot-upgrade): `202 {"id":"<id>"}`, or `409` while one runs (or in the 10 s after one rolled back after its freeze) |
| `GET /api/core/upgrade/status` | `core` read | Where the latest upgrade stands (below) |
| `POST /api/core/shutdown` | `core` write | Body `{"reason":"..."}`; answers `{"ok":true,"reason":...}` once the core has stopped, `409` while a [hot upgrade](hot-upgrade.md#hot-upgrade) runs |

Status object:

```json
{
  "member": "uworld.undernet.org",
  "linked": true,
  "ready": true,
  "seq": 4711,
  "final_frontier": { "...": "the latest final frontier, as ircu3 reports it, or null" },
  "uptime_secs": 3612,
  "modules": [
    { "instance": "debug", "kind": "debug", "state": "running",
      "inbox_len": 0, "inbox_cap": 1024, "dropped": 0, "resyncs": 0, "skipped": 0,
      "pseudo": null, "log_dropped": 0, "checks_failed_open": 0 }
  ]
}
```

`seq` is the sequence number of the core's current network state (`null` before the first): it goes up by one with
every live update and every snapshot from the mesh, so a value that stops moving on a busy network means updates stopped
arriving. It starts afresh with every process. `final_frontier` is diagnostic only: the stamp up to which ircu3 has
declared history final. Modules follow the live state, not the final one; a frontier far behind the live state means
the mesh is slow to agree, not that RustWorld is behind.

`state` is `running`, `stopping`, `failed` or `unloaded`. `pseudo` is the pseudo-user's session id, or `null`.
`dropped` is directed events lost to a full inbox, `resyncs` the recoveries after falling behind, `skipped` the events
withheld while the module was stale (see [modules.md](modules.md#falling-behind-resync)). `log_dropped` is the
module's own log records lost to a full log subscription queue (see [modules.md](modules.md#logging)).
`checks_failed_open` counts the registration checks meant for the module (it is the one granted `query.answer`) that
the core answered `OK` itself because the module could not take them (its inbox was full, or it was not running): those
users registered unchecked. Each such check is also warned about on `rustworld::core`, at most once per 10 seconds per
instance, with the number of checks since the previous warning (`count`). The core does not time out a module's answer;
ircu3 enforces the check timeout and fails open itself, so those are not counted here.

### Module endpoints

A module's routes live under `/api/<instance>/`. `mod.debug` serves four read-only ones, each answering
`{"lines":[...]}`, which are exactly the lines the matching IRC command replies with:

| Path | Same as IRC command |
|---|---|
| `GET /api/<instance>/user/{nick}` | `USERINFO <nick>` |
| `GET /api/<instance>/channel/{name}` | `CHANINFO <name>` (percent-encode `#` as `%23`) |
| `GET /api/<instance>/servers` | `SERVERS` |
| `GET /api/<instance>/netconfig?section=<section>` | `NETCONFIG [section]` |

An unknown nick or channel is `404 {"error":"no such nick"}` or `{"error":"no such channel"}`. Other methods are `405`.

#### mod.ccontrol API

`mod.ccontrol` serves its opers, G-lines, connection limits and tracked servers. Reads are `GET`; changes are
`POST` and `DELETE`, so a `read` token can look but not change anything (`403`). Times are unix milliseconds.

| Method and path | Answer |
|---|---|
| `GET /api/<instance>/opers` | `{"opers":[{"account","account_id","level","level_name","server","flags":{"need_op","auto_op","get_logs","use_notice"},"suspended":null\|{"until","level","by","reason"},"created_at","updated_at","updated_by"}]}`; a `write` token also gets each oper's `"email"` (`null` when none is set) |
| `GET /api/<instance>/glines` | `{"glines":[{"mask","stored","reason","set_by","set_at","expires_at","tracking_id","network":null\|{"active","reason","set_by","expire_ms","lifetime_ms"}}]}`: the G-lines the module stored merged with the network's, by mask. `stored` says whether the module has a row; `network` is the network's record, `null` when the network does not hold it |
| `POST /api/<instance>/glines` | Body `{"mask":"user@host","duration":"1h","reason":"..."}` (`duration` optional, default the module's G-line length; `@host` means `*@host`; text after a `\|` in the reason is not sent; a reason with a control character, such as a line break or a tab, is refused). `201 {"mask","reason","set_at","expires_at","tracking_id","affected","confirmed":true}`, or `202` with `"confirmed":false` when the network did not answer in time (the G-line is recorded anyway, as `GLINE` does) |
| `DELETE /api/<instance>/glines/{mask}` | Removes the G-line on exactly `{mask}` (percent-encode the `/` of an address block as `%2F`), as `REMGLINE` does: the deactivation is sent to the network, and the stored row is deleted once the network confirms. A G-line that is only stored is "removed" too (deactivating a G-line the network does not hold changes nothing there); a mask the network does not hold active and the module has not stored is `404`, with nothing sent. `{"removed":"<mask>"}` |
| `GET /api/<instance>/limits` | `{"groups":[{"id","name","clone_cidr_v4","clone_cidr_v6","max_clones","max_ident","force_count","gline_unidented","active","no_gline","is_group","added_by","added_at","modified_by","modified_at"}],"netblocks":[{"cidr","group","added_by","added_at"}]}`; netblocks longest prefix first. Group contact addresses are not shown |
| `POST /api/<instance>/limits/groups` | Body `{"name","max_clones","max_ident"}` (`name`: 1 to 32 characters, no spaces or control characters, the same rule the `LIMITS` commands apply) plus optional `email`, `clone_cidr_v4` (default 32), `clone_cidr_v6` (64), `force_count`, `gline_unidented`, `active` (true), `no_gline`, `is_group`. `201` with the group |
| `DELETE /api/<instance>/limits/groups/{name}` | Removes the group and its netblocks. `{"removed":"<name>"}` |
| `POST /api/<instance>/limits/netblocks` | Body `{"cidr":"192.0.2.0/24","group":"<name>"}`. `201` with the netblock |
| `DELETE /api/<instance>/limits/groups/{name}/netblocks/{cidr}` | Takes the netblock from the group, as `LIMITS delnetblock <group> <cidr>` does, with the `/` of the block as `%2F` (`/limits/groups/isp/netblocks/192.0.2.0%2F24`). A group that does not hold the block is `404`, a malformed block `400`. `{"removed":"<cidr>","group":"<name>"}` |
| `DELETE /api/<instance>/limits/netblocks/{cidr}` | As above, with one path segment: a bare `<cidr>` names the one group holding it (a block several groups share is `409`), and `<group>/<cidr>` with each `/` as `%2F` (`isp%2F192.0.2.0%2F24`) names the group. `{"removed":"<cidr>","group":"<name>"}` |
| `GET /api/<instance>/servers` | `{"servers":[{"name","report_missing","last_linked","last_split","added_at","member","role","linked","absent_since","users"}]}`: the tracked servers; `member` says whether the network config lists the server, `linked`, `absent_since` and `users` come from the live state |

Every request is answered by the module itself, between two network events, so a change takes effect in the module at
once and goes through the same checks as the IRC command: a G-line passes exactly `GLINE`'s safety rules (no
`FORCEGLINE` through the API: too wide a host, too long, too many users hit, an IRC operator, or an address an IRC
operator opered from is refused; the API cannot force one by sending it again) and is sent from the member itself, its
reason ending with ` - ID: <tracking id>` as `GLINE`'s does. A removal follows `REMGLINE`'s rules (masks only
`REMSGLINE` may remove are refused). Every change is written to the audit log, and its rows (a G-line's setter, a
group's or netblock's `added_by`) are stamped, with actor `api:<token name>`, the `name` of the `[[api.token]]` used; it
is logged to the module's `msgchan` too. Reads are not audited.

Errors are `{"error":"..."}`: `400` for a malformed body or a request the checks refuse (the text says why, with the
IRC command's wording for the G-line rules), `404` for an unknown group or netblock or a G-line removal of a mask nobody holds, `409` for a group name or
netblock that exists already, `502` when the network refuses a G-line or its removal, `503` when the instance cannot take
the request (`module not running`) or has not finished starting (`module not ready`), and `504` when it does not answer
within 30 s or the network does not answer a removal (the row is then kept).

A `504` means the outcome is **unknown**: the module or the network may still carry the change out after the answer.
Read the state back (`GET /glines`, `GET /limits`) before retrying.

### Status codes

| Status | When |
|---|---|
| 200 | Success |
| 400 | Malformed JSON body, invalid log level, a rejected config or logging change, or an audit read without `instance` or with a bad `limit` (the error text says which) |
| 401 | Missing, malformed or unknown token. `WWW-Authenticate: Bearer` is set |
| 403 | Token is valid but not allowed this instance or this method (`forbidden`), including the `instance` of an audit read |
| 404 | `/api/<instance>/...` with no such module (`no such module`), an unknown path, or an instance not in the config (`load`, `reload`, ...) |
| 405 | Method not supported by a module route |
| 500 | The core or a module failed the operation (for example `load` of an instance that fails to start), or the audit query failed (`audit query failed`) |
| 202 | `POST /api/core/upgrade`: the upgrade started |
| 409 | `POST /api/core/upgrade` while an upgrade runs or within 10 s of one that rolled back after the freeze, `POST /api/core/shutdown` while an upgrade runs |
| 503 | `core not running` (starting or stopped), `logging not installed`, `audit log not configured`, `audit log not ready` (the audit database has not been reachable since start), `audit log disabled` (the audit migration failed for good), `busy` (too many token checks at once), or the core is shutting down |

Errors are `{"error":"<message>"}`.
