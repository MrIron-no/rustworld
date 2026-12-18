//! Upgrade requests and their status: one upgrade at a time, requested by `SIGUSR2` or `POST /api/core/upgrade`,
//! reported by `GET /api/core/upgrade/status`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// This binary, as `Hello`, `Offer` and the status name it: `RUSTWORLD_BUILD_ID` at compile time if set (so an
/// image can tell its builds apart), else `rustworld <version>`.
pub const BUILD: &str = match option_env!("RUSTWORLD_BUILD_ID") {
    Some(id) => id,
    None => concat!("rustworld ", env!("CARGO_PKG_VERSION")),
};

/// Where an upgrade stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeState {
    /// None requested since this process started (and it did not start by one).
    Idle,
    /// One runs.
    Running,
    /// This process took over by the upgrade `id`.
    Succeeded,
    /// Rolled back: this process runs on.
    Failed,
}

/// `GET /api/core/upgrade/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeStatus {
    /// Where the latest upgrade stands.
    pub state: UpgradeState,
    /// The latest upgrade's id (`POST /api/core/upgrade` answers it); a successor reports the one it took over by.
    pub id: Option<String>,
    /// The step a running upgrade is at, or the one a failed upgrade failed in.
    pub phase: Option<String>,
    /// Why the upgrade failed.
    pub error: Option<String>,
    /// The process answering.
    pub pid: u32,
    /// Its build.
    pub build: String,
    /// The predecessor's pid, in a process that took over.
    pub from_pid: Option<u32>,
    /// The successor's pid, once it said Hello.
    pub to_pid: Option<u32>,
    /// The successor's build, once it said Hello.
    pub to_build: Option<String>,
    /// From freezing the core in the old process until the new one ran the core and the mesh member, in ms (set by
    /// the process that took over).
    pub freeze_ms: Option<u64>,
    /// When the upgrade was requested, in ms since the Unix epoch.
    pub started_unix_ms: Option<u64>,
    /// When it ended.
    pub finished_unix_ms: Option<u64>,
    /// After an upgrade rolled back once it had frozen the daemon: no other may start before this time, in ms since
    /// the Unix epoch.
    #[serde(default)]
    pub retry_after_unix_ms: Option<u64>,
}

impl UpgradeStatus {
    /// The status of a process no upgrade has touched.
    pub fn idle() -> UpgradeStatus {
        UpgradeStatus {
            state: UpgradeState::Idle,
            id: None,
            phase: None,
            error: None,
            pid: std::process::id(),
            build: BUILD.to_string(),
            from_pid: None,
            to_pid: None,
            to_build: None,
            freeze_ms: None,
            started_unix_ms: None,
            finished_unix_ms: None,
            retry_after_unix_ms: None,
        }
    }

    /// The status of a process that took over by upgrade `id` from `from_pid`, frozen `freeze_ms`.
    pub fn succeeded(id: String, from_pid: u32, freeze_ms: u64) -> UpgradeStatus {
        UpgradeStatus {
            state: UpgradeState::Succeeded,
            id: Some(id),
            phase: Some("done".into()),
            from_pid: Some(from_pid),
            freeze_ms: Some(freeze_ms),
            finished_unix_ms: Some(rustworld_util::time::now_unix_ms()),
            ..UpgradeStatus::idle()
        }
    }
}

/// One requested upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeRequest {
    /// Its id.
    pub id: String,
}

/// How long after an upgrade that rolled back once it had frozen the daemon no other may start: every freeze drops
/// the member's links for a moment, and a retry loop must not keep doing that.
pub const COOLDOWN: Duration = Duration::from_secs(10);

/// Why an upgrade cannot start now.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Busy {
    /// One is running already (its id).
    #[error("upgrade {0} is already running")]
    Running(String),
    /// The latest one (its id) rolled back after the freeze; the next may start in `secs` seconds.
    #[error("upgrade {id} rolled back after freezing the daemon; another may start in {secs} s")]
    CoolingDown {
        /// The rolled-back upgrade.
        id: String,
        /// Seconds until another may start (rounded up).
        secs: u64,
    },
}

