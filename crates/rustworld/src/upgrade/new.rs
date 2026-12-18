//! The new process's side of an upgrade ([`take_over`]): Hello, check the offer against freshly loaded config,
//! receive and restore the state, Ready, and wait for `Commit` before anything touches the network.

use std::future::Future;
use std::os::fd::OwnedFd;
use std::time::Duration;

use super::control::{self, CONTROL_VERSION, Chan, ControlError, Msg, Offer, Sent};
use super::state::{HandoverState, MIN_STATE_FORMAT, STATE_FORMAT};
use super::status::BUILD;

const TARGET: &str = "rustworld::upgrade";

/// How long the new process waits for each step.
#[derive(Debug, Clone, Copy)]
pub struct TakeOverTimeouts {
    /// For the `Offer` after `Hello`.
    pub offer: Duration,
    /// For the state once it accepted (the old process freezes meanwhile).
    pub transfer: Duration,
    /// For `Commit` after `Ready` (the old process gives up much sooner).
    pub commit: Duration,
    /// For a predecessor that closed the control socket after `Ready` to be confirmed dead.
    pub death_confirm: Duration,
}

impl Default for TakeOverTimeouts {
    fn default() -> TakeOverTimeouts {
        TakeOverTimeouts {
            offer: Duration::from_secs(10),
            transfer: Duration::from_secs(30),
            commit: Duration::from_secs(30),
            death_confirm: Duration::from_secs(2),
        }
    }
}

/// What the new side needs from the daemon it is becoming.
pub trait Taker: Send {
    /// Loads and checks everything slow (config, logging, module configs, database pools, TLS files) against
    /// `offer`. An error is the reason to decline. Nothing here touches the IRC network.
    fn prepare(&mut self, offer: &Offer) -> impl Future<Output = Result<(), String>> + Send;

    /// Takes the received state and descriptors apart and restores what can be restored without I/O (decoding the
    /// core blob, restoring the frozen mesh member, adopting the API listener). An error is the reason to abort.
    fn restore(&mut self, state: HandoverState, fds: Vec<OwnedFd>) -> Result<(), String>;
}

/// A successor that may take over now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenOver {
    /// The upgrade's id.
    pub id: String,
    /// The predecessor's pid.
    pub from_pid: u32,
    /// When the predecessor began its freeze, in ms since the Unix epoch.
    pub frozen_at_unix_ms: u64,
}

/// Checks an offer's formats against this build.
pub fn check_offer(offer: &Offer) -> Result<(), String> {
    if !(MIN_STATE_FORMAT..=STATE_FORMAT).contains(&offer.format) {
        return Err(format!(
            "state format {} cannot be read (this binary reads {MIN_STATE_FORMAT}..={STATE_FORMAT})",
            offer.format
        ));
    }
    let core = rustworld_core::handover::HANDOVER_FORMAT;
    if offer.core_format != core {
        return Err(format!(
            "core format {} cannot be read (this binary reads {core})",
            offer.core_format
        ));
    }
    Ok(())
}

/// Checks that the process offering the handover (`offer_pid`) is this process's parent (`parent_pid`, read at
/// start): the successor must be started by the old process itself, so that it can tell whether the old process is
/// gone (see [`super::process::predecessor_gone`]).
pub fn check_parent(offer_pid: u32, parent_pid: u32) -> Result<(), String> {
    if offer_pid != parent_pid {
        return Err(format!(
            "the offer comes from pid {offer_pid}, but this process's parent is pid {parent_pid}: the new binary \
             must be exec'ed directly, not through a wrapper"
        ));
    }
    Ok(())
}

