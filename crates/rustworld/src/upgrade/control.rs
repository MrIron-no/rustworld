//! The control protocol between an upgrading daemon and its successor, over the Unix stream socket the old process
//! hands the new one as descriptor [`HANDOVER_FD`] (named by [`ENV_HANDOVER_FD`]).
//!
//! ```text
//! new → old   Hello{control_ver, formats, core_format, build, pid}
//! old → new   Offer{..}                          | Refuse{reason}
//! new → old   Accept                             | Decline{reason}
//!             (old freezes the core and the mesh member)
//! old → new   Blob{len} + chunks, Fds{count} + descriptors, Sent{blob_hash, frozen_at_unix_ms}
//! new → old   Ready                              | Abort{reason}
//! old → new   Commit                             | Abort{reason}
//! new → old   Started                            (its member, core and API run; the old process may exit)
//! ```
//!
//! Framing: every frame is a kind byte, a big-endian `u32` length and the payload. Kind [`FRAME_MSG`] carries one
//! [`Msg`] as JSON, kind [`FRAME_CHUNK`] a piece of the state blob (at most [`CHUNK`] bytes). Descriptors follow a
//! [`Msg::Fds`] directly, as `SCM_RIGHTS` messages (`ircu3_platform::send_fds`), with nothing written in between.
//!
//! [`Control`] is blocking (descriptor passing needs a blocking socket); async code drives it through [`Chan`], which
//! runs each exchange on a blocking thread.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Version of this protocol. A successor speaking another one is refused.
pub const CONTROL_VERSION: u32 = 1;
/// The descriptor number the successor finds the control socket at.
pub const HANDOVER_FD: RawFd = 3;
/// Names the control socket's descriptor in the successor's environment.
pub const ENV_HANDOVER_FD: &str = "RUSTWORLD_HANDOVER_FD";
/// Largest piece of the blob per frame.
pub const CHUNK: usize = 1 << 20;
/// Largest JSON message accepted.
const MAX_MSG: usize = 1 << 20;
/// Largest blob accepted.
pub const MAX_BLOB: u64 = 1 << 30;
/// Most descriptors one transfer may announce.
pub const MAX_FDS: u32 = 16;

/// Frame kind of a JSON message.
pub const FRAME_MSG: u8 = 1;
/// Frame kind of a blob chunk.
pub const FRAME_CHUNK: u8 = 2;

/// What the old process offers its successor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// The state format it will send ([`super::state::STATE_FORMAT`]).
    pub format: u32,
    /// The core blob format inside it (`rustworld_core::handover::HANDOVER_FORMAT`).
    pub core_format: u32,
    /// The old binary's build.
    pub build: String,
    /// The old process's pid.
    pub pid: u32,
    /// `[member] name` of the old process.
    pub member: String,
    /// `[member] id` of the old process.
    pub member_id: u32,
    /// The upgrade's id, reported by the successor's `GET /api/core/upgrade/status`.
    pub upgrade_id: String,
}

/// What follows the blob and the descriptors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    /// BLAKE3 of the blob, hex.
    pub blob_hash: String,
    /// The wall time the old process began freezing the core, in ms since the Unix epoch.
    pub frozen_at_unix_ms: u64,
}

/// One control message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum Msg {
    /// The successor's first message.
    Hello {
        /// [`CONTROL_VERSION`] of the successor.
        control_ver: u32,
        /// State formats the successor reads (inclusive).
        formats: (u32, u32),
        /// Core blob formats the successor reads (inclusive).
        core_formats: (u32, u32),
        /// The successor's build.
        build: String,
        /// The successor's pid.
        pid: u32,
    },
    /// The old process offers the handover.
    Offer(Offer),
    /// The old process refuses the successor (its Hello).
    Refuse {
        /// Why.
        reason: String,
    },
    /// The successor takes the offer.
    Accept,
    /// The successor declines the offer.
    Decline {
        /// Why.
        reason: String,
    },
    /// The blob follows in [`FRAME_CHUNK`] frames.
    Blob {
        /// Its length.
        len: u64,
    },
    /// `count` descriptors follow.
    Fds {
        /// How many.
        count: u32,
    },
    /// The state is sent.
    Sent(Sent),
    /// The successor has the state and is ready to take over.
    Ready,
    /// Either side calls the upgrade off.
    Abort {
        /// Why.
        reason: String,
    },
    /// The old process hands over: the successor owns everything from now on.
    Commit,
    /// The successor runs its member, core and API: the old process may exit.
    Started,
}

