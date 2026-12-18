# Hot upgrade

Replacing the running daemon with a new process without the IRC network seeing it.

A hot upgrade replaces the running daemon with a new process, usually of a new binary, without the IRC network seeing
the services leave: the pseudo-users stay on the network, the modules keep their state (`save_state`) and timers, and
the HTTP API keeps accepting. Start one with `rustworld ctl upgrade`, `POST /api/core/upgrade` or `SIGUSR2`; one runs at
a time. While it runs, `POST /api/core/shutdown` answers 409: stop the daemon with a signal instead (below).

The running process starts `[upgrade] binary` (default: its own binary, by its `argv[0]` made absolute at start) with
its own arguments, and hands itself over to it:

1. The new process loads and checks everything slow first: the config, logging, every enabled module's config, the
   database pools, the network config and TLS identity, the API's TLS files. A config that does not load, names
   another `[member]` or holds a bad module config is declined: the old process runs on, untouched.
2. The old process freezes the core (every module's `save_state`, its timers) and stops its mesh member (its links to
   the hubs drop), and sends the state, the API's listening socket and, with `[metrics]`, the metrics listener's to the
   new process.
3. The new process restores the state and says it is ready; the old one commits, tells systemd `MAINPID=<new pid>`,
   stops accepting API connections (the new process accepts on the same socket), and waits for the new process to say
   it started (at most 5 s). Then it answers the API requests still in flight and exits 0 without a shutdown: no QUIT
   for the pseudo-users, no goodbye from the modules.
4. The new process starts the mesh member as the same incarnation (its pseudo-users are still on the network), which
   redials its hubs, starts the modules from their saved state (`restore_state` before `init`), serves the API and
   tells the old process it started. It rewrites the pidfile (a failure is only a WARN by then: the new process checks
   before step 2 that the pidfile's directory takes the file) and tells systemd `MAINPID` and `READY=1`.

The new process must be the old one's direct child: a `[upgrade] binary` that is a wrapper script starting the real
binary as its own child is declined (the new process could not tell whether the old one is gone). A wrapper that
`exec`s the binary is fine.

During the freeze (steps 2 and 3) the core answers most API requests with 503; clients should retry.

From step 2 until the member has relinked, the network does not hear from it. ircu3's peers declare a member
unreachable after 2 s (its reachability timeout); within that, nothing is split off. `[upgrade] max_freeze_ms`
(default 500, at most 10000, warned about above 2000) bounds steps 2 and 3, the core's and the mesh member's freeze
included: a new process that is not ready within it is killed and the upgrade rolled back. The new process reports the
time from the freeze until its core and member ran as `freeze_ms`.

**Rollback.** Until the old process commits, any failure rolls back: a binary that does not start or answer, a refused
or declined handover, a freeze or transfer error, the new process dying or not being ready in time. The old process
kills the new one first, then restores its own mesh member and thaws its core: the modules go on from where they
froze, the member redials its hubs (modules see `LinkLost` and then `Ready` again), and `GET /api/core/upgrade/status`
says `failed` with the phase and the reason. A crash of the new process after the commit is an ordinary crash.

A mesh member that does not freeze (an error, or not within `max_freeze_ms`) cannot be rolled back: it is gone or in
an unknown state. The daemon then logs an ERROR, shuts down and exits 1.

After an upgrade that rolled back once it had frozen the daemon (phases `freeze` to `commit`), the next one may start
only 10 s later: every freeze drops the member's links for a moment. `POST /api/core/upgrade` answers 409 meanwhile,
and the status names the time in `retry_after_unix_ms`. A rollback before the freeze does not hold the next one back.

**Stopping during an upgrade.** `SIGTERM` or `SIGINT`, or the core stopping, before the commit calls the upgrade off:
the new process is killed, the daemon rolls back (status `failed`, error `called off: SIGTERM`) and then shuts down as
usual. After the commit the signal is left to the new process (send it to the pid in the pidfile).

**User pools.** A module's landed pool users (`Ctx::spawn_users`) are carried over with their sessions and tags: they
stay on the network, and the new process owns and counts them under the same instance from the start. Nothing is said
of them until the link is ready; right after the first `Ready`, before any other event, each one still in the state is
announced as `PoolEvent::Landed`, each one gone meanwhile as `PoolEvent::Gone` with `GoneReason::Split`. Spawns still
pending at the freeze are not carried on: each is `PoolEvent::Refused` with reason `"hot upgrade"` right after that
`Ready`, and any that was already given a session (it may have been introduced) is quit just before it. Should the
link be lost before that first `Ready`, the carried users are dropped without an event (the network dropped them with
the link) and the pending ones are still refused once after the first `Ready`. Pool users of a module that is not
loaded in the new process are quit. A rollback changes nothing: the pools are as they were at the freeze.

Known limit: the core queues its quits of pool users (a module's `quit_user`, an unload's) and sends them as the command
queue has room. At the freeze the old process drains that queue within its send budget; quits still queued when the
budget ends are lost, and the users stay on the network. The number left is logged.

A module must not assume its tags start again from zero after an upgrade: the re-announced users keep theirs, and a
tag in use is refused. A module without saved state must move its tag counter past every tag it sees re-announced.

**Lost across an upgrade**: outcomes of actions in flight at the freeze, deliveries still queued in module inboxes, and
stealth messages or registration checks the old process had not answered yet (their senders time out). Modules should
be idempotent and rebuild what they derive from the network on `Ready`.

`GET /api/core/upgrade/status`:

```json
{
  "state": "succeeded",
  "id": "1797530317099-41973-3",
  "phase": "done",
  "error": null,
  "pid": 42113,
  "build": "rustworld 0.1.0",
  "from_pid": 41973,
  "to_pid": null,
  "to_build": null,
  "freeze_ms": 140,
  "started_unix_ms": null,
  "finished_unix_ms": 1797530317121,
  "retry_after_unix_ms": null
}
```

- `state`: `idle` (no upgrade since this process started), `running`, `succeeded` (this process took over by upgrade
  `id` from `from_pid`) or `failed` (rolled back; this process runs on).
- `phase`: the step a running upgrade is at, or the one it failed in: `spawn`, `hello`, `compat` (the new process
  checks its config), `freeze`, `transfer`, `ready`, `commit`; `done` in the process that took over.
- `error`: why it failed. `to_pid` and `to_build` name the new process once it said hello.
- `build` is `rustworld <version>`, or the `RUSTWORLD_BUILD_ID` the binary was compiled with.
- `retry_after_unix_ms`: after a rollback once frozen, when the next upgrade may start.

**Supervisors.** Use `--pidfile` and send signals to the pid in it: after an upgrade the daemon is no longer the
process the supervisor started. Under systemd use `Type=notify` with `NotifyAccess=main`: the old process, still the
main one, moves the main pid to the new process right after the commit (see
[deployment.md](deployment.md#under-systemd)). In a container the image's entrypoint stays PID 1 and does this for you
(see [deployment.md](deployment.md#hot-upgrade-in-a-container)).

Works on Linux and macOS. A new process whose predecessor closed the handover socket after "ready" takes over only once
the predecessor is confirmed gone: its parent pid changed (it was re-parented), or on Linux a pidfd wait on the
predecessor's pid. That pidfd is opened by pid at that moment, not at start: should the predecessor have died and its
pid been reused in between, the wait watches the wrong process and times out, and the new process gives up instead of
taking over.
