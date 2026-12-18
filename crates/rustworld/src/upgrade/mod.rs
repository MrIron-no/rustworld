//! Hot upgrade by process handover: the running daemon starts a new binary and hands itself over to it, without the
//! IRC network seeing the services leave.
//!
//! # Triggers and status
//!
//! An upgrade is requested by `SIGUSR2`, by `POST /api/core/upgrade` (answered `202 {"id": …}`, or `409` while one
//! runs) or by `rustworld ctl upgrade`, which posts and then polls `GET /api/core/upgrade/status` until the upgrade it
//! started succeeded or failed. One runs at a time ([`status::Upgrades`]), and not within [`status::COOLDOWN`] of one
//! that rolled back after its freeze; the status ([`status::UpgradeStatus`]) names the state (`idle`, `running`,
//! `succeeded`, `failed`), the phase it is at or failed in, the error, the pids and builds, and the freeze time. While
//! one runs, `POST /api/core/shutdown` answers 409.
//!
//! # The handover
//!
//! The old process ([`old::hand_over`]) spawns `[upgrade] binary` (default: its own `argv[0]`, made absolute at start)
//! with its own arguments and one end of a socket pair at descriptor 3 (`RUSTWORLD_HANDOVER_FD=3`), through
//! `ircu3_platform::spawn_with_fd`. It refuses a binary that someone other than root or its own user could have
//! replaced ([`process::check_binary`]: the canonical path, every directory on it) and starts the canonical path. The
//! new process sees the variable and takes over ([`new::take_over`]) instead of starting fresh. They speak the control
//! protocol of [`control`]:
//!
//! 1. **Hello** (new → old): protocol version, the state and core formats it reads, build, pid. The old process
//!    refuses another protocol or formats it cannot write.
//! 2. **Offer** (old → new): the formats it will send, its build and pid, `[member] name` and `id`, the upgrade id.
//! 3. **Prepare** (new): everything slow happens here, before the freeze: it loads and validates the config, starts
//!    logging, builds every enabled module from its config, connects the database pools, starts the audit writer,
//!    loads the network config, the mesh TLS identity and the API's TLS files, and checks that the pidfile's
//!    directory takes a file. An offer from a process other than its parent (the binary was started through a
//!    wrapper), a config that does not load, names another member or holds a bad module config is a **Decline** with
//!    the reason; otherwise **Accept**.
//! 4. **Freeze** (old): the core first ([`rustworld_core::CoreHandle::freeze`]: every module's `save_state`, the
//!    timers as wall-clock deadlines, the presence table, the action id counter), then the mesh member (the ircu3
//!    runner stops, its links drop, and `ServiceCore::freeze` captures the whole member with its clock and pending
//!    timers), both within `max_freeze_ms`.
//! 5. **Transfer** (old → new): the state blob ([`state::HandoverState`]: the core blob and the frozen member) in
//!    chunks, a duplicate of the API listener's descriptor (`ircu3_platform::send_fds`, so the HTTP API never stops
//!    accepting), and `Sent` with the blob's BLAKE3 hash and the freeze time.
//! 6. **Ready** (new → old): the new process checked the hash, decoded the state and restored the member with
//!    `ServiceCore::restore` on the frozen clock (no I/O); a failure here is an **Abort** with the reason.
//! 7. **Commit** (old → new): the old process tells systemd `MAINPID=<new pid>` (it is still the main process), stops
//!    accepting on the API listener and waits for `Started` (at most 5 s; the socket's end ends the wait too). Then it
//!    lets its API answer the requests still in flight for at most a second, ends its frozen core without a word to
//!    the network ([`rustworld_core::CoreHandle::shutdown_frozen`]: no `QUIT` for the pseudo-users, no
//!    `MeshCommand::Shutdown`) and exits 0.
//! 8. **Started** (new → old): the new process runs its member, core and API.
//!
//! Only after `Commit` does the new process touch the network: it starts the restored member (which redials its hubs
//! as the same incarnation, so the pseudo-users stay), starts the core from the blob
//! ([`rustworld_core::Core::start_restored`]: `restore_state` before `init`, timers re-armed, sessions kept), serves
//! the handed-over API listener, sends `Started`, rewrites the pidfile (a failure is a WARN: the daemon runs on) and
//! tells systemd `MAINPID=<pid>` and `READY=1`. ircu3 sends `Ready` again once the member has relinked, and the core
//! reseeds from that `Snapshot`.
//!
//! # The freeze window
//!
//! From the start of step 4 until `Ready`, at most `[upgrade] max_freeze_ms` (default 500, at most 10000); past it
//! the upgrade rolls back. Inside it: the core's freeze (the modules' `save_state`), the member's freeze, encoding and
//! sending the state, decoding and restoring it. The API answers most requests with 503 meanwhile (the core is
//! frozen). On a loopback test with the fake backend the whole window, measured by the new
//! process until its core and member run, is a few milliseconds; with the ircu3 member its encode and decode grow with
//! the network state. The member's links are down from step 4 until the new process has redialled its hubs after
//! `Commit`: that must stay within the peers' reachability timeout (2 s by default), or the network sees a split and
//! the pseudo-users leave. The new process reports the time as `freeze_ms` in its status.
//!
//! # Atomicity and rollback
//!
//! Until `Commit` is sent, any failure rolls back: no Hello or a refused one, `Decline`, a freeze or transfer error,
//! the successor dying, `Abort`, or no `Ready` within the window. The old process SIGKILLs and reaps the successor
//! first, then restores its own mesh member in place from its own frozen copy (a new runner on the same channels, on
//! the frozen clock; the core is told `Lost` and reseeds when the member has relinked) and thaws the core (modules
//! resume, timers are re-armed). The status then says `failed`, with the phase and the reason, and this process runs
//! on.
//!
//! A mesh member that did not freeze (an error once its runner stopped, or not within the budget) is gone or in an
//! unknown state: the rollback fails ([`daemon::Live`]), and the daemon shuts down and exits 1.
//!
//! `SIGTERM`, `SIGINT`, the core stopping or the API server ending call a running upgrade off before `Commit` (the
//! freeze itself is finished first): it rolls back as above, then the daemon stops. After `Commit` they are the new
//! process's business.
//!
//! The new process touches nothing network-facing before `Commit`, or before the old process's end of the control
//! socket closes after `Ready` while the old process is confirmed dead ([`process::predecessor_gone`]: its parent pid
//! changed, or `pidfd_wait` on Linux): an old process that died between `Ready` and `Commit` cannot roll back, so its successor takes
//! over. A crash of the new process after `Commit` is an ordinary crash.
//!
//! # Process supervision
//!
//! `run --pidfile <path>` writes the pid atomically once the daemon serves; every successor rewrites it. A daemon that
//! stops (not one upgraded away) writes its exit status to `<pidfile>.status`. Under systemd use `Type=notify` with
//! `NotifyAccess=main`: a fresh start sends `READY=1`; the old process moves the main pid to its successor right after
//! `Commit` and exits only after `Started`, and the successor then sends `MAINPID` and `READY=1` itself. In a container
//! the entrypoint script stays PID 1, forwards `SIGTERM`/`SIGINT` to the pid in the pidfile, reaps the processes
//! upgraded away, and exits once no daemon is left, non-zero unless the last one stopped cleanly.

pub mod control;
pub mod daemon;
pub mod new;
pub mod old;
pub mod process;
pub mod state;
pub mod status;

#[cfg(test)]
mod tests;