/// Requests upgrades and shares their status (the API, `SIGUSR2`, the daemon's loop). Cheap to clone.
#[derive(Clone)]
pub struct Upgrades {
    requests: mpsc::Sender<UpgradeRequest>,
    inner: Arc<Mutex<Inner>>,
    cooldown: Duration,
}

struct Inner {
    status: UpgradeStatus,
    /// No upgrade may start before this.
    retry_at: Option<Instant>,
}

impl Upgrades {
    /// The upgrade control, starting from `status`, and where its requests arrive; [`COOLDOWN`] after a rollback.
    pub fn new(status: UpgradeStatus) -> (Upgrades, mpsc::Receiver<UpgradeRequest>) {
        Upgrades::with_cooldown(status, COOLDOWN)
    }

    /// [`Upgrades::new`] with another cooldown.
    pub fn with_cooldown(
        status: UpgradeStatus,
        cooldown: Duration,
    ) -> (Upgrades, mpsc::Receiver<UpgradeRequest>) {
        let (requests, rx) = mpsc::channel(1);
        let upgrades = Upgrades {
            requests,
            inner: Arc::new(Mutex::new(Inner {
                status,
                retry_at: None,
            })),
            cooldown,
        };
        (upgrades, rx)
    }

    /// Starts an upgrade unless one is running or the cooldown after a rollback has not passed; returns its id.
    pub fn request(&self) -> Result<String, Busy> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut inner = self.lock();
        if inner.status.state == UpgradeState::Running {
            return Err(Busy::Running(inner.status.id.clone().unwrap_or_default()));
        }
        if let Some(at) = inner.retry_at {
            let left = at.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                return Err(Busy::CoolingDown {
                    id: inner.status.id.clone().unwrap_or_default(),
                    secs: left
                        .as_millis()
                        .div_ceil(1000)
                        .try_into()
                        .unwrap_or(u64::MAX),
                });
            }
        }
        let now = rustworld_util::time::now_unix_ms();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = format!("{now}-{}-{n}", std::process::id());
        // The channel holds one request; the daemon's loop takes it before the next can be made.
        if self
            .requests
            .try_send(UpgradeRequest { id: id.clone() })
            .is_err()
        {
            return Err(Busy::Running(inner.status.id.clone().unwrap_or_default()));
        }
        inner.retry_at = None;
        inner.status = UpgradeStatus {
            state: UpgradeState::Running,
            id: Some(id.clone()),
            phase: Some("requested".into()),
            started_unix_ms: Some(now),
            ..UpgradeStatus::idle()
        };
        Ok(id)
    }

    /// Replaces the status (a successor reporting what it took over by).
    pub fn set_status(&self, status: UpgradeStatus) {
        self.lock().status = status;
    }

    /// The current status.
    pub fn status(&self) -> UpgradeStatus {
        self.lock().status.clone()
    }

    /// Whether an upgrade is running (requested and not rolled back; past `Commit` it stays running until this process
    /// exits).
    pub fn running(&self) -> bool {
        self.lock().status.state == UpgradeState::Running
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The running upgrade reached `phase`.
    pub fn phase(&self, phase: &str) {
        self.lock().status.phase = Some(phase.to_string());
    }

    /// The successor said Hello.
    pub fn successor(&self, pid: u32, build: &str) {
        let mut inner = self.lock();
        inner.status.to_pid = Some(pid);
        inner.status.to_build = Some(build.to_string());
    }

    /// The running upgrade failed in `phase` and was rolled back. `frozen`: it had frozen the daemon (its member's
    /// links dropped), so the cooldown starts.
    pub fn failed(&self, phase: &str, error: String, frozen: bool) {
        let mut inner = self.lock();
        let now = rustworld_util::time::now_unix_ms();
        if frozen {
            inner.retry_at = Instant::now().checked_add(self.cooldown);
            let ms = u64::try_from(self.cooldown.as_millis()).unwrap_or(u64::MAX);
            inner.status.retry_after_unix_ms = Some(now.saturating_add(ms));
        }
        let s = &mut inner.status;
        s.state = UpgradeState::Failed;
        s.phase = Some(phase.to_string());
        s.error = Some(error);
        s.finished_unix_ms = Some(now);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_build_names_the_binary() {
        match option_env!("RUSTWORLD_BUILD_ID") {
            Some(id) => assert_eq!(BUILD, id),
            None => assert_eq!(BUILD, concat!("rustworld ", env!("CARGO_PKG_VERSION"))),
        }
        assert_eq!(UpgradeStatus::idle().build, BUILD);
        assert_eq!(UpgradeStatus::idle().pid, std::process::id());
    }

    #[test]
    fn one_upgrade_runs_at_a_time() {
        let (upgrades, mut rx) = Upgrades::new(UpgradeStatus::idle());
        assert_eq!(upgrades.status().state, UpgradeState::Idle);
        let id = upgrades.request().unwrap();
        let s = upgrades.status();
        assert_eq!(s.state, UpgradeState::Running);
        assert_eq!(s.id.as_deref(), Some(id.as_str()));
        assert_eq!(s.phase.as_deref(), Some("requested"));
        assert_eq!(upgrades.request(), Err(Busy::Running(id.clone())));
        assert_eq!(rx.try_recv().unwrap().id, id);
        // Still running after the loop took the request.
        assert!(upgrades.request().is_err());

        upgrades.phase("hello");
        upgrades.successor(42, "rustworld next");
        upgrades.failed("hello", "no Hello".into(), false);
        let s = upgrades.status();
        assert_eq!(s.state, UpgradeState::Failed);
        assert_eq!(s.phase.as_deref(), Some("hello"));
        assert_eq!(s.error.as_deref(), Some("no Hello"));
        assert_eq!(s.to_pid, Some(42));
        assert!(s.finished_unix_ms.is_some());

        // A failed upgrade can be tried again: a new id, a clean status.
        let again = upgrades.request().unwrap();
        assert_ne!(again, id);
        let s = upgrades.status();
        assert_eq!(
            (s.state, s.error, s.to_pid),
            (UpgradeState::Running, None, None)
        );
    }

    #[test]
    fn a_rollback_after_the_freeze_holds_the_next_upgrade_back() {
        let (upgrades, mut rx) =
            Upgrades::with_cooldown(UpgradeStatus::idle(), Duration::from_secs(60));
        let id = upgrades.request().unwrap();
        rx.try_recv().unwrap();
        upgrades.failed("ready", "not ready".into(), true);
        let s = upgrades.status();
        assert!(
            s.retry_after_unix_ms.unwrap() >= s.finished_unix_ms.unwrap() + 59_000,
            "{s:?}"
        );
        let busy = upgrades.request().unwrap_err();
        assert!(
            matches!(&busy, Busy::CoolingDown { id: i, secs } if *i == id && (59..=60).contains(secs)),
            "{busy:?}"
        );
        assert!(busy.to_string().contains("another may start in"), "{busy}");
        assert!(!upgrades.running());

        // Once it has passed, the next starts (and its status has no cooldown).
        let (upgrades, mut rx) = Upgrades::with_cooldown(UpgradeStatus::idle(), Duration::ZERO);
        upgrades.request().unwrap();
        rx.try_recv().unwrap();
        upgrades.failed("freeze", "x".into(), true);
        upgrades.request().unwrap();
        assert!(upgrades.running());
        assert_eq!(upgrades.status().retry_after_unix_ms, None);
    }

    #[test]
    fn a_successor_reports_what_it_took_over_by() {
        let s = UpgradeStatus::succeeded("u1".into(), 7, 120);
        assert_eq!(s.state, UpgradeState::Succeeded);
        assert_eq!(s.id.as_deref(), Some("u1"));
        assert_eq!((s.from_pid, s.freeze_ms), (Some(7), Some(120)));
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["state"], "succeeded");
        assert_eq!(json["freeze_ms"], 120);
    }
}
