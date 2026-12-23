# mod.cservice

The channel service X, being ported from GNUWorld's `mod.cservice` phase by phase. How modules work in general is in
[modules.md](../modules.md). The port's plan is `specs/2026-12-23-mod-cservice-port.md`; every behaviour is traced to
GNUWorld's source in `specs/cservice-parity-ledger.md`, and every way RustWorld differs from GNUWorld is listed, with
its status, in [`specs/cservice-deviations.md`](../../specs/cservice-deviations.md).

**Phase 1** (this state): the module loads against GNUWorld's database, checks its schema, holds its translations,
help texts and `variables` in memory, reads commands with GNUWorld's flood control and ignores, answers CTCPs, and
answers HELP, SHOWCOMMANDS (the level-0 view) and SHOWIGNORE. Every other command is answered as GNUWorld answers an
unknown command (not at all) until its phase lands. There are no logins yet, so every client is treated as not logged
in, in English.

## Setup

Add an entry to `rustworld.toml` (the example config has it, disabled):

```toml
[[module]]
instance = "cservice"
kind = "cservice"
config = "modules/cservice.toml"
```

Its settings are in `modules/cservice.toml` under GNUWorld's key names (see `examples/modules/cservice.toml`, which
lists every key with its default, GNUWorld's example value: GNUWorld requires every key and has no defaults of its
own). Unknown keys are errors. Durations are strings (`"30"`, `"5m"`, `"1h30m"`); `"0"` is accepted wherever GNUWorld
accepts 0. No setting is applied live: `reload-config` accepts an unchanged file and refuses a changed one; reload the
instance to apply it.

### Database

The module needs GNUWorld's own cservice database, through its `[core.database]` pool (or a shared pool named by
`database` in its `[core]` table); without one the instance does not load, and the error names `core.database`.

GNUWorld's schema (`doc/cservice.sql` and its data files) is used **unchanged**: the module never creates or alters
GNUWorld's tables or columns, and in phase 1 it only reads. At load it checks that every table and column it reads
exists (phase 1: `variables`, `languages`, `translations`, `help`) and refuses to load naming the first one missing,
for example `GNUWorld's cservice column translations.text is missing`. It then reads those tables with GNUWorld's own
queries and keeps them in memory, and measures the database server's clock: times are the server's, as GNUWorld's
`currentTime()`.

## Config

