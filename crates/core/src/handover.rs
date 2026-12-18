//! Module state handover for hot upgrade (the in-process part).
//!
//! [`crate::CoreHandle::freeze`] stops the core actor's delivery loop and collects everything a new process needs to
//! carry on: every running module's `save_state`, the pending timers (as wall-clock deadlines), the shared action id
//! counter and the presence tables. That is a [`CoreHandoverBlob`], encoded with [`encode`] (MessagePack with named
//! fields, so later builds can add fields) and read back with [`decode`], which refuses a `format` it does not know.
//! [`crate::Core::start_restored`] starts a core from a blob.
//!
//! # Wall clock
//!
//! A tokio `Instant` means nothing in another process, so timer deadlines are kept as unix milliseconds from an
//! injectable [`WallClock`] (passed through [`crate::Services`]): [`SystemWallClock`] in production, [`TestWallClock`]
//! in tests. A timer's deadline is fixed when it is set (`now_unix_ms() + delay`); on restore it is re-armed with
//! `max(0, due_unix_ms - now_unix_ms())`.
//!
//! # What survives, and what does not
//!
//! Survives: each module's `save_state` bytes (restored with `restore_state` before `init`, if the module kind and
//! version still match), its pending timers (re-armed from their wall-clock deadlines, but only for a module whose
//! state was restored or that had none), the action id counter (so new ids never collide with old ones), and the
//! presence table (so pseudo-users keep their sessions and are not re-introduced or quit). The network state is *not*
//! in the blob: the new process gets it from the mesh.
//!
//! # User pools
//!
//! Every instance's landed pool users are handed over with their sessions and specs: the ircu3 member keeps the
//! same incarnation across the upgrade, so they are still on the network. The new process tracks them again under
//! the same instance (it owns them in scope checks, counts them, and quits them when it is unloaded). Right after
//! the first `Ready`, before any other event, it announces each one still in the state as `PoolEvent::Landed`, so
//! the module rebuilds its list, and each one no longer in it as `PoolEvent::Gone` with `GoneReason::Split`. A link
//! lost before that `Ready` drops them without an event. Users of an instance that is not loaded in the new process,
//! and users whose spec is malformed or oversized, are quit when the link becomes ready, like orphan pseudo-users.
//!
//! Spawns still pending at freeze are not carried on, so the module may spawn them again: each comes back as
//! `PoolEvent::Refused` with reason `"hot upgrade"` right after the first `Ready`, and one already given a session
//! (it may have been introduced and may still land) is quit by the new process just before it. Session requests in
//! flight at freeze are dropped with the old process. The old process changes nothing at freeze, so a thaw finds its
//! pools as they were.
//!
//! # What is not handed over
//!
//! The blob is the modules' saved state, not a full image of the core. Lost across an upgrade:
//!
//! - **outcomes of actions in flight at freeze**: an action submitted before the freeze whose outcome had not come
//!   back is not tracked by the new process (its `ActionOutcome`, or a `submit_wait` reply, never arrives);
//! - **deliveries queued in module inboxes**: they are not part of the blob. On thaw they are delivered as usual; on
//!   `shutdown_frozen` they are dropped with the old process;
//! - **timers set by a module after its save-state timed out** (it was still busy when the freeze gave up on it):
//!   that module starts fresh in the new process and its timers are not handed over.
//!
//! Modules must therefore be idempotent across an upgrade and rebuild what they derive from the network from the
//! state on `Ready` / `Resync`, rather than rely on seeing every event exactly once.
//!
//! # Member mismatch
//!
//! A blob written by another member name is restored anyway, with only a WARN, intentionally: renaming the member
//! between two processes is an operator's choice, and nothing in the blob is wrong under another name (the
//! network state comes from the mesh).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use rustworld_mesh::SessionId;

use crate::event::StateSeq;
use crate::pool::UserSpec;
use crate::presence::PresenceSnapshot;

/// The blob format this build writes and reads.
pub const HANDOVER_FORMAT: u32 = 2;

/// The most module states a blob may hold.
pub const MAX_MODULES: usize = 1024;

/// The most pool users, landed and pending over every instance, a blob may hold.
pub const MAX_POOL_USERS: usize = 65536;

/// The most pending timers a blob may hold.
pub const MAX_TIMERS: usize = 65536;

/// The most presence pseudo entries a blob may hold.
pub const MAX_PSEUDOS: usize = 1024;

/// The highest `action_seq` a blob may carry: far below `u64::MAX`, so the restored id counter cannot wrap.
pub const MAX_ACTION_SEQ: u64 = u64::MAX / 2;

/// Wall-clock time as unix milliseconds. Injectable so tests can move it independently of tokio time.
pub trait WallClock: Send + Sync + 'static {
    /// Milliseconds since the unix epoch.
    fn now_unix_ms(&self) -> u64;
}

