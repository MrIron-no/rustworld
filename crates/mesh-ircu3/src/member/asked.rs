//! Questions to the network: account lookups and `XQUERY`s (`Action::AccountLookup`, `Action::XQuery`). Each is sent
//! at once (`Confirmed` then); ircu3 answers under its `RequestId`, which the adapter maps back to the core's
//! `ActionId` until the answer (a lookup), the core's `XQueryDone` or a failure (an `XQUERY`).

use std::collections::BTreeMap;

use ircu3_service::types::{AccountLookupResult as IrcLookup, RequestId, Time};
use rustworld_mesh::{AccountLookupResult, ActionId, Answer, MeshUpdate};

use super::{MAX_OPEN, Member, TARGET};
use crate::bounded::BoundedMap;

/// The open questions, both ways.
pub(crate) struct Asked {
    by_request: BoundedMap<RequestId, ActionId>,
    by_id: BTreeMap<ActionId, RequestId>,
}

impl Default for Asked {
    fn default() -> Self {
        Asked {
            by_request: BoundedMap::new(MAX_OPEN),
            by_id: BTreeMap::new(),
        }
    }
}

impl Asked {
    /// Records question `id`, sent as `request`; the oldest is forgotten past [`MAX_OPEN`].
    pub(crate) fn insert(&mut self, request: RequestId, id: ActionId) {
        self.by_id.insert(id, request);
        if let Some((_, evicted)) = self.by_request.insert(request, id) {
            self.by_id.remove(&evicted);
        }
    }

    fn get(&self, request: RequestId) -> Option<ActionId> {
        self.by_request.get(&request).copied()
    }

    fn take(&mut self, request: RequestId) -> Option<ActionId> {
        let id = self.by_request.take(&request)?;
        self.by_id.remove(&id);
        Some(id)
    }

    fn take_id(&mut self, id: ActionId) -> Option<RequestId> {
        let request = self.by_id.remove(&id)?;
        self.by_request.take(&request);
        Some(request)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }
}

impl Member {
    /// The answer to account lookup `request`.
    pub(super) fn on_account_lookup(&mut self, request: RequestId, result: IrcLookup) {
        let Some(id) = self.st.asked.take(request) else {
            tracing::debug!(target: TARGET, request = request.0, "answer to an unknown account lookup dropped");
            return;
        };
        let result = match result {
            IrcLookup::Found { name, id } => AccountLookupResult::Found { name, id },
            IrcLookup::NotFound => AccountLookupResult::NotFound,
            IrcLookup::Unavailable(reason) => AccountLookupResult::Unavailable(reason),
        };
        self.emit(MeshUpdate::Answer {
            id,
            answer: Answer::Account(result),
        });
    }

    /// A reply line to `XQUERY` `request`.
    pub(super) fn on_xreply(&mut self, request: RequestId, from: String, text: String) {
        let Some(id) = self.st.asked.get(request) else {
            tracing::debug!(target: TARGET, request = request.0, "reply to a closed XQUERY dropped");
            return;
        };
        self.emit(MeshUpdate::Answer {
            id,
            answer: Answer::XReply { from, text },
        });
    }

    /// `XQUERY` `request` failed after it was sent.
    pub(super) fn on_xquery_failed(&mut self, request: RequestId, reason: String) {
        if let Some(id) = self.st.asked.take(request) {
            self.emit(MeshUpdate::Answer {
                id,
                answer: Answer::XQueryFailed { reason },
            });
        }
    }

    /// The core closed `XQUERY` `id`.
    pub(super) fn xquery_done(&mut self, now: Time, id: ActionId) {
        if let Some(request) = self.st.asked.take_id(id)
            && let Err(e) = self.core.xquery_done(now, request)
        {
            tracing::debug!(target: TARGET, action = id.0, "xquery_done: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_stay_in_step() {
        let mut asked = Asked::default();
        asked.insert(RequestId(1), ActionId(10));
        asked.insert(RequestId(2), ActionId(11));
        assert_eq!(asked.get(RequestId(1)), Some(ActionId(10)));
        assert_eq!(asked.take(RequestId(1)), Some(ActionId(10)));
        assert_eq!(asked.take_id(ActionId(10)), None);
        assert_eq!(asked.take_id(ActionId(11)), Some(RequestId(2)));
        assert_eq!(asked.get(RequestId(2)), None);
        assert_eq!(asked.len(), 0);
    }

    #[test]
    fn the_oldest_is_forgotten_past_the_cap() {
        let mut asked = Asked::default();
        for n in 0..=MAX_OPEN as u64 {
            asked.insert(RequestId(n), ActionId(100 + n));
        }
        assert_eq!(asked.len(), MAX_OPEN);
        assert_eq!(asked.get(RequestId(0)), None);
        assert_eq!(asked.take_id(ActionId(100)), None);
        assert_eq!(asked.take_id(ActionId(101)), Some(RequestId(1)));
    }
}