impl Msg {
    /// The message's name, for logs and errors.
    pub fn name(&self) -> &'static str {
        match self {
            Msg::Hello { .. } => "Hello",
            Msg::Offer(_) => "Offer",
            Msg::Refuse { .. } => "Refuse",
            Msg::Accept => "Accept",
            Msg::Decline { .. } => "Decline",
            Msg::Blob { .. } => "Blob",
            Msg::Fds { .. } => "Fds",
            Msg::Sent(_) => "Sent",
            Msg::Ready => "Ready",
            Msg::Abort { .. } => "Abort",
            Msg::Commit => "Commit",
            Msg::Started => "Started",
        }
    }
}

/// Why a control exchange failed.
#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    /// The other process closed its end (or is gone).
    #[error("the other process closed the control socket")]
    Eof,
    /// Nothing came in time.
    #[error("no answer within {} ms", .0.as_millis())]
    Timeout(Duration),
    /// Another socket error.
    #[error("control socket: {0}")]
    Io(io::Error),
    /// The other side sent something unexpected.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The other side said no: `Refuse`, `Decline` or `Abort` (`by`), with its reason.
    #[error("{by}: {reason}")]
    Refused {
        /// The message's name.
        by: &'static str,
        /// Its reason.
        reason: String,
    },
}

impl ControlError {
    fn from_io(e: io::Error, timeout: Option<Duration>) -> ControlError {
        match e.kind() {
            // A peer killed with unread data in the socket resets it instead of closing it: the same event (the other
            // process is gone) as an orderly end of stream.
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe => ControlError::Eof,
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                ControlError::Timeout(timeout.unwrap_or_default())
            }
            _ => ControlError::Io(e),
        }
    }
}

/// BLAKE3 of `blob`, hex.
pub fn blob_hash(blob: &[u8]) -> String {
    blake3::hash(blob).to_hex().to_string()
}

/// One end of the control socket (blocking).
pub struct Control {
    sock: UnixStream,
}

impl Control {
    /// One end of a socket pair (or the inherited socket).
    pub fn new(sock: UnixStream) -> io::Result<Control> {
        sock.set_nonblocking(false)?;
        Ok(Control { sock })
    }

    /// The successor's end, inherited at descriptor `fd`; it is close-on-exec from here on.
    pub fn inherited(fd: RawFd) -> io::Result<Control> {
        let fd: OwnedFd = ircu3_platform::take_inherited_fd(fd)?;
        Control::new(UnixStream::from(fd))
    }

    /// Read timeout for what follows. macOS refuses `SO_RCVTIMEO` (`EINVAL`) once the peer has closed; the read then
    /// reports the end of the stream by itself, so a failure here is ignored.
    fn set_timeout(&self, timeout: Option<Duration>) {
        let _ = self.sock.set_read_timeout(timeout);
    }

    /// Sends one message.
    pub fn send(&mut self, msg: &Msg) -> Result<(), ControlError> {
        let json = serde_json::to_vec(msg).map_err(|e| ControlError::Protocol(e.to_string()))?;
        self.frame(FRAME_MSG, &json)
    }

    fn frame(&mut self, kind: u8, payload: &[u8]) -> Result<(), ControlError> {
        let len = u32::try_from(payload.len())
            .map_err(|_| ControlError::Protocol("frame too large".into()))?;
        let mut header = [0u8; 5];
        header[0] = kind;
        header[1..].copy_from_slice(&len.to_be_bytes());
        let mut w = &self.sock;
        w.write_all(&header)
            .and_then(|()| w.write_all(payload))
            .map_err(|e| ControlError::from_io(e, None))
    }

    /// The next frame, waiting at most `timeout` (`None`: no limit) for each read.
    fn read_frame(
        &mut self,
        timeout: Option<Duration>,
        max: usize,
    ) -> Result<(u8, Vec<u8>), ControlError> {
        self.set_timeout(timeout);
        let mut header = [0u8; 5];
        let mut r = &self.sock;
        r.read_exact(&mut header)
            .map_err(|e| ControlError::from_io(e, timeout))?;
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if len > max {
            return Err(ControlError::Protocol(format!(
                "frame of {len} bytes (at most {max})"
            )));
        }
        let mut payload = vec![0; len];
        r.read_exact(&mut payload)
            .map_err(|e| ControlError::from_io(e, timeout))?;
        Ok((header[0], payload))
    }

    /// The next message, waiting at most `timeout`.
    pub fn recv(&mut self, timeout: Option<Duration>) -> Result<Msg, ControlError> {
        let (kind, payload) = self.read_frame(timeout, MAX_MSG)?;
        if kind != FRAME_MSG {
            return Err(ControlError::Protocol(format!(
                "expected a message frame, got kind {kind}"
            )));
        }
        serde_json::from_slice(&payload).map_err(|e| ControlError::Protocol(e.to_string()))
    }

