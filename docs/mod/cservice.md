# mod.cservice

The channel service X, being ported from GNUWorld's `mod.cservice` phase by phase. How modules work in general is in
[modules.md](../modules.md). The port's plan is `specs/2026-12-23-mod-cservice-port.md`; every behaviour is traced to
GNUWorld's source in `specs/cservice-parity-ledger.md`, and every way RustWorld differs from GNUWorld is listed, with
its status, in [`specs/cservice-deviations.md`](../../specs/cservice-deviations.md).

**Phase 1**: the module loads against GNUWorld's database, checks its schema, holds its translations, help texts and
`variables` in memory, reads commands with GNUWorld's flood control and ignores, answers CTCPs, and answers HELP,
SHOWCOMMANDS (the level-0 view) and SHOWIGNORE. Every other command is answered as GNUWorld answers an unknown command
(not at all) until its phase lands.

**Phase 2**: X holds every row of GNUWorld's users, registered channels, levels, bans, fingerprints, IP
restrictions, noreg, whitelist and G-line tables in memory, sees each insert, update and delete by anyone (the web,
cservice-api, psql, GNUWorld) within a second through triggers and LISTEN, or at the latest at the 10-minute reconcile
([The cache and its sync](#the-cache-and-its-sync)); relays the web notices; binds each network client logged in to an
account to the user of that name and pushes its account flags ([Accounts](#accounts)).

**Phase 3**: LOGIN, NEWPASS, SUSPENDME and (switched on) HELLO, with GNUWorld's whole login chain: the
login delay, the failed-login caps and alerts, global suspension, CERTONLY, TOTP (switched on), IP restrictions,
MAXLOGINS, the SCRAM record (written when missing or stale), `users_lastseen`, `user_sec_history`, the multi-login warnings, the admin
relay lines, the saved notices and the network account ([Logins](#logins)). Commands from a logged-in client are
answered in its user's language, and admins (a level on `*`) are exempt from the flood limits. What a login does to
channels (bans, auto-op, auto-voice, auto-invite) lands with phases 5 and 8.

**Phase 4**: GNUWorld's access computation ([Access levels](#access-levels)), FORCE and UNFORCE, the
read commands ACCESS, CHANINFO, INFO, STATUS (with `STATUS *`), ISREG and VERIFY (with the coder-role answers),
SHOWCOMMANDS' per-channel view, and the `adminlog` row of every successful command of an admin
([The admin log](#the-admin-log)).

**Phase 5**: X in its registered channels ([Channel presence](#channel-presence)): it joins its
AUTOJOIN channels when it appears on the network, keeps itself opped, enforces NOOP, STRICTOP and SUSPEND, sets the
auto-topic, ops and voices users when they join and when they log in, invites at login, and leaves channels that have
been idle for `part_idle_chan`; and the commands OP, DEOP, VOICE, DEVOICE, INVITE, TOPIC, MODE, KICK, CLEARMODE, JOIN
and PART.

**Phase 6**: the access-list commands ADDUSER, REMUSER, MODINFO, SUSPEND, UNSUSPEND and ADDCOMMENT
([Access-list commands](#access-list-commands)), with the notes they leave the user and the channel's managers
([Notes to users](#notes-to-users)).

**Phase 7** (this state): SET ([SET](#set)): the user options, MAXLOGINS and TOTP behind their switches, the admin
channel flags and the channel manager options; the flood, take and limit options come with phase 9.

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

GNUWorld's schema (`doc/cservice.sql` and its data files) is used **unchanged** but for one column: the module never
creates or alters GNUWorld's tables or columns, except that it widens `channels.channel_mode` from `VARCHAR(26)` to
`VARCHAR(52)` (below). At load it checks that every table and column it reads exists (`variables`,
`languages`, `translations`, `help`; the cached tables `users`, `channels`, `levels`, `bans`, `users_fingerprints`,
`ip_restrict`, `noreg`, `whitelist`, `glines` with the columns GNUWorld reads; `users_lastseen` and `webnotices`) and
refuses to load naming the first one missing, for example `GNUWorld's cservice column levels.suspend_reason is
missing`. It then reads those tables with GNUWorld's own columns and keeps them in memory, and measures the database
server's clock: times are the server's, as GNUWorld's `currentTime()`, the offset measured again at every reconcile.

What the module writes in phase 2: `users_lastseen` (the daily refresh, [Accounts](#accounts)) and `webnotices` (the
relayed rows are deleted, as GNUWorld does). What it adds: the notify triggers on GNUWorld's tables and its own
schema `rustworld_cservice` ([The notify triggers](#the-notify-triggers)).

**The `channel_mode` widening.** SET MODE stores the network channel's whole mode string, a key and a limit included;
from ircu2 2.10.12 that is up to 52 characters (`+`, the 14 letters `tnspmirRDcCuMZ`, `k` and `l`, a space, a
23-character key and its space, a 10-digit limit), and GNUWorld's `channel_mode VARCHAR(26)` cannot hold
`+ntkl <23-character key> 100` (GNUWorld's unchecked commit then fails and X keeps the modes in memory only;
docs/gnuworld-bugs.md CS-72). So at every load, right after the install of the notify triggers and whatever its
outcome, X runs `ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(52)` when the column is narrower than 52,
as a step of its own in its own transaction (it never shares the triggers' transaction, so it never costs the
triggers). In PostgreSQL raising a `varchar` limit changes only the catalogue (no table rewrite), under a brief lock
that a 5 s lock timeout bounds. A column at 52 or wider, or `text`, is never touched (never narrowed); X logs the
widening at INFO. The change needs the **ownership of `channels`**, which installing the triggers does not: without
it, or when the lock is not had within 5 s, X still loads with its triggers and logs one **warning** naming
`channels.channel_mode` and the consequence (SET MODE strings over 26 characters will not be stored: such a SET MODE
logs its failed write at ERROR, answers as GNUWorld does and leaves X's cached modes unchanged), and the DBA runs
[`docs/mod/cservice-triggers.sql`](cservice-triggers.sql) as the table's owner. The uninstall script leaves the column
wide: narrowing it again could fail on stored rows, and GNUWorld, which reads the column into a string and writes it
back whole, runs on the wider column unchanged (its own long SET MODE commits then succeed too).

**cservice-api** (it shares the database) creates `channel_mode VARCHAR(26)` in its base migration
(`db/migrations/20221228134327_cservice_schema.up.sql` 41). Its code needs no change: the model is `pgtype.Text`
(`models/models.go` 82) and its queries write only `''` (`db/queries/channel.sql` 159, 184). A database it creates gets
the widening at X's first load with the ownership, or from the script. What its maintainers should add, so that its
fresh databases and its tests match production: a migration `ALTER TABLE channels ALTER COLUMN channel_mode TYPE
VARCHAR(52)`, whose down migration leaves the column as it is (for the reason above).

## Config

| Key | GNUWorld key | Default | Meaning |
|---|---|---|---|
| `nick`, `ident`, `host`, `realname` | `nickname`, `username`, `hostname`, `userdescription` | `X`, `cservice`, `undernet.org`, `For help type: /msg X help` | The pseudo-user |
| `umodes` | `mode` | `+idk` | Its user modes: empty, or `+` followed by letters from `i k d w g I o` |
| `log_commands` | `log_commands` | true | Log each command run: `<COMMAND> <arguments> by nick!ident@host (user <account>, ID <id>)` under `module::<instance>::commands`, the account part for a client with a network account, the arguments left out for LOGIN, NEWPASS and SUSPENDME, so no password is logged, and SET TOTP CONFIRM's token shown as `***` (GNUWorld's example sets `yes`; its "Default: no" comment is stale) |
| `relay_channel` | `relay_channel` | `#coder-com` | Flood warnings, as server notices `[X] …`, when the `variables` row `FLOOD_MESSAGES` is 1; the web notices |
| `priv_relay_channel`, `debug_channel` | the same | `#coder-com` | The privileged and debug relay channels (later phases) |
| `coder_channel` | `coder_channel` | `#coder-com` | Its access levels give the coder access (phase 4) |
| `pending_page_url` | `pending_page_url` | `http://www.yoursite.com/live/view_app.php` | The page of a channel application (phase 12) |
| `flood_duration` | `flood_duration` | `30` | The flood window ([Flood control](#flood-control)) |
| `input_flood` | `input_flood` | 30 | Points allowed in the window |
| `output_flood` | `output_flood` | 20480 | Bytes X may send a client in the window |
| `expire_interval` | `expire_interval` | `3600` | How often expired ignores (later also bans, suspensions, G-lines and whitelist entries) are removed |
| `update_interval` | `update_interval` | `180` | How often the judge's traffic pass and the chanfix OPLIST requests run (phase 12); no polling (the database is followed by LISTEN/NOTIFY) |
| `connection_check_frequency` | `connection_check_frequency` | `10` | How often the reop pass runs ([Keeping op](#keeping-op)); the core's pool does the reconnecting |
| `cache_interval` | `cache_interval` | `3600` | How often the `users_lastseen` rows of users logged in for over a day are refreshed; nothing is evicted (every row is cached) |
| `channels_flood_period`, `floodpro_relaxtime` | the same | `30`, `300` | Channel flood protection (phase 9) |
| `topic_duration` | `topic_duration` | `1800` | Shortest time between auto-topics X sets when users join ([The auto-topic](#the-auto-topic)) |
| `pending_duration`, `pending_notif_duration` | the same | `180`, `1800` | Pending channel commits and notifications (phase 12) |
| `limit_check` | `limit_check` | `30` | How often floating limits are checked (phase 9) |
| `limitjoin_max_lowest`, `limitjoin_max_highest`, `limitjoin_secs_lowest`, `limitjoin_secs_highest`, `limitjoin_allowedmodes`, `limitjoin_period_highest` | the same | 2, 10, 1, 60, `DbcCikmMPrs`, 600 | SET JOINMAX, JOINMODE and JOINPERIOD ranges (phase 9) |
| `login_delay` | `login_delay` | `360` | Logins refused this long after start (phase 3) |
| `part_idle_chan` | `part_idle_chan` | `172800` | X leaves a channel unused this long ([Idle channels](#idle-channels)) |
| `enable_totp` | `enable_totp` | false | TOTP logins ([Switches](#switches)) |
| `allow_hello` | build switch `ALLOW_HELLO` | false | The HELLO command |
| `hello_block_period` | `hello_block_period` | `3600` | HELLO floods blocked this long (with `allow_hello`) |
| `allow_set_maxlogins` | build switch `USE_SETMAXLOGINS` | false | SET MAXLOGINS |
| `allow_irc_totp` | commented out in GNUWorld | false | SET TOTP ON and CONFIRM (commented out in GNUWorld, SETCommand.cc 349-435); needs `enable_totp` |
| `totp_qr_url` | hard-coded in GNUWorld's commented-out SET TOTP (SETCommand.cc 384-385) | unset | The URL of SET TOTP ON's QR line, the base32 key in place of its one `%s` (no other `%` allowed); unset or `""`: no QR line |
| `welcome_newchan_message`, `welcome_newchan_topic` | the same | GNUWorld's congratulations | A newly accepted channel's notice and topic; `""` for none (phase 12) |
| `neverloggedin_users_expiretime`, `users_expire_days`, `day_seconds` | the same | `21600`, 60, `86400` | Account expiry (phase 12); `users_expire_days = 0` never; a day at least one second |
| `required_supporters`, `judge_day_seconds`, `noreg_days_on_nosupport`, `require_review`, `decide_on_object`, `decide_on_complete`, `reviews_expire_time`, `pendings_expire_time`, `max_days`, `unique_joins`, `joins`, `min_supporters`, `min_supporters_joins`, `notify_days`, `support_days`, `reviewer_id`, `log_to_admin_console` | the same | 5, `3600`, 1, true, true, false, 100, 30, 2, 3, 5, 3, 1, 1, 1, 1, true | The judge (phase 12); `min_supporters` at most `required_supporters`, as GNUWorld clamps it |
| `chanfix_servername` | `chanfix_servername` | unset | The chanfix server for OPLIST (phase 12); unset or `""`: none, OPLIST inert (GNUWorld's example names `gnuworld6.undernet.org`) |
| `max_fingerprints` | `max_fingerprints` | 10 | Fingerprints per account (phase 10) |
| `sasl_timeout` | `sasl_timeout` | `30` | SASL session timeout (phase 11) |
| `max_notes` | `max_notes` | 7 | The saved notices kept for a user not logged in: before one more is saved, its oldest goes when it has this many ([Notes to users](#notes-to-users)); 0 is read as 7, as GNUWorld does |

### Switches

GNUWorld's build switches that the port keeps are keys, off by default as in GNUWorld's build: `enable_totp` (TOTP),
`allow_hello` (HELLO), `allow_set_maxlogins` (SET MAXLOGINS) and `allow_irc_totp` (SET TOTP, which GNUWorld has
commented out; it also needs `enable_totp`, and with `allow_irc_totp` on and `enable_totp` off the load logs one
warning that SET TOTP is not available). With its switch off, `SET MAXLOGINS` or `SET TOTP` is answered "Invalid
option.", as GNUWorld's build answers it. `enable_totp` and `allow_hello` work from phase 3 ([Logins](#logins)); SET
MAXLOGINS and SET TOTP from phase 7 ([SET](#set)).

### Keys not taken

These GNUWorld keys are refused, the error naming the key and why: `sql_host`, `sql_port`, `sql_db`, `sql_user`,
`sql_pass` (the database is `[core.database]`); `nickname`, `username`, `hostname`, `userdescription`, `mode` (the
keys above); `w_server`, `w_nick` (W is not ported); `loc_message` (login-on-connect is not ported);
`note_duration`, `note_limit` (NOTE is not ported); `admin_logfile`, `command_logfile` (the file logs are not ported);
`webrelay_interval` (web notices come by LISTEN/NOTIFY, not polled); `preload_user_days` (every account is cached); `connection_retry_total` (the core's pool reconnects); `reject_app_on_userfraud` (GNUWorld reads it nowhere); `prometheus_enable`, `prometheus_ip`,
`prometheus_port` (metrics are the core's).

## Commands

A command is a private message to X; the command word may be in any case. Replies are notices from X, one per line of
the text.

| Command | Answer |
|---|---|
| `HELP [command]` | The help of the topic (HELP without one) from the `help` table, a SET option also without SET; else `There is no help available for that topic.` |
| `SHOWCOMMANDS [#channel]` | The level-0 commands; to an IRC operator also the (empty) operators' line. With a registered channel, from a logged-in client, first the lines of its effective level on the channel and of its admin level, as GNUWorld lists them (commands of later phases included) |
| `ACCESS <channel> <pattern> [-min n] [-max n] [-op] [-voice] [-none] [-modif] [-all]` | The levels of the channel whose user name matches the pattern (`=nick` for the user a nick is logged in as), highest first: user, level and `L` when the user is logged in now; the automode; a suspension or an unsuspension reason; the last seen time; with `-modif` the last change. At most 15 (`-all` lifts it, for admins); "more than 15" is told only when there are more. Admins may name a purged channel (the history search); `*` is for admins only. A user without a `users_lastseen` row is shown, last seen `Never` (GNUWorld leaves such users out); a time of 0 is `LAST SEEN: Never.` |
| `CHANINFO <#channel>`, `INFO <user>` | One command: a `#` anywhere names a channel. A user's view (the details by viewer: see [Access levels](#access-levels)), or a channel's owners (one never seen shown as last seen `Never`), description, keywords, URL, welcome and flags; for admins the suspension and comment of a channel and, for one not registered, its last purge. The application view of an unregistered channel lands with the judge (phase 12) |
| `STATUS <#channel>`, `STATUS *` | The channel's members, modes, flags, flood and limit settings, the logged-in users with their levels and, for admins, the forced levels; `*` for admins and coders: the service's counts and the `variables` |
| `ISREG <#channel>` | `<channel> is registered.` or `<channel> is not registered.`; no login needed |
| `VERIFY <nick>` | Whether the client is logged in and as whom, a service, an IRC operator (any `+o` client: an operator grant, or a pseudo-user shown as an operator, as for the sender of every command), an admin (Representative 1-500, Administrator 501-949, Developer 950-1000, Alumni) or a coder on `coder_channel` (Representative 1-199, Contributer 200-399, Developer 400-498, Senior 499 and above); no login needed |
| `FORCE <#channel>`, `UNFORCE <channel>` | An admin's temporary access on a channel, its admin level ([FORCE](#force)) |
| `OP <#channel> [nick] [nick] ..`, `DEOP …`, `VOICE …`, `DEVOICE …` | Level 100 (OP, DEOP) or 25 (VOICE, DEVOICE): X ops, deops, voices or devoices the nicks, or the sender when none is named ([Channel commands](#channel-commands)) |
| `INVITE <#channel> [#channel] ..` | Level 100: X invites the sender to each channel, at most 9 (10 when comma-separated) |
| `TOPIC <#channel> <topic>` | Level 50: X sets the topic `(<user>) <topic>`; at most 145 bytes |
| `MODE <#channel> <modes> [arguments]` | Level 100: X sets the channel modes, then tells the modes the channel has |
| `KICK <#channel> <nicks \| *!*@*.host> [reason]` | Level 50 (a mask from 200): X kicks the members, with `(<user>) <reason>` |
| `CLEARMODE <#channel>` | Level 400: X clears the channel's modes |
| `JOIN <#channel>`, `PART <#channel>` | Level 450 (JOIN) or 500 (PART): X joins or leaves the channel. AUTOJOIN is not changed, so a channel X left by PART is joined again at the next start |
| `ADDUSER <#channel> <user> <access>` | Access 400 (800 on `*`): gives the user a level of 1 to 999, below the sender's ([Access-list commands](#access-list-commands)) |
| `REMUSER <#channel> <user>` | Access 400 (800 on `*`), or anyone for themselves: removes the user's level |
| `MODINFO <#channel> ACCESS <user> <level>`, `… AUTOMODE <user> <OP\|VOICE\|NONE>`, `… INVITE <ON\|OFF>`, `MODINFO <user> TOTP OFF` | Access 400 (800 on `*`; INVITE any level): changes a level's access, its automode, or the sender's own auto-invite; an admin of 800 turns another user's TOTP off |
| `SUSPEND <#channel> <user> [duration] [level] [reason]`, `SUSPEND <user> <reason>` | Access 100 (600 on `*`): suspends the user's level (duration `<n>[s\|m\|h\|d]`, minutes by default, three hours without one, at most 372 days); an admin of 750 suspends a user account globally |
| `UNSUSPEND <#channel> <user> [reason]`, `UNSUSPEND <user> [reason]` | Access 100 (800 on `*`): cancels a level's suspension; an admin of 750 cancels a global suspension |
| `ADDCOMMENT <user> [comment]` | Admin 600: a comment on the user (a `userlog` row); without a comment, a blank one |
| `SET <option> <value>`, `SET <#channel> <option> [value]` | An option of the sender's account, or of a registered channel ([SET](#set)) |
| `SHOWIGNORE` | The ignored masks with the minutes left (as GNUWorld counts them), or `Ignore list is empty` |
| `LOGIN <user> <password> [token]` | The login ([Logins](#logins)); the user by name only (`=nick` is an unknown user) |
| `NEWPASS <new passphrase>` | Sets the password (6 to 50 bytes, not the user name or the nick) and its SCRAM record: `Password successfully changed.` No check of the old password, as GNUWorld; the account's other sessions are told who changed it |
| `SUSPENDME <password>` | With the right password and at least one other session logged in to the account, suspends the account globally (its sessions stay logged in, their account flags show the suspension); a wrong password (and a client at the cap below) is told `Self-suspension failed.`, and after the right password a single session or an account already suspended is told why (`Self-suspension failed: you must be logged in from at least two clients.`, `Self-suspension failed: your account is already suspended.`); a wrong password counts as a failed login of the account and of the client, and a client at LOGIN's cap (`MAX_FAILED_LOGINS`) is refused without its password checked |
| `HELLO <user> <email> <email>` | With `allow_hello` only: a new account (2 to 12 letters and digits, an e-mail address not in use) with a generated password, told in a notice; one account per IP address (an IPv6 one by its /64) per `hello_block_period`, kept in memory |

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
client matching the mask (an IPv6 mask's /64 as a block) is read meanwhile. The mask is also SILENCEd from X on the
network, so the client's own server drops its messages to X, and the SILENCE is removed with the ignore. X keeps
dropping a matching client's messages itself as well, so an ignore whose SILENCE the network refused still holds: until
ircu3's rules version 3 lifts it for services, X's SILENCE list holds at most 25 entries, and a refusal is logged once at
WARN. After a restart, a reload, a resync or a relink, X's list on the network is made the ignores' masks again. When an ignore is lifted, every client it
ignored is heard again, unless another ignore still in force ignored it too (GNUWorld frees only the client the
ignore was set for). With `FLOOD_MESSAGES` 1 in the `variables`
table, `relay_channel` gets `[X] MSG-FLOOD from …`, `IP-FLOOD` or `OUTPUT-FLOOD`; for LOGIN, NEWPASS and SUSPENDME
the line names the command word only (GNUWorld's second word would be the password). A client logged in to an
admin (a level above 0 on `*`, not suspended there, not NOADMIN, ALUMNI or globally suspended) is exempt from the
points and output limits, not from the IP rule, as GNUWorld.

A client is named as ircu shows it, as GNUWorld's `getNickUserHost()`: a client with `+x` and an account by its hidden
host (`<account>.<hidden_host suffix of the network config>`), never its real host, in its ignore mask, SHOWIGNORE, the
relay lines and the command log. Words are split on spaces only, as GNUWorld's tokenizer: a line of only a tab is an
unknown command, not `Incomplete command`.

### Encoding

GNUWorld's databases often hold Latin-1 texts (in a `SQL_ASCII` database). The module reads each text as the database's
bytes and decodes it as UTF-8 where it is valid, else as Latin-1, and sends UTF-8.

## Access levels

Every command that needs a level on a channel reads GNUWorld's effective level, in GNUWorld's order: a user suspended
globally has 0; a forced level ([FORCE](#force)) is the level; no level on the channel is 0; a suspended channel is 0;
a suspended level (`suspend_expires` later than the database's time) is 0; on `*` the admin level; else the level's
access. When the command asks for it (STATUS, SHOWCOMMANDS), each of the three refusals is told, in English, to every
session logged in to the user: `Your account has been suspended.`, `The channel <channel> has been suspended by a
cservice administrator.`, `Your access on <channel> has been suspended.` The admin level is the access on `*` (0 for a
suspended level there, NOADMIN, ALUMNI except for VERIFY, or a global suspension); the coder level is the access on
`coder_channel`. Without `*` the module does not load; if `*` goes while it runs (its row deleted or purged), it logs
`Unable to locate channel '*'! Sorry, I can't continue..` at ERROR and stops itself: X quits IRC and the other modules
keep running (GNUWorld exits). Without the coder channel X logs one error and gives everyone coder level 0 (GNUWorld
stops).
Soft-deleted levels (`levels.deleted`) count, as in GNUWorld.

INFO shows another user's flags, sessions, last seen time and, to IRC operators, the channels the user owns; to the
user itself also its private flags, last mask and channels; to admins also the admin flags, comments, suspension
reasons, e-mail, last IP and channels. Below admin level 800 the sessions and last mask of an admin or an IRC
operator are shown with their hidden host (`<account>.<hidden_host>`) and a web suspension's admin is left out of its
reason; from 800 the suspected other usernames (GNUWorld's `get_linked_users` function; X warns at load when it is
missing) are added. An invisible user is shown to others in one line.

### FORCE

`FORCE <#channel>` gives an admin (admin level 1 or more) its admin level on a registered channel until the cache timer
(`cache_interval`) clears every channel's forced levels, or `UNFORCE`. A NOFORCE channel needs admin level 1000. FORCE
tells `relay_channel` `<nick> (<user>) is getting access on <channel>` and writes a `channellog` row (event 6). A
second FORCE keeps the first level, as GNUWorld, and tells that level; UNFORCE tells the forced level it removed. The
forced levels are kept in memory only: a reload of the module (until phase 13) drops them.

### The admin log

Every command that succeeds, sent by a client logged in to a user with an admin level above 0, writes an `adminlog`
row: the user, the command, its arguments joined by single spaces, the database's time and the client's real
`nick!ident@host`. LOGIN, NEWPASS and SUSPENDME are never written. The arguments and the mask are cut to 255 bytes
(the columns' width; GNUWorld's row would be lost). It does not depend on `log_commands`. Two changes from GNUWorld
(phase 7): SET TOTP CONFIRM's token is written as `***`, and an admin's SET DISABLEAUTH ON gets its row although it
has just made the admin level 0 (GNUWorld, deciding the row after the command, never logs it; V13g).

## Channel presence

X is **in** a registered channel (GNUWorld's `in_chan`, kept in memory) from its join at the start (AUTOJOIN) or by
JOIN until PART, the idle part or a purge. What follows applies to registered channels X is in unless it says
otherwise. X's acts in a channel are its own (it needs no op for them, as GNUWorld's X); the `+R` and X's own op when
it lost it are the server's. An op, deop, voice or devoice that changes nothing (of a member already opped, of a
channel service `+k`) is not sent, a member named twice is sent once, and X never deops itself. Acts the host refuses
while one event is handled are logged once, as a count with the last reason. The join count (GNUWorld's `joinCount`)
is exported as the gauge `rustworld_module_cservice_channels_joined`.

A channel is **used** (`last_used`, GNUWorld's `getChannelRecord`) when it is loaded or registered, when one of its
levels changes, and whenever a command, a join, a part, a mode change, a message, a notice or a CTCP in it, or a login
of a user with a level on it, looks it up. A row reload keeps the time. Only unused channels are left ([Idle
channels](#idle-channels)).

### The start

GNUWorld joins its channels when it links (`BurstChannels`); X does when its pseudo-user appears on the network, or,
after a hot upgrade, at the first `Ready` that already shows it. For each registered channel but `*`:

- when the network's channel is older than the channel's TS (`channel_ts`), X takes the network's TS (in memory);
- an AUTOJOIN channel is joined, X opped, with the channel's TS (an older TS takes the channel over) and its
  `channel_mode`, `R` added to the letters and, under FLOATLIM, `l` and its limit left out; X then runs
  [`doTheRightThing`](#keeping-op) on it when its join comes back;
- any other registered channel that exists on the network is set `+R` by the server.

Then X logs `Channel join complete.` at INFO. The burst runs once per link: a pseudo-user that stays on the network
across a link loss keeps its channels and joins nothing again, and after a hot upgrade a channel X is already in is not
joined again but gets `doTheRightThing` at once. A channel held already (a burst at a second link-up) is not counted
twice in the join count. After a hot upgrade X parts, with no reason, a registered channel it is still on that is not
AUTOJOIN (one it had joined by JOIN), as a restart would leave X out of it (T18).

**The sweep**: after a resync (the module fell behind and the core sent it the state again) and at every `Ready` once
the burst has run, X enforces again on every channel it is in, so an op whose mode event was lost is undone: X reops
itself when it is not opped, then deops every op under NOOP or SUSPEND, or the ops without access under STRICTOP. The
sweep is the enforcement of `doTheRightThing` only: it sets no auto-topic and does not mark the channel used, so a
resync never keeps an idle channel from being parted. At most one sweep runs per `connection_check_frequency`: a
resync or `Ready` inside that window marks a sweep due, and the reop timer runs it at its first tick after the window.
A sweep's acts are paced by the host (50 per 100 ms).

**The TS of `+R`**: until the mesh carries a server mode with a TS (deviation T13), the `+R` of a channel X does not
join, and of a client's join, goes without it: such a channel keeps its own TS where GNUWorld's would take the
registration TS.

### Keeping op

`doTheRightThing`, in GNUWorld's order: when X is not opped, the server sets `+R` and ops X, X sets the channel's
`channel_mode` (as stored, `l` included, through GNUWorld's mode filter: see [Mode changes](#mode-changes)), and `Performed reop for channel <channel>` is logged at INFO; then the
auto-topic; then under NOOP or SUSPEND every op but channel services is deopped, and under STRICTOP every op not
logged in or with an access below 100 (but channel services). It runs on X's join, when X is opped, and every
`connection_check_frequency` (10 s) on every channel X is a member of without op (the reop pass; it acts only on a
registered channel X is in). The members' ban check of `BAN_CHECK_ON_BURST` lands with bans (phase 8). NOVOICE is
never read (deviation T2), so X never devoices a channel.

### Mode changes

MODE's change and the stored modes `doTheRightThing` (and the sweep) sets go through GNUWorld's `xServer::Mode`: a
parse, then the `changeModes` filter. The parse reads the letters and arguments as words split on spaces, in groups of
`<modes> [<args>...]` (a word left after a group's arguments starts the next group, `+` until it has a sign), and
refuses the whole change for a letter it does not know (`d` and `z` among them), for `u` or `M` (protocol 11 letters
on a protocol 10 uplink), for a letter missing its argument, for a key (`k`, `A`, `U`) that is empty, starts with `:`,
holds a comma, a space or a control character or is over 23 bytes, for a limit that is not a number from 1 to
2147483647, and for a mask or nick that is empty, starts with `:` or holds a space or a control character (a nick a
comma too). `Z` is accepted, unlike GNUWorld on this network: the mesh's channels know it (deviation T40, the user's
decision of 2026-12-26). `R` is a letter the parse knows, so stored modes holding it are sent; a user's MODE never
sends `R` (see MODE below). The filter then checks each letter against the channel as the network has it: flags and
`l` always go; `+k` on a channel that has a key refuses the whole change, `-k` on one without a key is dropped; `+b` of
a ban the channel has and `-b` of one it has not are dropped; `o` or `v` of a nick not on the channel refuses the whole
change, and one of a member who has the status already (or has it not) is dropped. The signs are written once per
turn. A change with nothing left, or refused, sends nothing; MODE's replies and OPLOG are the same either way.

### Joins

When a client joins a registered channel, the server sets `+R` if the channel lacks it, also when X is not in it. In a
channel X is in, then, in GNUWorld's order: the client's bans (phase 8; until then nobody is banned on join); the
auto-topic, once `topic_duration` has passed since the last; nothing more for a client not logged in, with an
effective access of 0 or without a level row; then the **auto-mode**, the same rule as at login: AUTOOP ops it, unless
the channel has NOOP, or STRICTOP and the access is below 100; otherwise AUTOVOICE voices it. A user with both flags
is opped; NOOP and STRICTOP do not stop AUTOVOICE. (GNUWorld's join tries AUTOVOICE first and stops on NOOP or
STRICTOP; its login tries AUTOOP first, skips NOOP channels and checks no STRICTOP: T12, decided 2026-12-23.) The join
limit (JOINLIM) lands with phase 9.

### Mode enforcement

When a member is opped in a channel X is in, it is deopped again:

- under NOOP (but a channel service);
- when its user is globally suspended; the setter is told `The user <user> (<nick>) has been suspended by a CService
  Administrator.` (response 1001);
- under STRICTOP when it is not logged in or has an access below 100 (but a channel service);
- when a ban of level 75 or less matches it (but a channel service); it is told `You are not allowed to be opped on
  <channel>` (1003), the setter `<nick> isn't allowed to be opped on <channel>` (1002).

All but NOOP deop the setter too, unless it is a channel service or X. When anyone is deopped, the setter is told `The
NOOP flag is set on <channel>` (GNUWorld's 59, `warn_noop`) and `The STRICTOP flag is set on <channel>` (60,
`warn_strictop`) as the flags are set, and the
deops go as one change. A server's mode, a burst, a CLEARMODE and a TS takeover have no setter; when one update holds
a plain member's `+o` next to an op's, the op is the setter (the core's rule, docs/modules.md). When X is opped it runs
`doTheRightThing`; when X is deopped, `relay_channel` gets `I've been deopped on <channel>!` and X ops itself again.
MASSDEOPPRO lands with phase 9; a voice is never checked (T2).

**Response ids of RustWorld's own.** GNUWorld hard-codes these notices in English. X looks them up in the
recipient's language (English for a client not logged in), with GNUWorld's text as the default. The NOOP and STRICTOP
notices use GNUWorld's own ids 59 (`warn_noop`) and 60 (`warn_strictop`), which `doc/cservice.translations.sql`
translates in every language. The others use ids that GNUWorld's `responses.h` (1-234, 9998, 9999), its
`doc/cservice.translations.sql` and the web's translation migrations do not use. No row is shipped for them (the web
shares the `translations` table), so the English default shows until a translator adds rows:

| Id | Default text | Where |
|---|---|---|
| 1001 | `The user %s (%s) has been suspended by a CService Administrator.` | mode enforcement, OP |
| 1002 | `%s isn't allowed to be opped on %s` | mode enforcement, OP |
| 1003 | `You are not allowed to be opped on %s` | mode enforcement |
| 1006 | `Can't invite you to channel %s, you are banned` | INVITE, the auto-invite at login |

### The auto-topic

With AUTOTOPIC, X sets the topic to the channel's description, followed by ` ( <url> )` when the url is set: in
`doTheRightThing`, on a join once `topic_duration` (30 minutes) has passed since the last one, and when another writer
of the database (the web) changes the channel's description or url or turns AUTOTOPIC on. X's own writes (the idle
part's) set none.

### Idle channels

At every cache timer (`cache_interval`), each channel X is in that is not SPECIAL and has not been used for
`part_idle_chan` (two days) is left: AUTOJOIN is cleared in the database row itself (`flags & ~AUTOJOIN`, so a flag
the web set meanwhile is kept; the web sees it), a
`channellog` row (event 11) is written, `I've just left <channel> because its too quiet.` is logged at INFO, and X
parts with `So long! (And thanks for all the fish)`. A last use in the future (the database's clock gone back) counts
as none; GNUWorld would part the channel.

### At login

After a login ([Logins](#logins)), each channel of the client's is looked up for its bans (phase 8; nothing yet).
Then, for each of the user's levels with AUTOOP, AUTOVOICE or AUTOINVITE, by channel id, on a channel that is held, not
suspended, on the network, with X in it and opped, and a level that is not suspended:

- a user not in the channel, with AUTOINVITE and an access of 100 or more, is invited, unless a ban of level 75 or
  more matches it: `Can't invite you to channel <channel>, you are banned` (1006);
- a user in the channel gets the [join's auto-mode](#joins): opped with AUTOOP when not opped, unless NOOP, or
  STRICTOP below 100; otherwise voiced with AUTOVOICE when not voiced.

### Channel commands

OP, DEOP, VOICE, DEVOICE, TOPIC, MODE, KICK and CLEARMODE first check, in GNUWorld's order, each refusal told in the
sender's language and failing the command: logged in; the channel registered (`The channel <channel> doesn't appear to
be registered`); X in it (`I'm not in that channel!`); the sender's effective access at the command's level; the channel
on the network (`Sorry, the channel <channel> is empty`). INVITE, JOIN and PART read their own subset:

- **OP, DEOP, VOICE, DEVOICE** (100, 100, 25, 25): OP and DEOP need X opped (`I'm not opped in <channel>`, response
  171 for both, which has no English text, so the built-in one shows; GNUWorld's DEOP has it hard-coded). OP is
  refused under NOOP. The targets are the words after the channel, or, when the third word holds a comma, the rest of the line split
  on commas; none is the sender. Each target is refused with its notice (not on the network, not in the channel,
  already opped or voiced, not opped or voiced, a channel service for DEOP; for OP a globally suspended user (1001),
  STRICTOP's two refusals and a ban of 75 or less (1002)) or kept once. A kept target other than the sender is told in its own
  language (`You're opped by <nick> (<user>) on <channel>` and the like). The kept targets go as one change, and with
  OPLOG the channel's operators get `<nick> (<user>) opped: <nick>, <nick>` (or deopped, voiced, devoiced). VOICE and
  DEVOICE do not check that X is opped, and VOICE never reads NOVOICE, as GNUWorld's build.
- **INVITE** (100): each channel named, at most 10 whether space- or comma-separated (GNUWorld's space form reads 9),
  is tried in turn, a refusal told and the next one tried: not registered, X not in it, an access below 100, a ban of
  level 75 or more on the sender (`Can't invite you to channel <channel>, you are banned`, 1006). X invites the sender to each channel
  that passes. There is no empty-channel check.
- **TOPIC** (50): the topic is set as `(<user>) <topic>`, which may be at most 145 bytes, the prefix counted (else
  `ERROR: Topic cannot exceed 145 chars`; GNUWorld counts the topic as typed).
- **MODE** (100): the modes must start with a sign. `o` and `v` are not set: the sender is told to use OP and the
  like. `b` takes a `nick!user@host` mask (one holding a tab, another control character or whitespace is dropped as
  invalid); `k` needs the key: a `+k` on a keyed channel is dropped, one holding a control character or whitespace is
  the usage, one over 23 bytes refused, a `-k` that is not the channel's key refused; `+l` takes a number and goes last; `i p r s m n t c
  C D` are passed on, `u` and `M` dropped (GNUWorld sends them only to a P11 uplink, and its uplink on this network is
  P10); any other letter is dropped, `R` among them, so `MODE <channel> -R` (or `+R`) alone is the usage and nothing
  is sent: a channel's `+R` is X's alone. The change goes as one, its arguments as read, through GNUWorld's mode parse
  and filter ([Mode changes](#mode-changes): a key with a comma or a leading `:`, a limit of 0, or a mask with a
  leading `:` refuses it; when nothing is left or it is refused, nothing is sent, and the replies are the same); X waits up to 2 s for the network to apply it (a refusal is
  logged at DEBUG), then tells `Mode for <channel> is now:
  <modes>` as the network has them, the bans set, and with OPLOG the operators get `<nick> (<user>) set mode: <modes>
  <arguments>`.
- **KICK** (50): the third word's comma-separated targets. From access 200 a `nick!user@host` mask kicks every member
  whose shown or real mask matches it, but the sender and channel services; a mask over an IPv6 block wider than /32
  is refused. Any other target is a nick: not on the network, not in the channel, or a channel service refuses the
  command with nothing kicked. No member found is `No Match!`. Each member is kicked once, with `(<user>) <reason>` or
  `(<user>) No reason supplied`, the kicks paced by the host (50 per 100 ms). One KICK kicks at most 500 members, the
  first found; GNUWorld has no cap. As GNUWorld, a mask matches a `+x`
  member's real host too. NOTAKE's take-over protection lands with phase 9; until then such a kick goes ahead.
- **CLEARMODE** (400): X clears `mstnipklrDcCuMZ` (`<channel>: Cleared channel modes.`; OPLOG `<nick> (<user>) cleared
  channel modes.`). X need not be opped: it reops itself whenever it is not, so the window is short (T22, decided).
- **JOIN** (450): checked in the order registered, access, then X not already in it (`I'm already in that channel!`);
  a `channellog` row (event 2), and X joins, opped, with `+R` and the channel's TS.
- **PART** (500): checked in the order registered, X in it, then access. X parts with `At the request of <user>` and
  a `channellog` row (event 3); an admin with forced access gets `At the request of a CService Administrator` and the
  row `[CS-ADMIN]`.

JOIN and PART leave AUTOJOIN as it is (as GNUWorld, decided 2026-12-23, T7): a channel X left by PART is joined again at the next
start, and one it joined by JOIN is not joined at the next start unless it has AUTOJOIN. The flood points are
GNUWorld's: OP, DEOP, VOICE and DEVOICE 3, INVITE 2, TOPIC, MODE, KICK and CLEARMODE 4, JOIN and PART 8.

## Access-list commands

ADDUSER, REMUSER, MODINFO, SUSPEND, UNSUSPEND and ADDCOMMENT check, in GNUWorld's order, each refusal told in the
sender's language: logged in; the channel registered; the sender's effective access at the command's level; the target
known (a user name, or `=nick` for the user a nick is logged in as) and its level on the channel. X need not be in the
channel. Each write goes to the database first, and the cache takes the row as written, so the next command sees it at
once; a write that fails leaves both as they were. The targets and, when the sender's access is below 500, the
channel's managers are told what was done ([Notes to users](#notes-to-users)).

- **ADDUSER** (400, 800 on `*`): the access must be below the sender's (`Cannot add a user with equal or higher access
  than your own.`) and from 1 to 999 (`Invalid access level.`); a user with a level already, or who set NOADDUSER, is
  refused. The new level takes the channel's USERFLAGS (1: AUTOOP, 2: AUTOVOICE). A user added to `*` becomes
  invisible (INVIS).
- **REMUSER** (400, 800 on `*`): anyone may remove themselves, but not from `*` or a channel they own (500); another
  user must be below the sender. Under STRICTOP the removed user is deopped; this and the managers' note follow even
  when the removal failed.
- **MODINFO ACCESS** (400): the target below the sender (a sender with forced access on the channel may change any
  level), the new access from 1 to 999 and below the sender's. AUTOVOICE goes below 25, AUTOOP below 100; with USERFLAGS
  they are added from 25 (2) or 100 (1); an unsuspension reason left on the level is cleared. **AUTOMODE** sets OP,
  VOICE or NONE on a level below the sender's (or the sender's own); **INVITE ON|OFF** the sender's own auto-invite at
  login (a level of any access; not on `*`). AUTOMODE sets the level's last change (time and `(<user>) nick!ident@host`)
  as ACCESS does, and both are counted as successful commands with an adminlog row for an admin (U4d; GNUWorld counts
  neither and leaves the last change). **TOTP OFF** (admin 800) turns off another user's TOTP and pushes its account
  flags; with `enable_totp` off it is refused, `TOTP Authentication is not enabled` (U4e).
- **SUSPEND** on a channel (100, 600 on `*`): the target below the sender. `SUSPEND #chan user 3d reason` suspends for
  three days; a duration is digits with one unit `s`, `m`, `h` or `d` (minutes without one, and only the last
  character is read as the unit: `1h30` is one minute); without a duration the reason starts at once and the
  suspension lasts three hours; a number after the duration is the suspend level (from 1 to the sender's access, at
  most 500; else the sender's access). The reason is 2 to 300 bytes (`No reason supplied.` when none). A duration of 0
  is refused as an invalid duration (U4c: GNUWorld cancels the suspension; UNSUSPEND does that). Under STRICTOP the
  target is deopped at once.
- **SUSPEND** of a user (admin 750, the target's admin level below the sender's): the account's global suspension; its
  account flags show it at once, each of its clients is told and deopped in the registered STRICTOP channels it is
  opped in, a `userlog` row is written and the relay channel is told `<nick> (<user>) has globally suspended <user>'s
  user account.`.
- **UNSUSPEND** on a channel (100, 800 on `*`): the target's access below the sender's and its suspension not set at a
  level above it; a target without a level is told `<user> doesn't appear to have access in <channel>.` (U4i). A
  reason, when given, is 2 to 300 bytes and is kept as the level's suspend reason, which ACCESS shows as `UNSUSPENDED -
  <reason>` (U4b; GNUWorld clears it; without a reason none is kept). Of a user (admin 750): the global suspension
  lifted, the flags pushed, the user told (or a saved notice), a `userlog` row with the words after the name (U4b;
  GNUWorld's is empty) and the relay line. A client not logged in is told only that it must log in (U4a).
- **ADDCOMMENT** (admin 600; anyone below is not answered): a `userlog` row `<comment> (By <user>)`.

The texts GNUWorld hard-codes in English in these commands (and `dbErrorMessage`'s) are looked up in the recipient's
language under RustWorld's ids 1007-1029 (U4h; free as the enforcement notices' are, [Mode
enforcement](#mode-enforcement)), GNUWorld's English the default, so English output is GNUWorld's; 1029 is RustWorld's
own text (U4e). The relay-channel lines stay English. [`docs/mod/cservice-responses.sql`](cservice-responses.sql)
adds their English rows (optional; a row already there is kept): `psql -v ON_ERROR_STOP=1 -f cservice-responses.sql
<database>`, read when X loads its translations.

| Id | Default text | Where |
|---|---|---|
| 1007 | `%s is already suspended, you could always try execution?` | The global SUSPEND of a user suspended already |
| 1008 | `%s has been globally suspended and will have level 0 access in all channels until unsuspended.` | The global SUSPEND, to the sender |
| 1009 | `Your user account has been globally suspended.` | The global SUSPEND, to each of the target's sessions |
| 1010 | `%s isn't suspended.` | The global UNSUSPEND of a user not suspended |
| 1011 | `%s has been unsuspended.` | The global UNSUSPEND, to the sender |
| 1012 | `Your user account's global suspension has been cancelled.` | The global UNSUSPEND, the target's note |
| 1013 | `Cannot unsuspend a user that was suspended at a higher level than your own access.` | UNSUSPEND of a suspension set at a level above the sender's access |
| 1014 | `Cannot unsuspend a user with equal or higher access than your own.` | UNSUSPEND of a target at or above the sender's access |
| 1015 | `I don't know who %s is` | The channel UNSUSPEND of an unknown target |
| 1016 | `I can't find %s anywhere` | MODINFO TOTP of an unknown user |
| 1017 | `Sorry, you can not disable your own TOTP setting` | MODINFO TOTP of the sender itself |
| 1018 | `TOTP Authentication already disabled for %s` | MODINFO TOTP OFF of a user without TOTP |
| 1019 | `Failed to disable totp for %s` | MODINFO TOTP OFF whose write failed |
| 1020 | `TOTP Authentication disabled for %s` | MODINFO TOTP OFF done |
| 1021 | `Cannot enable TOTP for other users` | MODINFO TOTP ON |
| 1022 | `Unknown option %s , valid option is OFF` | MODINFO TOTP with another option |
| 1023 | `It is a mistake to think you can solve any major problems just with potatoes.` | MODINFO INVITE on `*` |
| 1024 | `If there's anything more important than my ego around, I want it caught and shot now.` | MODINFO AUTOMODE on `*` |
| 1025 | `Comment Blanked for %s.` | ADDCOMMENT with no comment |
| 1026 | `Done. Added comment to %s` | ADDCOMMENT with a comment |
| 1027 | `Error updating channel status.` | A failed commit of UNSUSPEND's cancellation |
| 1028 | `An error occured while performing this action, the database may be unavailable. Please try again later.` | `dbErrorMessage`'s notice |
| 1029 | `TOTP Authentication is not enabled` | MODINFO TOTP OFF with `enable_totp` off |

The flood points are GNUWorld's: ADDUSER 8, REMUSER 4, MODINFO 6, SUSPEND and UNSUSPEND 5, ADDCOMMENT 10.

## SET

`SET <option> <value>` changes an option of the sender's own account (word 1 without `#`; `SET * …` is a user option
too, an invalid one); `SET <#channel> <option> [value]` an option of a registered channel. As GNUWorld, in this order:
fewer than three words is the usage; the sender must be logged in; an unregistered channel is `Sorry, <channel> isn't
registered with me.` (failing the command). For a channel, LOCKED is looked at first, so an admin can always turn it
off; then a LOCKED channel refuses every option to an admin below 600, `The channel settings for <channel> have been
locked by a cservice administrator and cannot be changed.` Any option SET does not take is `Invalid option.` for an
account and `ERROR: Invalid channel setting.` for a channel. Every reply is in the sender's language (LANG's in the new
language, NOFORCE's notices in each forced user's), and the flood points are GNUWorld's 6.

Each write goes to the database first and changes only the columns of the option (a flag by a bit operation, so a
change the web made meanwhile is kept; never the logged-in flag; `last_updated` the database's time, and for an
account `last_updated_by` the sender's `nick!ident@host`); the cache takes the row as written, so the next command sees
it at once, and the account flags of a changed user are pushed to its sessions. X's own write echoed back by NOTIFY
changes nothing, so a SET on an AUTOTOPIC channel sets one topic (GNUWorld sets it again at its next poll). A write
that fails is logged at ERROR and leaves the cache as it was; the reply is GNUWorld's all the same, showing the value
asked for, and an effect that reads the cached row reads the old one (a failed DESCRIPTION on an AUTOTOPIC channel
sets the topic from the old description; GNUWorld uses the new one) (V1).

**Account options** (`SET <option> <value>`; ON or OFF unless stated; any other value is `value of <OPTION> must be ON
or OFF`):

| Option | Who | What |
|---|---|---|
| INVISIBLE, NOADDUSER, AUTOHIDE | Anyone logged in | The flag (INVIS: INFO shows the account to others in one line; NOADDUSER: ADDUSER refuses it; AUTOHIDE: `+x` at the next login) |
| CERTONLY | Anyone | Password logins refused. ON needs a fingerprint on the account (`You currently don't have any fingerprints added to your account. …`; GNUWorld's count is always one, so it never refuses: V5); the account flags are pushed at once (V6) |
| DISABLEAUTH | An admin (ON); anyone with it set (OFF) | ON drops the sender's admin access (`You have lost the force :(`), OFF restores it (`Welcome back, brave Jedi.`); `relay_channel` is told `<nick> (<user>) set DISABLEAUTH on!` (or off). ON by a non-admin, and OFF when it is not set, are `Invalid option.` An admin's ON gets its adminlog row (V13g) |
| NOPURGE | An admin (any admin level) | `SET NOPURGE ON\|OFF` for the sender, `SET NOPURGE <user> ON\|OFF` (`=nick` too) for any account, with no comparison of levels: `NOPURGE setting for <user> is now ON`. A user and no value is `SYNTAX: SET NOPURGE user ON\|OFF` (failing); a non-admin gets `Invalid option.` |
| LANG | Anyone | `SET LANG <code>`: the language whose code (as stored, upper case: `fr` finds `FR`) is given, answered `Language is set to <name>.` in the new language; else `ERROR: Invalid language selection.` |
| MAXLOGINS | Anyone, with `allow_set_maxlogins` | `SET MAXLOGINS <1-3>`: `Max Logins now set to <n>`; else `Max Logins cannot be greater than 3 or less than 1` (failing). Without the switch `Invalid option.` (V12) |
| TOTP | Anyone, with `allow_irc_totp` and `enable_totp` | `SET TOTP ON` makes a new key (20 bytes of the system's random source) and shows it once, in base32 and in hex, the QR line (`totp_qr_url` with the key in place of its `%s`) when that is set, the warning to keep it secret and how to confirm; `SET TOTP CONFIRM <token>` checks a token from the device and shows the warning that logins will need one; `SET TOTP CONFIRM <token> -force` turns TOTP on (the account flags pushed). TOTP already on, no key yet, a wrong token or a key that does not decode are told; a wrong token or a bad key fail the command. The key is never logged, and the token is `***` in the command log and the adminlog. Without both switches `Invalid option.` (V3, V4, V13d, V13e) |

NONOTES (NOTE is not ported) and any other option are `Invalid option.`

**Admin channel flags** (`SET <#channel> <option> ON|OFF`, by the admin level, the access on `*`): an admin below the
option's level gets the usage line (GNUWorld's "no need to tell users about admin commands"); then ON or OFF (any
other value, or none, is the ON/OFF line), the flag, and `<OPTION> for <channel> is ON` (or OFF).

| Option | Admin level | Notes |
|---|---|---|
| LOCKED | 600 | Below 600 the usage line (never the lock refusal) |
| CAUTION, NOPURGE, TEMPMAN, VACATION | 501 | NOPURGE here is the channel's (a `#` word) |
| NOREG, SPECIAL, NEVERREG | 750 | |
| MIA | 800 | |
| SUSPEND | 600 | `SET <#channel> SUSPEND ON\|OFF <reason>`: the reason is needed both ways (`No reason given!  You must specify a reason after ON/OFF`) and kept only in the `channellog` row (event 19 `suspend reason: <reason>`, 20 `unsuspend reason: <reason>`); `relay_channel` is told `<nick> (<user>) has suspended <channel>` (or unsuspended); ON deops every op (when X is in the channel and opped). X stays in the channel to enforce it (V13b) |
| NOFORCE | 1000 | Admin level 0 gets the usage line, 1-999 `Sorry, you have insufficient access to perform that command.` (failing). ON removes every forced access below 1000 on the channel, in user-id order, each user told on its sessions, in its language, `NOFORCE for <channel> is ON` and `Removed your temporary access of <level> from channel <channel>`; the entry of a user that no longer exists is dropped silently (GNUWorld crashes: V7). No `channellog` row |
| COMMENT | 600 | `SET <#channel> COMMENT [text]`: at most 200 bytes (`The COMMENT can be a maximum of 200 chars!`); `COMMENT for <channel> is: <text>`, or `… is cleared.` with none |

**Channel manager options** (`SET <#channel> <option> …`, by the sender's effective access on the channel, a forced
level included; a suspended channel gives 0): below the option's level `You do not have enough access!`.

| Option | Access | What |
|---|---|---|
| OPLOG | 500 | ON/OFF: the channel's operators are told of each OP, DEOP, VOICE, DEVOICE, MODE and CLEARMODE ([Channel commands](#channel-commands)) |
| NOOP | 500 | ON/OFF; ON deops every op (but `+k` services), when X is in the channel and opped |
| STRICTOP | 500 | ON/OFF; ON deops every op not logged in with access 100 or more |
| AUTOTOPIC | 450 | ON/OFF; ON sets the topic `<description> ( <url> )` (the description alone without a URL) |
| AUTOJOIN | 500 | ON/OFF; ON makes X join (opped, with `+R` and the channel's TS), OFF makes it part after the reply. The join count of `STATUS *` goes up only when X was not in the channel, and OFF parts and counts down only when X is in it (GNUWorld counts and parts regardless: V8). A forced admin on a suspended channel can make X join it, as JOIN (V13h) |
| USERFLAGS | 450 | `NONE`, `OP`, `VOICE` or 0-2: the automode ADDUSER gives a new level; without a value the current one is shown. Anything else is `Invalid USERFLAGS setting. Correct values are NONE, OP or VOICE.`; this and too low an access fail the command |
| DESCRIPTION, DESC | 450 | `… DESC [text]`: at most 380 bytes and 300 characters (`The DESCRIPTION can be a maximum of 380 chars!`, then `… 300 chars!`; GNUWorld takes 380 bytes, which the database's 300-character column cannot hold: V9); `DESCRIPTION for <channel> is: <text>` or `… is cleared.`; with AUTOTOPIC the topic follows |
| URL | 450 | `… URL [url]`: at most 128 bytes; `URL for <channel> is: <url>` or `… is cleared.`; with AUTOTOPIC the topic follows |
| MODE | 450 | No argument: the channel's current modes on the network, its key and limit included (a FLOATLIM channel's limit left out), are stored as the modes X sets when it reops itself, and shown `MODE for <channel> is <modes>`; a channel not on the network is `Can't locate channel <channel> on the network!` (failing). Up to 52 characters, which needs the widened `channel_mode` ([Database](#database), V10) |

**Not yet, or not ported.** The flood, take and limit options (FLOODPRO, FLOODPROGLINE, MSGFLOOD / MESSAGEFLOOD /
PRIVMSGFLOOD, NOTICEFLOOD, CTCPFLOOD, FLOODPERIOD / FLOODPRD, REPEATFLOOD / REPFLOOD, MASSDEOPPRO, NOTAKE, TAKEREVENGE,
JOINLIM, JOINMAX, JOINMODE, JOINPERIOD, FLOATLIM, FLOATMARGIN, FLOATPERIOD, FLOATGRACE, FLOATMAX) come with their
enforcement in phase 9; until then they are `ERROR: Invalid channel setting.` (V2). KEYWORDS (D6), NOVOICE and WELCOME
(D17) are not ported and get the same answer; NONOTES (D7) is `Invalid option.`

### Response ids of RustWorld's own

The texts SET hard-codes in English, and those of GNUWorld's commented-out SET TOTP, are looked up in the sender's
language under RustWorld's ids 1030-1056 (V11, V3; free as 1001-1029 are, [Access-list
commands](#access-list-commands)), GNUWorld's English the default, so English output is GNUWorld's but for the TOTP
texts' typos, corrected ("representitive", "represetitive" and "youre"; 1052 also gains an "a": GNUWorld's reads
"please contact CService represetitive"). [`docs/mod/cservice-responses.sql`](cservice-responses.sql) adds their
English rows with the others. The relay-channel lines stay English.

| Id | Default text | Where |
|---|---|---|
| 1030 | `You have lost the force :(` | SET DISABLEAUTH ON |
| 1031 | `Welcome back, brave Jedi.` | SET DISABLEAUTH OFF |
| 1032 | `SYNTAX: SET NOPURGE user ON\|OFF` | SET NOPURGE with a user and no value |
| 1033 | `NOPURGE setting for %s is now ON` | SET NOPURGE ON |
| 1034 | `NOPURGE setting for %s is now OFF` | SET NOPURGE OFF |
| 1035 | `Max Logins cannot be greater than 3 or less than 1` | SET MAXLOGINS out of range |
| 1036 | `Max Logins now set to %i` | SET MAXLOGINS done |
| 1037 | `ERROR: Invalid language selection.` | SET LANG of an unknown code |
| 1038 | `The channel settings for %s have been locked by a cservice administrator and cannot be changed.` | A SET on a LOCKED channel by an admin below 600 |
| 1039 | `No reason given!  You must specify a reason after ON/OFF` | SET SUSPEND without a reason |
| 1040 | `The COMMENT can be a maximum of 200 chars!` | SET COMMENT over 200 bytes |
| 1041 | `COMMENT for %s is cleared.` | SET COMMENT with no text |
| 1042 | `COMMENT for %s is: %s` | SET COMMENT with a text |
| 1043 | `TOTP is already enabled for your account` | SET TOTP ON or CONFIRM with TOTP on |
| 1044 | `Failed to enable TOTP authentication, please contact a cservice representative` | SET TOTP ON or CONFIRM -force whose write failed |
| 1045 | `TOTP key set.  Your base 32 encoded secret key is: %s` | SET TOTP ON |
| 1046 | `Your key in hex string: %s` | SET TOTP ON |
| 1047 | `For QR representation of your key, visit : %s` | SET TOTP ON with `totp_qr_url` |
| 1048 | `Please note, this key will never be presented to you again.  NEVER GIVE YOUR KEY TO ANYONE!` | SET TOTP ON |
| 1049 | `To confirm TOTP activation please configure your device with the above key and type /msg %s set TOTP confirm <token>` | SET TOTP ON |
| 1050 | `Usage: /msg %s set totp CONFIRM <token>` | SET TOTP CONFIRM without a token |
| 1051 | `Before confirming TOTP it must be enabled using /msg %s set TOTP on` | SET TOTP CONFIRM without a key |
| 1052 | `TOTP key validation failed due to an error, please contact a CService representative` | SET TOTP CONFIRM whose stored key does not decode |
| 1053 | `TOTP validation failed, invalid key, please make sure your device is configured properly with the correct key` | SET TOTP CONFIRM with a wrong token |
| 1054 | `WARNING:  This will enable time-based OTP (one time passwords).  Once enabled, in order to login you will require a device to generate the OTP token which has the stored secret key.  If you are sure, type: /msg %s set totp CONFIRM <token> -force` | SET TOTP CONFIRM with a right token |
| 1055 | `TOTP Authentication is ENABLED` | SET TOTP CONFIRM -force |
| 1056 | `Invalid option %s` | SET TOTP CONFIRM with another word than `-force` |

## Notes to users

What an access-list command does to a user's access is told to that user, and to the channel's managers (every user
with a level of exactly 500 on it), as GNUWorld's `NoteAllAuthedClients` tells them: a notice from X on every client
logged in to the account, in the account's language, or, when none is, a saved notice (`notices`), shown at the next
login. Before a notice is saved, the account's oldest saved notices (those of the oldest time) are deleted when it has
`max_notes` or more. Nothing is sent or saved while X is off the network. The text of a manager's note is sent as it
is (GNUWorld reads a `%` in a channel or user name as a printf conversion).

## The cache and its sync

At load X reads, in one consistent snapshot, every row of `users`; every `channels` row with `registered_ts <> 0` (a
row with 0, or NULL, is a purged or unregistered channel and is not held, as in GNUWorld); every `levels` and `bans`
row of those channels; and every `users_fingerprints`, `ip_restrict`, `noreg`, `whitelist` and `glines` row. Each
record has exactly the columns GNUWorld reads, NULL read as 0 or the empty text. Users and channels are found by id and
by name, the name compared without ASCII case as GNUWorld's `strcasecmp` (so `#a[` and `#a{` are two channels); two
users whose names differ only in case (GNUWorld's `user_name` is not unique) leave the lower id under the name, with a
warning naming both. Fields X keeps at run time (failed logins, the sessions logged in, a channel's join-limit state,
forced access and the like) survive a reload of their row.

Changes reach the cache in two ways:

- **NOTIFY**: each insert, update and delete of a cached table notifies the channel `rustworld_cservice` with the
  table and the row's key ([The notify triggers](#the-notify-triggers)). X gathers the notified keys for 200 ms, then
  reloads them with one query per table and applies them; more than 200 keys at once (a large web batch) run the
  reconcile instead. A channel
  newly registered comes with its levels and bans; a purge (`registered_ts` set to 0) or a deleted channel takes its
  levels and bans out; a deleted user takes its levels out and is no longer bound to anyone's session.
- **The reconcile**: every cached table read again in full and compared with the cache, so a deletion or a lost
  notification (sent while the listener was reconnecting, or dropped by a full inbox) is found. It runs 5 s and 35 s
  after the load (the core's LISTEN has no acknowledgement: a change between the load and the moment the listener
  really listens has no notification, and these two cover that window), every 10 minutes, within a second of the
  core's listener reconnecting, and after a network resync.

GNUWorld polled `users`, `channels` and `levels` by `last_updated` every 180 s and never saw a deletion, a purge or a
web ban; X sees all of them. What a web change does on the network: a deleted user's clients are unbound
([Accounts](#accounts)), and a web change of a channel's description, url or AUTOTOPIC sets the auto-topic ([The
auto-topic](#the-auto-topic)), and a purged or deleted channel is left as PURGE leaves it: the server sets `-R` on
it when it exists on the network, and X, when it was in it, parts it with no reason (the join count down). When
another held channel still has the purged one's name (letter case aside), X sends no `-R` and does not part; only the
join count goes down. Joining a
newly registered channel (X joins it at its next start, or by JOIN) lands with later phases.

### Web notices

On each `webnotices` insert (with the 200 ms reload), at each reconcile, and when a notice dated in the future falls
due (a timer is armed for the earliest), every notice whose `created_ts` has come by the database's clock is sent to
`relay_channel` as `[X] <contents>`, oldest first, and the rows sent are deleted by id (GNUWorld's web relay). When
`relay_channel` is not on the network, X warns and deletes them all the same, as GNUWorld does. While X sees no
network yet (just linked, no users), it leaves the notices for the next relay. At load the notices
older than 10 minutes are deleted unsent, as GNUWorld does when it attaches; nothing is relayed at the load itself:
the first relay is the reconcile's 5 s later.

## The notify triggers

At load X installs, in one transaction:

- the schema `rustworld_cservice` with a function `rustworld_cservice.notify()` and a version table
  `rustworld_cservice.meta`;
- a trigger `rw_cs_notify` on each of `users`, `channels`, `levels`, `bans`, `users_fingerprints`, `ip_restrict`,
  `noreg`, `whitelist`, `glines`, `pending` and `supporters` (after each insert, update and delete) and on
  `webnotices` (after each insert).

The `channels.channel_mode` widening ([Database](#database)) runs after it, in a transaction of its own: its failure
is a warning and never stops the triggers from being installed. The script below runs both.

The `pending` and `supporters` triggers are installed now and read from phase 12 (the judge). A notification carries
keys only, never row data: `{"t":"levels","op":"U","k":{"channel_id":5,"user_id":7}}`. The
function never fails the writer's transaction: a notification PostgreSQL refuses is dropped (the reconcile finds the
change). GNUWorld's own triggers and their unused channels (`t_update_*`, `users_u` and the like) are left as they are.
The install waits at most 5 s for a lock, creates a trigger only on a table that has none, and touches an existing
trigger only on a version bump (or when it is disabled), with `CREATE OR REPLACE TRIGGER` (PostgreSQL 14 or later;
`DROP` and `CREATE` before 14). When the version is current and every trigger is there and enabled, nothing is done;
it is safe to run as often as X loads.

The database user needs `CREATE` on the database (for the schema) and `TRIGGER` on GNUWorld's tables to install, and
the **ownership of the tables to reinstall on a version bump**. **Without them X still loads**: it logs one error
naming the missing privilege and syncs by the 10-minute reconcile alone. The same happens when the install cannot have
a lock within 5 s (a long transaction on a table) or deadlocks: X logs the error and runs on the reconcile until its
next load. A DBA can install the same objects with
[`docs/mod/cservice-triggers.sql`](cservice-triggers.sql) as the tables' owner, then grant X's user `USAGE` on schema
`rustworld_cservice` and `SELECT` on `rustworld_cservice.meta`. [`docs/mod/cservice-uninstall.sql`](cservice-uninstall.sql)
removes the triggers and the schema, leaving GNUWorld's tables as they were but `channel_mode` wide (do it with X
stopped, or X installs them again at its next load).

## Logins

`/msg X@<server> LOGIN <user> <password> [token]` runs GNUWorld's `authenticateUser` and `processAuthentication`. In
GNUWorld's order: logins are refused for `login_delay` (360 s) after the module loads and after each time its link to
the network is established again, when `USE_LOGIN_DELAY` is 1 (GNUWorld counts from its uplink's link; a module that
merely fell behind does not start the delay again); a client with `MAX_FAILED_LOGINS` (20) failures
is refused; the user must exist and not be globally suspended; a CERTONLY user is refused (see below); with
`enable_totp` on, a TOTP user's last word is the token; the IP restriction check; the password; the SCRAM record
written when the user has none or its record is not the password's (after a password change on the web; GNUWorld
writes it only when there is none); the token (RFC 6238, 30 s steps, one step either side); MAXLOGINS (with
`LOGINS_FROM_SAME_IP` and `LOGINS_FROM_SAME_IP_AND_IDENT`). Each failure is GNUWorld's text, in English; all but the
login delay and an internal error count for the client and the user. When a failure takes a user's count above
`FAILED_LOGINS` (50), so from the 51st, the privileged relay channel is told the count, at most once per
`FAILED_LOGINS_RATE` (900 s; 900 s when 0), with a check digit of the password typed (without a TOTP token) for a wrong password; a failed IP
restriction check is told to `relay_channel` at most once per `FAILED_LOGINS_RATE` for the user.

A successful login warns the user's other sessions, records `users_lastseen` and a `LOGIN` row of `user_sec_history`,
answers `AUTHENTICATION SUCCESSFUL as <user>` in the user's language, tells the failed attempts since the last login
(`ALERT_FAILED_LOGINS` 1) and resets the user's and the client's failure counts, lists the other sessions, relays an
admin's login (`relay_channel` below level 900, `priv_relay_channel` from 900) or sends the greeting, sets the network
account (the user's name, its `users.id` and its account flags), gives `+x` to a user with AUTOHIDE whose client is
not hidden yet ([Network grant](#network-grant)), and sends the user's saved notices (`notices`), deleting them.

**Accounts the network will not take**: a session never changes its network account, and the mesh takes account names
of 1 to 12 letters, digits and `` -_.[]\`^{}| `` only. LOGIN from a session that has an account already, or as a user
whose name is outside that, is answered `AUTHENTICATION FAILED as <user> due to an error. Please contact a CService
representative` and counts nothing. Should the network still refuse the account (X waits 2 s for its answer), the
session is not logged in, gets the same text, and a warning is logged.

**No fingerprints**: the mesh does not carry TLS fingerprints, so LOGIN never knows one. A CERTONLY user cannot log in
by LOGIN (`Password login disabled and fingerprint mismatch`), and the passwordless `LOGIN <user> [token]` of a client
with a registered fingerprint is not possible. SASL EXTERNAL (phase 11) will use fingerprints.

**TOTP**: with `enable_totp` off (the default, as GNUWorld's example), a TOTP user logs in with its password alone, and
X logs one warning at load naming how many such users there are. Such users are then IP-checked as users without
TOTP (GNUWorld exempts a TOTP user without TOTP_REQ_IPR, which is safe only while the token is checked). A TOTP user
without a key, or with one that is not base32, gets the internal error text.

**IP restrictions**: a user is checked against its `ip_restrict` rows of type 1 when it is an admin (any level above 0
on `*`), has TOTP_REQ_IPR, or has such a row; with `enable_totp` on, a TOTP user without TOTP_REQ_IPR is not
checked. The rows that have
not expired are tried, then the permanent ones (`expiry` 0); a value is an address or a CIDR block, IPv4 also matching
the IPv4-mapped address. An admin with no row in force is refused (GNUWorld's `IPR_DEFAULT_REJECT`), also one whose rows
have all expired (GNUWorld lets it in; the user's decision); anyone else with only expired rows passes. A match sets `last_used` on the user's rows of that value. A logged-in client
that has not passed a check is checked before each command but LOGIN, and refused `Insufficient access for this
command. (IPR)`; a pass counts for the user it was earned for. The rows are the cache's, so a web change takes
effect within about a second (at the latest at the 10-minute reconcile).

X writes only the columns a command changes (GNUWorld writes the whole `users` row back, and with it the obsolete
logged-in flag 0x02, which cservice-api reads as a channel limit tier).

## Accounts

A network client logged in to an account is **bound** to the user whose `users.id` is the account's id (the id the
network carries with the account name and flags; X's LOGIN sets it to the user's id). Only an account without an id
(0: one set by an ircu2 server without one) is bound by name, to the user whose `user_name` is the account's name
(without ASCII case). GNUWorld binds by the name everywhere; binding by id is the user's direction of 2026-12-25: a
rename on the web keeps the client bound (the user's record takes the new name), a user deleted and added again under
the same name has a new id and does not take the client, and an account change to an id no user has unbinds. Every
lookup of a client's user from its account goes through this one rule. Bound: every client with an account when X
loads and after a network resync, a client that connects with an account, and one whose account is set later. A
client is unbound when it quits or is killed, when its user's row is deleted, and when its account is set to an id
(or, without an id, a name) no user has. When a user row appears, the clients with its id are bound to it; when a user
row appears (the web makes the account after the client logged in, or makes it again after a delete), is renamed or
goes, the clients without an id whose account is that name are bound to whoever holds the name now.

**Requirement: account ids are cservice user ids.** X trusts the id alone; it does not check that the account name
matches the user it binds to (the user's decision of 2026-12-27). Every source of accounts on the network must
therefore set `users.id` as the account id: X's own LOGIN and SASL, GNUWorld's X during a cutover (its `AC` stamps the
same id), and every SASL or policy backend of the mesh's servers. A backend with ids of its own binds its clients to
whichever cservice user holds that number, with that user's access (on the differential mesh, irc-up's policy
backend gives `alice` id 1, so X2 binds her to `Admin`). Accounts without an id (0) are bound by name.
A client the network reports as a new connection (a mesh client's
connect, or a P10 `NICK` from a server that had finished its burst before; the core's connect kind, as GNUWorld's
`isBursting()`) with an account is logged in as by LOGIN, without setting the account it already has: its
other sessions are warned, the notices sent and the rows written. The others are bound silently: a user that a
netsplit heal, a linking server or a P10 burst brings back is already logged in, and gets no notice, no greeting, no
relay line and no history row.

**Account flags**: X maps the user's flags as GNUWorld's `flagMap` does (TOTP enabled 0x001, TOTP requires IPR 0x002,
global suspension 0x004, fraud 0x008, certificate only 0x010, certificate disables TOTP 0x020, web disables TOTP
0x040) and, when the result differs from what the client shows, sets the client's account flags (an `account.set`
with the account name, the client's own account id and the flags, as GNUWorld's `AC`). It does so when a client is bound and, for every client bound to
a user, when that user's row changes (a web change of `users.flags` reaches every logged-in client of the account
within a second). X compares with the flags the network state shows, which changes only once the network has applied
the update, so two changes in quick succession (or a resync just after one) can send the same flags twice: harmless.

**`users_lastseen`**: every `cache_interval`, a user bound for more than a day gets its `users_lastseen` row (made
when it is missing) set to now, as GNUWorld's cache timer does, so an account in constant use does not expire.

## Network grant

<!-- rustworld grant: cservice -->
```toml
# RustWorld service member uworld.undernet.org (id 900): the grant its enabled modules need.
# Generated by `rustworld grant`; add it to the network config and sign the next version.
[[service]]
member = "uworld.undernet.org"
scopes = [
    "account.set",        # cservice: the account of a client at LOGIN and the account flags of logged-in clients (GNUWorld's UserLogin and sendAccountFlags)
    "channel.burst",      # cservice: X's joins of its registered channels, opped, with their modes (GNUWorld's BurstChannels and JOIN)
    "channel.burst.ts",   # cservice: those joins with the channel's registration TS, which an older TS takes over
    "channel.clearmode",  # cservice: CLEARMODE in registered channels
    "channel.invite",     # cservice: INVITE and the auto-invite at login
    "channel.kick",       # cservice: KICK in registered channels
    "channel.mode",       # cservice: X's op, deop, voice and devoice in registered channels and the modes it sets there; the server's +R and its op of X (GNUWorld's doTheRightThing and mode enforcement)
    "channel.register",   # cservice: +R on registered channels (at the burst, on a join and when X reops itself)
    "channel.topic",      # cservice: the auto-topic and TOPIC in registered channels
    "pseudo",             # cservice: its pseudo-user X: the command replies and CTCP answers, its parts, and the OPLOG notices to channel operators (WALLCHOPS)
    "server.notice",      # cservice: flood warnings and web notices to relay_channel as server notices (GNUWorld's logAdminMessage)
    "user.opmode",        # cservice: +x at login for a user with AUTOHIDE (GNUWorld's OpMode +x; a user OPMODE from the server)
]
nicks = [
    "X",                  # cservice: its pseudo-user
]
max_pseudo_users = 1      # cservice: 1 pseudo-user
umodes = "idk"            # cservice: +idk on its pseudo-user
```

`pseudo` is X itself; `server.notice` carries the flood warnings and the web notices to `relay_channel`, as
GNUWorld's `logAdminMessage` sends them, and the login relay lines; `account.set` sets the account of a client that
logs in (GNUWorld's `AC`) and pushes the account flags of logged-in clients when their users' flags change, as
GNUWorld's `sendAccountFlags`.

The channel scopes are X in its registered channels ([Channel presence](#channel-presence)): `channel.burst` and
`channel.burst.ts` its joins, opped, with the channel's modes and TS, at the start and by JOIN (`pseudo` covers its
parts); `channel.mode` the modes it sets as itself (op, deop, voice and devoice, enforcement, MODE, the stored modes)
and the server's `+R` and op of X; `channel.register` the `+R` itself; `channel.topic`, `channel.invite`,
`channel.kick` and `channel.clearmode` the auto-topic and TOPIC, INVITE and the auto-invite, KICK and CLEARMODE. The
OPLOG lines go as `WALLCHOPS` from X, under `pseudo`: X need not be in the channel or opped to send them.

`user.opmode` is AUTOHIDE: at login, a user whose record has AUTOHIDE and whose client is not `+x` gets `+x` (a user
`OPMODE` from the server, as GNUWorld's `OpMode(theClient, "+x")`). X makes no one an operator, so the block has no
`oper_classes`, but ircu3 takes `user.opmode` only with at least one class in the grant's `oper_classes` (`rustworld
grant` warns of it on stderr): name one the network config defines, or the class mod.ccontrol's grant already gives.
Without the scope the `+x` is refused and the rest of the login is unchanged. The network refuses it for a client on
a P10 server (GNUWorld sends it only to a protocol 11 uplink) and for a client without an account; X does not wait for
the answer.

## Differences from GNUWorld

All of them, with GNUWorld's source and their status, are in
[`specs/cservice-deviations.md`](../../specs/cservice-deviations.md). The ones phase 1 shows: MOTD and the other
commands not ported are unknown commands, though their help rows are still in GNUWorld's `help` table and HELP shows
them; an expired ignore frees every
client it ignored; the VERSION reply; HELP's English fallback for a client whose language lacks a topic; the texts
sent as UTF-8; the command log as a text line only; every config key has a default; `chanfix_servername` unset by
default.

Phase 2's are listed in the deviations file's phase 2 section: deletions, purges and web bans are now seen; the
runtime fields survive a reload (GNUWorld resets the failed-login count); `deleted = 1` rows (cservice-api's soft
removal of a level) are kept live, as GNUWorld keeps them (to ask); the triggers and the privilege they need;
notifications reloaded in 200 ms batches; web notices relayed on insert rather than every 10 s, deleted by id; the
fingerprints always reloaded; `cache_interval` with a narrower meaning; account flags also sent when an account is set
after connecting; clients bound at load and resync, and bound again when their user appears or is renamed.

Phase 3's are in the deviations file's phase 3 section: the login delay counted from the load and every resync; no
fingerprint for LOGIN; LOGIN refused for a session that has an account or a name the mesh will not take; the flood
relay line without the password; writes column by column, without the logged-in flag; a missing `*` stopping the module,
not the process; an empty TOTP key an error; HELLO's generated passwords, its e-mail check and its INSERT fixed; with TOTP
off, TOTP users IP-checked; SCRAM iteration counts bounded; an IP restriction pass kept per user; SUSPENDME's refusals
after the right password say why (its two-session minimum kept); the failed-login alert's check digit over the password
without the TOTP token; a login by user name only (no `=nick`). Kept as GNUWorld, to ask: a FRAUD user can log in.

Phase 4's are in the deviations file's phase 4 section (S1-S17): ACCESS's `L` marks a user logged in now; the
coder-role answers of VERIFY on levels.h's thresholds; `STATUS *` with RustWorld's counts (no cache hit-rate or memory
lines, the uptime and command rate from the load, 0.00% for an empty total, the variables by name); a missing coder
channel logged; the adminlog texts cut to 255 bytes; the purge history, USERFLAGS and saved texts sent as written, and
the welcome line with its channel; ACCESS's suspension time computed exactly; times in UTC; INFO's suspension time
`Never` without a userlog row; users without `users_lastseen` shown in ACCESS and the owners; equal levels ordered by
user name; the mode line without `+A` and `+U` (the mesh has none); an unknown language shown as its id. ACCESS's "more than 15" only past 15;
STATUS's NOTAKE closed; FORCE and UNFORCE telling the level kept and removed; `LAST SEEN: Never.` for a time of 0. Kept
as GNUWorld, to ask: soft-deleted levels count; FORCE memory only; `ACCESS #chan` a usage error, the pattern the third
word only; NOVOICE in STATUS; SHOWCOMMANDS listing unported commands; a second FORCE keeps the first; the channellog
mask.

Phase 5's are in the deviations file's phase 5 section (T1-T29): the core changes it needed (the member status actor,
`WALLCHOPS`, and a server mode with a TS still to come: until then `+R` goes without the registration TS); NOVOICE
never read; bans matched now, their actions in phase 8; the auto-topic of a web change only when the description,
url or AUTOTOPIC changed; X's burst when its pseudo-user appears, once per link; MODE's reply read from the network
once it has applied the change; the order of the deops of a burst; `R` added to the burst's letters (GNUWorld adds it
after a key); a future `last_used` not parting a channel; MODE without `u` and `M` (as GNUWorld on a P10 uplink, to
ask); CLEARMODE's letters sent as they are; KICK's take-over protection not yet; the
levels walked by channel id at login.

**User decisions (2026-12-23)** on phase 5's rows: JOIN and PART leave AUTOJOIN alone, as GNUWorld (T7); MODE drops
`u` and `M` (T21); the auto-topic's "flags" is AUTOTOPIC turning on (T4); CLEARMODE needs no op, X reopping itself
whenever it is not (T22); the burst's `R` and the signed idle test kept (T16, T17); and T12 fixed: one auto-mode rule
for a join and a login (AUTOOP first unless NOOP or STRICTOP below 100, else AUTOVOICE), INVITE's 10 channels in
both forms, OP and DEOP's "I'm not opped" both response 171, the enforcement notices in the recipient's language
(responses 1001-1006), TOPIC's limit on the topic sent. Later: X joins a channel registered on the web at its next
start or by JOIN (phases 10 and 12).

**Audit fixes (2026-12-23)**, recorded in the deviations file (T30-T35): a web purge parts the channel as PURGE does;
the sweep after a resync or a `Ready`; KICK's kicks paced and each member once; MODE's arguments sent as read, a tab
refused; X never deopping itself; a plain member's redundant `+o` not taking the setter's place; a part marking a
channel used; the idle part's AUTOJOIN cleared in the row; the join count not doubled by a second burst; a hot upgrade
parting the channels a restart would not join. SUSPENDME has LOGIN's per-client cap (R40).

**User decisions (2026-12-23)** on phase 2's, 3's and 4's "to ask" rows, each recorded as fixed in the deviations file:
- R21: AUTOHIDE's `+x` at login, which needs `user.opmode` in the grant.
- R25: a successful password login refreshes a missing or stale SCRAM record.
- R26: the failed-login alert fires on the failure that takes the count above `FAILED_LOGINS` (the 51st with 50),
  with that count; GNUWorld's fires one failure later.
- R27: a successful login resets the client's own failure count as well as the user's.
- R28: the privileged login relay line has no stray `)`, and the missing privileged relay channel's warning reads
  "privileged".
- R30 and R38: the IPR alert's `FAILED_LOGINS_RATE` defaults to 900 when 0, as the wrong-password alert's, and the
  `failed IPR check` relay line is sent at most once per `FAILED_LOGINS_RATE` for a user.

Phase 6's are in the deviations file's phase 6 section (U1-U8): a manager's note sent as it is (GNUWorld reads a `%`
in a name as a printf conversion); `max_notes` read again; the cache taking a row only once it is written (a failed
write changes nothing, and nothing is dropped or reloaded for a global suspension); the account flags pushed when the
written row is read back; another user's saved notices no longer deleted by the trim (fixed, awaiting the user).
Changed by the user's decisions of 2026-12-28 (U4a-U4e, U4h, U4i): UNSUSPEND tells a client not logged in only that
it must log in, stores its reason, and answers a target without a level with `doesnt_have_access`; SUSPEND refuses a
duration of 0; MODINFO INVITE and AUTOMODE count and are logged (AUTOMODE sets the last change); TOTP OFF is refused
with `enable_totp` off; the hard-coded English texts are responses 1007-1029. Kept as GNUWorld (U4f, U4g): INVIS for a
user added to `*`; anyone removing themselves.

Phase 7's are in the deviations file's phase 7 section (V1-V13): SET writes only the columns it changes and the cache
follows the database, one auto-topic per SET (V1); the flood, take and limit options answered as unknown until phase 9
(V2); a `channels.channel_mode` widened to `VARCHAR(52)`, the one change to GNUWorld's schema (V10). Bugs fixed:
CERTONLY ON needs a fingerprint (V5), CERTONLY and TOTP push the account flags (V6), NOFORCE ON's removal without
GNUWorld's crash (V7), AUTOJOIN's join count (V8), DESCRIPTION held to the column's 300 characters (V9). The user's
decisions of 2026-12-29: SET TOTP ported behind `allow_irc_totp` and `enable_totp` with a random key, its texts
corrected and open to every logged-in user (V3, V4, V13d), its token `***` in the logs; SET MAXLOGINS behind
`allow_set_maxlogins` (V12); SET's hard-coded English texts are responses 1030-1056 (V11); an admin's DISABLEAUTH ON
gets its adminlog row (V13g). Kept as GNUWorld (V13a-c, e, f, h): the user NOPURGE open to any admin; SUSPEND's reason
both ways and only in the `channellog`; MODE storing the current modes; TOTP CONFIRM's two tokens and its false
returns; the usage line for a too-low admin; AUTOJOIN joining a suspended channel.

**Mode changes (T23, T40; the user's decisions of 2026-12-25 and 2026-12-26)** are parsed and filtered as GNUWorld's
`xServer::Mode` parses and filters them, except that `Z` is accepted; see [Mode changes](#mode-changes).

**Soft-deleted levels (Q2, S1; the user's decision of 2026-12-25)** are read as GNUWorld reads them: `levels.deleted`
is not read, so such a row counts. cservice-api removes a channel member by deleting the row (as REMUSER does), and a
migration deletes the rows it soft-deleted before; a deleted row reaches the cache by NOTIFY (`LevelRemoved`).

**User decisions (2026-12-24)** on phase 3's "to ask" rows, each recorded as fixed in the deviations file:
- R22: an admin whose IP restriction rows have all expired is refused, as an admin with none.
- R37: a wrong password is told only `(Invalid Password)` (and counted as one) where GNUWorld would name a global
  suspension, CERTONLY, a missing TOTP token or a failed IP restriction check (with its relay line); the right
  password still gets the reason.
- R36: a wrong password to SUSPENDME counts as a failed login of the account, and the failed-login alert follows,
  as for LOGIN.
- R35: after NEWPASS the account's other sessions are told that its password was changed, and from which mask.
