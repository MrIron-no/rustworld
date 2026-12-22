# mod.dronescan

The drone scanner, ported from GNUWorld's `mod.dronescan`. How modules work in general is in
[modules.md](../modules.md).

It does four jobs, as GNUWorld's does: it finds **drone channels** and reports them to its console channel
([Drone detection](#drone-detection)); it reports **join floods** and can G-line the flooding addresses, and reports
**nick floods** ([Join floods](#join-floods), [Nick floods](#nick-floods)); its **spam engine** scores what users say
against rules kept in the database and G-lines or kills at a rule's threshold ([The spam engine](#the-spam-engine));
and its **spy clients** sit in the channels it watches so the engine sees what is said there
([Spy clients](#spy-clients)). An oper interface by private message manages it ([Commands](#commands),
[SPAM](#the-spam-command)). The port's plan is `specs/2026-12-18-mod-dronescan-plan.md`; every behaviour is traced to
GNUWorld's source in `specs/dronescan-parity-ledger.md`, and where RustWorld differs is listed under
[Differences from GNUWorld](#differences-from-gnuworld).

## Setup

Add an entry to `rustworld.toml` (the example config has it, disabled):

```toml
[[module]]
instance = "dronescan"
kind = "dronescan"
config = "modules/dronescan.toml"
```

Its settings are in `modules/dronescan.toml` under GNUWorld's key names in snake_case (see
`examples/modules/dronescan.toml`, which lists every key with its default, GNUWorld's example value). Unknown keys are
errors. Durations are strings (`"90"`, `"5m"`, `"1h30m"`) and must be longer than zero, except
`second_spy_join_interval` and `recalibrate_interval`, where `"0"` turns the second spy and the periodic calibration
off. No setting is applied live: `reload-config` accepts an unchanged file and refuses a changed
one; reload the instance to apply it.

| Key | Default | Meaning |
|---|---|---|
| `nick`, `ident`, `host`, `realname` | `E`, `dronescan`, `undernet.org`, `Drone Scanner` | The pseudo-user (GNUWorld's `nickname`, `username`, `hostname`, `userdescription`) |
| `umodes` | `+idk` | Its user modes (`mode`): empty, or `+` followed by letters from `i k d w g I o` |
| `console_channel` | `#ds.console` | The console channel (`consoleChannel`), also the instance's log channel ([Console channel](#console-channel)) |
| `console_channel_modes` | `+ntsim` | Modes the pseudo-user burst-joins it with, opped (`consoleChannelModes`): `+` and channel flags, no key or limit |
| `bootstrap_user` | none | `{ account = "<services account>", id = <its account ID> }`: the first user (see [Access](#access)) |
| `channel_margin`, `nick_margin`, `channel_cutoff`, `vote_cutoff`, `dc_interval` | 0.8, 0.1, 10, 30, `10m` | [Drone detection](#drone-detection): ABNORMALS' threshold, the margin around the average score, the fewest users a channel needs to be checked, the failed weight that makes a drone channel, how long a reported channel stays on the active list after its last join |
| `recalibrate_interval` | `30m` | How often the nick scores are calibrated again while the network is up; `"0"` only at link (not a GNUWorld key) |
| `jc_interval`, `jc_cutoff` | `10s`, 10 | [Join floods](#join-floods): the join counter's window, and the joins in it that make a channel join flooded |
| `jc_gline_enable` | false | Whether join floods are G-lined at all (GNUWorld's `jcGlineEnable`); SET GL can turn it off and on again |
| `jc_min_join_to_gline`, `jc_min_join_to_gline_jonly` | 1, 2 | The joins (and parts) an IP needs within a flood to be listed; the joins without parts |
| `jc_min_jf_size_to_gline`, `jc_min_jf_jonly_size_to_gline` | 20, 25 | The flood size above which it is G-lined (with that many parts too); the flood size for G-lines on joins alone |
| `jc_min_joins_per_ip_to_gline`, `jc_joins_per_ip_time` | 4, `4h` | [Across channels](#joins-across-channels): the joins during floods from one IP, within that time, that G-line it |
| `jc_grace_period_burst_or_split` | `6s` | No joins counted this long after a link; no G-lines for half of it after a link or a split |
| `jc_gline_reason`, `jc_gline_length` | `Flooding is not tolerated on this network`, `1h` | The G-lines' reason and length |
| `nc_interval`, `nc_cutoff` | `10s`, 10 | [Nick floods](#nick-floods): the nick counter's window and the nick changes in it that are reported |
| `gb_count`, `gb_interval` | 2, `1s` | [The G-line queue](#the-g-line-queue): G-lines sent per interval; `gb_count` at least 1 |
| `spy_clients_channel`, `spy_clients_join_console`, `spy_client_quit_min`/`max`, `rand_rejoin_min`/`max`, `second_spy_join_interval` | none, false, `2h`/`8h`, `10s`/`5m`, `1h` | Spy clients: the channel they join when introduced, whether they join the console, their personal quit's range, the rejoin cooldown's range, how often a second spy may join; each `min` no longer than its `max`; `second_spy_join_interval = "0"` turns the second spy off |
| `max_spy_clients` | 10 | How many spy clients the grant makes room for (not a GNUWorld key; see [Network grant](#network-grant)); below 65535 |
| `[tests]` `real_cutoff`, `max_chans`, `channel_range` | 4, 2, 0.2 | The drone tests' variables (GNUWorld's `realCutoff`, `maxChans`, `channelRange`) |

The margins and `channel_range` are fractions from 0 to 1. Not taken from GNUWorld's file: the SQL keys (the database
is the `[core]` table's), `enableHello` and `fakeOperLevel` (see [Access](#access)), and `jcIgnoreJoinFloodLag` and
`jcIgnoreJoinFloodLagTS` (RustWorld's state has no per-server lag). GNUWorld's `consoleLevel` is `level` of the file's
`[core.log]` table, which caps what the core posts to the console channel ([Console channel](#console-channel));
`console_level` is refused with an error naming `[core.log] level`:

```toml
# modules/dronescan.toml (end of file): GNUWorld's consoleLevel 1
[core.log]
level = "info"                          # "debug" 0, "info" 1, "warn" 2, "error" 3
rate = { lines = 5, per_secs = 2, burst = 10 }  # the default
```

### Database

The module needs a database: its `[core.database]` pool, or a shared pool named by `database` in its `[core]` table.
Its tables live in the schema `dronescan`, created and migrated on load; without a database, or when the migration
fails, the instance does not load. The schema follows GNUWorld's (`doc/dronescan.sql`) with clean names: the users, the
exceptional channels, the spam events, rules, actions, exclusions, monitored channels and spy clients. GNUWorld's
`fakeclients` and `comlog` tables are gone: LASTCOM reads the shared audit log. Coming from GNUWorld, `dronescan-import`
copies its database ([Importing from GNUWorld](#importing-from-gnuworld)); `import_pending` holds the users it brought
without an account ID until the module resolves them.

The spam engine has no config keys: its events, rules, actions, exclusions, monitored channels and spy clients are
rows of these tables, managed with [SPAM](#the-spam-command) and read again by REHASH.

## Network grant

What the network config must grant the member for mod.dronescan alone, printed by `rustworld grant` for the example
config with mod.dronescan the only module enabled
([Joining a real ircu3 network](../operating.md#the-grant-rustworld-grant)).

<!-- The block below is the output of `rustworld grant` for the example config with only this module enabled; a test checks that they match. -->
<!-- rustworld grant: dronescan -->
```toml
# RustWorld service member uworld.undernet.org (id 900): the grant its enabled modules need.
# Generated by `rustworld grant`; add it to the network config and sign the next version.
[[service]]
member = "uworld.undernet.org"
scopes = [
    "account.lookup",  # dronescan: users dronescan-import left pending, nobody logged in to their account: its ID from the policy backend
    "account.set",     # dronescan: spy clients stored with an account are logged in to it
    "channel.burst",   # dronescan: its pseudo-user burst-joins its channels opped, with +ntsim; also the joinasservice monitored channels, opped
    "channel.invite",  # dronescan: INVITE to the console channel
    "channel.join",    # dronescan: spy clients join forcejoin monitored channels past their bans, +i, +k, +l and +r
    "channel.mode",    # dronescan: +o for IRC operators joining the console channel
    "channel.topic",   # dronescan: the console channel's topic
    "gline",           # dronescan: G-lines from the G-line queue: on join-flooding IPs (with jc_gline_enable) and by spam rules' GLINE actions
    "pseudo",          # dronescan: its pseudo-user: the console channel's log lines and the command replies; its spy clients
    "query.xquery",    # dronescan: users dronescan-import left pending, nobody logged in to their account: its ID from the channel service (XQUERY ISUSER)
    "server.notice",   # dronescan: the console channel's log lines as server notices while the pseudo-user is off the network
    "user.kill",       # dronescan: spam rules' KILL actions
]
nicks = [
    "*",               # dronescan: its spy clients
    "E",               # dronescan: its pseudo-user
]
max_pseudo_users = 12  # dronescan: 1 pseudo-user + 11 spy clients
umodes = "idk"         # dronescan: +idk on its pseudo-user, +i on its spy clients
```

The `gline` scope serves the join-flood G-lines and the spam rules' GLINE actions. They are set by the member
(server-sourced), as GNUWorld's `setGline` sets them; with `jc_gline_enable = false` no join-flood G-line is ever sent.
`user.kill` serves the spam rules' KILL actions, also server-sourced. The spy clients are pool users of the
member: `max_pseudo_users` counts `max_spy_clients` of them plus one, for a spy coming back while the core still counts
the one it replaces; `channel.join` lets them into `forcejoin` channels past bans and `+i`, `+k`, `+l` and `+r`, and
`account.set` logs in a spy stored with an account. `account.lookup` and `query.xquery` serve the users
`dronescan-import` left pending, when nobody is logged in to the account: [`ctx.account_id`](../modules.md#account-ids)
asks the policy backend, then the channel service when `[member] channel_service` is set
([Pending users](#pending-users)). `server.notice` lets the core post the console channel's log lines as server
notices while the pseudo-user is off the network. It is new (2026-12-22): a network whose grant was made before must
add it (`rustworld grant` prints it); without it those notices are refused and lost while the pseudo-user is away.

## Access

Only **IRC operators** get any answer, as in GNUWorld. Among them, only **users** may run commands: the users table
holds a services account, the account's ID (ircu2's `acc_id`) and a level. A client is a user when its account names a
row **and** its account ID is non-zero and equal to the one stored. Anything else is no user: no account, an account
without an ID, or the same account name under another ID (a re-registered account). Such an IRC operator is ignored and
logged (`Oper <nick> is not authenticated for using command <word>`). There is no login, no password and no
access for IRC operators without an account.

Levels are GNUWorld's: 300 for ACCESS, LASTCOM and STATUS, 750 for ADDUSER, MODUSER, REMUSER,
ADD/REMEXCEPTIONALCHANNEL and REHASH, 1000 for admins; SPAM checks 300 for its LIST and SHOW verbs and 750 for the
others. As in GNUWorld, HELP, CHECK, LIST, INFO, INVITE, RESET, SET and STATS check no level: any user may run them.

**The first user.** Users are added by users, so a fresh install needs one: set
`bootstrap_user = { account = "<your services account>", id = <its account ID> }`. The ID is the account's ircu2
`acc_id`: X's user ID on a network whose accounts are X's. While the users table is empty, the instance adds that
account at level 1000 with that ID when it loads, and warns (`made <account> (account ID <id>) the first user …`).
The account alone is refused. Later, an account ID is stored only by ADDUSER (which takes it from a client logged in
to the account) and for a user `dronescan-import` left pending ([Pending users](#pending-users)). Remove the key
afterwards.

## Commands

A command is a PRIVMSG to the pseudo-user; the first word, any case, names it. An unknown word is ignored, and so are
NOTICEs and channel messages. Every command that runs is logged to the module's log target and written to the audit
log. A user is marked seen by anything it sends, an unknown word or a refused command too, as in GNUWorld. A user below
the command's level is refused silently, as in GNUWorld (REHASH says `Access denied.`). Replies are PRIVMSGs from the
pseudo-user, in GNUWorld's words. A wrong number of arguments gets `SYNTAX: <command> <syntax>` (`SYNTAX: STATUS `,
with GNUWorld's trailing space, for a command without arguments); GNUWorld's unlisted INFO and SET say nothing
instead.

A CTCP to the pseudo-user is answered for any client, IRC operator or not, by a NOTICE from the pseudo-user, as
GNUWorld's `OnCTCP`: `DCC …` gets the request back with ` REJECT` added, `PING …` is echoed, and `VERSION` gets
`VERSION RustWorld DroneScan <version>` (GNUWorld's said `GNUWorld DroneScan v0.0.9.2`). Other CTCPs get nothing.

| Command | Level | What |
|---|---|---|
| `ACCESS [user]` | 300 | Your account, level, last seen and last change, or another user's |
| `ADDUSER <account> <level>` | 750 | Adds a user below your level. The account must be online: a client logged in to it with a non-zero account ID gives the ID the user is bound to; otherwise `<account> must be logged in to an account with an ID to be added` |
| `MODUSER ACCESS <account> <level>` | 750 | Sets the level of a user below you, to a level below yours |
| `REMUSER <account>` | 750 | Removes a user whose level is below yours |
| `ADDEXCEPTIONALCHANNEL <#channel>` | 750 | Exempts a channel from drone detection, join floods and nick floods |
| `REMEXCEPTIONALCHANNEL <#channel>` | 750 | Takes the exemption away |
| `CHECK <#channel\|nick>` | any | A channel's users with their state, server and score, its score range and each test's result; or a user's score and state ([below](#check)) |
| `INFO <nick>` | any | `Status of <nick>: Normal` or `Abnormal`; nothing without a nick or for an unknown one |
| `LIST ACTIVE\|JOINFLOOD\|USERS\|EXCEPTIONALCHANNELS` | any | The [active list](#drone-detection) (`  [<users>] (<last join, unix seconds>) <channel>`), the channels join flooded in the current window (`  #channel (<joins>)`), the users with their levels, or the exceptional channels. Without a word, GNUWorld's syntax (`SYNTAX: LIST (active\|fakeclients\|joinflood\|users)`); an unknown word, FAKECLIENTS included, gets nothing |
| `LASTCOM [count] [days]` | 300 | The instance's latest audited commands, newest first: `count` of them (20 by default, at most 100 from the audit log), within the last `days` days (at most 365) when given. Needs the `[audit]` log |
| `STATUS` | 300 | Uptime (since the process started), the drone tests with their variables (` RANGE     : channelRange: 0.2`), the G-lines waiting in the queue (`GLINEQUEUE : 2`) and the state (`BURSTING` until the network is seen whole, then `RUNNING`) |
| `REHASH` | 750 | Reloads the users, the exceptional channels and the spam tables from the database (the spam graph is rebuilt, the repeat tracking forgotten and the scores kept, as in GNUWorld; the spy clients are resynced); answers `Reloading all caches from the database...` and `Done.` whatever the reload did, as GNUWorld (a failure is logged and keeps the caches) |
| `RESET` | any | GNUWorld's `resetAndCheck`: sets the console topic, scores every client again against the current calibration and checks every channel. No reply |
| `SET <option> <value>` | any | Changes a drone detection setting until the instance is reloaded, then does what RESET does; `SET GL ON\|OFF` turns join-flood G-lines on or off ([below](#set)) |
| `INVITE` | any | Invites you to the console channel, from the pseudo-user (no reply, ever) |
| `STATS` | any | `Allocated custom data: <scored clients>`, `CM/NM/CC: 0.80/0.10/10`, `jcI/jcC : 10/10`, `ncI/ncC : 10/10` |
| `SPAM <EVENT\|RULE\|ACTION\|EXCLUSION\|SPYCLIENT\|CHAN> <verb> ...` | 300 / 750 | The spam engine's tables and the spy clients ([below](#the-spam-command)): LIST and SHOW at 300, every other verb at 750 (`Access denied.` below) |
| `HELP [command]` | any | Every command with its syntax, or one command's help; `HELP SPAM [section]` the SPAM overview or a section (EVENT, RULE, ACTION, EXCLUSION, SPYCLIENT, CHAN), word for word GNUWorld's |

Levels are compared as GNUWorld does: ADDUSER and MODUSER want a level from 1 to below yours, REMUSER a target below
you. MODUSER also wants a target below you, where GNUWorld let a user with 750 lower a 1000. MODUSER changes the level
alone: the last update and its author stay, as in GNUWorld. ACCESS shows a user who has sent nothing as last seen at
`1970-01-01 00:00:00`, GNUWorld's 0.

## Console channel

The pseudo-user burst-joins `console_channel` opped with `console_channel_modes`. The channel is the instance's
**log channel** ([logging.md](../logging.md#module-log-channels)): the module logs to its target `module::<instance>`
and the core posts those records there, as it posts mod.ccontrol's msgchan. There:

- the module's log lines (GNUWorld's `log()`, at its levels debug, info, warn and error) appear as the core's irc
  sink writes them, `[INFO] module::dronescan: Checking channels for drones:`, posted by the pseudo-user (by the
  member's server as notices while the pseudo-user is off the network), sanitised, through the sink's queue and rate
  limit, with its drop reports. A line too long for one post is split at the last space that fits, as GNUWorld's
  console lines were split here before (S55), each part (continuations led by two spaces) a record that fits the
  sink's 400 bytes with its prefix. A record passes at the levels of `[logging]` (and the runtime levels), capped at
  `level` of `[core.log]` in the module's file (default `info`, GNUWorld's example `consoleLevel` 1); `rate` there
  sets the channel's token bucket. `[core.log.channel."<console_channel>"]` sets `level` or `rate` for the console
  channel alone (useful when the file's `[core.log]` serves other channels too; see
  [config.md](../config.md#the-core-table-of-a-module-file)). All of it changes when the instance is reloaded;
- the [spam reports](#the-spam-engine) (`[S] ...`) and the [spy client](#spy-clients) lines (`[SpyClient] ...`),
  which GNUWorld sends to the console whatever its `consoleLevel`, are records at WARN, so they pass every cap but
  `error`. A spam report of a rule whose `report_source` is `SPYCLIENT` is sent by the spy that saw the text when
  that spy is in the console channel, as GNUWorld's, and is then not posted by the core;
- only what GNUWorld posted to its console reaches it: its `log()` lines, its `[S]` and `[SpyClient]` messages, and
  the `[Import]` outcomes of the [pending users](#pending-users) (the user's decision). The rest is kept out (the log
  channel excludes the sub-targets): `module::<instance>::log`, the lines GNUWorld wrote to its error log or had no
  counterpart for (refused acts, failed writes, timers that could not be set, patterns that do not compile);
  `module::<instance>::event`, the whole spam report (GNUWorld's `dronescan-event.log`);
  `module::<instance>::action`, the spam actions (`spam-action.log`); `module::<instance>::command`, each command
  given (`<account> (<nick>) <COMMAND> <args>`) and each IRC operator refused for want of a user (GNUWorld's
  `lastcom` table and error log);
- the pseudo-user sets the topic once it has landed, to GNUWorld's summary
  (`  ||  channelMargin: 0.8  nickMargin: 0.1  channelCutoff: 10  ||  jcInterval: 10  jcCutoff: 10  ncInterval: 10  ncCutoff: 10`),
  on the grant's authority (`channel.topic`); SET and RESET set it again with the values SET left;
- [drone channels](#drone-detection), [join floods](#join-floods) and [nick floods](#nick-floods) are reported at
  WARN;
- the pseudo-user gives `+o` to an IRC operator who joins it live without ops, on the grant's authority
  (`channel.mode`), from the member while the pseudo-user is away. A burst join (a linking server's users) or the join that creates the channel
  is not opped, as GNUWorld's `OnJoin` ignores them.

Nothing else is said there: command replies go to the user who gave the command, and INVITE invites to the channel.
Below, a log line is shown with GNUWorld's prefix for its level, `[D] `, `[I] `, `[W] ` or `[E] `; in the channel
that is the sink's `[DEBUG] module::dronescan: `, `[INFO] ...`, `[WARN] ...` or `[ERROR] ...` (the instance's name).

## Drone detection

The module finds channels that look like drone (botnet) channels and **reports** them to the console channel. It takes
no action against them.

### Scores

Every client gets a score from its nick. GNUWorld calls it "entropy", but it is the **mean frequency of the nick's
characters across the network**:

1. **Calibration** counts every byte of every nick on the network (services included) and divides each count by the
   number of nicks: `freq[c]` is how often `c` appears per nick.
2. A nick's **score** is the mean of `freq[c]` over its bytes.
3. The **average** is the sum of the scores of the clients without `+k`, divided by the number of **all** clients
   ([Parity decisions](#parity-decisions)).

A client is **abnormal** when the first 8 bytes of its nick equal the first 8 bytes of its real name, or when its score
lies outside `average × (1 ± nick_margin)`. A client with `+k` (a service) is always normal. Each client is scored
once: at a calibration, or when it connects later (against the table of the last calibration). A nick change keeps the
score.

**When it calibrates.** GNUWorld calibrates when a burst ends. RustWorld calibrates at the equivalent points:

- at `Ready`, when the network is first seen whole (STATUS goes from `BURSTING` to `RUNNING`);
- when a server links (`ServerLinked`). ircu3 merges a linking server at once, so this is GNUWorld's net join and the
  end of its burst together: the module goes to `BURSTING` and back, calibrates, checks every channel and starts the
  join-flood grace again;
- at each later `Resync`, when the snapshot is rebuilt;
- every `recalibrate_interval` (default `30m`, `"0"` turns it off). GNUWorld recalibrates only after a burst, so on a
  long-running network its table ages.

A lost link (`LinkLost`) goes back to `BURSTING` until the next `Ready`. While `BURSTING` nothing is scored and joins
and nick changes are not checked, as in GNUWorld.

The end of a burst (`Ready`, `ServerLinked`) logs as GNUWorld's: `[D] Caught EOB. Resetting frequencies.`, the
calibration's DEBUG lines (`Calculated frequencies in: <n> ms`, `Normalised frequencies in: <n> ms`,
`Total entropy  : <x>`, `Total nicks    : <n>`, `Average entropy: <x> ` with GNUWorld's trailing space,
`Found entropy in: <n> ms`, `Set all nick states in: <n> ms`), the check of every channel, and
`[I] Changed state in: <n> ms`; a server linking while `RUNNING` first logs `[I] Changed state in: <n> ms` for the
change to `BURSTING`. GNUWorld's `Server <name> is bursting` never appears: no server is still bursting once ircu3
has merged it.

### Tests and the vote

Six tests look at a channel. Each has weight 10:

| Test | Fails when | Variable (SET) |
|---|---|---|
| ABNORMALS | the share of abnormal users is above `channel_margin` | `channel_margin` (CM) |
| COMMONREAL | `real_cutoff` or more users share one real name (exact match) | `real_cutoff` (REALCUTOFF) |
| HASALLOP | every user is opped | |
| HASOP | no user is opped | |
| MAXCHANS | fewer than 3 users are in `max_chans` or more channels | `max_chans` (MAXCHANS) |
| RANGE | the users' scores span `channel_range` or less | `channel_range` (CHANNELRANGE) |

The failed weights add up. A channel at or above `vote_cutoff` (30: three failed tests) is a **drone channel**. It is
reported to the console at WARN in GNUWorld's format, padded to 40 characters before the channel's age:

```
[W] [50] (  12) #drones +ik sekrit 50           (2d3h12m)
```

That is the failed weight, the user count, the channel, its `i`, `r`, `k` and `l` modes with the key and limit, and
how long ago the channel was created. The channel then goes on the **active list** (LIST ACTIVE).

### When channels are checked

Channels with fewer than `channel_cutoff` users are never checked. Exceptional channels are checked with every
channel (a calibration, SET, RESET), as GNUWorld's `checkChannels` does, but not on a join or a nick change.

- **Every channel** after each calibration. GNUWorld's checks log `[I] Checking channels for drones:` and
  `[I] Finished checking <n> channels. <drone channels>/<their users> total possible channels/clients. Duration: <ms> ms`.
  The periodic calibration leaves out the channels already on the active list, so they are not reported every
  interval. A calibration at `Ready` or `Resync`, SET and RESET check them all, as GNUWorld's do.
- **A channel someone joins** live. A channel already on the active list is not checked again: its last join time is
  refreshed instead. The users of a linking server (burst joins) and the join that creates a channel check nothing,
  as GNUWorld's `OnJoin` ignores them.
- **The channels of a user who changes nick**, the same way. A channel already on the active list gets its last nick
  change time set, which does not keep it on the list.

A timer runs every `dc_interval`. It drops from the active list each channel nobody has joined for `dc_interval`
(`[D] Removing <channel>.`). A dropped channel can be reported again. The active list is kept by the channel's exact
name, as GNUWorld's `droneChannels`, so LIST ACTIVE and the removals come in that order (`#B` before `#a`).

### CHECK

`CHECK #channel` lists the channel's users, then the score range and each test's result:

```
Checking channel #drones:
[A] (hub.example.net) 1.400 qqqqq0!d@d.example (bot)
…
min/avg/max channel entropy : 1.400 / 1.400 / 1.400
Range above/below/total     : 0.000 / 0.000 / 0.000
           ABNORMALS: FAILED
          COMMONREAL: FAILED
            HASALLOP: PASSED
               HASOP: FAILED
            MAXCHANS: FAILED
               RANGE: FAILED
```

Each user line has `N` (normal) or `A` (abnormal), the name of the user's server (where GNUWorld showed the server's
numeric), the score, `nick!ident@host` and the real name. As in GNUWorld, the scores are those of the current nicks, while `N`/`A` is the
state stored when the client was scored. `CHECK nick` shows `  User entropy: 1.400 (Abnormal)`. CHECK reports nothing to
the console and does not touch the active list. Before the first calibration CHECK, INFO (for a nick that exists) and
RESET answer `The network has not been calibrated yet.`, where GNUWorld stopped on an assertion.

### SET

`SET <option> <value>` changes a setting in memory, as GNUWorld's hidden SET does. A reload of the instance restores
the config's values; a hot upgrade carries what SET changed ([Across a hot upgrade](#across-a-hot-upgrade)). With
fewer than two words it does nothing.

| Option | Setting | Read as |
|---|---|---|
| `CC` | `channel_cutoff` | C's `atoi` into an unsigned number: `x` is 0, `-1` is 4294967295 |
| `CM` | `channel_margin` | C's `atof`; outside 0 to 1 nothing is set |
| `NM` | `nick_margin` | C's `atof`; outside 0 to 1 nothing is set |
| `REALCUTOFF` | `[tests] real_cutoff` | `atoi` into 16 bits: `-1` is 65535 |
| `MAXCHANS` | `[tests] max_chans` | `atoi` into 16 bits |
| `CHANNELRANGE` | `[tests] channel_range` | `atof` (GNUWorld's `atoi` cut `0.2` to 0) |

After a change, SET logs `[I] <nick> set <OPTION> to <value> in <TEST>` for a test variable (nothing for `CC`, `CM`
and `NM`), then does what RESET does: it sets the topic, scores every client again against the current calibration
(so a new `NM` applies at once) and checks every channel. It answers nothing, as GNUWorld, except for an unknown
option: `No test accepted the variable <OPTION>`.

`SET GL ON|OFF` turns the [join-flood G-lines](#join-floods) on or off, in GNUWorld's words, until the instance is
reloaded (a hot upgrade carries it). It checks no channel and sets no topic:

| Command | Answer |
|---|---|
| `SET GL ON` | `Glines activated` (and `[I] <nick> is activating auto-glines`); `I am already setting glines - no change`; or, when `jc_gline_enable` is false, `You have to enable auto-glines in the conf first` |
| `SET GL OFF` | `Glines deactivated` (and `[I] <nick> is deactivating auto-glines`), or `I'm not setting glines - no change` |
| `SET GL <other>` | `Syntax: set GL <ON\|OFF>` |

Turning G-lines off stops new ones from being queued; those already in the queue are still sent.

## Join floods

A **join flood** is a channel that gets `jc_cutoff` joins or more within one `jc_interval`. The module reports join
floods to the console and, with G-lines on, G-lines the IPs that flood.

### Counting joins

A join counts when:

- it is a live join: the users of a linking server (burst joins) and the join that creates a channel do not count, as
  GNUWorld's `OnJoin` ignores them;
- the module is `RUNNING` (not `BURSTING`);
- the channel has at least `channel_cutoff` users (SET CC applies) and is not exceptional;
- `jc_grace_period_burst_or_split` has passed since the last link: `Ready` (leaving `BURSTING`) or a `ServerLinked`
  (GNUWorld's end of a burst).

Each channel has a **join window**. Every join counts in it. The join that reaches `jc_cutoff` logs
`[W] <channel> is being join flooded.` and makes the channel join flooded for the rest of the window. From then on the
joins are kept **per IP**: the joins so far (of users still on the network) and each later one. Each IP records:

- its joins and parts;
- the users who joined from it;
- whether an IRC operator joined from it (`O`), or a logged-in client (`L`: GNUWorld's `+r`, a client with an
  account).

As in GNUWorld, a user's IP and flags are read when its join is added to the IP's record: for the joins before the
cutoff, when the cutoff comes. IPs are shown as GNUWorld's `xIP::GetNumericIP` prints them (ircu's `ircd_ntoa`:
`2001:db8::1`, but `0::2` for `::2`), and listed in that text's order. The windows are kept by the channel name in
ASCII case (GNUWorld's `strcasecmp`), so `#[x]` is reported before `#b`. A **part** counts, overall and for its IP, only while the
channel is join flooded (not in exceptional channels). Kicks and quits do not count, as in GNUWorld.

### Every jc_interval

A timer runs every `jc_interval`. For each channel whose joins reached `jc_cutoff` it logs:

```
[W] Join flood over in #chan. Total joins: 42. Total parts: 40. Total size: 3
[W] Glining the following clients from #chan:  192.0.2.7[4]<bot1,bot2> 192.0.2.9[3]<bot3>
[W] Excluding the following clients from #chan: 198.51.100.2[L],
[W] Glining 3 floodbots from 2 different ips
```

An IP is **listed** when it:

- joined and parted at least `jc_min_join_to_gline` times each, or
- joined at least `jc_min_join_to_gline_jonly` times, in a flood of at least `jc_min_jf_jonly_size_to_gline` joins.

A listed IP with an IRC operator or a logged-in client is **excluded** (`[O]`, `[L]` or `[OL]`). Every other listed
IP is shown with its joins and the nicks of its users still on that IP. It is **G-lined** when all of these hold:

- G-lines are on (`jc_gline_enable`, or SET GL);
- half of `jc_grace_period_burst_or_split`, in whole seconds (half of 5 s is 2 s), has passed since the last link,
  and since the last split (`ServerSplit`);
- the flood has more than `jc_min_jf_size_to_gline` joins;
- the flood has more than `jc_min_jf_size_to_gline` parts, or the IP has at least `jc_min_join_to_gline_jonly` joins
  in a flood of at least `jc_min_jf_jonly_size_to_gline`.

When nothing may be G-lined the list says `Suppose to gline` instead of `Glining`. Lists are split at about 400
characters. Then every window starts again (`[D] Clearing <n> records from the join counter.`).

### Joins across channels

While G-lines are on, and outside the grace after a link, each join kept per IP also counts for its IP across every
channel, over `jc_joins_per_ip_time`. The count starts at the IP's first such join and starts again with the first
join after that time. An IP with `jc_min_joins_per_ip_to_gline` such joins is G-lined at the next run of the timer,
whatever the flood's size and parts. No exclusion applies: GNUWorld checks no operator or logged-in flag here, and
no split.

```
[W] Glining the following clients: 192.0.2.7[5]<bot1,bot2>(#a,#b)
[W] Glining 1 different ips for multiple joins during join floods
```

### The G-line queue

G-lines are not set at once. Each goes into a queue as `*@<ip>`, unless that mask is already waiting. A timer runs
every `gb_interval` from the start, as GNUWorld's, and sends `gb_count` of them each time the queue holds any; an
empty queue logs nothing. Each is a G-line set by the member (server-sourced)
for `jc_gline_length`, with the reason

```
AUTO [<users>] <jc_gline_reason> - ID: E<unix seconds>-<counter>
```

where `<users>` is the number of users on the IP when it is sent. The ID is GNUWorld's `generateGlineId('E')`: the
counter belongs to the process and only grows. An IP G-lined less than 120 seconds ago is dropped from the queue
without being sent; it does not count against `gb_count`. The module remembers the last 150 IPs it G-lined. Each run
logs `[D] Processing gline queue` and
`[D] Processed <n> glines from the gline queue, <m> glines are left in the queue`. STATUS shows the queue's length.

## Nick floods

While `RUNNING`, each nick change counts in every channel of the user that has at least `channel_cutoff` users and is
not exceptional. A channel that reaches `nc_cutoff` nick changes logs `[W] <channel> is being nick flooded.`. Every
`nc_interval` a timer logs
`[W] Nick flood over in <channel>. Total nick changes: <n>. Total size: <users>` for each channel at `nc_cutoff` or more
that still exists, then starts again (`[D] Clearing <n> records from the nick counter.`). Nick floods are only
reported.

## The spam engine

GNUWorld's model, EVENT → RULE → ACTION, from the tables managed with [SPAM](#the-spam-command):

- An **event** says what to look for in which texts. Its `target` is GNUWorld's bitmask of sources: 1 channel
  PRIVMSG, 2 PRIVMSG to the pseudo-user or a spy, 4 channel NOTICE, 8 PART reason, 16 QUIT reason, 32 NOTICE to the
  pseudo-user or a spy, 64 CTCP to them, 128 channel CTCP. Two types are evaluated, as in GNUWorld:
  - `TEXT`: its `param` is a regular expression matched against the text (with case unless the pattern starts with
    `(?i)`);
  - `TEXT_REPEAT`: the same text seen `repeat_min_count` times within the event's `point_expiry`, from one user, or
    with `repeat_crossuser` from anyone (then every participant scores); text matching `repeat_exclusion_regex` is not
    tracked, and `case_sensitive` says whether repeats compare with case.

  The other types (`ENTROPY_TEXT`, `ENTROPY_NICK`, `JOIN_CHANNEL`, `USERMODE`, `KICK_MSG`, `KICK_COUNT`) and
  `requires_event_id` are stored and inert, as in GNUWorld.
- An event that matches scores its points (or the rule's `points_override`) to the sender, at most `max_occurrence`
  times within `point_expiry` seconds.
- A **rule** sums the points of its events within their windows, per client or per IP (`points_per`), per channel or
  over all of them (`score_globally`), and fires at its `threshold`. It applies to every monitored channel but its
  channel list (`allchans`), or only to its list. `wait_on_rule_id` is stored and inert. A fire resets the rule's
  score.
- A fire runs the rule's enabled **actions** in binding order: `GLINE` (on `*@<ip>`, or `<user>@<ip>` for a
  `GATEWAYIP` address; through the [G-line queue](#the-g-line-queue), reason `AUTO [<users>] <reason> - ID: E…`, `AUTO `
  only with `prefix_auto`) or `KILL` (by the server; skipped when the user has gone or is a channel service), each
  after its delay (the binding's, else the action's) plus a random jitter in `[rand_min, rand_max]`.
- **Exclusions**: a text from a sender matching a `NICK` or `IP` (glob or CIDR) exclusion, an `OPER` exclusion while
  the sender is an IRC operator, or in a `CHAN` channel, is not checked at all. `GATEWAYIP` checks as usual and only
  changes the G-line mask.

Which texts are checked: channel PRIVMSGs, NOTICEs and CTCPs (CTCP by its `\1` framing) in a channel the pseudo-user
is on (a `joinasservice` monitored channel, which it joins, opped, once it is in its console) or a spy is on, counted
once for the channel's primary spy; PRIVMSGs, NOTICEs and CTCPs to the pseudo-user from users who are not IRC
operators, and to a spy from anyone (a spy reads no command and answers no CTCP); PART reasons; QUIT reasons, for
each monitored channel the user was in. A spy's own quit is not checked (GNUWorld's spy has no channels left by
then). A rule fires only for a text in a monitored
channel, or a private one.

Every fire logs one line to the console channel, a WARN record the core posts there as the pseudo-user, after the
sink's `[WARN] module::dronescan: ` prefix; for a rule whose `report_source` is `SPYCLIENT` the spy that saw the text
sends it instead, as a plain PRIVMSG, when it is in the console channel:

```
[S] <rule>: <nick>!<user>@<host> <ip> in <channels> by <detector> -> <actions> - "<text>"
```

`<actions>` lists each action (`GLINE 3600s (now)`, `KILL (in 30s)`), or says `report only`; a `silent` rule with no
enabled action logs nothing. `<detector>` is the spy that saw the text, the channel's primary spy, or the
pseudo-user. The text has its control characters blanked and is cut at 200 bytes with `...`. The same line with the
whole text goes to `module::<instance>::event`, which the console channel does not get. A fire in a monitored
channel also records the rule and time in the channel's row (`last_triggered_*`, shown by SPAM CHAN SHOW).

Patterns compile with `fancy-regex` in GNUWorld's byte semantics (ASCII classes, `.` one byte), with a backtrack limit
of 100 000 steps per match: a pattern that hits it matches nothing. A pattern that does not compile is refused by
SPAM EVENT ADD and SET; one already in the database (from an import) is named in a warning at load and REHASH and
matches nothing.

## Spy clients

Spy clients are users the member introduces from the `spy_clients` table (SPAM SPYCLIENT), through the core's user
pool, so the spam engine sees the monitored channels the pseudo-user is not on. As in GNUWorld:

- every enabled spy is introduced when the network is ready (a taken nick takes a suffix from 1 to 99), logged in to
  its account if it has one; it joins `spy_clients_channel` and, with `spy_clients_join_console`, the console;
- each enabled monitored channel that is not `joinasservice` gets a **primary** spy within ten seconds: from the
  channel's dedicated spies (SPAM CHAN ADDSPY) when it has some, else from the others; an idle one first, then the
  least loaded; one cooling down, or one the channel would refuse (`+i`, `+k`, a full `+l`, `+r` without an account, a
  ban) is passed over unless the channel is `forcejoin`;
- every minute a channel without a primary is tried again (at most every five minutes), and a channel with a primary
  may get a temporary **second** spy once per `second_spy_join_interval` (or the channel's
  `second_spy_join_interval_min`; 0 never);
- a spy that leaves a channel cools down for a random time in `[rand_rejoin_min, rand_rejoin_max]`; a primary that
  leaves is replaced (or its second promoted). A spy kicked is reported
  (`[SpyClient] <spy> was kicked from <channel> by <nick> (<reason>).`); two kicks in 24 hours stop the channel until
  the instance is loaded again;
- each spy quits with a random reason after a random time in `[spy_client_quit_min, spy_client_quit_max]` and comes
  back; one killed, G-lined or split off is replaced in its channels and introduced again, after 10 seconds, doubled
  for each repeat within five minutes up to five minutes;
- a spy disabled or deleted parts and quits (`Spy client disabled`); REHASH introduces new ones and detaches those
  gone; on unload, reload or shutdown every spy quits with a random reason.

The grant must make room for them (see [Network grant](#network-grant)): `max_pseudo_users` counts
`max_spy_clients` + 1 of them, and `channel.join` lets them into `forcejoin` channels.

## The SPAM command

`SPAM <object> <verb> ...` manages the spam engine and the spy clients, with GNUWorld's verbs, abbreviations, fields
and replies (HELP SPAM `<object>` prints GNUWorld's help for each, with examples). Arguments with spaces are quoted
(`"..."`, `\"` inside). LIST and SHOW need level 300, every other verb 750; below that the answer is `Access denied.`.
Each change is written to the database first and takes effect at once (patterns recompiled, the graph relinked, spies
joined or parted).

| Object | Verbs | |
|---|---|---|
| `EVENT` (`E`) | `ADD(A) <name> <type> <target> <param> <points> <expiry> [max_occ] [-rule <rule>] [-repeat_count <n>]`, `DEL(D)`, `LIST(L)`, `SHOW`, `SET(S) <name> <field> <value>` | Fields: name, description, param, target, case_sensitive, points, point_expiry, max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex |
| `RULE` (`R`) | `ADD(A) <name> <threshold> [-action <action>]`, `DEL(D)`, `LIST(L)`, `SHOW`, `SET(S)`, `ADDEVENT(AE) <rule> <event> [points]`, `REMEVENT(RE)`, `ADDACTION(AA) <rule> <action> [duration] [reason] [delay]`, `REMACTION(RA)`, `ADDCHAN <rule> <#channel>`, `REMCHAN` | Fields: name, description, threshold, wait_on_rule_id, enabled, points_per, score_globally, allchans, silent, report_source |
| `ACTION` (`A`) | `ADD(A) <name> <GLINE\|KILL> [duration] [reason] [delay] [prefix_auto]`, `DEL(D)`, `LIST(L)`, `SET(S)` | Fields: name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto |
| `EXCLUSION` (`EX`) | `ADD(A) <CHAN\|NICK\|IP\|OPER\|GATEWAYIP> <value>`, `DEL(D) <id>`, `LIST(L)`, `SET(S) <id> <field> <value>` | Fields: exclusion_type, value |
| `SPYCLIENT` (`S`) | `ADD(A) <nick> <user> <host> <ip> <realname> [account] [modes]`, `DEL`, `LIST(L)`, `SHOW`, `SET`, `ENABLE(E)`, `DISABLE` | Fields: nick, user, host, ip, realname, account, modes, enabled |
| `CHAN` (`C`) | `ADD(A) <#channel> [forcejoin 0\|1] [joinasservice 0\|1]`, `DEL`, `LIST(L)`, `SHOW`, `SET`, `ENABLE(E)`, `DISABLE`, `ADDSPY(AS) <#channel> <nick>`, `REMSPY(RS)` | Fields: forcejoin, joinasservice, enabled, secondspyintervalmin |

A channel added or enabled gets its spy within 0 to 300 seconds, as GNUWorld schedules it (the minute's retry may
come first); a channel deleted or disabled is parted at once.

Names and values are limited as GNUWorld's tables limit them (`doc/dronescan.sql`, counted in characters): event,
rule and action names 100; exclusion values 200; channel names (CHAN ADD, RULE ADDCHAN) 200; a spy client's nick 30,
user 20, host 100, IP 45, real name 50, account 20 and modes 20. A longer value is refused with GNUWorld's reply for a
failed write of that object (`Failed to add spam event (duplicate name?).`, `Failed to update spy client <id>.` and
so on) and nothing changes. Patterns, descriptions and reasons are not limited, as in GNUWorld.

## Timers

| Timer | Interval | What |
|---|---|---|
| Active list | `dc_interval` | Drops the drone channels nobody joined for that long |
| Calibration | `recalibrate_interval` | Calibrates again and checks every channel not on the active list (not a GNUWorld timer) |
| Join counter | `jc_interval` | Reports the join floods of the window, queues their G-lines, starts again |
| Nick counter | `nc_interval` | Reports the nick floods of the window, starts again |
| G-line queue | `gb_interval` | Sends up to `gb_count` queued G-lines |
| Spam sweep | 60 s | Drops expired repeat tracking and spent scores; gives up a delayed action whose timer has not fired an hour after it was due |
| Spam actions | each action's delay | Runs a delayed GLINE or KILL |
| Spy sweep | 60 s | Second spies, and channels without a primary (each at most every 300 s) |
| Spy timer | the earliest due | Scheduled spy joins and personal quits |

Every timer starts when the instance loads (the G-line queue's and the sweeps' from `init`, as GNUWorld's run from
attach). The spam engine's times are unix seconds, GNUWorld's `time(0)`.

## Across a hot upgrade

GNUWorld has no hot upgrade; RustWorld keeps the module's state across one (`save_state`, format 2,
[modules.md](../modules.md#hot-upgrade-save_state-and-restore_state)):

- **kept**: STATUS's start (the uptime goes on), the active list (the calibration at the first `Ready` does not
  report its channels again), the G-line queue and the recently G-lined IPs, the spam engine's scores and repeat
  tracking (bounded, see below) and its delayed actions (each runs when it is due, from the first event after the
  upgrade), and the spy
  clients' bookkeeping: which pool user is which spy, the channels each covers as primary or second, cooldowns, kick
  windows and stopped channels, pending joins and personal quits, the joins awaiting the members' confirmation, the
  quits to ask again, and each spy's return backoff;
- **what SET changed** (user decision 2026-12-20, ledger H7): `CC`, `CM`, `NM` and the test variables come back as
  SET left them, over the new file's settings (a setting SET did not change takes the new file's value), and `SET GL`
  (on only while the new file's `jc_gline_enable` is true, as SET GL ON requires);
- **the join and nick counters and the cross-channel tracker** (ledger H7): the join windows of the current
  `jc_interval` (with their per-IP tables), the nick counts of the current `nc_interval`, and the per-IP records with
  their ages (so `jc_joins_per_ip_time` goes on) and pending IPs. The counter timers start again at the upgrade, so
  the carried windows are reported a full interval later; the grace period after the upgrade's `Ready` applies as
  after any `Ready`;
- **the spies stay on the network**: the core carries them and announces them after the first `Ready`; the module
  keeps each (no quit, no new introduce), replaces one that left meanwhile (after its return backoff), introduces
  again one that was still on its way (under its own nick; while a client of it is still on the network, quit by the
  core, it waits 10 seconds for it to leave, and takes a suffix only if the nick is taken still), quits again one
  whose quit was asked before the upgrade, detaches one deleted or disabled meanwhile, and leaves a channel deleted,
  disabled or made `joinasservice` meanwhile (its spies part, its pending joins are cancelled);
- **not kept**: the calibration and the client scores, made again at the `Ready`.

The spam state saved and restored is bounded so a save stays well within the core's 2 seconds for `save_state`: at
most 50 000 repeat-tracked texts (those expiring last) and 50 000 scoring buckets (the most recently scored), with at
most 100 000 occurrences across each (the newest; 10 000 per text, as live). The flood state likewise: at most
50 000 join windows (those with the most joins) and 50 000 nick counts (the highest), 100 000 sessions across the
windows' joiners and per-IP lists (the newest), 50 000 per-IP records across the windows (those with the most joins),
50 000 tracker records (the newest) and 50 000 pending IPs, and 100 000 channels and nicks across the tracker's
records; SET's words are kept up to 512 bytes each. What is beyond is forgotten, as the sweep forgets what expires. The gauges (`drone_channels_active`, `gline_queue_length`) show the handed-over state
from the start.

A state of format 1 (an older build's) is still read: what it has comes back, and SET's changes and the flood
counters start from the file and empty, as they did. A state this build cannot read (another format, such as format
2 handed to an older build) is refused: the instance then starts fresh, and its carried spies, unknown to it, are quit
when announced.

## Importing from GNUWorld

`dronescan-import` (built from `crates/mod-dronescan`) copies a GNUWorld dronescan database into the module's schema:

```
export DRONESCAN_IMPORT_FROM=postgres://gnuworld:secret@oldhost/dronescan
export DRONESCAN_IMPORT_TO=postgres://rustworld:secret@localhost/dronescan
cargo run --release -p rustworld-mod-dronescan --bin dronescan-import -- --dry-run --account-id alice=1234
```

- `DRONESCAN_IMPORT_FROM` is the GNUWorld database (only read, in one read-only, repeatable-read transaction);
  `DRONESCAN_IMPORT_TO` the database the instance's pool points at. `--from` and `--to` work too, but arguments show
  in the process list and these URLs usually carry passwords. Error messages never print the URLs.
- The module's migrations are applied to the target first (they stay applied after a dry run), then everything is
  written in **one transaction**. `--dry-run` rolls it back and prints what would be imported; it leaves nothing
  else behind (the tables' id sequences are set only just before a commit, each to its table's highest id, an empty
  table's left alone).
- A target with rows in any table the import writes is refused. `--force` imports anyway: a row with the same key (an
  account, a channel, a name or nick without case, an exclusion's type and value, a rule's event or action) is updated,
  so running it again changes nothing: a timestamp GNUWorld never set (0) keeps the target's, as does `last_seen`
  when GNUWorld's is 0. Nothing is deleted.
- **Users need their account ID.** GNUWorld's dronescan stores none, and RustWorld's users are identified by account
  and account ID only, never bound on first use. `--account-id <account>=<id>` (ircu2's `acc_id`, X's user ID) gives
  one by hand, and the user is imported with it. A user without one is written to `import_pending` with its level and
  GNUWorld's fields and listed as **pending**: the module resolves it at its first `Ready`
  ([Pending users](#pending-users)). Forced, a user without an ID that the target has already is updated in place,
  its account ID kept. An ID given for an account no GNUWorld user has is listed and not used; an account given with
  different IDs is listed, none is used, and its user is pending.
- The output lists the rows written per table, the pending users, and **every source row left out, with the reason**.

| GNUWorld | RustWorld | Notes |
|---|---|---|
| `users` | `users`, `import_pending` | By `user_name` (lowercased) with `access`, `last_seen`, `created`, `last_updated(_by)`; with an account ID given into `users`, else into `import_pending`; a level of 0 or less, or a name that is no account's, is skipped |
| `exceptionalChannels` | `exceptional_channels` | By casefolded name |
| `spyclients` | `spy_clients` | By nick without case; an empty account is none |
| `spam_events` | `spam_events` | By name without case; an event type GNUWorld's HEAD does not have, or a target outside 0 to 255, is skipped; `requires_event_id` follows the imported ids (one pointing at an event left out is none, and listed) |
| `spam_rules` | `spam_rules` | By name without case; `points_per` other than `IP` is `CLIENT` and `report_source` other than `SPYCLIENT` is `BOT`, as GNUWorld reads them; `wait_on_rule_id` follows the imported ids (one pointing at a rule left out is none, and listed) |
| `spam_actions` | `spam_actions` | By name without case; an action type other than GLINE or KILL (GNUWorld's removed REPORT) is skipped |
| `spam_rule_events`, `spam_rule_actions`, `spam_rule_channels`, `monitored_channel_spyclients` | the same | By the imported rows; a link to a row left out is skipped; a rule's channel in lower case, as GNUWorld's ADDCHAN stores it |
| `spam_exclusions` | `spam_exclusions` | By type and value; a type GNUWorld does not have is skipped |
| `monitored_channels` | `monitored_channels` | By name, in lower case; a name that is no channel's, or one differing from another only in case, is skipped |

GNUWorld's ids are kept where the target does not use them, so the ids the SPAM commands show stay the same on a
fresh target. A negative number GNUWorld reads as "none" (`max_occurrence`, `duration`, `rand_min`, `rand_max`, the
overrides, `second_spy_join_interval_min`) is written as NULL, as the SPAM commands write it. `created_by` and
`modified_by` name the GNUWorld user's account. Not imported: `fakeclients` (gone), `comlog` (LASTCOM reads the audit
log) and the users' `flags`.

### Pending users

The module resolves the users in `import_pending` at its first `Ready` after it loads, and after a REHASH (at once
while the network is up, else at the next `Ready`). For each, in account order:

- a client logged in to the account with an account ID gives that ID, from the network state;
- else [`ctx.account_id`](../modules.md#account-ids) asks the policy backend, then the channel service (`XQUERY
  ISUSER`) when `[member] channel_service` is set (the grant's `account.lookup` and `query.xquery`).

The lookups never hold up the module: each runs in a task of its own (at most the core's 30 seconds), and every
second the module applies the answers that have come in, while it goes on handling the network and commands. A
REHASH during a resolution starts another only once it has ended; an unload or reload drops the lookups still out.

Found, the user is added with that ID, its level and GNUWorld's fields, and the addition is audited (`IMPORTUSER
<account> <level> <id>`, by the pseudo-user). Not found, or nothing could answer, the user is not added. An account
that is a user already (added by ADDUSER meanwhile) is left as it is. Either way the pending row is dropped, and the
outcome is one log line, which the console channel gets too:

```
[INFO] module::dronescan: [Import] Added alice at level 1000 with account ID 1234 (logged in now).
[INFO] module::dronescan: [Import] Added bob at level 750 with account ID 5678 (account lookup).
[WARN] module::dronescan: [Import] Did not add carol (level 300): no such account.
[WARN] module::dronescan: [Import] Did not add dave (level 300): no account ID found (account lookup unavailable: ...).
[WARN] module::dronescan: [Import] Did not add erin (level 750): erin is a user already.
```

A user not added can be added later with ADDUSER while it is logged in. Only a database failure leaves a row pending
(`[ERROR] module::dronescan: [Import] Could not add ...`), for the next REHASH or load.

## Parity decisions

What GNUWorld does that may look wrong, kept on purpose:

- **The score is no entropy.** It is the mean per-nick frequency of the nick's bytes, compared byte for byte (case
  matters).
- **The average's denominator.** The sum leaves out the `+k` clients, but the division counts them, so every service
  lowers the average a little.
- **The real-name rule** compares the first 8 bytes, as `strncmp(nick, realname, 8)` does: a nick shorter than 8 bytes
  must equal the whole real name.
- **Each client is scored once**, from the nick it had then; a nick change keeps the score.
- **RANGE's lowest score:** a score of 0 (a client never scored) resets it, as in GNUWorld's loop. MAXCHANS's "3 users"
  is GNUWorld's constant.
- **The report line** keeps GNUWorld's format, its 40-character padding and GNUWorld's `Duration` for the age
  (`1d2h`, `0s`), with C's arithmetic: a channel created in the future has a negative age printed as GNUWorld prints
  it (`-5s`, and only the seconds' remainder for a longer one). LIST ACTIVE shows the last join as unix seconds, as
  GNUWorld did.
- **SET** reads its values with C's `atoi` and `atof` into GNUWorld's types (a word is 0, `-1` wraps) and answers
  nothing but an unknown option; INFO, RESET and INVITE answer nothing, LIST says nothing for an unknown word, and
  REHASH says `Done.` whatever the reload did.
- **Texts keep GNUWorld's spaces**: `SYNTAX: STATUS `, HELP's `Syntax     : REHASH ` and its list lines padded to
  30 with a space before an empty description, and `Average entropy: <x> `.
- **Join kinds.** Only a live join checks its channel, counts towards a join flood or gets an IRC operator opped in
  the console: GNUWorld's `OnJoin` ignores burst joins and the join that creates a channel.
- **Join floods.** The conditions are GNUWorld's, word for word: joins are counted only after the whole grace period
  since a link, while G-lines wait for half of it since a link and since a split; the flood size must *exceed*
  `jc_min_jf_size_to_gline` while the other thresholds are minimums. The cross-channel G-lines check neither the
  exclusions nor the split. Every flooded channel ends with `Glining <n> floodbots from <m> different ips`, even with
  nothing G-lined, and a list flushed at 400 characters says `Glining` or `Suppose to gline` from the IP at hand, not
  the whole list.
- **The G-line queue** de-duplicates by mask without case, and the 120-second window compares the IP alone, so a
  `user@ip` G-line keeps `*@ip` out too. An IP keeps its cross-channel count after it is G-lined, so each further
  flood join queues it again; the 120 seconds keep it from being sent again.
- **LIST JOINFLOOD** prints its header whenever a window exists, even when none reached `jc_cutoff`.
- **IPs are printed as ircu's `ircd_ntoa`** prints them, `0::2` for `::2`, and a few addresses with several zero runs
  wrongly (`1:0:2:0:3:0:0:4` as `1:0:2:0::4`); the per-IP lists use that text and its order.
- **Orders** are GNUWorld's maps': the active list by exact channel name, the join windows and nick counts by name in
  ASCII case, the per-IP lists by the IP text.
- **The spam engine's quirks**: `case_sensitive` does not affect `TEXT` (use `(?i)`); a rule's threshold of 0 or
  less fires on every text in its scope, as GNUWorld's does (each such rule is named in a warning at load and REHASH;
  user decision 2026-12-20, ledger S21 and P25); scores are never
  forgotten by REHASH, the repeat tracking is; a spam G-line is queued even when the same mask waits already (the
  second is dropped by the 120-second window when it comes up); `points_per` scores per IP only when it is exactly
  `IP`.
- **Names and values are limited** as GNUWorld's tables limit them ([The SPAM command](#the-spam-command)), with
  GNUWorld's reply for the failed write (user decision 2026-12-20, ledger P54).
- **The SPAM commands** keep GNUWorld's texts and its traps: a pseudo-user in a `joinasservice` channel deleted with
  CHAN DEL stays there, as GNUWorld's bot does.
- **Spies**: a channel stopped after two kicks stays stopped until the instance is loaded again (ENABLE does not
  restart it); a message counts for the channel's primary spy only, and with no primary on the network for every spy
  on the channel; the pseudo-user on a channel counts apart from the spies.

GNUWorld bugs that are fixed (the SPAM and spy ones, P13, P15a, P23, P36, P48, P63 and Y12, kept fixed by user
decision 2026-12-20):

- **RANGE's variable** was read with `atoi`, so `channelRange = 0.2` (and any SET) became 0. Here it is a number with a
  fraction.
- **`activeChannel::setLastNick`** wrote the last join time. Here it sets the last nick change time, and only the last
  join keeps a channel on the active list.
- **`jfChannel`** left `joinFlooded`, `partFlooded` and `lastJoinFlood` uninitialised, and `lastSplitTime` was never
  set before the first split. Here every window starts unflooded at zero, and "no link or split yet" never holds back
  a G-line.
- **LIST JOINFLOOD** printed the window's address (`%u` of a pointer). Here it prints the window's joins.
- **The cross-channel cleanup** compared `start - now` as unsigned, so it ran on almost every timer. Here it runs on
  every timer on purpose, dropping the records older than `jc_joins_per_ip_time`; the counts are the same.
- **CHECK, INFO and RESET before the first calibration** stopped GNUWorld on an assertion. Here they answer
  `The network has not been calibrated yet.`
- **Console lines** ended in CR LF in GNUWorld's G-line code (`\r\n`); here they do not.
- **A G-line on an IP** names the IP as the state has it (`*@::2`), not GNUWorld's printed text, so an IPv6 address
  `ircd_ntoa` prints wrongly is G-lined as itself.
- **SPAM EVENT, RULE, ACTION and CHAN DEL** left links and pointers to the deleted row in GNUWorld's memory until
  REHASH (the database cascades); here memory and database agree at once. A refused write leaves memory unchanged too
  (GNUWorld changed its object first), and a negative value is held as none in memory as in the database.
- **A spy join of a channel that does not exist** recorded the spy as its primary in GNUWorld, so the retry never
  came; here nothing is recorded and the retry joins it once it exists.

## Differences from GNUWorld

- The console channel is the instance's log channel, posted by the core (user decision 2026-12-22, as mod.ccontrol's
  msgchan; ledger L1): lines read `[LEVEL] module::dronescan: <text>` instead of GNUWorld's `[D] `, `[I] `, `[W] `,
  `[E] ` prefixes, are rate limited, and go out as server notices while the pseudo-user is away; `consoleLevel` is
  `[core.log] level` (`console_level` is refused). GNUWorld's direct console messages (the `[S]` reports, the
  `[SpyClient]` lines) are WARN records, posted like the rest, except a `SPYCLIENT` report its spy sends.
- Access is by account and account ID only: no HELLO, no `fakeOperLevel` record for IRC operators without an account,
  and the first user comes from `bootstrap_user`.
- A spy is introduced logged in to its stored account name with no account ID (ID 0); GNUWorld's UserLogin carried
  the ID too (user's decision, 2026-12-20; Y3).
- QUOTE, RELOAD, FAKE and ANALYSE are gone; LIST FAKECLIENTS with the fake clients (it now says nothing, like any
  unknown word, while LIST's syntax and HELP LIST still name it, in GNUWorld's words).
- LASTCOM reads the shared audit log, so it lists what the audit log recorded (the command and its arguments, by
  account) rather than GNUWorld's raw lines.
- STATUS's uptime counts from when the module's code first ran in the process (the first instance), since the core
  does not expose the process's start; GNUWorld counted from the server's start. It goes on across a hot upgrade
  (the start is handed over).
- CHECK shows the name of each user's server where GNUWorld showed its two-character P10 numeric, which a mesh user
  does not have (user decision).
- CTCP VERSION answers `RustWorld DroneScan <version>` (user decision).
- Drone detection: the periodic recalibration (`recalibrate_interval`) is new, and does not report channels that are
  already active. The calibration also runs at each `Resync`.
- **Nick changes are checked** (user decision): GNUWorld's `handleNickChange` was never called (only new connections
  are registered), so it neither checked a channel on a nick change nor counted nick floods. Here each nick change
  checks the user's channels (all of them, skipping small and exceptional ones; GNUWorld's code stopped at the first
  small one) and counts towards nick floods, reported as `Nick flood over in <channel>. Total nick changes: <n>.
  Total size: <users>` (GNUWorld's text said `Total joins`) and `Clearing <n> records from the nick counter.`.
- GNUWorld's unlisted commands INVITE, INFO, RESET, SET and STATS are listed in HELP, with GNUWorld's access: none
  beyond being a user.
- STATS's first line keeps GNUWorld's words, `Allocated custom data: <n>`, but counts the scored clients: RustWorld
  allocates nothing per client.
- Join floods: `jcIgnoreJoinFloodLag` and `jcIgnoreJoinFloodLagTS` are gone, since RustWorld's state has no
  per-server lag; the grace periods count from `Ready` and `ServerLinked` (GNUWorld's end of a burst) and from
  `ServerSplit`. A user without a known IP counts in the flood's size but is grouped under no IP, so it is never
  G-lined. A join is live, a create or a burst as the ircu3 events that made it say (see
  [modules.md](../modules.md)); a channel emptied and joined again within one mesh update counts the rejoin as live.
- The G-line queue's timer: a G-line the core does not take (its queue is full) goes back to the front and waits for
  the next run. The `ENABLE_LOG4CPLUS` logs (`JF_GLINED`, `JF_CSERVICE`) are not ported.
- The spam engine's patterns are `fancy-regex`, not PCRE2 (agreed): GNUWorld's byte semantics are kept, but PCRE2-only
  syntax (recursion `(?R)`, `\K`, backtracking verbs, callouts) does not compile; such a pattern is refused by SPAM
  EVENT ADD and SET (`Regex compile failed: <error>`, where GNUWorld kept it matching nothing) and warned of at load. A
  match that runs past 100 000 backtracking steps is no match.
- SPAM's changes are logged in the audit log, not `comlog`, and `modified_by` names the account that made them
  (GNUWorld wrote NULL).
- Hot upgrades keep the state and the spies ([Across a hot upgrade](#across-a-hot-upgrade)); GNUWorld has none.
- `dronescan-import` takes a user's account ID from `--account-id`, since GNUWorld stores none; a user without one is
  pending, and the module adds it with the ID of a client logged in to the account or from the account lookup, or
  drops it when neither has one ([Pending users](#pending-users); user decision 2026-12-20, ledger I1).
- `SET <name> name` with no value (SPAM EVENT, RULE and ACTION) is refused with `Name cannot be empty.` and nothing
  changes; GNUWorld wrote an empty name that no later command could reach (user decision 2026-12-20, ledger P57).
- `points_per` other than CLIENT or IP is refused by the schema (`Failed to update rule <id>.`); GNUWorld stored any
  word and read it as CLIENT (user decision 2026-12-20, ledger P26).
- A spy that left unasked (killed, G-lined) comes back after 10 seconds, doubled for each repeat within five minutes,
  at most five minutes, so a spy killed on sight does not loop; GNUWorld brought it back on the next tick (user
  decision 2026-12-20, ledger Y16, Y44).
- The spam scores and repeat tracking are carried across a hot upgrade, within the bounds in
  [Across a hot upgrade](#across-a-hot-upgrade) (user decision 2026-12-20, ledger H4).
- SET's changes, the join and nick counters and the cross-channel tracker are carried across a hot upgrade, within
  bounds (user decision 2026-12-20, ledger H7).

Agreed by the user on 2026-12-20, where GNUWorld's behaviour could not be kept or a safer one was chosen
(`specs/dronescan-parity-ledger.md` has each with its GNUWorld lines):

- Cross-user repeat participants are scored in session order, and a private text's `[S]` channels are listed in
  casefolded-name order: RustWorld has no P10 numerics, and the state keeps channels as a set (S15, S27).
- Spent spam scores are dropped by the 60-second sweep; GNUWorld's score map grows without bound (S17).
- `last_triggered_*` is written off the module's task, the latest fire winning; GNUWorld commits synchronously (S23).
- `[S]` text is sanitised by character, the text being UTF-8 (S25).
- The repeat tracking is capped at 10 000 occurrences of one text and 50 000 texts, the oldest dropped, with a
  warning at most once a minute (S46).
- A delayed action whose timer never fired is dropped an hour after it was due; a refused timer is retried (S47).
- No G-line for an actor without a parseable address (S53).
- Long `[S]`, console and reply lines are split at 400 bytes rather than cut at 511 or 512 (S55, P53); a console
  line's 400 bytes include the log sink's prefix.
- SET `case_sensitive` recompiles the TEXT_REPEAT exclusion pattern at once; GNUWorld's kept the old case until REHASH
  (P16).
- CHAN ADD and SET refuse a name that is no channel's (`Invalid channel name.`) (P58).
- Padding is by characters, not bytes, so non-ASCII names line up differently (P59).
- At `Ready` the spies' channels are scheduled once every spy has landed or been refused (GNUWorld's introduce is
  synchronous) (Y5); a spy's personal quit returns once the network reports it gone (Y15).
- What GNUWorld's synchronous acts never meet: a refused spy join is dropped and a spy not among a channel's members a
  minute after it was put there is dropped (the retry joins again); a refused quit is asked again; no room in the
  grant or an invalid spy is said in the console; a user landed under a tag the module dropped is quit (Y39, Y43,
  Y45).
- The minute sweeps do nothing while the link is down (Y19).
- The grant allows the spies `+i` only; a spy stored with other modes is refused by the network (Y36).
- From phases 1 to 3: the G-line ID counter is not shared with other modules; missing config keys take their defaults
  instead of failing; extra config validation; exceptional channels keyed by RFC 1459 casefold; the users cache always
  reloads.
- `dronescan-import` skips and lists the source rows RustWorld's schema cannot hold (unknown event, action or
  exclusion types, a target outside 0 to 255, a name that is no channel's, names differing only in case), where
  GNUWorld would load them and ignore them at run time (I5).

No proposed deviation awaits the user's decision.

## Metrics

- `rustworld_module_dronescan_commands_total` (labels `instance`, `command`, `outcome`) counts the commands of users:
  `ok` ran, `refused` the user's level is too low; an unknown word counts as `unknown`.
- `rustworld_module_dronescan_calibrations_total` counts the calibrations.
- `rustworld_module_dronescan_drone_reports_total` (label `trigger`: `calibration`, `recalibration`, `recheck`, `join`,
  `nick`) counts the drone channels reported.
- `rustworld_module_dronescan_drone_channels_active` is the size of the active list.
- `rustworld_module_dronescan_join_floods_total` counts the channels found join flooded.
- `rustworld_module_dronescan_glines_queued_total` and `rustworld_module_dronescan_glines_sent_total` count the
  G-lines added to the G-line queue and sent from it (join floods and spam actions);
  `rustworld_module_dronescan_gline_queue_length` is the number waiting.
- `rustworld_module_dronescan_spam_matches_total` (label `event_type`: `text`, `text_repeat`) counts the spam events
  that matched a text; `rustworld_module_dronescan_spam_rule_fires_total` the rules that reached their threshold.
- `rustworld_module_dronescan_spam_actions_total` (labels `action`: `gline`, `kill`; `outcome`: `done`, `skipped`,
  `failed`) counts the spam actions run.

No family is labelled by channel, nick or IP. The console channel's lines the core's log sink drops (queue full, rate
limit) count in `rustworld_log_lines_dropped_total{sink="irc"}`. See [metrics.md](../metrics.md).
