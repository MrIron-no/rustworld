# mod.ccontrol

The oper services ported from GNUWorld. How modules work in general is in [modules.md](../modules.md).

`mod.ccontrol` is GNUWorld's oper service (`mod.ccontrol`) ported to RustWorld: a pseudo-user in the oper channels
that IRC operators command to G-line, jupe, manage channels, watch connection limits and manage the oper list.
Opers are identified by their **services account and its account ID**; there is no LOGIN and there are no passwords
or host masks.
The example files are `examples/modules/ccontrol.toml` and the commented mod.ccontrol entry in
`examples/rustworld.toml`.

## Setup

Everything about the instance is in its own file, `modules/ccontrol.toml`; `rustworld.toml` only says that it runs.

1. **The instance.** Add it to `rustworld.toml`:

   ```toml
   [[module]]
   instance = "ccontrol"
   kind = "ccontrol"
   config = "modules/ccontrol.toml"
   ```

2. **The pseudo-user and its channels.** In `modules/ccontrol.toml`, set `nick`, `ident`, `host`, `realname`, the oper
   `channels`, `msgchan` (one of them) and, for the connection-limit reports, `limitschan` (also one of them).
3. **Database.** Give the module its database in the reserved `[core]` table at the end of `modules/ccontrol.toml`
   ([config.md](../config.md#the-core-table-of-a-module-file)):

   ```toml
   [core.database]
   url = "postgres://rustworld@localhost/ccontrol?host=/var/run/postgresql"
   max_connections = 4
   ```

   `host=/var/run/postgresql` connects over the local socket, where PostgreSQL's usual `local ... peer` rule logs the
   daemon's OS user in as the role of the same name with no password. Over TCP the role needs a password in the URL
   (`postgres://rustworld:<password>@<host>/ccontrol`); see [INSTALL.md](../../INSTALL.md#modccontrol-and-its-database).

   It is a pool of the module's own, named `ccontrol` after the instance (in `DBSTATUS` and the metrics). On load the
   module creates the schema `ccontrol` and applies its migrations; the load fails without a database or when the
   migration fails. To use a shared `[database.<name>]` pool of `rustworld.toml` instead, set `database = "<name>"`
   under `[core]`. A changed URL takes effect when the instance is reloaded.
4. **Audit.** Every command an oper gives is recorded in the audit log ([Audit log](../audit.md#audit-log)). To store the
   records in PostgreSQL, set `[audit] database = "<name>"` in `rustworld.toml` with a pool of its own
   ([A dedicated audit role](../audit.md#a-dedicated-audit-role)). To keep it in mod.ccontrol's database instead, make
   that a shared `[database.ccontrol]` pool, name it in both `[audit]` and the `[core]` table of
   `modules/ccontrol.toml` (`database = "ccontrol"`); the daemon then warns that the module's role could alter the
   audit log.
5. **Log channels.** The module writes its log lines (the GNUWorld `msgchan` traffic) to the log target
   `module::<instance>` and its connection-limit reports to `module::<instance>::limits`. It posts them itself, through
   its own pseudo-user: the first to `msgchan`, the second to `limitschan` (the module declares both as its log
   channels; nothing goes in `[logging]`). Their level cap and rate are in `modules/ccontrol.toml` too:

   ```toml
   [core.log]
   level = "info"
   rate = { lines = 5, per_secs = 2, burst = 10 }
   ```

   **Both channels carry sensitive data**: the msgchan gets GNUWorld's per-command lines (`GLINE <mask> <reason>`,
   `MODUSER <account>`, ...) and the limitschan connection reports with client IP addresses. As in GNUWorld, `msgchan`
   and `limitschan` are added to `channels` when they are not in it, and the pseudo-user burst-joins them opped with
   `oper_channel_modes` (default `+isn`): it sets no other mode and kicks nobody (GNUWorld's only kicking path,
   `addOperChan`, is reached by no command). Keep the channels' modes in `oper_channel_modes`. `operchanreason` is
   GNUWorld's key, kept for its configs; nothing uses it. Keep `[core.log] level` at `info` or less verbose (`warn`),
   never `debug` or `trace`: debug records carry more detail than the channels are meant to show.

   An older config posted these channels with two `[[logging.sink]]` tables (`kind = "irc"`, `via = "ccontrol"`). They
   still work (each posts its channel instead of the module), with a warning at start and from `check-config`: remove
   them.
6. **The network grant.** The signed network config must grant the member what the module needs: its scopes, its
   nicks, two pseudo-users, its user modes, operator classes for remote oper, and a registration check for the
   connection limits. `rustworld grant` prints it; see [Network grant](#network-grant) for the block and why each value
   is there. The daemon warns at start about scopes the grant lacks, and the network refuses the actions that need
   them.
7. **ANNOUNCE nick.** ANNOUNCE speaks from a temporary user named `announce_nick` (default `A`); the module declares
   it, and the grant's `nicks` must allow it. When the core or the network refuses it, announcements come from the
   module's pseudo-user instead.
8. **The first oper.** Opers are added by opers. On a fresh install, set
   `bootstrap_coder = { account = "<your account>", id = <its account ID> }` in `modules/ccontrol.toml`: on load,
   while no oper has an account ID, that account becomes a CODER with that ID, who can then ADDUSER the rest. The ID
   is the account's ircu2 `acc_id`: X's user ID on a network whose accounts are X's. The key does nothing once an oper
   has an ID; remove it after the first start. Importing from GNUWorld (below) makes it unnecessary.

mod.ccontrol has core control: CODERs can stop the whole daemon with SHUTDOWN.

No setting is applied live: `reload-config` refuses a changed file; reload (unload and load) the instance instead.

## Access and levels

Send commands as a private message to the pseudo-user (`/msg UWorld GLINE ...`) or to `<nick>@<member name>`. The
sender is the oper whose **services account** equals the sender's account (compared ASCII case-insensitively) **and**
whose stored account ID equals the account's ID (ircu2's `acc_id`; X's user id on a network with GNUWorld's X), as
GNUWorld's ccontrol checks it, so an account that expired and was registered again by someone else is no oper:

- An account whose ID differs from the oper's (a re-registered account) is not that oper; the module logs the mismatch
  (WARN) and the sender is treated as any user without an oper account.
- An account with no ID (0) is not the oper either, nor is anyone the oper of a row with no ID stored (one made before
  IDs were kept). This is stricter than GNUWorld, which let both through.
- An oper's ID is stored when the oper is made: ADDUSER takes it from a client logged in to the account or, when
  nobody is, looks it up ([ADDUSER of an offline account](#adduser-of-an-offline-account)), `bootstrap_coder` names
  it, and the GNUWorld import carries GNUWorld's. Nothing binds an ID later. To move an oper to a re-registered
  account, REMUSER and ADDUSER it.

Every message then passes these checks, in GNUWorld's order:

1. A sender whose account matches no oper is ignored and charged flood points, unless it is an IRC operator: an IRC
   operator is answered `Unknown command` for an unknown command and `Sorry, you must be logged in to an oper account
   to run this command` for any other, and is never charged. CTCP from an oper is answered for PING and VERSION only.
2. An unknown command is answered `Unknown command`. A command renamed with COMMANDS `-na` answers to its new name
   only.
3. A command that needs an IRC operator (its `need_op`, see COMMANDS `-no`), sent by someone who is not one, is
   ignored and charged flood points, as in GNUWorld.
4. An oper whose own `-op` flag is set and who is not an IRC operator is told `You must be oper'd to use this
   command`, whatever the command.
5. A command the oper holds no right to: `You don't have access to that command`.
6. A suspended oper: `Sorry, you are suspended`, told to an IRC operator only.
7. A disabled command: `Sorry, this command is currently disabled`.
8. Too few arguments: the line is audited and logged to the msgchan like a command that runs (unless the command is
   marked `-nl`), then answered `Usage:  <command> <arguments>`, under the name the command answers to (its new
   name once COMMANDS `-na` renamed it). A command whose arguments are wrong in another way answers the same line.

An oper has one of five **levels**: UHS, OPER, ADMIN, SMT, CODER, lowest first. A level holds the commands whose level
in the [command table](#commands) is at or below it. ADDCOMMAND and REMCOMMAND add or remove single commands for one
oper (or, with the `-all` flags, a whole level), and the `commands` table (COMMANDS) changes a command's need-op,
logging, name and the lowest level it may be granted to; the `-all` flags are CODER only, and a CODER may hand out
any command, even one it was denied. Managing opers follows GNUWorld:

- Below SMT an oper manages only opers of a lower level, and only of its own server, except that SUSPEND and
  UNSUSPEND check no server. An oper may change its own MODUSER options, and lower its own level, but not reset its own
  rights.
- From SMT up only a higher level is refused: an SMT manages SMTs, a CODER every oper. REMUSER still needs a lower
  level below CODER, and MODUSER `-ua` and `-uf` (to a level at or above the actor's) too; a CODER may remove any oper
  and reset or set anyone's rights and level.
- ADDUSER needs ADMIN; below SMT only a lower level, from SMT up up to the actor's own. A new ADMIN needs a server.
  Naming a server (ADDUSER, MODUSER `-s`) needs SMT. MODUSER `-uf` and SUSPEND `-l` offer no UHS.
- REMCOMMAND never takes ADDCOMMAND from a CODER. A suspension set with `-l <level>` can be lifted only by that level
  or above.

An IRC operator who joins one of the oper channels is opped there. Replies are NOTICEs when the oper's `use_notice`
flag is set (`MODUSER -mt n`), PRIVMSGs otherwise.

### Single sign-on

As GNUWorld's ccontrol does for a client logged in to an oper's account, mod.ccontrol tells a client it recognises as
an oper (by account and account ID, as above) that is an IRC operator:

```
Authentication successful as alice!
```

(GNUWorld's text, with its trailing space), or for a suspended oper `Authentication successful as alice, however you
are currently suspended `. The msgchan gets `(alice) - <nick!user@host> - AUTHENTICATED (<server>)`. When other
clients are authenticated as the same oper, the new client is also told `The following clients are already
authenticated as alice:` and `    <nick!user@host> (<first label of its server>.*)` for each, and each of them `New
authentification as you (alice) by <nick!user@host>` (GNUWorld's spelling). The lines are NOTICEs or PRIVMSGs by the
oper's `use_notice`.

It happens when a client connects logged in, logs in, or becomes an IRC operator while logged in, and for every
client on the network when the module becomes ready (as GNUWorld's burst). A client that is not an IRC operator is
not told: GNUWorld authenticates one through the oper's host masks, which are not ported yet; a client the member opers for
[auto_op](#remote-oper-auto_op) is told once it is opered. A client is told once per login: it is told again after it
logs out and in, after it changes account, and after the member lost its link (as GNUWorld loses the clients of a
split), but not after a hot upgrade, which carries who was told.

GNUWorld's storing of a missing account ID (with its two notices) is not ported: RustWorld stores the ID when the
oper is made and never binds one later.

### ADDUSER of an offline account

ADDUSER needs the account's ID. A client logged in to the account with a non-zero ID gives it; when nobody is, the
module looks it up through the core (`ctx.account_id`, [modules.md](../modules.md#account-ids)):

1. the network's policy backend (cservice-api), asked through a member with `[policy]`; needs `account.lookup`;
2. when that is unavailable and `[member] channel_service` names the channel service's server
   ([config.md](../config.md#member-required)), GNUWorld's X, asked `XQUERY ISUSER +<account>`; needs `query.xquery`.

The oper is added with the ID found. Otherwise ADDUSER refuses with `<account> must be logged in to an account with
an ID to be added (<why>)`, the reason being `no such account` (the backend or X says so), `account lookup unavailable:
policy backend: ...; channel service: ...` (each source's reason) or `account lookup timed out` (no answer within
30 s). While it waits, the module's other commands wait behind it.

## Remote oper (auto_op)

An oper whose `auto_op` flag is on (`MODUSER <account> -autoop on`, SMT and up; ADDUSER starts it off) is made an IRC
operator by the member's server when mod.ccontrol recognises one of its clients that is not an operator yet, as
GNUWorld's AutoOp does at LOGIN: a client that connects logged in to the oper's account, a client that logs in to it
(or whose account changes to it), and every such client already on the network when the module becomes ready or
resyncs. A suspended oper is not opered. The client sees `MODE <nick> +o`, `381` and the class notice, and `WHOIS`
shows `313`; the msgchan gets `(<account>) - <nick!user@host> - REMOTE OPER (+o <class>)`. Once opered, the client gets the
[single sign-on](#single-sign-on) notice and the msgchan its `AUTHENTICATED` line; `REMOTE OPER` is logged once.

**Operator classes by level.** `[oper_classes]` in `modules/ccontrol.toml` names the network operator class each
level gets:

```toml
[oper_classes]
oper = "oper"
admin = "admin"
smt = "admin"
coder = "admin"
```

The keys are the levels (`uhs`, `oper`, `admin`, `smt`, `coder`); a level without an entry gets `oper`, ircu3's
default class, which `rustworld grant` then lists first (the grant's default), so a table naming only `coder` gives
the other levels `oper`, not the CODER class. The class names are checked by the network, not here: a class the member's
grant does not list is refused (`operator class not granted`), logged at WARN once per class (not once per client),
and that client is not asked again for it until its level's class changes or it reconnects. When an oper's level
changes (MODUSER `-uf`) while one of its clients is opered by the member, the client is re-classed at once (no
message to the client; its privileges follow the new class): `REMOTE OPER class changed to <class>`.

**Deoper.** A client the member opered is deopered (`-o`, logged `REMOTE DEOPER (-o): <why>`) when it logs out or its
account changes to one that is not the oper's, when the oper is removed (REMUSER) or suspended, and when its
`auto_op` is switched off. Only clients the member opered are touched: an operator who opered with `OPER`, through a
services login or through another service keeps its status, also when its account is an oper's. A client that drops
the status itself (`MODE -o`) is opered again only when it is recognised again. Switching `auto_op` on, or lifting a
suspension, opers nobody at once; the flag acts at the next recognition.

**In flight.** One `+o` or `-o` is sent per client at a time. A change while one awaits its answer (a logout, a level
change, a removal) is acted on once the answer comes, so a client that logs out while its `+o` is on the way is
deopered once the `+o` is confirmed. A `+o` or `-o` that gets no answer in time is sent again if it is still wanted.

**Requirements.** The module asks for `user.opmode` (an old `scopes` key in its `[[module]]` entry must not leave it
out), and the signed network config must grant the
member `user.opmode` with a non-empty `oper_classes` (ircu3 `e2b7d8f` or later). Every class the opers' levels ask for must be in the grant's
`oper_classes`, `oper` included when a level has no `[oper_classes]` entry: a class the grant lacks is never asked
for (it would only be refused, and the grant's default class may be a higher one), and a WARN names it once; a
client the module opered with another class whose level moves to such a class is deopered. Without them the feature is inert:
nothing is sent, and the module logs one WARN saying what is missing (`auto_op is inert: ...`) once some oper has
`auto_op` on.

**Log copies.** Every line the module logs to the msgchan is also sent to each online oper with `get_logs` (`MODUSER
-gl on`) who is not suspended, as a NOTICE or PRIVMSG by its `use_notice` flag, the oper who caused the line included.
New opers start with it off, as GNUWorld's ADDUSER adds them; opers added before keep their setting.

**Flood control.** A sender who is neither a known oper nor an IRC operator, and an oper who sends a command that
needs an IRC operator without being one, is charged 4 points per message (5 per CTCP); more than 20 points before 5 s
of quiet pass gets an ignore of 15 minutes, kept by the module only (no SILENCE on the network), logged to the msgchan
as `Added <nick!user@host> to my ignore list` and `[FLOOD MESSAGE: <nick> has been ignored]`. LISTIGNORES shows the
ignores and REMIGNORE lifts one. Opers are never ignored.

**Maintenance.** Every `maintenance_interval` the module lifts the suspensions that ended, logging GNUWorld's one
count line `[Refresh Suspend] - <n> expired` to the msgchan, deletes the rows of expired G-lines without a line (as
GNUWorld, which no longer logs them), gives up channel G-lines the network never answered, and drops ended flood
ignores (`[Refresh Ignores] - <n> expired`).

**Busy service.** Commands wait in a bounded queue for the module task. When it is full (the database or the network
is slow), the command of a known oper is dropped and answered `The service is busy and could not run your command;
please try again in a moment`, at most once per sender every 5 s; an unknown sender gets nothing. An HTTP API request
met the same way answers `503`. Registration checks never wait in this queue (see below). A log line to copy to the
opers with `get_logs` that meets a full queue is not copied (nothing else is lost with it); once the queue has room
again the module logs `the module task was behind; <n> log lines were not copied to the opers with get_logs`.

## Connection limits

mod.ccontrol holds clients to per-network-block limits (GNUWorld's "ISPs"). `LIMITS` manages **limit groups**, each
with netblocks, a limit on connections and one on connections with the same ident, and the prefix clients are
counted on (`LIMITS addisp isp 10 64`: a cidr up to 32 is the IPv4 prefix, above 32 the IPv6 prefix; `chccidr
<group> <cidr>` reads its cidr the same way, and `chccidr <group> <v4 bits> <v6 bits>` sets both). The flag subcommands
(`forcecount`, `glunidented`, `active`, `nogline`, `group`) take GNUWorld's `yes`/`no`, and `on`/`off` too. `LIMITS
list`, `list-old`, `info`, `userinfo` and `ipinfo` show the groups and what they count, in GNUWorld's formats; `list-old`
and `info` show the prefix of the family a group has netblocks of, both when it has netblocks of both families or
none. `clearall -f` removes every group.
`CONFIG` sets the length of the automatic G-lines and the burst pacing.

- **Shared netblocks.** As in GNUWorld, a netblock may belong to several groups; a group holds a block once.
  A client is held to every group of the narrowest active block that contains it (and to wider `forcecount`
  groups), so groups sharing a block each apply. `LIMITS delnetblock <group> <cidr>` takes a block from that group
  only.
- **Default groups.** A fresh install starts with GNUWorld's stock groups: `default32` (5 connections per IPv4 /32,
  `forcecount`) and `default24` (50 per /24) on `0.0.0.0/0`, `default64` (4 per IPv6 /64) and `default48` (25 per
  /48) on `::/0`, each with an ident limit of 5. An install from before these defaults (one with opers, or whose
  first `default32` and `default64` were changed) keeps its groups.

- **Checks are answered on a fast path.** The module holds the module that answers connection checks
  (`query.answer`; only one module may). Its runner answers each registration check at once from the limit tables
  and the network state, and never queues it behind a command, the API or maintenance, so a slow database cannot make
  clients wait out ircu3's check timeout. A client over the **connection** limit of any active group it is held to is
  refused with `Connection limit exceeded from <ip>` and the `url_excessive_conn` text, `nogline` or not (as in
  GNUWorld, `nogline` only stops the automatic G-lines). Counts are recomputed from the connected users of the network
  state, never kept as counters; as in GNUWorld, whose check client is dropped once answered, checks still being
  answered do not count, and the first client of a counting block passes whatever the limit (0 included). Idents are
  compared exactly, as GNUWorld's ident map keys are.
- **Service addresses are not clients.** A check or connect from an unspecified address (`0.0.0.0`, `::`, which
  GNUWorld's services carry) or a loopback one (`127.0.0.0/8`, `::1`) is never held to the limits or G-lined.
  Loopback is the address every RustWorld member gives a pseudo-user or clone without one of its own: several members
  can share it, and a G-line on it would remove all their services. The trade-off: a real client whose ircu3 server
  reports a loopback address for it (one behind a local proxy or TLS terminator that does not pass the client's own
  address on) is not held to the limits either. A user on this member's own server is skipped
  too, whatever its address (mod.cloner's clones with an IP for a host); the member is told apart by its name in the
  network config, as for the oper channels. While the config does not name this member, its own users cannot be told
  apart and are held to the limits like any client (those with a loopback address excepted); a WARN says so once.
- **Checks fail open.** If the module cannot take a check (its inbox is full, or the module is not running) the core
  answers `OK` itself, writes a WARN on `rustworld::core` (at most once per 10 s) and counts it in
  `checks_failed_open` of the module in `rustworld ctl status` ([Core endpoints](../api.md#core-endpoints)). A rising count means
  clients are getting in unchecked.
- **After connect.** A client that got in over a limit (a failed-open check, or an ident excess, which never
  refuses) has its whole clone prefix G-lined automatically for `CClonesGTime`, for every limit exceeded, as GNUWorld's
  `handleNewClient`: `*@<prefix>` for too many connections, `<ident>@<prefix>` for too many with one ident (a group
  with `is_group`: each of its netblocks). `-GTime` does not change that length (GNUWorld's `maxGlineLen` only seeds
  `CClonesGTime`). A group with `nogline` only reports. Each automatic G-line carries a tracking id (its reason ends
  ` - ID: <id>`) and is stored in the G-line table at once, set by the pseudo-user's nick, and recorded in the audit
  log as `AUTOGLINE` (GNUWorld's command log); LASTCOM shows it. The row is kept by a `Resync` for 15 s after it is
  stored, while the network may not show the G-line yet.
- **Unidented clients** (ident starting with `~`) of a group with `glunidented` are **reported only**, never refused
  or G-lined. GNUWorld meant to G-line them, but its connection-count comparison overwrote that decision and an
  unidented entry never fails it; the flag keeps that observed behaviour so existing tables mean the same here.
  GNUWorld's `url_install_identd` text only went into those G-lines, so it is not a config key. As in GNUWorld, a
  group with `nogline` does not report its unidented clients either.
- **Reports.** Refused registrations (`R(i)`, `R(u)`, `R(d)` lines) go to the log target `module::<instance>::limits`
  (the limitschan) every time. The excesses reported after connect instead of being G-lined (`Excessive connections
  ... (will _NOT_ GLINE)` for a `nogline` group's, unidented clients) go to the main log target `module::<instance>` (the msgchan), as GNUWorld sends them to its message
  channel. They are throttled to one per limit group and mask per `excess_report_interval` (default 8 hours, as
  GNUWorld), unless the count grew by 100 since the last one (unidented reports carry no count, so only the interval
  applies).

Users who were connected before the instance loaded are taken as already evaluated, so a load or relink does not
report every block of the network that is over its limit.

## Commands

Command names are case-insensitive, and channel names may be given without the leading `#`. `HELP` lists the commands;
`HELP <command>` shows one. **Level** is the default; ADDCOMMAND, REMCOMMAND and COMMANDS change what an oper or a
command needs. Every command except HELP and ANNOUNCE needs an IRC operator. Every command except HELP is audited, and
logged to the msgchan unless an oper marked it `-nl`.

**Opers and rights**

| Command | Level | Does |
|---|---|---|
| `ADDUSER <account> <uhs\|oper\|admin\|smt\|coder> [server]` | ADMIN | Add an oper by services account and its account ID, taken from a client logged in to it or else looked up ([ADDUSER of an offline account](#adduser-of-an-offline-account)), on your server unless an SMT or above names another; a new ADMIN needs a server |
| `REMUSER <account>` | ADMIN | Remove an oper |
| `MODUSER <account> <option> [value] [<option> [value]] ...` | OPER | Change an oper: `-s <server>`, `-gl on\|off` (receive logs), `-op on\|off` (must be an IRC operator), `-ua` (reset rights to the level's), `-uf <oper\|admin\|smt\|coder>`, `-e <email>`, `-mt m\|n` (message or notice), `-autoop on\|off` (made an IRC operator when recognised, see [Remote oper](#remote-oper-auto_op)); an unknown option is skipped |
| `ADDCOMMAND [-fr] <account\|-allopers\|-alladmins\|-allsmts\|-allcoders> <command>` | ADMIN | Grant an oper one command beyond its level; an `-all` flag in place of the account grants it to every oper of that level and above; `-fr` adds it even below the command's minimum level (SMT and above) |
| `REMCOMMAND <account\|-allopers\|-alladmins\|-allsmts\|-allcoders> <command>` | ADMIN | Take a command away from an oper (same `-all` flags in place of the account) |
| `SUSPEND <account> <duration> [-l level] <reason>` | ADMIN | Suspend an oper for a duration; with `-l` only an oper of that level or above can lift it |
| `UNSUSPEND <account>` | ADMIN | Lift a suspension |
| `LISTUSERS [-l CODER\|SMT\|ADMIN\|OPER\|UHS]` | OPER | List opers; `-l` (repeatable) keeps those levels |
| `COMMANDS <-ds\|-en\|-no\|-nl\|-na\|-ml> <command> [value]` | CODER | Change a command: `-ds` disable, `-en` enable, `-no on\|off` need IRC operator, `-nl on\|off` leave out of the logs, `-na <name>` rename (the old name stops working; the canonical name renames it back), `-ml <level>` lowest level it may be granted to |

**G-lines**

| Command | Level | Does |
|---|---|---|
| `GLINE <user@host\|nick> [duration] <reason>` | OPER | Set a G-line, from the member's server, with the reason `[<users hit>] <reason> - ID: <tracking id>`. At most 3 days; at most 24 h on an IPv4 or host-name wildcard host or an IPv4 address block (2 h when the user part is a wildcard too). Refused: a host wider than an IPv4 /24 (`10.1.*` included) or an IPv6 /48, a wildcard host with an ident (`user@*.example`), an address block not written canonically (`10.1.2.3/24`: the reply suggests `10.1.2.0/24`), a mask matching a network service. Needs FORCEGLINE: an address block, an IPv6 mask shorter than /64, more than 255 users hit, a current IRC operator hit. A host covering an address an IRC operator opered from is stopped once, naming that operator; the same oper sending it again within 5 minutes sets it |
| `FORCEGLINE [-fu] <user@host> [duration] <reason>` | ADMIN | As GLINE for the FORCEGLINE cases; up to 14 days (`-fu`: 100 days, SMT and above). The width limits and the operator address rule are GLINE's |
| `SGLINE [-rn] <user@host> [duration] <reason>` | CODER | A G-line past GLINE's limits, down to an IPv4 /8 or an IPv6 /16 when the user part is all wildcards (any host with an ident); `-rn` G-lines a real name (`$R` mask) |
| `REMGLINE <user@host>` | OPER | Remove a G-line; an address block is looked up written canonically. A mask GLINE refuses as too wide is REMSGLINE's |
| `REMSGLINE [-fr] <user@host>` | CODER | Remove the G-line on exactly the mask, including ones REMGLINE refuses; `-fr` removes the stored G-lines the mask matches, a bounded number at a time |
| `SCANGLINE <mask>\|ID <trackingid>` | OPER | Search the stored and network G-lines by mask or by tracking id |
| `GCHAN <#channel> <duration\|-per> <reason>` | CODER | G-line a channel name (no wildcards) for a duration, or `-per` for good; the reason is sent as given, with ` - ID: <tracking id>` |
| `REMGCHAN <#channel>` | CODER | Remove a channel G-line |
| `SCHANGLINE [-u] <#channel> [duration] <reason>` | CODER | G-line the address of every member of a channel (`-u`: only unidented members). Takes at least two words after the channel (three arguments, four with `-u`). Each reason is sent as given, with ` - ID: <tracking id>`. A member on an address an IRC operator opered from stops it once, naming both; the same oper sending it again within 5 minutes sets it |
| `FORCECHANGLINE [-u] <#channel> [duration] <reason>` | ADMIN | As SCHANGLINE with GNUWorld's safety checks: refuses a channel holding an IRC operator or a service, a NOMODE channel and anything over 24 h |

**Connection limits**

| Command | Level | Does |
|---|---|---|
| `LIMITS <list\|list-old\|info\|addisp\|addnetblock\|delisp\|delnetblock\|clearall\|chlimit\|chilimit\|chname\|chemail\|forcecount\|glunidented\|active\|nogline\|group\|chccidr\|userinfo\|ipinfo> [arguments]` | CODER | Manage limit groups and their netblocks; see [Connection limits](#connection-limits). `list-old [-e]` lists every group as `info` shows one (`-e` adds the contact addresses); `clearall -f` removes every group and its netblocks |
| `CONFIG [<-GTime\|-CClonesGTime\|-GBCount\|-GBInterval\|-SGline> <value> ...]` | CODER | Show or set the runtime settings. `-CClonesGTime` (30 minutes to 2 days) and `-GTime` (5 minutes to 2 days) both set the length of the automatic G-lines for excess connections: in GNUWorld GTime only stands in for CClonesGTime. A G-line set without a duration lasts the config's `default_gline`, which no setting changes (the unused `gline_default_time` setting is gone). Also `-GBCount`, `-GBInterval`, `-SGline` |

**Servers**

| Command | Level | Does |
|---|---|---|
| `ADDSERVER <server> [-nr]` | SMT | Track a server of the network config (`-nr`: do not report it missing) |
| `REMSERVER <server>` | SMT | Stop tracking a server |
| `LEARNNET` | SMT | Track every linked member of the network not tracked yet, except this one |
| `CHECKNET` | OPER | List the tracked servers that are not linked and whose missing reports are on, with how long ago they split, and their total |
| `JUPE <server> <reason>` | ADMIN | Jupe a server |
| `UNJUPE <server>` | OPER | Remove a jupe |

**Channels**

| Command | Level | Does |
|---|---|---|
| `MODE <#channel> <modes> [arguments]` | OPER | Change channel modes (the string is checked first) |
| `OP <#channel> <nick> [nick] ...` | OPER | Op users, as the server |
| `DEOP <#channel> <nick> [nick] ...` | OPER | Deop users (never a network service) |
| `MODERATE <#channel>` | OPER | Set `+m` |
| `UNMODERATE <#channel>` | OPER | Remove `+m` |
| `INVITE <#channel> [nick]` | OPER | Invite you, or `nick`, to the channel |
| `KICK <#channel> <nick> <reason>` | OPER | Kick a user (never a network service) |
| `TOPIC <#channel> [topic]` | OPER | Set the topic as `(<nick>) <topic>`, or clear it; refused when that is longer than 145 bytes |
| `REOP <#channel> <nick>` | OPER | Deop everyone, then op one user |
| `CLEARCHAN <#channel> [modes\|ALL\|-d]` | OPER | Clear modes (default `obklimrDZ`, `ALL` `obklimnsptrDCcuMZ`, or the letters given); `-d` instead sets `+i` and kicks everyone but services, paced, clearing no mode |
| `NOMODE <ADD\|REM> <#channel> [reason]` | SMT | Add or remove a channel on the NOMODE list, where the channel commands above refuse to act |

**Information**

| Command | Level | Does |
|---|---|---|
| `WHOIS <nick>` | OPER | One user on the network |
| `USERINFO <account\|server mask> [-cl]` | OPER | The opers matching an account or server mask; `-cl` lists their commands |
| `SCAN [-v] [-i] -h\|-fh <host> \| [-v] [-i] -n <realname>` | OPER | Count or list (`-v`, first 15) users by host or real name; `-i` adds an ident report |
| `CHANINFO <#channel>` | OPER | One channel: modes (the key included), creation time, member counts and topic; a CODER also gets the members |
| `LIST <glines\|servers\|nomodechannels\|limits\|channels\|key\|modes\|topic\|topicby> [arguments]` | OPER | List `glines`, `servers`, `nomodechannels`, `limits`, or `channels` by `key`, `modes`, `topic` or `topicby` |
| `MAXUSERS` | OPER | The highest user count seen |
| `STATUS` | CODER | The module's diagnostics |
| `LASTCOM [lines] [days]` | OPER | The latest audited commands, oldest first (default 20, at most 100); with `days` (at most 365), the first `lines` commands from `days` days back on, newest first, as in GNUWorld |
| `LASTCOMM [lines] [days]` | OPER | The same as LASTCOM, as in GNUWorld: a command of its own with its own COMMANDS settings (rename, disable, need-op and so on), that holds LASTCOM's right. ADDCOMMAND or REMCOMMAND on either changes both |
| `LISTIGNORES` | OPER | The flood ignores |
| `REMIGNORE <nick\|host>` | ADMIN | Lift a flood ignore |
| `HELP [command]` | UHS | Help for a command; needs no IRC operator status, and is left out of the logs |

**Messages and control**

| Command | Level | Does |
|---|---|---|
| `ANNOUNCE <message>` | UHS | Global notice from the temporary user `announce_nick`; open to UHS and needs no IRC operator status |
| `SAY <-s\|-b> <#channel\|nick> <text>` | CODER | Send a PRIVMSG to a channel or nick, from the server (`-s`) or the pseudo-user (`-b`) |
| `DO <-s\|-b> <#channel\|nick> <text>` | CODER | As SAY, as a CTCP ACTION |
| `SHUTDOWN <reason>` | CODER | Stop the daemon (the module has core control) |

Channel actions, G-lines, jupes and kicks come from the member's server or from the pseudo-user, as in GNUWorld
([Who makes the change](#who-makes-the-change)); either way the pseudo-user needs no ops. Each
reply says what was done once the network confirms it, and what went wrong when it refuses or does not answer in
3 s. A channel name longer than 300 characters (GNUWorld's `channel::MaxName`) gets GNUWorld's `Channel name can't be
more than 300 characters` (MODE: `Channel can't be more than 300 characters`; CLEARCHAN ends it with a period; MODE,
UNMODERATE and KICK go on after it, as GNUWorld's do). Channels are looked up as typed; only KICK adds a missing `#`.
A channel on the NOMODE list refuses MODE, OP, DEOP, MODERATE, UNMODERATE, KICK, REOP and CLEARCHAN. MODE passes its
mode string to the network as given. Users with `+k` (network services) are never kicked, deopped or G-lined;
CLEARCHAN `-d` tells the other services `OPERPART <channel>`.

## Who makes the change

Each act comes from where GNUWorld's ccontrol makes it:

| Act | From |
|---|---|
| joining the oper channels: opped, with `oper_channel_modes` | the pseudo-user's burst join (as GNUWorld's `BurstChannels`) |
| INVITE | the pseudo-user only (an invite comes from a user; while the pseudo-user is off the network INVITE answers that it cannot invite) |
| KICK on an oper channel | the pseudo-user |
| KICK elsewhere | the member's server |
| CLEARCHAN `-d`: the kicks | the pseudo-user |
| CLEARCHAN `-d`: `+i`; CLEARCHAN's modes | the member's server |
| opping an IRC operator who joins an oper channel | the pseudo-user (`MODE +o`) |
| CLEARCHAN `-d`: `OPERPART <channel>` to the other services | the pseudo-user (a PRIVMSG) |
| MODE, OP, DEOP, MODERATE, UNMODERATE, REOP, TOPIC | the member's server |
| G-lines, jupes, remote oper (auto_op) | the member's server |

The pseudo-user acts on the network grant's authority (ircu3's `pseudo_act`), not as a channel operator: it needs no
ops and no seat on the channel, and clients and P10 servers see its nick as the source, as GNUWorld's bot. While it is
not on the network (before it is introduced, or after a nick collision), its acts come from the member's server.
Either way an act needs the matching scope in the network grant ([Network grant](#network-grant)), and a refusal by
the network is shown to the oper with its reason. ANNOUNCE's temporary user needs the network grant to
allow the nick `A` and `max_pseudo_users` of at least 2; if `A` is taken or the grant does not allow it, the notice
comes from the pseudo-user and the oper is told why.

## Network grant

What the network config must grant the member for mod.ccontrol alone, printed by `rustworld grant` for the example
config with mod.ccontrol the only module enabled (its example file: `nick = "UWorld"`, `umodes = "+iodkw"`,
`announce_nick = "A"`, no `[oper_classes]`). With other modules, run the command on your config: it combines them
([Joining a real ircu3 network](../operating.md#the-grant-rustworld-grant)).

<!-- The block below is the output of `rustworld grant` for the example config with only this module enabled; a test checks that they match. -->
<!-- rustworld grant: ccontrol -->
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
    "server.notice",         # ccontrol: SAY -s and DO -s, sent by the server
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

- `scopes`: each line names the commands that need it, whether the act comes from the member's server or the
  pseudo-user ([Who makes the change](#who-makes-the-change)). `channel.burst` puts the pseudo-user into its oper channels opped with
  `oper_channel_modes`, as GNUWorld's ccontrol bursts its bot in; without it the channels are joined plainly and the
  pseudo-user is not opped.
- `pseudo` and `nicks = ["A", "UWorld"]`: the pseudo-user (`nick`) and ANNOUNCE's temporary user (`announce_nick`).
  Without `A` in the grant, announcements come from the pseudo-user.
- `max_pseudo_users = 2`: the pseudo-user and, while an announcement is sent, the temporary user.
- `umodes = "oiwdk"`: the pseudo-user's `+iodkw`, GNUWorld's (invisible, shown as an IRC operator, deaf, network
  service, wallops); the temporary user carries `+ik`. A grant without `o` or `w` makes the network refuse the
  pseudo-user: the daemon warns at start, and `umodes` in `modules/ccontrol.toml` can ask for fewer.
- `query.answer` and the `[[registration.check]]`: the connection limits. Each new client is held (soft) until the
  module answers its `dronecheck` query, at most 5 s; an unreachable member lets the client in, as the module itself
  fails open. Only one module may hold `query.answer`.
- `user.opmode` and `oper_classes`: [remote oper](#remote-oper-auto_op). The classes are the values of
  `[oper_classes]`, the lowest level's first, after `"oper"` (ircu3's default class, which a level without an entry
  gets) when some level has no entry; `"oper"` goes first then, as the grant's default. With no `[oper_classes]`, only
  `"oper"`, which every oper with `auto_op` then gets. The network config must define the classes. Leave `user.opmode` and `oper_classes` out where no oper uses `auto_op`.
- `account.lookup` and `query.xquery`: [ADDUSER of an offline account](#adduser-of-an-offline-account). Without them
  ADDUSER adds only accounts someone is logged in to; `query.xquery` is used only with `[member] channel_service`.
- `user.tls.fingerprint` (rules version 2): WHOIS shows a TLS user's certificate fingerprint. Optional: without it
  (or on a network below rules 2) WHOIS leaves the `Fingerprint:` line out and the daemon warns at start. Grant it only
  once every member of the network runs a build that knows rules 2's scopes.

## Differences from GNUWorld

Only these, each decided by the user; everything else follows GNUWorld's code and texts (see
`specs/ccontrol-parity-ledger-1.md` and `-2.md`).

- **Account-only authentication.** There is no LOGIN, NEWPASS or password, and no host masks: the services account and
  its account ID are the identity ([Access and levels](#access-and-levels)). A client whose account has no ID is no
  oper, where GNUWorld let one through. Nothing suspends an oper automatically; only SUSPEND does. An IRC operator
  with no oper record gets `Sorry, you must be logged in to an oper account to run this command` and no CTCP answer.
  [Single sign-on](#single-sign-on) is GNUWorld's, its SSO flag always on; the host masks are not ported yet, so it
  tells IRC operators only.
- **Silence to non-opers.** An unknown word from a client that is neither an oper nor an IRC operator is not answered
  and is charged flood points (GNUWorld answers `Unknown command`).
- **Rights follow the level.** An oper holds the rights of its current level plus per-oper overrides, so a level
  change applies at once (GNUWorld fixes bitmasks when the oper is added, until `MODUSER -ua`). The commands that share
  a bit in GNUWorld share a right here, and ADDUSER cuts the new oper's access-mask rights to its adder's.
- **Flood ignores** are kept by the module (GNUWorld sent SILENCE to the server).
- **Server list.** ADDSERVER accepts only a member of the network config, linked or not. Server pings, time sync and
  version polling are not ported, so LIST servers shows no version or lag; CHECKNET has no split reason; the report of
  an untracked server linking names no uplink ("via").
- **Temporary nick `A`.** ANNOUNCE speaks as a temporary user, as GNUWorld's `A` did, falling back to the pseudo-user.
- **LIMITS.** A group holds both IPv4 and IPv6 netblocks, so it has a counting prefix for each (`addisp`'s `<clones
  cidr>` up to 32 sets the IPv4 one, above 32 the IPv6 one). Unidented clients are reported, never G-lined.
  Loopback addresses are never held to the limits.
- **G-lines.** No G-line may hit a network service (`+k`). Durations take the compound forms (`1d12h`) and a malformed
  one is refused. Channel G-line reasons are held to 255 characters like GLINE's. GLINE, GCHAN, SCHANGLINE, MODE,
  OP, DEOP, MODERATE, UNMODERATE, INVITE, TOPIC, REOP and CLEARCHAN confirm what they did, and KICK's notice comes once
  the network confirms the kick. The `[n]` user count of a channel G-line is counted when it is queued. GCHAN refuses
  a channel name with a wildcard (`*` or `?`): `#*` would ban every channel. REMGCHAN still removes one.
- **Suspended opers are told.** An IRC operator who is suspended gets `Sorry, you are suspended`; GNUWorld's inverted
  condition tells only a service (`+k`) and leaves opers in silence.
- **Remote oper (auto_op)** removes the `+o` it gave when the oper logs out, changes account, is removed or suspended,
  or has `auto_op` turned off, and re-classes on a level change; an operator who opered himself is never deopered.
- **WHOIS shows the account ID** of a logged-in user: `<nick> is authed as [<account>] (ID <id>)` (GNUWorld names the
  account only); the ID is left out when the network does not know it.
- **WHOIS names the operator class** of an IRC operator: `<nick> is an IRCoperator (class <class>)`, the class of its
  operator grant (GNUWorld's line has no class; the user's request of 2026-12-26).
- **WHOIS shows P10 numerics only for P10 users.** A user on the P10 side keeps GNUWorld's `Numeric: <YYXXX>,
  UserModes: <modes>, Server Numeric: <YY> (<server>)`, its P10 server's numeric and name. A native mesh user has no
  real P10 numeric (only the numnick the border gives it), so its line is `UserModes: <modes>, Server: <server>` (the
  user's request of 2026-12-26).
- **CONFIG `-GBCount` and `-GBInterval`** refuse 0: the network's pacing sends at least one G-line per interval of at
  least a second.
- **Not ported:** passwords, notes, opernews, exceptions, the comlog table (the audit log replaces it), the `GetLAG` and
  SSO flags (USERINFO leaves them out), the mailed reports and iauth, and real hosts and the nick time of WHOIS where
  the network state has none. WHOIS shows a TLS user's `   Fingerprint: <AA:BB:...>` line as GNUWorld does when the
  grant holds `user.tls.fingerprint` (see [Network grant](#network-grant)); without the scope it is left out.

## Importing from GNUWorld

`ccontrol-import` (built from `crates/mod-ccontrol`) copies a GNUWorld ccontrol database into the module's schema:

```
export CCONTROL_IMPORT_FROM=postgres://gnuworld:secret@oldhost/ccontrol
export CCONTROL_IMPORT_TO=postgres://rustworld:secret@localhost/ccontrol
cargo run --release -p rustworld-mod-ccontrol --bin ccontrol-import -- --dry-run
```

- `CCONTROL_IMPORT_FROM` is the GNUWorld database (only read); `CCONTROL_IMPORT_TO` the database the instance's pool
  points at. The same URLs can be given as `--from` and `--to`, but command-line arguments are visible to every user
  in the process list (`ps`), and these URLs usually carry passwords: prefer the environment variables. Error
  messages never print the URLs.
- The source is read in one read-only, repeatable-read transaction, so the import sees a consistent snapshot even if
  GNUWorld is still running. The tool applies the module's migrations to the target first (as a load would), then
  writes everything in **one transaction**.
- `--dry-run` rolls that transaction back: it prints what would be imported and writes no data. The migrations are
  still applied (they create the schema and its tables with their default rows) and stay applied.
- A target that already has opers is refused. `--force` imports anyway: rows already there are updated (matched by
  account, mask, name or key), and **the rights of every imported oper are reconciled**: that oper's rights overrides
  that the GNUWorld masks do not call for are deleted, so the result grants exactly what GNUWorld granted. This is
  the only deletion the import does; opers, rights of opers not in the source and every other row are left alone.
- The output lists the rows written per table and **every source row left out, with the reason**. Read it before you
  drop the dry run.

What is carried over:

| GNUWorld | RustWorld | Notes |
|---|---|---|
| `opers` | `opers` | Keyed by `account`, lowercased, with its account ID from `accountts`; rows without a usable services account, without an account ID (`accountts` 0), deleted rows and rows with no level flag are skipped and listed (add those opers with ADDUSER). Level = the highest of `isUHS`..`isCODER`. `server`, `needOP`, `autoop`, `getLOGS`, `notice` (as `use_notice`) and `email` are kept, and a suspension still running with its level, setter and reason |
| `opers.access`, `opers.saccess` | `oper_rights` | The command bits are compared with the defaults of the oper's level; only the differences become grant or deny overrides. Commands that share a bit in GNUWorld (GCHAN and REMGCHAN, SAY and DO, LIST and LISTUSERS) move together. With `--force`, the oper's other overrides are removed |
| `glines` | `glines` | Only G-lines still in force; a channel G-line with expiry 0 is permanent. `TrackingId` is kept, or a new id is made |
| `servers` | `servers` | `Name` (lowercased), `ReportMissing`, `LastConnected` as last linked, `SplitedOn` as last split |
| `ipLISPs` | `limit_groups` | `clonecidr` up to 32 is the IPv4 counting prefix (IPv6 keeps /64), above 32 the IPv6 one (IPv4 keeps /32), as LIMITS ADDISP does. An ident limit of 0 (none) becomes the connection limit; a connection limit of 0, a `clonecidr` above 128 or a name that LIMITS would refuse (more than 32 characters, spaces or control characters) skips the group. Groups named like the stock `default32`, `default24`, `default48` and `default64` update them |
| `ipLNetblocks` | `limit_netblocks` | Blocks that do not parse or belong to a skipped group are skipped and listed. A block shared by groups is imported for each of them (GNUWorld's `default24` and `default48` share `0.0.0.0/0` and `::/0` with `default32` and `default64`) |
| `BadChannels` | `nomode_channels` | Names casefolded |
| `Misc` | `settings`, `max_users` | `GlineBurstCount`, `GlineBurstInterval`, `CClonesGTime` (seconds) and `SGline` become the CONFIG settings, checked as CONFIG checks them. `GTime` becomes the automatic G-line length only when `CClonesGTime` is missing, as GNUWorld falls back to it; otherwise it is skipped. `MaxUsers` becomes the user record (kept, and counted, only if higher than the target's) |
| `commands` | `commands` | Only where it differs from the built-in defaults: the alias (`Name`), disabled, need-op, no-log and the minimum level. Commands RustWorld does not have (LOGIN, NEWPASS, TRANSLATE, ...) and aliases that clash with another command are skipped and listed |

Not imported: oper passwords and host masks (there is no LOGIN), notes, opernews, the command history (`comlog`),
exceptions, help texts, the `GetLAG` and SSO oper flags, the servers' uplink, numeric, version and split reason, the
`Misc` values RustWorld has no setting for, and edits to the `commands` table's `Flags` and `SAccess` columns (which
mask bit a command is checked against: RustWorld's rights are per command, and the masks are read with GNUWorld's
built-in assignment).
