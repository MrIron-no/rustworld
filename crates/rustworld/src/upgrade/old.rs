//! The old process's side of an upgrade ([`hand_over`]): spawn the successor, check its Hello, offer, freeze, send
//! the state, and commit once it is ready; roll back on any failure before `Commit`.

use std::future::Future;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Child;
use std::time::Duration;

use anyhow::Context;
use tokio::sync::watch;
use tokio::time::Instant;

use super::control::{
    self, CONTROL_VERSION, Chan, Control, ControlError, ENV_HANDOVER_FD, HANDOVER_FD, Msg, Offer,
    Sent,
};
use super::state::STATE_FORMAT;
use super::status::{BUILD, UpgradeRequest, Upgrades};

const TARGET: &str = "rustworld::upgrade";

/// How long the old process waits for each step that happens before the freeze.
#[derive(Debug, Clone, Copy)]
pub struct HandOverTimeouts {
    /// For the successor's `Hello` after the spawn.
    pub hello: Duration,
    /// For `Accept` after the `Offer` (the successor loads its config, connects its databases, loads its TLS files).
    pub accept: Duration,
    /// How long `Abort` may take to write before the successor is killed anyway.
    pub abort_write: Duration,
}

impl Default for HandOverTimeouts {
    fn default() -> HandOverTimeouts {
        HandOverTimeouts {
            hello: Duration::from_secs(10),
            accept: Duration::from_secs(30),
            abort_write: Duration::from_millis(100),
        }
    }
}

/// What the old side needs from the running daemon.
pub trait RunningDaemon: Send {
    /// `[member] name` and `id`, for the offer.
    fn member(&self) -> (String, u32);

    /// Freezes the core, then the mesh member, within `budget`; returns the encoded state and the descriptors to
    /// hand over. On an error, whatever was frozen stays so until [`RunningDaemon::rollback`].
    fn freeze(
        &mut self,
        budget: Duration,
    ) -> impl Future<Output = Result<FrozenDaemon, String>> + Send;

    /// Undoes whatever [`RunningDaemon::freeze`] froze: the mesh member restored in place, then the core thawed. An error
    /// means the daemon cannot go on.
    fn rollback(&mut self) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// What a freeze hands over.
pub struct FrozenDaemon {
    /// The encoded [`super::state::HandoverState`].
    pub blob: Vec<u8>,
    /// The descriptors (the API listener), duplicates the daemon keeps no claim on.
    pub fds: Vec<OwnedFd>,
    /// When the freeze began, in ms since the Unix epoch.
    pub frozen_at_unix_ms: u64,
}

/// The successor process, as the old side sees it.
pub trait SuccessorProcess: Send + 'static {
    /// SIGKILLs and reaps it (blocking).
    fn kill_and_reap(&mut self);
}

impl SuccessorProcess for Child {
    fn kill_and_reap(&mut self) {
        let pid = self.id();
        let _ = self.kill();
        match self.wait() {
            Ok(status) => {
                tracing::info!(target: TARGET, pid, %status, "new process killed and reaped")
            }
            Err(e) => {
                tracing::warn!(target: TARGET, pid, error = %e, "cannot reap the new process")
            }
        }
    }
}

/// How [`hand_over`] ended.
pub enum HandOver {
    /// Rolled back (or never got anywhere): this process runs on.
    RolledBack,
    /// `Commit` is sent: the successor owns the member, the pseudo-users and the API listener now. This process must
    /// end without a shutdown once its API has answered the requests in flight.
    Committed(Committed),
}

/// An upgrade past `Commit`. Holds the successor's handle, so it is never reaped (nor killed) by this process.
pub struct Committed {
    _successor: Box<dyn SuccessorProcess>,
    chan: Chan,
    /// The successor's pid (from its Hello).
    pub pid: u32,
}

impl Committed {
    /// Waits at most `within` for the successor's `Started` (its member, core and API run). The end of the control
    /// socket (the successor died or closed it) ends the wait too, as an error.
    pub async fn wait_started(&self, within: Duration) -> Result<(), ControlError> {
        self.chan
            .expect(within, "Started", |m| match m {
                Msg::Started => Ok(()),
                other => Err(other),
            })
            .await
    }
}

/// Starts `binary` with `args` and the control socket at [`HANDOVER_FD`]; refuses a binary others could replace (see
/// [`super::process::check_binary`]) and starts it by its canonical path, the one checked.
pub fn spawn(binary: &Path, args: &[std::ffi::OsString]) -> anyhow::Result<(Child, Chan)> {
    let binary = super::process::check_binary(binary, ircu3_platform::effective_uid())
        .map_err(|e| anyhow::anyhow!("refusing to start the new binary: {e}"))?;
    let (ours, theirs) = UnixStream::pair().context("control socketpair")?;
    let mut cmd = std::process::Command::new(&binary);
    cmd.args(args).env(ENV_HANDOVER_FD, HANDOVER_FD.to_string());
    let child = ircu3_platform::spawn_with_fd(&mut cmd, theirs.as_fd(), HANDOVER_FD)
        .with_context(|| format!("cannot start {}", binary.display()))?;
    drop(theirs);
    Ok((child, Chan::new(Control::new(ours)?)))
}

