//! The HTTP API's view of the daemon: [`HandleApi`], the [`CoreApi`] the API server calls, on the core handle and
//! the upgrade control.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::http::StatusCode;
use rustworld_api::{ApiError, BoxFuture, CoreApi, ModuleOp};
use rustworld_core::audit::AuditLog;
use rustworld_core::module::ModuleStatus;
use rustworld_core::{CoreError, CoreHandle, CoreStatus, ModuleState};
use rustworld_log::LogHandle;
use serde_json::{Value, json};

use crate::upgrade::status::Upgrades;

const API_TARGET: &str = "rustworld::api";
const LOG_TARGET: &str = "rustworld::log";
const UPGRADE_TARGET: &str = "rustworld::upgrade";

/// How often the `/readyz` flag is refreshed from the core status.
const READY_POLL: Duration = Duration::from_secs(1);

/// The error of the core API reads while the core is starting or stopped.
const NOT_RUNNING: &str = "core not running";

/// [`CoreApi`] on a [`CoreHandle`].
///
/// The API server must exist before the core starts (it mounts module routes), and the core handle only exists after,
/// so the handle is attached once the core has started. The API is served only after that, so the "core not running"
/// answers before it are a safety net.
///
/// `ready()` must be synchronous, while the core answers `status` asynchronously: [`HandleApi::attach`] polls
/// `status()` once at once, then a task refreshes an `AtomicBool` from it every [`READY_POLL`] (linked and ready),
/// and `ready()` reads it. `/readyz` may therefore lag the core by up to a second, which is fine for a readiness
/// probe.
#[derive(Clone, Default)]
pub struct HandleApi {
    core: Arc<OnceLock<CoreHandle>>,
    ready: Arc<AtomicBool>,
    /// The audit log, if `[audit]` is configured.
    audit: Option<AuditLog>,
    /// Hot upgrade requests and status, set when the daemon launches.
    upgrades: Arc<OnceLock<Upgrades>>,
}

impl HandleApi {
    /// A bridge with no core attached yet; `audit` is the audit log, if `[audit]` is configured.
    pub fn new(audit: Option<AuditLog>) -> HandleApi {
        HandleApi {
            audit,
            ..HandleApi::default()
        }
    }

    /// Sets the upgrade control (once, when the daemon launches).
    pub fn set_upgrades(&self, upgrades: Upgrades) {
        let _ = self.upgrades.set(upgrades);
    }

    /// Attaches the started core, seeds the ready flag with one status poll and starts the ready poller (it ends
    /// once the core has stopped).
    pub async fn attach(&self, core: CoreHandle) {
        let _ = self.core.set(core.clone());
        if !poll_ready(&core, &self.ready).await {
            return;
        }
        let ready = Arc::clone(&self.ready);
        tokio::spawn(async move {
            let start = tokio::time::Instant::now() + READY_POLL;
            let mut tick = tokio::time::interval_at(start, READY_POLL);
            loop {
                tick.tick().await;
                if !poll_ready(&core, &ready).await {
                    return;
                }
            }
        });
    }

    fn core(&self) -> Result<&CoreHandle, ApiError> {
        self.core.get().ok_or_else(not_running)
    }

    fn upgrades(&self) -> Result<&Upgrades, ApiError> {
        self.upgrades.get().ok_or_else(not_running)
    }

    fn log(&self) -> Result<LogHandle, ApiError> {
        self.core()?
            .log_handle()
            .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "logging not installed"))
    }
}

/// Refreshes `ready` from the core's status; `false` once the core has stopped.
async fn poll_ready(core: &CoreHandle, ready: &AtomicBool) -> bool {
    match core.status().await {
        Ok(s) => {
            ready.store(s.linked && s.ready, Ordering::Relaxed);
            true
        }
        Err(_) => {
            ready.store(false, Ordering::Relaxed);
            false
        }
    }
}

fn not_running() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, NOT_RUNNING)
}

/// The API error of a core error on a read (`status`, `modules`): a stopped core is "core not running".
fn read_error(e: CoreError) -> ApiError {
    match e {
        CoreError::Stopped => not_running(),
        e => api_error(e),
    }
}