    /// Sends `blob`: [`Msg::Blob`], then its chunks.
    pub fn send_blob(&mut self, blob: &[u8]) -> Result<(), ControlError> {
        self.send(&Msg::Blob {
            len: blob.len() as u64,
        })?;
        for chunk in blob.chunks(CHUNK) {
            self.frame(FRAME_CHUNK, chunk)?;
        }
        Ok(())
    }

    /// Receives the `len` blob bytes announced by a [`Msg::Blob`]. The buffer grows with the chunks that arrive, not
    /// with the announced length.
    pub fn recv_blob(
        &mut self,
        len: u64,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, ControlError> {
        if len > MAX_BLOB {
            return Err(ControlError::Protocol(format!(
                "blob of {len} bytes (at most {MAX_BLOB})"
            )));
        }
        let len =
            usize::try_from(len).map_err(|_| ControlError::Protocol("blob too large".into()))?;
        let mut blob = Vec::new();
        while blob.len() < len {
            let (kind, payload) = self.read_frame(timeout, CHUNK)?;
            if kind != FRAME_CHUNK {
                return Err(ControlError::Protocol(format!(
                    "expected a blob chunk, got frame kind {kind}"
                )));
            }
            if blob.len() + payload.len() > len {
                return Err(ControlError::Protocol("blob longer than announced".into()));
            }
            blob.extend_from_slice(&payload);
        }
        Ok(blob)
    }

    /// Sends `fds`: [`Msg::Fds`], then the descriptors (which stay open here).
    pub fn send_fds(&mut self, fds: &[BorrowedFd<'_>]) -> Result<(), ControlError> {
        let count = u32::try_from(fds.len())
            .map_err(|_| ControlError::Protocol("too many descriptors".into()))?;
        self.send(&Msg::Fds { count })?;
        if fds.is_empty() {
            return Ok(());
        }
        ircu3_platform::send_fds(self.sock.as_fd(), fds).map_err(|e| ControlError::from_io(e, None))
    }

    /// Receives the `count` descriptors announced by a [`Msg::Fds`].
    pub fn recv_fds(
        &mut self,
        count: u32,
        timeout: Option<Duration>,
    ) -> Result<Vec<OwnedFd>, ControlError> {
        if count > MAX_FDS {
            return Err(ControlError::Protocol(format!(
                "{count} descriptors announced (at most {MAX_FDS})"
            )));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        self.set_timeout(timeout);
        ircu3_platform::recv_fds(self.sock.as_fd(), count as usize)
            .map_err(|e| ControlError::from_io(e, timeout))
    }

    /// Waits for the next message, failing on anything `want` does not accept.
    pub fn expect<T>(
        &mut self,
        timeout: Option<Duration>,
        what: &str,
        want: impl FnOnce(Msg) -> Result<T, Msg>,
    ) -> Result<T, ControlError> {
        let msg = self.recv(timeout)?;
        want(msg).map_err(|other| {
            let by = other.name();
            match other {
                Msg::Refuse { reason } | Msg::Decline { reason } | Msg::Abort { reason } => {
                    ControlError::Refused { by, reason }
                }
                _ => ControlError::Protocol(format!("expected {what}, got {by}")),
            }
        })
    }
}

/// The control socket shared with blocking threads: every exchange runs on one, so async code never blocks.
#[derive(Clone)]
pub struct Chan(pub(super) Arc<Mutex<Control>>);

impl Chan {
    /// Wraps `control`.
    pub fn new(control: Control) -> Chan {
        Chan(Arc::new(Mutex::new(control)))
    }

    /// Runs `f` on the control socket on a blocking thread.
    pub async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> T {
        let control = self.0.clone();
        let task = tokio::task::spawn_blocking(move || {
            let mut c = control.lock().unwrap_or_else(|p| p.into_inner());
            f(&mut c)
        });
        match task.await {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }

    /// Sends one message.
    pub async fn send(&self, msg: Msg) -> Result<(), ControlError> {
        self.run(move |c| c.send(&msg)).await
    }

    /// Waits at most `timeout` for a message `want` accepts.
    pub async fn expect<T: Send + 'static>(
        &self,
        timeout: Duration,
        what: &'static str,
        want: impl FnOnce(Msg) -> Result<T, Msg> + Send + 'static,
    ) -> Result<T, ControlError> {
        self.run(move |c| c.expect(Some(timeout), what, want)).await
    }
}