/// The system wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWallClock;

impl WallClock for SystemWallClock {
    // The workspace bans direct wall-clock reads so that nothing reads the clock behind the core's back (pure code
    // must be deterministic, and tests inject `TestWallClock`). The core reads it only here, through the util crate,
    // which holds the one permitted read; every other core wall-clock read goes through a `WallClock`.
    fn now_unix_ms(&self) -> u64 {
        rustworld_util::time::now_unix_ms()
    }
}

/// A wall clock that only moves when told to. Cheap to clone; clones share the time.
#[derive(Debug, Clone)]
pub struct TestWallClock {
    ms: Arc<AtomicU64>,
}

impl TestWallClock {
    /// A clock reading `start_unix_ms`.
    pub fn new(start_unix_ms: u64) -> TestWallClock {
        TestWallClock {
            ms: Arc::new(AtomicU64::new(start_unix_ms)),
        }
    }

    /// Moves the clock forward by `by`.
    pub fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.ms.fetch_add(by, Ordering::Relaxed);
    }

    /// Sets the clock to `unix_ms`.
    pub fn set(&self, unix_ms: u64) {
        self.ms.store(unix_ms, Ordering::Relaxed);
    }
}

impl WallClock for TestWallClock {
    fn now_unix_ms(&self) -> u64 {
        self.ms.load(Ordering::Relaxed)
    }
}

/// Everything the core hands over to its successor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreHandoverBlob {
    /// Blob format, [`HANDOVER_FORMAT`].
    pub format: u32,
    /// This member's server name.
    pub member: String,
    /// Sequence number of the last state at freeze. Informational: the restored core takes its state from the mesh
    /// and numbers states afresh.
    pub seq: Option<StateSeq>,
    /// Saved state of every running module that had some, in load order.
    pub modules: Vec<ModuleBlob>,
    /// Pending timers.
    pub timers: Vec<TimerBlob>,
    /// The next action id; ids issued after restore are at least this.
    pub action_seq: u64,
    /// The presence pseudo table (sessions per instance).
    pub presence: PresenceSnapshot,
    /// Every instance's user pool. A blob written before pools were handed over has none.
    #[serde(default)]
    pub pools: Vec<PoolBlob>,
}

/// One instance's user pool (see the module docs, User pools).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolBlob {
    /// Instance name.
    pub instance: String,
    /// The module kind the pool was counted under in the metrics; empty when only pending users are left, and the
    /// new process then takes the kind of its loaded module.
    pub kind: String,
    /// The landed users, still on the network.
    pub landed: Vec<PoolUserBlob>,
    /// The users still pending: refused in the new process.
    pub pending: Vec<PendingPoolUserBlob>,
}

/// A landed pool user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolUserBlob {
    /// Its session.
    pub session: SessionId,
    /// The user as the module asked for it, with its tag.
    pub spec: UserSpec,
}

/// A pending pool user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPoolUserBlob {
    /// The module's tag for it.
    pub tag: u64,
    /// The session it was given, if any: it may have been introduced, so the new process quits it.
    pub session: Option<SessionId>,
}

/// One module's saved state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleBlob {
    /// Instance name.
    pub instance: String,
    /// Factory kind.
    pub kind: String,
    /// The module's own state format version (from `save_state`).
    pub version: u32,
    /// The module's opaque state.
    pub bytes: Vec<u8>,
}

/// One pending timer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerBlob {
    /// Instance that set it.
    pub instance: String,
    /// Timer id (as returned by `Ctx::set_timer`).
    pub id: u64,
    /// When it is due, in unix milliseconds.
    pub due_unix_ms: u64,
}

/// Errors of [`encode`] and [`decode`].
#[derive(Debug, thiserror::Error)]
pub enum HandoverError {
    /// The blob could not be encoded.
    #[error("handover: encode: {0}")]
    Encode(String),
    /// The bytes are not a blob.
    #[error("handover: decode: {0}")]
    Decode(String),
    /// The blob has a format this build does not know.
    #[error("handover: unsupported blob format {0} (this build reads {HANDOVER_FORMAT})")]
    UnsupportedFormat(u32),
}

/// Encodes `blob` as MessagePack with named fields.
pub fn encode(blob: &CoreHandoverBlob) -> Result<Vec<u8>, HandoverError> {
    rmp_serde::to_vec_named(blob).map_err(|e| HandoverError::Encode(e.to_string()))
}