/// The API error of a core error.
fn api_error(e: CoreError) -> ApiError {
    let status = match &e {
        CoreError::NotConfigured(_) => StatusCode::NOT_FOUND,
        CoreError::ShuttingDown | CoreError::Stopped | CoreError::Frozen => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        CoreError::Config(_) | CoreError::Log(_) | CoreError::NotFrozen => StatusCode::BAD_REQUEST,
        CoreError::NoConfigPath
        | CoreError::Host(_)
        | CoreError::Presence(_)
        | CoreError::Module(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, e.to_string())
}

fn state_name(state: ModuleState) -> &'static str {
    match state {
        ModuleState::Running => "running",
        ModuleState::Stopping => "stopping",
        ModuleState::Failed => "failed",
        ModuleState::Unloaded => "unloaded",
    }
}

fn module_json(m: &ModuleStatus) -> Value {
    json!({
        "instance": m.instance,
        "kind": m.kind,
        "state": state_name(m.state),
        "inbox_len": m.inbox_len,
        "inbox_cap": m.inbox_cap,
        "dropped": m.dropped,
        "resyncs": m.resyncs,
        "skipped": m.skipped,
        "log_dropped": m.log_dropped,
        "checks_failed_open": m.checks_failed_open,
        "pseudo": m.pseudo.map(|s| s.to_string()),
    })
}

fn status_json(s: &CoreStatus) -> Value {
    json!({
        "member": s.member,
        "linked": s.linked,
        "ready": s.ready,
        "seq": s.seq.map(|seq| seq.0),
        "final_frontier": s.final_frontier.and_then(|f| serde_json::to_value(f).ok()),
        "uptime_secs": s.uptime_secs,
        "modules": s.modules.iter().map(module_json).collect::<Vec<_>>(),
    })
}

fn op_name(op: ModuleOp) -> &'static str {
    match op {
        ModuleOp::Load => "load",
        ModuleOp::Unload => "unload",
        ModuleOp::Reload => "reload",
        ModuleOp::ReloadConfig => "reload-config",
    }
}

impl CoreApi for HandleApi {
    fn status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let s = self.core()?.status().await.map_err(read_error)?;
            Ok(status_json(&s))
        })
    }

    fn modules(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let m = self.core()?.modules().await.map_err(read_error)?;
            Ok(Value::Array(m.iter().map(module_json).collect()))
        })
    }

    fn module_op(&self, instance: String, op: ModuleOp) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let core = self.core()?;
            let result = match op {
                ModuleOp::Load => core.load(&instance).await,
                ModuleOp::Unload => core.unload(&instance).await,
                ModuleOp::Reload => core.reload(&instance).await,
                ModuleOp::ReloadConfig => core.reload_config(&instance).await,
            };
            result.map_err(api_error)?;
            Ok(json!({ "ok": true, "instance": instance, "op": op_name(op) }))
        })
    }

    fn rehash(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            self.core()?.rehash().await.map_err(api_error)?;
            Ok(json!({ "ok": true }))
        })
    }

    fn log_levels(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let core = self.core()?;
            if *core.subscribe_shutdown().borrow() {
                return Err(not_running());
            }
            Ok(json!(self.log()?.levels()))
        })
    }

    fn set_log_level(
        &self,
        target: String,
        level: String,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            self.log()?
                .set_level(&target, &level)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            tracing::info!(target: LOG_TARGET, log_target = %target, %level, "log level set");
            Ok(json!({ "ok": true, "target": target, "level": level }))
        })
    }

    fn shutdown(&self, reason: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            // While an upgrade runs the daemon belongs to it: past its Commit the successor runs on whatever this
            // process does. Refused; ask again once the upgrade has ended (or ask the successor).
            if let Some(upgrades) = self.upgrades.get()
                && upgrades.running()
            {
                let id = upgrades.status().id.unwrap_or_default();
                return Err(ApiError::conflict(format!(
                    "upgrade {id} is running; shut down once it has ended"
                )));
            }
            // Returns once the core has stopped; `run` then shuts the API down gracefully, so this answer is sent.
            self.core()?.shutdown(&reason).await.map_err(api_error)?;
            Ok(json!({ "ok": true, "reason": reason }))
        })
    }

    fn ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    fn upgrade(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let id = self
                .upgrades()?
                .request()
                .map_err(|busy| ApiError::conflict(busy.to_string()))?;
            tracing::info!(target: UPGRADE_TARGET, %id, "API: upgrade requested");
            Ok(json!({ "id": id }))
        })
    }

    fn upgrade_status(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            serde_json::to_value(self.upgrades()?.status())
                .map_err(|e| ApiError::internal(e.to_string()))
        })
    }

    fn audit(&self, instance: String, limit: usize) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let Some(audit) = &self.audit else {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "audit log not configured",
                ));
            };
            let entries = audit.recent(&instance, limit).await.map_err(|e| {
                tracing::warn!(target: API_TARGET, error = %e, "audit read failed");
                audit_api_error(e)
            })?;
            serde_json::to_value(entries).map_err(|e| ApiError::internal(e.to_string()))
        })
    }
}

