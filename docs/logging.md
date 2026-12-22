# Logging

How the daemon and its modules log, and how to send records to IRC.

Logging is configured in `[logging]` ([config.md](config.md#logging-optional)). Records carry a **target** that says
where they came from: `rustworld::core`, `rustworld::mesh`, `rustworld::api`, `rustworld::host`, `rustworld::db`,
`module::<instance>`. Levels are set per target and inherited downwards. The targets `module::…` and `audit::…` are
reserved for records the core emits on a module's behalf (see [modules.md](modules.md#logging)); any other event under
them is dropped, so a record under `module::ccontrol` or `audit::ccontrol` always comes from that instance.

```toml
[logging]
default = "info"
[logging.targets]
"rustworld::mesh" = "debug"
"module::debug" = "debug"

[[logging.sink]]
kind = "console"
format = "text"

[[logging.sink]]
kind = "file"
path = "/var/log/rustworld/rustworld.log"
format = "json"
rotation = "daily"
level = "debug"

[[logging.sink]]
kind = "irc"
channel = "#rw-log"
via = "debug"
level = "warn"
targets = ["rustworld", "module"]
rate = { lines = 5, per_secs = 2, burst = 10 }
```

- **Console** and **file** sinks write text or JSON. A file sink writes through a bounded queue and drops records
  under extreme load rather than slow the daemon; the file is lossy by design.
- A file sink's `path` should be absolute: a relative one is resolved against the daemon's working directory (`/`
  under systemd), not against the config file, and `check-config` warns about it. For an absolute path,
  `check-config` checks that the log file can be created: in its directory, or, when that is missing (the daemon
  creates it), in the nearest parent that exists. Run it as the daemon's user.
  The daemon does not start if it cannot create the log file.
- A sink's `level` caps it: an `irc` sink at `warn` passes only warnings and errors even if the target is at `debug`.
- Change levels live with `ctl log set <target> <level>` or the `LOGLEVEL` command. They last until the next rehash.
  Changing levels needs the log handle (`Ctx::logging`), which only a module with core control gets; every module can
  read the effective levels (`Ctx::log_levels`), which is why `LOGLEVEL` without arguments works without it.

## IRC sink

An IRC sink posts log lines to a channel as a **module's pseudo-user**, or as **server notices** while that module has
none. There are two kinds: the ones the operator
configures in `[logging]` (below), and the [log channels a module declares](#module-log-channels) for its own records.
Several may be configured (for example one per channel), each with its own `targets`, `exclude`, `level` and `rate`.
Setup of a configured one:

1. Pick the module instance that posts (`via`). With `presence = "pseudo"`, list the channel in its `channels` so the
   pseudo-user is in it; the lines come from that user. A stealth module (the example's mod.debug) works too: its
   lines are server notices.
2. Set `via` to that instance and `channel` to the channel.
3. The signed network config must grant the `server.notice` scope (`rustworld grant` adds it for every IRC sink), and
   for a pseudo-user its nick and the `pseudo` scope.

Behaviour:

- Lines are sent as `PRIVMSG <channel>` from the pseudo-user of `via`. While `via` has no pseudo-user on the network
  (a stealth module, one whose pseudo-user is not introduced yet or was taken off by a nick collision, one that has
  failed) they are sent as `NOTICE <channel>` from the member's server, as GNUWorld's server notices are. That needs
  `server.notice` in the grant; without it the network refuses them and they are lost.
- **Sanitised**: CR, LF, NUL and other control characters become spaces, so a logged value can never end the line and
  inject an IRC command. IRC colour and formatting codes are kept. A line is cut at 400 bytes with an ellipsis.
- **Rate limited**: a token bucket of `rate.lines` per `rate.per_secs` seconds with `rate.burst`. Lines beyond it wait
  or are dropped when the queue (256 lines) is full. Dropped lines are counted and reported in the channel as
  `[WARN] rustworld::log: <n> log lines dropped`, at most once a minute and only when there were any.
- Only the `targets` prefixes are forwarded (empty list forwards everything), minus the `exclude` prefixes.
  `rustworld::log` is never forwarded, so the sink does not log about itself.
- An IRC sink's `level` defaults to `info`.
- Each sink has its own queue, token bucket and drop count: a busy sink never delays or drops another's lines.
- Lines are discarded while `via` names no loaded module, and while the link is down. Nothing is queued for later. A
  `via` that names no enabled module can never post: `check-config` and the start warn about it.
- No two IRC sinks may share both `channel` and `via`. `targets`, `exclude`, `level` and `rate` can be changed by a
  rehash; the channel, `via` and the sink set need a restart.

## Module log channels

A module may name channels for its own records in its manifest ([modules.md](modules.md#core-control-and-log-channels-in-the-manifest));
mod.ccontrol names its `msgchan` (its records, except the connection-limit reports) and its `limitschan` (those
reports), from its own file; mod.dronescan names its `console_channel` (its records, except the sub-targets
`log`, `event`, `action` and `command`, which GNUWorld kept out of its console;
[mod/dronescan.md](mod/dronescan.md#console-channel)). Nothing goes in `[logging]` for them: while the module runs,
the core adds an IRC sink for each, posting through the module's own pseudo-user, and removes it when the module stops
(unload, reload, failure).

- Each behaves as a configured irc sink: sanitised, its own queue (256 lines), token bucket and drop reports, never
  `rustworld::log`.
- Records pass at the levels of `[logging]` (and runtime levels), capped at `level` of the `[core.log]` table in the
  module's file (default `info`); `rate` there sets each channel's token bucket (default 5 lines per 2 s, burst 10).
  `[core.log.channel."<channel>"]` sets either for one channel instead (`level`, `rate` or both; the unset one is the
  table's), matched against the channels the module declares, case-insensitively; one naming no declared channel is
  warned about when the module loads and by `check-config`. The core does not know what a channel is for: it only
  matches the names. All of it changes when the module is reloaded, not on rehash
  ([config.md](config.md#the-core-table-of-a-module-file)).
- A `[[logging.sink]]` with the same `channel` and `via` as a module's log channel (the old way to post one) is warned
  about at start and by `check-config`; while it is configured it posts the channel and the module's own log channel is
  not added, so no line is posted twice.
- While the module has no pseudo-user on the network, its lines go out as server notices, as for a configured sink.

Keep secrets out of log levels you send to IRC: a channel is read by many people. Use `warn` as the sink cap.
