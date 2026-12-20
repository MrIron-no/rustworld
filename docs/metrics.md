# Metrics

The Prometheus metrics a daemon serves.

With a `[metrics]` section ([config.md](config.md#metrics-optional)) the daemon serves Prometheus metrics on a listener
of its own: plain HTTP, `GET /metrics` only, as OpenMetrics text (`application/openmetrics-text; version=1.0.0`). It
never serves the admin API: every other path is 404, every other method on `/metrics` 405. Without the section
nothing listens.

```toml
[metrics]
bind = "127.0.0.1:9095"
token_hash = "$argon2id$..."      # optional; output of `rustworld hash-token`
```

With `token_hash` every scrape needs `Authorization: Bearer <token>` and gets 401 without it or with another token
(verifications are cached for a minute, as for the API). Without it anyone who reaches `bind` may scrape: keep it on
loopback or a private interface, or firewall it. The daemon warns at start when `bind` is not a loopback address and no
token is set. The listener has no TLS, so a token travels in clear: on a `bind` that is not a loopback address the
daemon warns about that too; keep the scrape path on a trusted network or put a TLS proxy in front. A rehash reloads
`token_hash`; a new `bind` takes a restart or a hot upgrade.

```sh
curl -s http://127.0.0.1:9095/metrics | head
curl -s -H "Authorization: Bearer $(cat scrape-token.txt)" http://127.0.0.1:9095/metrics
```

A Prometheus scrape config:

```yaml
scrape_configs:
  - job_name: rustworld
    scrape_interval: 15s
    static_configs:
      - targets: ["uworld.example.net:9095"]
    # Only with [metrics] token_hash:
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/rustworld-scrape-token
```

## Hot upgrade and counter resets

A hot upgrade hands the metrics listener over like the API's: the old process stops accepting at the commit and the
new one accepts on the same socket, so scrapes never see a closed port. Every counter, gauge and histogram belongs to
a process and restarts from zero in the new one; Prometheus treats that as a counter reset, so `rate()` and
`increase()` stay correct. `rustworld_process_start_time_seconds` changes with each new process, and
`rustworld_upgrades_total{result="succeeded"}` is 1 in a process an upgrade started. Upgrades that failed are counted
by the process that ran on. Module families restart from zero on every module reload too.

## What it costs

Counters and histograms recorded on the way (actions, deliveries, API requests) are atomic increments. Everything
that is state rather than an event (module status, inbox depth, database pools, the audit queue, logging totals,
network size) is read when a scrape comes, not tracked on every update. A scrape asks the core for the module status
and waits for it at most 1 s; without an answer the families read from it (`rustworld_module_state` and the
`rustworld_module_inbox_*`, `rustworld_module_events_*`, `rustworld_module_resyncs_total`,
`rustworld_module_log_records_dropped_total` and `rustworld_module_checks_failed_open_total` families) are left out
of that scrape. Scrapes keep working while the core is frozen for a hot upgrade, but the frozen core does not answer:
a scrape during the freeze waits the full 1 s and comes without those families.

A rendered body is reused for 1 s, and scrapes that arrive while one is being rendered wait for it, so any number of
scrapers (an HA Prometheus pair, say) cost the core one query a second at most; the token is still checked on every
request. The listener also bounds its clients: at most 256 connections are open at once, and 32 from one address (one
more is closed at once); a connection must send its first request within 10 s; a connection that makes no progress for
30 s (no request starting or ending, no part of a response taken: a client that stops reading, or an HTTP/2 client
that gives no flow-control credit, makes none) is asked to close and dropped 5 s later, HTTP/1.1 and cleartext HTTP/2
alike; an HTTP/2 connection has at most 32 streams open; request headers must arrive within 5 s (the connection is
closed otherwise); at most 8 requests are served at once (one more gets 503 at once), and each must be answered
within 10 s (503 otherwise). These limits are fixed, not settings.

## Labels

Labels never carry a nick, account, address, mask or channel: only names from the config or the code (instance, kind,
pool, route template, command name) and small fixed sets (outcome, state, status class). API routes are counted by
their template (`/api/core/modules/{instance}/reload`), module routes as `/api/<instance>/*`, and anything that matches
no route as `unmatched`.

## Families

Core and mesh:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_build_info` | info | `version`, `ircu3_rev` | Always 1: the RustWorld version and the ircu3 commit it is built against |
| `rustworld_process_start_time_seconds` | gauge | | When this process started (Unix seconds); changes with every hot upgrade |
| `rustworld_mesh_linked` | gauge | | 1 while the mesh link is up |
| `rustworld_mesh_relinks_total` | counter | | Times the link came up again after the first link of this process |
| `rustworld_mesh_lost_total` | counter | | Times the link was lost |
| `rustworld_actions_submitted_total` | counter | `kind` | Actions handed to the mesh (by modules and the core): `message`, `join`, `kick`, `gline`, `introduce`, ... |
| `rustworld_action_outcomes_total` | counter | `kind`, `outcome` | Their outcomes: `confirmed`, `refused` (by the mesh, or a full command queue), `timed_out` |
| `rustworld_events_delivered_total` | counter | `kind` | Events put into module inboxes, one per module (`join`, `user_connected`, `message`, ...) |
| `rustworld_network_users` | gauge | | Users in the live state (clients and pseudo-users) |
| `rustworld_network_channels` | gauge | | Channels in the live state |
| `rustworld_network_servers` | gauge | | Members of the network config |
| `rustworld_network_servers_linked` | gauge | | Members of the network config linked on our side of the mesh |
| `rustworld_presence_introduced_total` | counter | | Module pseudo-users introduced (confirmed) |
| `rustworld_presence_nick_collisions_total` | counter | | Introductions refused for a taken or ungranted nick (the module fails) |
| `rustworld_upgrades_total` | counter | `result` | `failed`: upgrades that rolled back, in the process that ran on; `succeeded`: the upgrade that started this process |
| `rustworld_upgrade_last_freeze_seconds` | gauge | | How long the upgrade that started this process kept the core frozen |
| `rustworld_upgrade_freeze_seconds` | histogram | | The same, as a histogram (5 ms to 10 s buckets) |

User pools ([modules.md](modules.md#user-pools)), per module instance:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_pool_users` | gauge | `instance`, `kind` | Landed users of the instance's pool |
| `rustworld_pool_spawned_total` | counter | `instance`, `kind` | Users the core was asked to introduce, whatever becomes of them: each later lands, is refused or is forgotten with its module |
| `rustworld_pool_refused_total` | counter | `instance`, `kind` | Users that never landed (refused, timed out, link lost); never more than spawned |
| `rustworld_pool_gone_total` | counter | `instance`, `kind`, `reason` | Landed users that left the network, by `reason`: `quit`, `killed`, `collided`, `split` |

Modules (`instance` and `kind` from the config; counts read from the host are since the instance's last load):

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_module_state` | gauge | `instance`, `kind`, `state` | 1 for the state the instance is in (`running`, `stopping`, `stopped`, `failed`), 0 for the others |
| `rustworld_module_inbox_depth` | gauge | `instance`, `kind` | Deliveries waiting in the inbox |
| `rustworld_module_inbox_capacity` | gauge | `instance`, `kind` | The inbox's capacity (`inbox`) |
| `rustworld_module_events_dropped_total` | counter | `instance`, `kind` | Directed events lost to a full inbox |
| `rustworld_module_resyncs_total` | counter | `instance`, `kind` | Resyncs after falling behind |
| `rustworld_module_events_skipped_total` | counter | `instance`, `kind` | Network events skipped while stale |
| `rustworld_module_log_records_dropped_total` | counter | `instance`, `kind` | Log records lost to a full inbox |
| `rustworld_module_checks_failed_open_total` | counter | `instance`, `kind` | Registration checks the core answered `OK` itself because the module could not take them |
| `rustworld_module_loads_total` | counter | `instance`, `kind` | Loads: the first, each reload, each load after an unload or failure |
| `rustworld_module_reloads_total` | counter | `instance`, `kind` | Reloads |
| `rustworld_module_failures_total` | counter | `instance`, `kind`, `reason` | Instances that went down unasked: `panic`, `init`, `overflow` (inbox full for 5 s), `other` |
| `rustworld_module_metric_series_overflow_total` | counter | `instance`, `kind` | Module metric samples not exported: past a family's series bound or with the wrong number of label values |
| `rustworld_module_<kind>_<name>` | any | `instance`, the module's | The module's own families ([modules.md](modules.md#metrics)); `<kind>` is the instance's configured `kind`, lower-cased with every character outside `[a-z0-9]` turned into `_` |

`mod.debug`:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_module_debug_commands_total` | counter | `instance`, `command` | Commands served, by command (`unknown` for an unknown one) |

`mod.cloner` (all with `instance`):

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_module_cloner_clones` | gauge | | Landed clones |
| `rustworld_module_cloner_spawned_total` | counter | | Clones this instance asked for that landed (not those the core announces again after a hot upgrade) |
| `rustworld_module_cloner_quit_total` | counter | | Clones gone (quit by a command or a CYCLE, killed, or lost in a split) |
| `rustworld_module_cloner_cycled_total` | counter | | Clones a CYCLE quit to introduce again |
| `rustworld_module_cloner_join_skipped_total` | counter | `reason` | Clone joins skipped for the channel's join rules: `AlreadyMember`, `InviteOnly`, `Key`, `Full`, `RegisteredOnly`, `TlsOnly`, `Banned` |

`mod.ccontrol`:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_module_ccontrol_commands_total` | counter | `instance`, `command`, `outcome` | Commands by canonical name (lower case; `unknown` for an unknown word): `ok` ran, `refused` stopped by the access checks (no access, suspended, disabled, not an oper, too few arguments), `error` no handler |
| `rustworld_module_ccontrol_glines_set_total` | counter | `instance`, `kind` | G-lines stored after the network's answer: `gline` (GLINE, FORCEGLINE, the API), `sgline` (SGLINE), `gchan` (GCHAN, CHANGLINE, SCHANGLINE, a channel mask through the API), `auto` (connection limits) |
| `rustworld_module_ccontrol_glines_removed_total` | counter | `instance`, `kind` | G-lines removed after the network confirmed: `gline` (REMGLINE, the API), `sgline` (REMSGLINE), `gchan` (REMGCHAN) |
| `rustworld_module_ccontrol_glines_active` | gauge | `instance`, `kind` | Active G-lines on the network, whoever set them, by mask form: `gline` (user@host), `sgline` (realname), `gchan` (channel) |
| `rustworld_module_ccontrol_registration_checks_total` | counter | `instance`, `answer` | Registration checks answered `allow` or `deny` (a connection-limit refusal) |
| `rustworld_module_ccontrol_excess_reports_total` | counter | `instance` | Connection-limit excesses reported after connect |
| `rustworld_module_ccontrol_opers` | gauge | `instance`, `level` | Opers by level (`uhs`, `oper`, `admin`, `smt`, `coder`) |
| `rustworld_module_ccontrol_flood_ignores_total` | counter | `instance` | Ignores set for flooding |
| `rustworld_module_ccontrol_ignored_messages_total` | counter | `instance` | Messages dropped because their sender is ignored |
| `rustworld_module_ccontrol_audit_records_total` | counter | `instance` | Audit records written (commands, automatic G-lines, API writes) |

`mod.dronescan`:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_module_dronescan_commands_total` | counter | `instance`, `command`, `outcome` | Commands from users by name (lower case; `unknown` for an unknown word): `ok` ran, `refused` the user's level is too low |
| `rustworld_module_dronescan_calibrations_total` | counter | `instance` | Calibrations of the nick scores (at `Ready`, `Resync` and every `recalibrate_interval`) |
| `rustworld_module_dronescan_drone_reports_total` | counter | `instance`, `trigger` | Drone channels reported, by what checked them: `calibration`, `recalibration`, `recheck` (SET, RESET), `join`, `nick` |
| `rustworld_module_dronescan_drone_channels_active` | gauge | `instance` | Channels on the drone scanner's active list |
| `rustworld_module_dronescan_join_floods_total` | counter | `instance` | Channels found join flooded (each time one reaches `jc_cutoff` joins in a window) |
| `rustworld_module_dronescan_glines_queued_total` | counter | `instance` | G-lines added to the G-line queue (join floods, joins across channels and spam rules' GLINE actions) |
| `rustworld_module_dronescan_glines_sent_total` | counter | `instance` | G-lines sent from the G-line queue |
| `rustworld_module_dronescan_gline_queue_length` | gauge | `instance` | G-lines waiting in the G-line queue |
| `rustworld_module_dronescan_spam_matches_total` | counter | `instance`, `event_type` | Spam events that matched a text: `text` (a TEXT pattern matched), `text_repeat` (a TEXT_REPEAT text reached its count) |
| `rustworld_module_dronescan_spam_rule_fires_total` | counter | `instance` | Spam rules that reached their threshold |
| `rustworld_module_dronescan_spam_actions_total` | counter | `instance`, `action`, `outcome` | Spam actions run, by `action` (`gline`, `kill`): `done` (G-line queued, kill sent), `skipped` (no address to G-line; the user gone or a channel service), `failed` (the kill not submitted) |

API, database, audit log and logging:

| Family | Type | Labels | Meaning |
|---|---|---|---|
| `rustworld_api_requests_total` | counter | `route`, `status` | API requests by route template and status class (`2xx`, `4xx`, ...); 401s and 403s included |
| `rustworld_api_request_duration_seconds` | histogram | `route` | API request duration (1 ms to 5 s buckets) |
| `rustworld_db_pool_size` | gauge | `pool` | Open connections of the pool |
| `rustworld_db_pool_connections` | gauge | `pool`, `state` | Open connections by state: `idle`, `in_use` |
| `rustworld_db_pool_healthy` | gauge | `pool` | 1 when the last health check (every 30 s) succeeded |
| `rustworld_db_acquire_wait_seconds` | histogram | `pool` | Time to get a connection from the pool, measured by the health checks |
| `rustworld_db_query_errors_total` | counter | `pool` | Failed health checks (acquire or query) |
| `rustworld_audit_queue_depth` | gauge | | Audit records waiting for the database (only with `[audit]`) |
| `rustworld_audit_records_written_total` | counter | | Audit records stored |
| `rustworld_audit_records_dropped_total` | counter | | Audit records dropped because the queue was full |
| `rustworld_audit_write_failures_total` | counter | | Failed writes (each retried) |
| `rustworld_audit_records_discarded_total` | counter | | Audit records given up after the database rejected their batch repeatedly |
| `rustworld_log_lines_dropped_total` | counter | `sink` | Log lines dropped by sinks: `irc` (the rate-limited queue was full), `file` (the writer fell behind) |
| `rustworld_log_irc_lines_sent_total` | counter | | Lines IRC sinks handed out for posting after their rate limit (drop reports included) |

The database families cover the core's own database work; queries a module runs on its pool are not seen by them
(sqlx has no hook for it). Families with labels appear once they have a sample; the audit and logging families only
with an audit log and a logger.