/// The new process's side of an upgrade on the control socket `chan`; `parent_pid` is this process's parent, read
/// at start. Returns once the old process committed (or closed its end after `Ready` and `predecessor_gone`
/// confirmed it dead): only then may the caller start what touches the network, and then tell the old process with
/// [`report_started`]. An error ends the process; the old one runs on (or, past `Ready`, has rolled back).
pub async fn take_over<T: Taker>(
    chan: &Chan,
    taker: &mut T,
    timeouts: &TakeOverTimeouts,
    parent_pid: u32,
    predecessor_gone: impl FnOnce(u32, Duration) -> bool + Send + 'static,
) -> anyhow::Result<TakenOver> {
    let core = rustworld_core::handover::HANDOVER_FORMAT;
    chan.send(Msg::Hello {
        control_ver: CONTROL_VERSION,
        formats: (MIN_STATE_FORMAT, STATE_FORMAT),
        core_formats: (core, core),
        build: BUILD.to_string(),
        pid: std::process::id(),
    })
    .await?;
    let offer = chan
        .expect(timeouts.offer, "Offer", |m| match m {
            Msg::Offer(o) => Ok(o),
            other => Err(other),
        })
        .await?;
    tracing::info!(target: TARGET, from = offer.pid, build = %offer.build, id = %offer.upgrade_id, "taking over");

    let checked = match check_offer(&offer).and_then(|()| check_parent(offer.pid, parent_pid)) {
        Ok(()) => taker.prepare(&offer).await,
        Err(e) => Err(e),
    };
    if let Err(reason) = checked {
        chan.send(Msg::Decline {
            reason: reason.clone(),
        })
        .await?;
        anyhow::bail!("declined the handover: {reason}");
    }
    chan.send(Msg::Accept).await?;

    // The state.
    let transfer = timeouts.transfer;
    let received = chan
        .run(move |c| {
            let wait = Some(transfer);
            let len = c.expect(wait, "Blob", |m| match m {
                Msg::Blob { len } => Ok(len),
                other => Err(other),
            })?;
            let blob = c.recv_blob(len, wait)?;
            let count = c.expect(wait, "Fds", |m| match m {
                Msg::Fds { count } => Ok(count),
                other => Err(other),
            })?;
            let fds = c.recv_fds(count, wait)?;
            let sent = c.expect(wait, "Sent", |m| match m {
                Msg::Sent(s) => Ok(s),
                other => Err(other),
            })?;
            Ok::<_, ControlError>((blob, fds, sent))
        })
        .await;
    let (blob, fds, sent) = match received {
        Ok(r) => r,
        Err(ControlError::Refused {
            by: "Abort",
            reason,
        }) => {
            anyhow::bail!("the old process called the upgrade off: {reason}")
        }
        Err(e) => anyhow::bail!("receiving the state: {e}"),
    };
    if let Err(reason) = restore(taker, &blob, &sent, fds) {
        let _ = chan
            .send(Msg::Abort {
                reason: reason.clone(),
            })
            .await;
        anyhow::bail!("cannot take the state over: {reason}");
    }
    chan.send(Msg::Ready).await?;

    // Commit, or the old process's end closing with the old process dead.
    let commit = chan
        .expect(timeouts.commit, "Commit", |m| match m {
            Msg::Commit => Ok(()),
            other => Err(other),
        })
        .await;
    match commit {
        Ok(()) => {}
        Err(ControlError::Eof) => {
            let old = offer.pid;
            let within = timeouts.death_confirm;
            let gone = tokio::task::spawn_blocking(move || predecessor_gone(old, within))
                .await
                .unwrap_or(false);
            if !gone {
                anyhow::bail!(
                    "the old process closed the control socket without Commit and is still running"
                );
            }
            tracing::warn!(target: TARGET, pid = old, "the old process died after Ready without Commit; taking over");
        }
        Err(ControlError::Refused {
            by: "Abort",
            reason,
        }) => {
            anyhow::bail!("the old process called the upgrade off: {reason}")
        }
        Err(e) => anyhow::bail!("no Commit: {e}"),
    }
    Ok(TakenOver {
        id: offer.upgrade_id,
        from_pid: offer.pid,
        frozen_at_unix_ms: sent.frozen_at_unix_ms,
    })
}

/// Checks the blob against its hash, decodes it and hands it to the taker.
fn restore<T: Taker>(
    taker: &mut T,
    blob: &[u8],
    sent: &Sent,
    fds: Vec<OwnedFd>,
) -> Result<(), String> {
    if control::blob_hash(blob) != sent.blob_hash {
        return Err("the state blob's hash does not match".into());
    }
    let state = HandoverState::decode(blob).map_err(|e| e.to_string())?;
    taker.restore(state, fds)
}

/// Tells the old process that this one runs its member, core and API (`Started`), waiting at most `within` for the
/// write. The old process exits once it has this or its wait ends.
pub async fn report_started(chan: &Chan, within: Duration) -> Result<(), ControlError> {
    tokio::time::timeout(within, chan.send(Msg::Started))
        .await
        .unwrap_or(Err(ControlError::Timeout(within)))
}