/// The API answer for a failed audit read: 503 while the audit log is not configured, not ready yet (its migration has
/// not succeeded) or disabled (the migration failed for good); 500 for a failed query, without its details.
fn audit_api_error(e: rustworld_core::audit::AuditError) -> ApiError {
    use rustworld_core::audit::AuditError;
    match e {
        AuditError::NotConfigured | AuditError::NotReady | AuditError::Disabled => {
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, e.to_string())
        }
        AuditError::Db(_) => ApiError::internal("audit query failed"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use rustworld_core::config;
    use rustworld_core::{Core, Registry, Services, StateSeq};

    use super::*;
    use crate::prepare::{BackendGuard, prepare_mesh};

    #[test]
    fn audit_read_errors_map_to_api_errors() {
        use rustworld_core::audit::AuditError;
        let cases = [
            (
                AuditError::NotReady,
                StatusCode::SERVICE_UNAVAILABLE,
                "audit log not ready",
            ),
            (
                AuditError::Disabled,
                StatusCode::SERVICE_UNAVAILABLE,
                "audit log disabled",
            ),
            (
                AuditError::NotConfigured,
                StatusCode::SERVICE_UNAVAILABLE,
                "audit log not configured",
            ),
        ];
        for (err, status, message) in cases {
            let api = audit_api_error(err);
            assert_eq!((api.status, api.message.as_str()), (status, message));
        }
    }

    #[test]
    fn core_errors_map_to_statuses() {
        let cases = [
            (CoreError::NotConfigured("x".into()), StatusCode::NOT_FOUND),
            (CoreError::ShuttingDown, StatusCode::SERVICE_UNAVAILABLE),
            (CoreError::Stopped, StatusCode::SERVICE_UNAVAILABLE),
            (CoreError::Frozen, StatusCode::SERVICE_UNAVAILABLE),
            (CoreError::Config("bad".into()), StatusCode::BAD_REQUEST),
            (CoreError::Log("bad".into()), StatusCode::BAD_REQUEST),
            (CoreError::NotFrozen, StatusCode::BAD_REQUEST),
            (CoreError::NoConfigPath, StatusCode::INTERNAL_SERVER_ERROR),
            (
                CoreError::Host("h".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                CoreError::Presence("p".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                CoreError::Module("m".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (e, status) in cases {
            let msg = e.to_string();
            let api = api_error(e);
            assert_eq!((api.status, api.message), (status, msg));
        }
    }

    /// A started core with no modules on a linked fake mesh (keep the guard alive).
    pub(crate) fn start_core() -> (CoreHandle, BackendGuard) {
        let dir = std::env::temp_dir().join(format!(
            "rw-run-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rustworld.toml");
        std::fs::write(
            &path,
            r#"[member]
name = "rw.test"
id = 7
cert = "c"
key = "k"
network_config = "n"
backend = "fake"

[api]
bind = "127.0.0.1:0"

[upgrade]
max_freeze_ms = 500
"#,
        )
        .unwrap();
        let loaded = config::load(&path).unwrap();
        let (mesh, backend) = prepare_mesh(
            &loaded.core.member,
            Path::new("."),
            BTreeSet::new(),
            Some("1"),
        )
        .unwrap()
        .start()
        .unwrap();
        (
            Core::start(loaded, mesh, Registry::new(), Services::default()),
            backend,
        )
    }

    async fn assert_not_running(api: &HandleApi) {
        for e in [
            api.status().await.unwrap_err(),
            api.modules().await.unwrap_err(),
            api.log_levels().await.unwrap_err(),
        ] {
            assert_eq!(
                (e.status, e.message.as_str()),
                (StatusCode::SERVICE_UNAVAILABLE, "core not running")
            );
        }
    }

    #[tokio::test]
    async fn reads_fail_with_503_while_the_core_is_starting() {
        assert_not_running(&HandleApi::default()).await;
    }

    #[tokio::test]
    async fn reads_fail_with_503_once_the_core_has_stopped() {
        let (core, _backend) = start_core();
        core.shutdown("test").await.unwrap();
        let api = HandleApi::default();
        api.attach(core).await;
        assert!(!api.ready());
        assert_not_running(&api).await;
    }

    #[tokio::test]
    async fn attach_seeds_ready_at_once() {
        let (core, _backend) = start_core();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let s = core.status().await.unwrap();
            if s.linked && s.ready {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "core not ready");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let api = HandleApi::default();
        api.attach(core).await;
        // No yield in between: the flag comes from `attach` itself, not from the poller task.
        assert!(api.ready());
        assert_eq!(api.status().await.unwrap()["member"], "rw.test");
    }

    #[tokio::test]
    async fn a_shutdown_is_refused_while_an_upgrade_runs() {
        let (core, _backend) = start_core();
        let api = HandleApi::default();
        api.attach(core.clone()).await;
        let (upgrades, mut requests) = Upgrades::new(crate::upgrade::status::UpgradeStatus::idle());
        api.set_upgrades(upgrades.clone());
        let id = api.upgrade().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let _request = requests.try_recv().unwrap();
        let e = api.shutdown("now".into()).await.unwrap_err();
        assert_eq!(e.status, StatusCode::CONFLICT);
        assert_eq!(
            e.message,
            format!("upgrade {id} is running; shut down once it has ended")
        );
        // A second upgrade is refused too.
        assert_eq!(
            api.upgrade().await.unwrap_err().status,
            StatusCode::CONFLICT
        );
        assert!(!*core.subscribe_shutdown().borrow(), "the core stopped");

        // Once it has ended, the shutdown goes through.
        upgrades.failed("hello", "no Hello".into(), false);
        assert_eq!(api.shutdown("now".into()).await.unwrap()["ok"], true);
        assert!(*core.subscribe_shutdown().borrow());
    }

    #[test]
    fn a_stopped_core_reads_as_not_running() {
        let e = read_error(CoreError::Stopped);
        assert_eq!(
            (e.status, e.message.as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, "core not running")
        );
        let e = read_error(CoreError::ShuttingDown);
        assert_eq!(e.message, CoreError::ShuttingDown.to_string());
    }

    #[test]
    fn status_json_has_member_and_modules() {
        let s = CoreStatus {
            member: "rw.test".into(),
            linked: true,
            ready: false,
            seq: Some(StateSeq(12)),
            final_frontier: None,
            uptime_secs: 3,
            modules: vec![ModuleStatus {
                instance: "debug".into(),
                kind: "debug".into(),
                state: ModuleState::Running,
                inbox_len: 0,
                inbox_cap: 8,
                dropped: 0,
                resyncs: 3,
                skipped: 5,
                pseudo: None,
                log_dropped: 7,
                checks_failed_open: 2,
            }],
        };
        let v = status_json(&s);
        assert_eq!(v["member"], "rw.test");
        assert_eq!(v["modules"][0]["state"], "running");
        assert_eq!(v["modules"][0]["resyncs"], 3);
        assert_eq!(v["modules"][0]["skipped"], 5);
        assert_eq!(v["modules"][0]["log_dropped"], 7);
        assert_eq!(v["modules"][0]["checks_failed_open"], 2);
        assert_eq!(v["seq"], 12);
        assert_eq!(v["final_frontier"], Value::Null);
        assert!(v.get("position").is_none());
    }
}
