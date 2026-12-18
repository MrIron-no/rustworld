//! The shared audit log.

use crate::audit::{AuditEntry, AuditError, AuditRecord};

use super::Ctx;

impl Ctx {
    /// Records an operator action in the shared audit log (see [`crate::audit`]). Never blocks and never fails: the
    /// record is sanitised and capped, always emitted at INFO under the target `audit::<instance>`, and, when `[audit]`
    /// is configured, queued for the database.
    pub fn audit(&self, rec: AuditRecord) {
        let parts = &self.inner.parts;
        crate::audit::emit(parts.audit.as_ref(), &parts.instance, rec);
    }

    /// This instance's own audit records, newest first, at most `limit` (capped at 100).
    /// [`AuditError::NotConfigured`] without `[audit]`, [`AuditError::NotReady`] while the audit table is not yet
    /// migrated (the database was down at start), [`AuditError::Disabled`] after a permanent migration failure, and
    /// [`AuditError::Db`] if the query fails.
    pub fn audit_recent(
        &self,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<AuditEntry>, AuditError>> + Send + 'static {
        let log = self.inner.parts.audit.clone();
        let instance = self.inner.parts.instance.clone();
        async move {
            let log = log.ok_or(AuditError::NotConfigured)?;
            log.recent(&instance, limit).await
        }
    }

    /// This instance's own audit records made at or after `since_unix_ms`, oldest first, at most `limit` (capped at
    /// 100). Fails as [`Ctx::audit_recent`] does.
    pub fn audit_since(
        &self,
        limit: usize,
        since_unix_ms: i64,
    ) -> impl Future<Output = Result<Vec<AuditEntry>, AuditError>> + Send + 'static {
        let log = self.inner.parts.audit.clone();
        let instance = self.inner.parts.instance.clone();
        async move {
            let log = log.ok_or(AuditError::NotConfigured)?;
            log.since(&instance, since_unix_ms, limit).await
        }
    }
}