| Key | GNUWorld key | Default | Meaning |
|---|---|---|---|
| `nick`, `ident`, `host`, `realname` | `nickname`, `username`, `hostname`, `userdescription` | `X`, `cservice`, `undernet.org`, `For help type: /msg X help` | The pseudo-user |
| `umodes` | `mode` | `+idk` | Its user modes: empty, or `+` followed by letters from `i k d w g I o` |
| `log_commands` | `log_commands` | true | Log each command run: `HELP by nick!ident@host` under `module::<instance>::commands` (GNUWorld's example sets `yes`; its "Default: no" comment is stale) |
| `relay_channel` | `relay_channel` | `#coder-com` | Flood warnings, as server notices `[X] …`, when the `variables` row `FLOOD_MESSAGES` is 1 |
| `priv_relay_channel`, `debug_channel` | the same | `#coder-com` | The privileged and debug relay channels (later phases) |
| `coder_channel` | `coder_channel` | `#coder-com` | Its access levels give the coder access (phase 4) |
| `pending_page_url` | `pending_page_url` | `http://www.yoursite.com/live/view_app.php` | The page of a channel application (phase 12) |
| `flood_duration` | `flood_duration` | `30` | The flood window ([Flood control](#flood-control)) |
| `input_flood` | `input_flood` | 30 | Points allowed in the window |
| `output_flood` | `output_flood` | 20480 | Bytes X may send a client in the window |
| `expire_interval` | `expire_interval` | `3600` | How often expired ignores (later also bans, suspensions, G-lines and whitelist entries) are removed |
| `update_interval` | `update_interval` | `180` | How often the judge's traffic pass and the chanfix OPLIST requests run (phase 12); no polling (the database is followed by LISTEN/NOTIFY) |
| `connection_check_frequency` | `connection_check_frequency` | `10` | How often the reop pass runs (phase 5); the core's pool does the reconnecting |
| `channels_flood_period`, `floodpro_relaxtime` | the same | `30`, `300` | Channel flood protection (phase 9) |
| `topic_duration` | `topic_duration` | `1800` | Shortest time between topics X sets in a channel that is not idle (phase 5) |
| `pending_duration`, `pending_notif_duration` | the same | `180`, `1800` | Pending channel commits and notifications (phase 12) |
| `limit_check` | `limit_check` | `30` | How often floating limits are checked (phase 9) |
| `limitjoin_max_lowest`, `limitjoin_max_highest`, `limitjoin_secs_lowest`, `limitjoin_secs_highest`, `limitjoin_allowedmodes`, `limitjoin_period_highest` | the same | 2, 10, 1, 60, `DbcCikmMPrs`, 600 | SET JOINMAX, JOINMODE and JOINPERIOD ranges (phase 7) |
| `login_delay` | `login_delay` | `360` | Logins refused this long after start (phase 3) |
| `part_idle_chan` | `part_idle_chan` | `172800` | X leaves a channel idle this long (phase 5) |
| `enable_totp` | `enable_totp` | false | TOTP logins ([Switches](#switches)) |
| `allow_hello` | build switch `ALLOW_HELLO` | false | The HELLO command |
| `hello_block_period` | `hello_block_period` | `3600` | HELLO floods blocked this long (with `allow_hello`) |
| `allow_set_maxlogins` | build switch `USE_SETMAXLOGINS` | false | SET MAXLOGINS |
| `allow_set_totp` | commented out in GNUWorld | false | SET TOTP |
| `welcome_newchan_message`, `welcome_newchan_topic` | the same | GNUWorld's congratulations | A newly accepted channel's notice and topic; `""` for none (phase 12) |
| `neverloggedin_users_expiretime`, `users_expire_days`, `day_seconds` | the same | `21600`, 60, `86400` | Account expiry (phase 12); `users_expire_days = 0` never; a day at least one second |
| `required_supporters`, `judge_day_seconds`, `noreg_days_on_nosupport`, `require_review`, `decide_on_object`, `decide_on_complete`, `reviews_expire_time`, `pendings_expire_time`, `max_days`, `unique_joins`, `joins`, `min_supporters`, `min_supporters_joins`, `notify_days`, `support_days`, `reviewer_id`, `log_to_admin_console` | the same | 5, `3600`, 1, true, true, false, 100, 30, 2, 3, 5, 3, 1, 1, 1, 1, true | The judge (phase 12); `min_supporters` at most `required_supporters`, as GNUWorld clamps it |
| `chanfix_servername` | `chanfix_servername` | unset | The chanfix server for OPLIST (phase 12); unset or `""`: none, OPLIST inert (GNUWorld's example names `gnuworld6.undernet.org`) |
| `max_fingerprints` | `max_fingerprints` | 10 | Fingerprints per account (phase 10) |
| `sasl_timeout` | `sasl_timeout` | `30` | SASL session timeout (phase 11) |

### Switches

GNUWorld's build switches that the port keeps are keys, off by default as in GNUWorld's build: `enable_totp` (TOTP),
`allow_hello` (HELLO), `allow_set_maxlogins` (SET MAXLOGINS) and `allow_set_totp` (SET TOTP). In phase 1 none of
their features has landed yet.

### Keys not taken

These GNUWorld keys are refused, the error naming the key and why: `sql_host`, `sql_port`, `sql_db`, `sql_user`,
`sql_pass` (the database is `[core.database]`); `nickname`, `username`, `hostname`, `userdescription`, `mode` (the
keys above); `w_server`, `w_nick` (W is not ported); `loc_message` (login-on-connect is not ported); `max_notes`,
`note_duration`, `note_limit` (NOTE is not ported); `admin_logfile`, `command_logfile` (the file logs are not ported);
`webrelay_interval` (web notices come by LISTEN/NOTIFY, not polled); `cache_interval`, `preload_user_days` (every
account is cached); `connection_retry_total` (the core's pool reconnects); `reject_app_on_userfraud` (GNUWorld reads it nowhere); `prometheus_enable`, `prometheus_ip`,
`prometheus_port` (metrics are the core's).

## Commands

A command is a private message to X; the command word may be in any case. Replies are notices from X, one per line of
the text.

| Command | Answer |
|---|---|
| `HELP [command]` | The help of the topic (HELP without one) from the `help` table, a SET option also without SET; else `There is no help available for that topic.` |
| `SHOWCOMMANDS [#channel]` | The level-0 commands; to an IRC operator also the (empty) operators' line. The per-channel view needs logins (phase 4) |
| `SHOWIGNORE` | The ignored masks with the minutes left (as GNUWorld counts them), or `Ignore list is empty` |

LOGIN, NEWPASS and SUSPENDME sent to plain `X` (not `X@<server>`) are answered
`To use LOGIN, you must /msg X@<server>`. An empty line is answered `Incomplete command`. MOTD is not ported. CTCPs get
GNUWorld's answers (PING, ECHO, VERSION, TIME and the others); the VERSION names RustWorld where GNUWorld names its
build time.

### Flood control

As GNUWorld: each command costs points (its registration's: HELP 4, SHOWCOMMANDS and SHOWIGNORE 3, LOGIN 30; an
unknown command 3; a CTCP 5), counted per client and per IP address (an IPv6 address by its /64) within
`flood_duration`, and X counts the bytes it sends each client. A client above `input_flood` points, or whose IP is above
five times that, or above `output_flood` bytes, is told so (`Flood me will you? I'm not going to listen to you
anymore.` and GNUWorld's two others) and ignored: its ban mask (`*!ident@host`, `*!~*@host` for an unverified ident) is
added to the ignore list for an hour, lifted by the expiry timer after that, and nothing from the client or from any
client matching the mask (an IPv6 mask's /64 as a block) is read meanwhile. With `FLOOD_MESSAGES` 1 in the `variables`
table, `relay_channel` gets `[X] MSG-FLOOD from …`, `IP-FLOOD` or `OUTPUT-FLOOD`. Admins are exempt once access levels
land (phase 4).

A client is named as ircu shows it, as GNUWorld's `getNickUserHost()`: a client with `+x` and an account by its hidden
host (`<account>.<hidden_host suffix of the network config>`), never its real host, in its ignore mask, SHOWIGNORE, the
relay lines and the command log. Words are split on spaces only, as GNUWorld's tokenizer: a line of only a tab is an
unknown command, not `Incomplete command`.

### Encoding

GNUWorld's databases often hold Latin-1 texts (in a `SQL_ASCII` database). The module reads each text as the database's
bytes and decodes it as UTF-8 where it is valid, else as Latin-1, and sends UTF-8.

## Network grant

<!-- rustworld grant: cservice -->
```toml
# RustWorld service member uworld.undernet.org (id 900): the grant its enabled modules need.
# Generated by `rustworld grant`; add it to the network config and sign the next version.
[[service]]
member = "uworld.undernet.org"
scopes = [
    "account.set",    # cservice: the account flags of logged-in clients, from their users' flags (GNUWorld's sendAccountFlags)
    "pseudo",         # cservice: its pseudo-user X: the command replies and CTCP answers
    "server.notice",  # cservice: flood warnings and web notices to relay_channel as server notices (GNUWorld's logAdminMessage)
]
nicks = [
    "X",              # cservice: its pseudo-user
]
max_pseudo_users = 1  # cservice: 1 pseudo-user
umodes = "idk"        # cservice: +idk on its pseudo-user
```

`pseudo` is X itself; `server.notice` carries the flood warnings and the web notices to `relay_channel`, as
GNUWorld's `logAdminMessage` sends them; `account.set` pushes the account flags of logged-in clients when their users'
flags change, as GNUWorld's `sendAccountFlags`.

## Differences from GNUWorld

All of them, with GNUWorld's source and their status, are in
[`specs/cservice-deviations.md`](../../specs/cservice-deviations.md). The ones phase 1 shows: MOTD and the other
commands not ported are unknown commands, though their help rows are still in GNUWorld's `help` table and HELP shows
them; no SILENCE is set on the network (X drops an ignored mask's messages itself); the VERSION reply; HELP's English
fallback for a client whose language lacks a topic; the texts sent as UTF-8; the command log as a text line only;
every config key has a default; `chanfix_servername` unset by default.
