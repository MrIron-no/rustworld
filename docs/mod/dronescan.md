# mod.dronescan

The drone scanner, ported from GNUWorld's `mod.dronescan`. How modules work in general is in
[modules.md](../modules.md).

The port comes in phases (`specs/2026-12-18-mod-dronescan-plan.md`). This page describes what is there now: the
pseudo-user and its console channel, the database, the commands that manage users and exceptional channels, drone
detection (report only), join floods with their optional G-lines, and nick floods (report only). The spam engine, its
SPAM commands and the spy clients are built (phases 4 to 6) and described in full with phase 7; their config keys and
grant are listed here.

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
`second_spy_join_interval`. No setting is applied live: `reload-config` accepts an unchanged file and refuses a changed
one; reload the instance to apply it.

| Key | Default | Meaning |
|---|---|---|
| `nick`, `ident`, `host`, `realname` | `E`, `dronescan`, `undernet.org`, `Drone Scanner` | The pseudo-user (GNUWorld's `nickname`, `username`, `hostname`, `userdescription`) |
| `umodes` | `+idk` | Its user modes (`mode`): empty, or `+` followed by letters from `i k d w g I o` |
| `console_channel` | `#ds.console` | The console channel (`consoleChannel`) |
| `console_channel_modes` | `+ntsim` | Modes the pseudo-user burst-joins it with, opped (`consoleChannelModes`): `+` and channel flags, no key or limit |
| `console_level` | 1 | The lowest level logged to the console: 0 debug, 1 info, 2 warnings, 3 errors (`consoleLevel`) |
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
`jcIgnoreJoinFloodLagTS` (RustWorld's state has no per-server lag).

### Database

The module needs a database: its `[core.database]` pool, or a shared pool named by `database` in its `[core]` table.
Its tables live in the schema `dronescan`, created and migrated on load; without a database, or when the migration
fails, the instance does not load. The schema follows GNUWorld's (`doc/dronescan.sql`) with clean names: the users, the
exceptional channels, the spam events, rules, actions, exclusions, monitored channels and spy clients. GNUWorld's
`fakeclients` and `comlog` tables are gone: LASTCOM reads the shared audit log.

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
    "account.set",     # dronescan: spy clients stored with an account are logged in to it
    "channel.burst",   # dronescan: its pseudo-user burst-joins its channels opped, with +ntsim; also the joinasservice monitored channels, opped
    "channel.invite",  # dronescan: INVITE to the console channel
    "channel.join",    # dronescan: spy clients join forcejoin monitored channels past their bans, +i, +k, +l and +r
    "channel.mode",    # dronescan: +o for IRC operators joining the console channel
    "channel.topic",   # dronescan: the console channel's topic
    "gline",           # dronescan: G-lines from the G-line queue: on join-flooding IPs (with jc_gline_enable) and by spam rules' GLINE actions
    "pseudo",          # dronescan: its pseudo-user: the console channel's log lines and the command replies; its spy clients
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
`account.set` logs in a spy stored with an account.

## Access

Only **IRC operators** get any answer, as in GNUWorld. Among them, only **users** may run commands: the users table
holds a services account, the account's ID (ircu2's `acc_id`) and a level. A client is a user when its account names a
row **and** its account ID is non-zero and equal to the one stored. Anything else is no user: no account, an account
without an ID, or the same account name under another ID (a re-registered account). Such an IRC operator is ignored and
logged (`Oper <nick> is not authenticated for using command <word>`). There is no login, no password and no
access for IRC operators without an account.

Levels are GNUWorld's: 300 for ACCESS, LASTCOM and STATUS, 750 for ADDUSER, MODUSER, REMUSER,
ADD/REMEXCEPTIONALCHANNEL and REHASH, 1000 for admins. As in GNUWorld, HELP, CHECK, LIST, INFO, INVITE, RESET, SET
and STATS check no level: any user may run them.

**The first user.** Users are added by users, so a fresh install needs one: set
`bootstrap_user = { account = "<your services account>", id = <its account ID> }`. The ID is the account's ircu2
`acc_id`: X's user ID on a network whose accounts are X's. While the users table is empty, the instance adds that
account at level 1000 with that ID when it loads, and warns (`made <account> (account ID <id>) the first user …`).
The account alone is refused. Nothing but ADDUSER (which takes the ID from a client logged in to the account) stores
an account ID later. Remove the key afterwards.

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
| `REHASH` | 750 | Reloads the users and exceptional channels from the database; answers `Reloading all caches from the database...` and `Done.` whatever the reload did, as GNUWorld (a failure is logged and keeps the caches) |
| `RESET` | any | GNUWorld's `resetAndCheck`: sets the console topic, scores every client again against the current calibration and checks every channel. No reply |
| `SET <option> <value>` | any | Changes a drone detection setting until the instance is reloaded, then does what RESET does; `SET GL ON\|OFF` turns join-flood G-lines on or off ([below](#set)) |
| `INVITE` | any | Invites you to the console channel, from the pseudo-user (no reply, ever) |
| `STATS` | any | `Allocated custom data: <scored clients>`, `CM/NM/CC: 0.80/0.10/10`, `jcI/jcC : 10/10`, `ncI/ncC : 10/10` |
| `HELP [command]` | any | Every command with its syntax, or one command's help |

Levels are compared as GNUWorld does: ADDUSER and MODUSER want a level from 1 to below yours, REMUSER a target below
you. MODUSER also wants a target below you, where GNUWorld let a user with 750 lower a 1000. MODUSER changes the level
alone: the last update and its author stay, as in GNUWorld. ACCESS shows a user who has sent nothing as last seen at
`1970-01-01 00:00:00`, GNUWorld's 0.

## Console channel

The pseudo-user burst-joins `console_channel` opped with `console_channel_modes`. There it:

- logs as GNUWorld's `log()`: `[D]`, `[I]`, `[W]` or `[E]` and the text, at `console_level` or above, as PRIVMSGs.
  Every such line also goes to the module's log target;
- sets the topic once it has landed, to GNUWorld's summary
  (`  ||  channelMargin: 0.8  nickMargin: 0.1  channelCutoff: 10  ||  jcInterval: 10  jcCutoff: 10  ncInterval: 10  ncCutoff: 10`),
  on the grant's authority (`channel.topic`); SET and RESET set it again with the values SET left;
- reports [drone channels](#drone-detection), [join floods](#join-floods) and [nick floods](#nick-floods) at WARN;
- gives `+o` to an IRC operator who joins it live without ops, on the grant's authority (`channel.mode`), from the
  member while the pseudo-user is away. A burst join (a linking server's users) or the join that creates the channel
  is not opped, as GNUWorld's `OnJoin` ignores them.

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
the config's values. With fewer than two words it does nothing.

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
reloaded. It checks no channel and sets no topic:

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

GNUWorld bugs that are fixed:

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

## Differences from GNUWorld

- Access is by account and account ID only: no HELLO, no `fakeOperLevel` record for IRC operators without an account,
  and the first user comes from `bootstrap_user`.
- QUOTE, RELOAD, FAKE and ANALYSE are gone; LIST FAKECLIENTS with the fake clients (it now says nothing, like any
  unknown word, while LIST's syntax and HELP LIST still name it, in GNUWorld's words).
- LASTCOM reads the shared audit log, so it lists what the audit log recorded (the command and its arguments, by
  account) rather than GNUWorld's raw lines.
- STATUS's uptime counts from when the module's code first ran in the process (the first instance), since the core
  does not expose the process's start; GNUWorld counted from the server's start.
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

## Metrics

- `rustworld_module_dronescan_commands_total` (labels `instance`, `command`, `outcome`) counts the commands of users:
  `ok` ran, `refused` the user's level is too low; an unknown word counts as `unknown`.
- `rustworld_module_dronescan_calibrations_total` counts the calibrations.
- `rustworld_module_dronescan_drone_reports_total` (label `trigger`: `calibration`, `recalibration`, `recheck`, `join`,
  `nick`) counts the drone channels reported.
- `rustworld_module_dronescan_drone_channels_active` is the size of the active list.
- `rustworld_module_dronescan_join_floods_total` counts the channels found join flooded.
- `rustworld_module_dronescan_glines_queued_total` and `rustworld_module_dronescan_glines_sent_total` count the
  G-lines added to the G-line queue and sent from it; `rustworld_module_dronescan_gline_queue_length` is the number
  waiting.

No family is labelled by channel, nick or IP. See [metrics.md](../metrics.md).
