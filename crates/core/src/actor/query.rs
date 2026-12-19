//! Routing inbound registration checks to the answering module, or answering them `OK` (fail-open).

use rustworld_mesh::{Action, InboundQuery, QueryKind};
use tokio::time::Instant;

use crate::check::RegCheck;
use crate::event::NetEvent;
use crate::scope::Scope;

use super::{Actor, MESH_TARGET, TARGET};

impl Actor {
    /// Delivers a query, typed, to the first running module granted `query.answer`, in load order. Without one (or
    /// if its inbox is full), a `Check` is answered `OK` by the core: fail-open, like iauthd-c's time-out. So is a
    /// `Check` line that does not parse, which is never delivered.
    pub(super) async fn on_query(&mut self, query: InboundQuery) {
        let (event, is_check) = match &query.kind {
            QueryKind::Check { key, query: line } => match RegCheck::parse(*key, line) {
                Ok(check) => (
                    Some(NetEvent::RegCheck {
                        query: query.id,
                        check: RegCheck {
                            server: Some(query.from.server),
                            ..check
                        },
                    }),
                    true,
                ),
                Err(e) => {
                    // The line carries user data (nick, address, real name): log only its shape. The first
                    // word should be the verb; it is capped so a malformed line cannot smuggle data into the log.
                    let verb: String = line
                        .split(' ')
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(16)
                        .collect();
                    tracing::warn!(
                        target: TARGET,
                        query = query.id.0,
                        verb = %verb,
                        len = line.len(),
                        "unparsable registration check ({e}); answering OK (fail-open)"
                    );
                    (None, true)
                }
            },
            QueryKind::CheckDone { key, disconnect } => (
                Some(NetEvent::RegCheckDone {
                    key: *key,
                    disconnect: *disconnect,
                }),
                false,
            ),
        };
        let claimant = self
            .host
            .first_granted(Scope::QueryAnswer)
            .map(str::to_owned);
        let (delivered, refused_by) = match (claimant, event) {
            (Some(instance), Some(event)) => {
                let d = self.delivery(event);
                let delivered = self.host.deliver_to(&instance, d);
                (delivered, (!delivered).then_some(instance))
            }
            _ => (false, None),
        };
        let effects = self.host.take_effects();
        self.apply(effects).await;
        if delivered || !is_check {
            return;
        }
        match refused_by {
            // A checker exists but could not take the check: every user registers unchecked meanwhile.
            Some(instance) => {
                self.host.count_check_failed_open(&instance);
                if let Some(count) = self.fail_open_warnings.note(&instance, Instant::now()) {
                    tracing::warn!(
                        target: TARGET,
                        instance = %instance,
                        count,
                        "registration check not delivered (inbox full or module not running); answering OK (fail-open)"
                    );
                }
            }
            _ => {
                tracing::debug!(target: TARGET, query = query.id.0, "check not delivered; answering OK (fail-open)");
            }
        }
        let id = self.next_id();
        let action = Action::CheckReply {
            query: query.id,
            reply: "OK".to_owned(),
        };
        if let Err(outcome) = self.send_submit(id, action).await {
            tracing::warn!(target: MESH_TARGET, ?outcome, "fail-open check reply not submitted");
        }
    }
}
