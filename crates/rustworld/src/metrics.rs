//! What a scrape of the metrics listener reads: the registry built at startup plus the values gathered at scrape time
//! (module status from the core, database pools, the audit queue, the logger's sink totals).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustworld_api::metrics::Render;
use rustworld_core::audit::AuditLog;
use rustworld_core::{CoreHandle, ModuleState, ModuleStatus};
use rustworld_db::DbRegistry;
use rustworld_log::LogHandle;
use rustworld_metrics::{AuditView, BuildInfo, LogView, Metrics, ModuleView, PoolView, ScrapeView};

/// How long a scrape waits for the core's module status; without it the module families are left out.
const CORE_WAIT: Duration = Duration::from_secs(1);

/// The ircu3 commit this binary is built against (short form), from the workspace's pin.
pub const IRCU3_REV: &str = env!("RUSTWORLD_IRCU3_REV");

/// What `rustworld_build_info` and `rustworld_process_start_time_seconds` report for this process.
pub fn build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        ircu3_rev: IRCU3_REV.to_owned(),
        // Milliseconds since the epoch stay far below 2^53, where f64 is exact.
        start_unix_secs: rustworld_util::time::now_unix_ms() as f64 / 1000.0,
    }
}

/// Renders scrapes. The core is attached once it has started.
pub struct Scraper {
    metrics: Metrics,
    core: OnceLock<CoreHandle>,
    db: Option<DbRegistry>,
    audit: Option<AuditLog>,
    log: Option<LogHandle>,
}

impl Scraper {
    /// A scraper over `metrics` and the services whose state is read at scrape time.
    pub fn new(
        metrics: Metrics,
        db: Option<DbRegistry>,
        audit: Option<AuditLog>,
        log: Option<LogHandle>,
    ) -> Scraper {
        Scraper {
            metrics,
            core: OnceLock::new(),
            db,
            audit,
            log,
        }
    }

    /// Attaches the started core (the first call wins).
    pub fn attach(&self, core: CoreHandle) {
        let _ = self.core.set(core);
    }

    /// The scrape body: every family, with the values read now.
    pub async fn render(&self) -> String {
        let modules = match self.core.get() {
            Some(core) => tokio::time::timeout(CORE_WAIT, core.modules())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let view = ScrapeView {
            modules: modules.iter().map(module_view).collect(),
            pools: self
                .db
                .as_ref()
                .map(|db| {
                    db.status()
                        .into_iter()
                        .map(|p| PoolView {
                            name: p.name,
                            size: u64::from(p.size),
                            idle: u64::from(p.idle),
                            healthy: p.healthy,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            audit: self.audit.as_ref().map(|a| AuditView {
                queued: u64::try_from(a.queued()).unwrap_or(u64::MAX),
                written: a.written(),
                dropped: a.dropped(),
                write_failures: a.write_failures(),
                discarded: a.discarded_records(),
            }),
            log: self.log.as_ref().map(|l| {
                let s = l.stats();
                LogView {
                    irc_dropped: s.irc_dropped,
                    file_dropped: s.file_dropped,
                    irc_sent: s.irc_sent,
                }
            }),
        };
        self.metrics.render(view)
    }

    /// [`Self::render`] as the metrics listener's render function.
    pub fn render_fn(self: &Arc<Self>) -> Render {
        let this = Arc::clone(self);
        Arc::new(move || {
            let this = Arc::clone(&this);
            Box::pin(async move { this.render().await })
        })
    }
}

/// The scrape view of one module instance.
fn module_view(s: &ModuleStatus) -> ModuleView {
    let n = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
    ModuleView {
        instance: s.instance.clone(),
        kind: s.kind.clone(),
        state: match s.state {
            ModuleState::Running => "running",
            ModuleState::Stopping => "stopping",
            ModuleState::Unloaded => "stopped",
            ModuleState::Failed => "failed",
        },
        inbox_depth: n(s.inbox_len),
        inbox_capacity: n(s.inbox_cap),
        dropped: s.dropped,
        resyncs: s.resyncs,
        skipped: s.skipped,
        log_dropped: s.log_dropped,
        checks_failed_open: s.checks_failed_open,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_ircu3_rev_comes_from_the_workspace_pin() {
        let manifest = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"),
        )
        .unwrap();
        assert_eq!(IRCU3_REV.len(), 7, "{IRCU3_REV}");
        assert!(
            manifest.contains(&format!("rev = \"{IRCU3_REV}")),
            "{IRCU3_REV}"
        );
    }

    #[tokio::test]
    async fn a_scrape_without_a_core_still_renders() {
        let scraper = Scraper::new(Metrics::new(build_info()), None, None, None);
        let text = scraper.render().await;
        assert!(text.contains("rustworld_build_info{version=\""), "{text}");
        assert!(
            text.contains(&format!("ircu3_rev=\"{IRCU3_REV}\"")),
            "{text}"
        );
        assert!(!text.contains("rustworld_module_state"), "{text}");
        assert!(text.ends_with("# EOF\n"));
    }
}