/// Decodes a blob written by [`encode`]. The `format` is checked first, so a blob of an unknown format is refused as
/// [`HandoverError::UnsupportedFormat`] whatever its other fields look like. A blob with more than [`MAX_MODULES`]
/// modules or pools, [`MAX_TIMERS`] timers, [`MAX_PSEUDOS`] pseudo entries or [`MAX_POOL_USERS`] pool users, or an
/// `action_seq` above [`MAX_ACTION_SEQ`], is refused as [`HandoverError::Decode`]. A blob without `pools` (written
/// before pools were handed over) decodes with none.
pub fn decode(bytes: &[u8]) -> Result<CoreHandoverBlob, HandoverError> {
    #[derive(Deserialize)]
    struct Header {
        format: u32,
    }
    let header: Header =
        rmp_serde::from_slice(bytes).map_err(|e| HandoverError::Decode(e.to_string()))?;
    if header.format != HANDOVER_FORMAT {
        return Err(HandoverError::UnsupportedFormat(header.format));
    }
    let blob: CoreHandoverBlob =
        rmp_serde::from_slice(bytes).map_err(|e| HandoverError::Decode(e.to_string()))?;
    let over = |what: &str, n: usize, max: usize| {
        HandoverError::Decode(format!("{n} {what} (at most {max})"))
    };
    if blob.modules.len() > MAX_MODULES {
        return Err(over("modules", blob.modules.len(), MAX_MODULES));
    }
    if blob.timers.len() > MAX_TIMERS {
        return Err(over("timers", blob.timers.len(), MAX_TIMERS));
    }
    if blob.presence.pseudos.len() > MAX_PSEUDOS {
        return Err(over(
            "presence pseudo entries",
            blob.presence.pseudos.len(),
            MAX_PSEUDOS,
        ));
    }
    if blob.pools.len() > MAX_MODULES {
        return Err(over("pools", blob.pools.len(), MAX_MODULES));
    }
    let pool_users: usize = blob
        .pools
        .iter()
        .map(|p| p.landed.len() + p.pending.len())
        .sum();
    if pool_users > MAX_POOL_USERS {
        return Err(over("pool users", pool_users, MAX_POOL_USERS));
    }
    if blob.action_seq > MAX_ACTION_SEQ {
        return Err(HandoverError::Decode(format!(
            "action_seq {} too large (at most {MAX_ACTION_SEQ})",
            blob.action_seq
        )));
    }
    Ok(blob)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_wall_clock_reads_the_util_clock() {
        let before = rustworld_util::time::now_unix_ms();
        let now = SystemWallClock.now_unix_ms();
        let after = rustworld_util::time::now_unix_ms();
        assert!(before <= now && now <= after, "{before} {now} {after}");
    }

    /// A blob with more pool users than [`MAX_POOL_USERS`] is refused at decode.
    #[test]
    fn a_blob_with_too_many_pool_users_is_refused() {
        let pending = |n: usize| PoolBlob {
            instance: "svc".into(),
            kind: "probe".into(),
            landed: vec![],
            pending: (0..n as u64)
                .map(|tag| PendingPoolUserBlob { tag, session: None })
                .collect(),
        };
        let blob = |pools| CoreHandoverBlob {
            format: HANDOVER_FORMAT,
            member: "rw.test".into(),
            seq: None,
            modules: vec![],
            timers: vec![],
            action_seq: 0,
            presence: PresenceSnapshot::default(),
            pools,
        };
        let fits = blob(vec![
            pending(MAX_POOL_USERS / 2),
            pending(MAX_POOL_USERS / 2),
        ]);
        assert!(decode(&encode(&fits).expect("encode")).is_ok());
        let over = blob(vec![
            pending(MAX_POOL_USERS / 2),
            pending(MAX_POOL_USERS / 2 + 1),
        ]);
        let err = decode(&encode(&over).expect("encode")).expect_err("too many");
        assert!(
            matches!(&err, HandoverError::Decode(m) if m.contains("pool users")),
            "{err}"
        );
    }

    /// A blob with more pools than [`MAX_MODULES`] (one per module instance at most) is refused at decode.
    #[test]
    fn a_blob_with_too_many_pools_is_refused() {
        let pool = |i: usize| PoolBlob {
            instance: format!("svc{i}"),
            kind: "probe".into(),
            landed: vec![],
            pending: vec![],
        };
        let blob = |n: usize| CoreHandoverBlob {
            format: HANDOVER_FORMAT,
            member: "rw.test".into(),
            seq: None,
            modules: vec![],
            timers: vec![],
            action_seq: 0,
            presence: PresenceSnapshot::default(),
            pools: (0..n).map(pool).collect(),
        };
        assert!(decode(&encode(&blob(MAX_MODULES)).expect("encode")).is_ok());
        let err = decode(&encode(&blob(MAX_MODULES + 1)).expect("encode")).expect_err("too many");
        assert!(
            matches!(&err, HandoverError::Decode(m) if m.contains("pools")),
            "{err}"
        );
    }
}