/// Refuses a successor that speaks another control protocol or cannot read this build's formats.
pub fn check_hello(
    control_ver: u32,
    formats: (u32, u32),
    core_formats: (u32, u32),
) -> Result<(), String> {
    if control_ver != CONTROL_VERSION {
        return Err(format!(
            "the new binary speaks control protocol {control_ver}, this one {CONTROL_VERSION}"
        ));
    }
    if !(formats.0..=formats.1).contains(&STATE_FORMAT) {
        return Err(format!(
            "the new binary reads state formats {}..={}, this one writes {STATE_FORMAT}",
            formats.0, formats.1
        ));
    }
    let core = rustworld_core::handover::HANDOVER_FORMAT;
    if !(core_formats.0..=core_formats.1).contains(&core) {
        return Err(format!(
            "the new binary reads core formats {}..={}, this one writes {core}",
            core_formats.0, core_formats.1
        ));
    }
    Ok(())
}

/// Calls a running [`hand_over`] off: `Some(reason)` once the daemon must stop (a signal, the core stopped, the API
/// failed). Before `Commit` the upgrade is then rolled back; after it, nothing changes.
pub type Cancel = watch::Receiver<Option<String>>;

/// The reason `cancel` was called off with, once it is (never, if its sender is gone without a reason).
async fn cancelled(cancel: &mut Cancel) -> String {
    loop {
        if let Some(reason) = cancel.borrow_and_update().clone() {
            return reason;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// `step`, unless `cancel` is called off first (`Err(reason)`).
async fn unless_cancelled<T>(
    cancel: &mut Cancel,
    step: impl Future<Output = T>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        reason = cancelled(cancel) => Err(reason),
        v = step => Ok(v),
    }
}

/// The old process's side of an upgrade on the control socket `chan` to `successor` (see the module docs of
/// `upgrade`). `max_freeze` bounds the time from the start of the freeze until the successor is ready; `cancel` calls
/// the upgrade off until `Commit` (the freeze itself runs to its end first, bounded by `max_freeze`). Returns
/// [`HandOver::RolledBack`] when this process runs on (or, when cancelled, may stop), [`HandOver::Committed`] once
/// `Commit` is sent; an error only when the rollback itself failed (the daemon cannot go on).
#[allow(clippy::too_many_arguments)]
pub async fn hand_over<D: RunningDaemon>(
    daemon: &mut D,
    chan: Chan,
    successor: Box<dyn SuccessorProcess>,
    request: &UpgradeRequest,
    upgrades: &Upgrades,
    max_freeze: Duration,
    timeouts: &HandOverTimeouts,
    mut cancel: Cancel,
) -> anyhow::Result<HandOver> {
    let fail = |phase: &str, error: String, frozen: bool| {
        tracing::warn!(target: TARGET, id = %request.id, phase, %error, "upgrade failed; running on");
        upgrades.failed(phase, error, frozen);
        HandOver::RolledBack
    };
    let called_off = |reason: String| format!("called off: {reason}");

    // Hello.
    upgrades.phase("hello");
    let hello = chan.expect(timeouts.hello, "Hello", |m| match m {
        Msg::Hello {
            control_ver,
            formats,
            core_formats,
            build,
            pid,
        } => Ok((control_ver, formats, core_formats, build, pid)),
        other => Err(other),
    });
    let (control_ver, formats, core_formats, build, pid) =
        match unless_cancelled(&mut cancel, hello).await {
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                kill(successor).await;
                return Ok(fail(
                    "hello",
                    format!("no Hello from the new process: {e}"),
                    false,
                ));
            }
            Err(reason) => {
                kill(successor).await;
                return Ok(fail("hello", called_off(reason), false));
            }
        };
    tracing::info!(target: TARGET, %build, pid, "new process said Hello");
    upgrades.successor(pid, &build);
    if let Err(reason) = check_hello(control_ver, formats, core_formats) {
        let _ = tokio::time::timeout(
            timeouts.abort_write,
            chan.send(Msg::Refuse {
                reason: reason.clone(),
            }),
        )
        .await;
        kill(successor).await;
        return Ok(fail("hello", reason, false));
    }

    // Offer; the successor loads and checks its config.
    upgrades.phase("compat");
    let (member, member_id) = daemon.member();
    let offer = Offer {
        format: STATE_FORMAT,
        core_format: rustworld_core::handover::HANDOVER_FORMAT,
        build: BUILD.to_string(),
        pid: std::process::id(),
        member,
        member_id,
        upgrade_id: request.id.clone(),
    };
    let accepted = async {
        chan.send(Msg::Offer(offer)).await?;
        chan.expect(timeouts.accept, "Accept", |m| match m {
            Msg::Accept => Ok(()),
            other => Err(other),
        })
        .await
    };
    let error = match unless_cancelled(&mut cancel, accepted).await {
        Ok(Ok(())) => None,
        Ok(Err(ControlError::Refused {
            by: "Decline",
            reason,
        })) => Some(format!("the new process declined: {reason}")),
        Ok(Err(other)) => Some(format!("the new process did not accept: {other}")),
        Err(reason) => Some(called_off(reason)),
    };
    if let Some(error) = error {
        abort(&chan, successor, &error, timeouts).await;
        return Ok(fail("compat", error, false));
    }

    // Freeze: from here until Ready at most `max_freeze`. The freeze is not cancelled half-way: what it froze must be
    // known to be rolled back.
    upgrades.phase("freeze");
    let Some(deadline) = Instant::now().checked_add(max_freeze) else {
        let error = format!(
            "max_freeze_ms ({} ms) is out of range",
            max_freeze.as_millis()
        );
        abort(&chan, successor, &error, timeouts).await;
        return Ok(fail("freeze", error, false));
    };
    let frozen = match daemon.freeze(max_freeze).await {
        Ok(f) => f,
        Err(e) => {
            abort(&chan, successor, &e, timeouts).await;
            daemon
                .rollback()
                .await
                .context("rollback after a failed freeze")?;
            return Ok(fail("freeze", e, true));
        }
    };
    if let Some(reason) = cancel.borrow().clone() {
        let error = called_off(reason);
        abort(&chan, successor, &error, timeouts).await;
        daemon
            .rollback()
            .await
            .context("rollback after the upgrade was called off")?;
        return Ok(fail("freeze", error, true));
    }

    // The state.
    upgrades.phase("transfer");
    let sent = Sent {
        blob_hash: control::blob_hash(&frozen.blob),
        frozen_at_unix_ms: frozen.frozen_at_unix_ms,
    };
    tracing::info!(target: TARGET, bytes = frozen.blob.len(), descriptors = frozen.fds.len(), "sending the state");
    let FrozenDaemon { blob, fds, .. } = frozen;
    // A successor that stops reading would block the writes: bounded by what is left of `max_freeze` (killing it
    // then ends the blocked write).
    let left = deadline.saturating_duration_since(Instant::now());
    let transfer = tokio::time::timeout(
        left,
        chan.run(move |c| {
            c.send_blob(&blob)?;
            let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
            c.send_fds(&borrowed)?;
            c.send(&Msg::Sent(sent))
        }),
    );
    let error = match unless_cancelled(&mut cancel, transfer).await {
        Ok(Ok(Ok(()))) => None,
        Ok(Ok(Err(e))) => Some(format!("sending the state: {e}")),
        Ok(Err(_)) => Some(format!(
            "sending the state: not done within max_freeze_ms ({} ms)",
            max_freeze.as_millis()
        )),
        Err(reason) => Some(called_off(reason)),
    };
    if let Some(error) = error {
        abort(&chan, successor, &error, timeouts).await;
        daemon
            .rollback()
            .await
            .context("rollback after a failed transfer")?;
        return Ok(fail("transfer", error, true));
    }

    // Ready, within what is left of `max_freeze`.
    upgrades.phase("ready");
    let wait = deadline.saturating_duration_since(Instant::now());
    let ready = async {
        if wait.is_zero() {
            return Err(ControlError::Timeout(Duration::ZERO));
        }
        chan.expect(wait, "Ready", |m| match m {
            Msg::Ready => Ok(()),
            other => Err(other),
        })
        .await
    };
    let error = match unless_cancelled(&mut cancel, ready).await {
        Ok(Ok(())) => cancel.borrow().clone().map(called_off),
        Ok(Err(ControlError::Timeout(_))) => Some(format!(
            "the new process was not ready within max_freeze_ms ({} ms)",
            max_freeze.as_millis()
        )),
        Ok(Err(other)) => Some(format!("the new process is not ready: {other}")),
        Err(reason) => Some(called_off(reason)),
    };
    if let Some(error) = error {
        abort(&chan, successor, &error, timeouts).await;
        daemon.rollback().await.context("rollback after no Ready")?;
        return Ok(fail("ready", error, true));
    }

    // Commit. From here on the successor owns everything; nothing calls it off.
    upgrades.phase("commit");
    if let Err(e) = chan.send(Msg::Commit).await {
        let error = format!("sending Commit: {e}");
        kill(successor).await;
        daemon
            .rollback()
            .await
            .context("rollback after a failed Commit")?;
        return Ok(fail("commit", error, true));
    }
    tracing::info!(target: TARGET, id = %request.id, pid, "upgrade committed; the new process takes over");
    Ok(HandOver::Committed(Committed {
        _successor: successor,
        chan,
        pid,
    }))
}

/// Tells the successor the upgrade is off (best effort, without waiting long) and kills it.
async fn abort(
    chan: &Chan,
    successor: Box<dyn SuccessorProcess>,
    reason: &str,
    t: &HandOverTimeouts,
) {
    let msg = Msg::Abort {
        reason: reason.to_string(),
    };
    let _ = tokio::time::timeout(t.abort_write, chan.send(msg)).await;
    kill(successor).await;
}

/// SIGKILLs the successor and reaps it, before anything resumes.
async fn kill(mut successor: Box<dyn SuccessorProcess>) {
    let _ = tokio::task::spawn_blocking(move || successor.kill_and_reap()).await;
}
