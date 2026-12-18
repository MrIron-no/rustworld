//! The fake's answers to the actions that ask the network something: account lookups and `XQUERY`s, as scripted by
//! [`FakeControl`].

use std::collections::BTreeMap;

use crate::answer::{AccountLookupResult, Answer};
use crate::types::{Action, ActionId, MeshUpdate};

use super::{FakeControl, Inner, Shared};

/// The answer of an unscripted account lookup.
pub const NO_POLICY_BACKEND: &str = "no policy backend";

/// What a scripted server does with an `XQUERY`.
#[derive(Debug, Clone)]
enum Server {
    /// Answers each scripted query (lowercased) with its lines; others get no reply.
    Answers(BTreeMap<String, Vec<String>>),
    /// Every query fails after it is sent, with this reason.
    Fails(String),
}

/// The scripts, keyed by lowercased account and server names.
#[derive(Debug, Default)]
pub(super) struct Scripts {
    accounts: BTreeMap<String, Option<AccountLookupResult>>,
    servers: BTreeMap<String, Server>,
    xqueries_done: Vec<ActionId>,
}

impl Scripts {
    /// Why `action` is refused at once: an `XQuery` to a server with no script (`no such server`, as ircu3 refuses
    /// one it does not know).
    pub(super) fn refusal(&self, action: &Action) -> Option<String> {
        match action {
            Action::XQuery { target, .. }
                if !self.servers.contains_key(&target.to_ascii_lowercase()) =>
            {
                Some(format!("no such server: {target}"))
            }
            _ => None,
        }
    }

    /// The answers to confirmed `action`, in order.
    pub(super) fn answers(&self, action: &Action) -> Vec<Answer> {
        match action {
            Action::AccountLookup { name } => match self.accounts.get(&name.to_ascii_lowercase()) {
                Some(Some(result)) => vec![Answer::Account(result.clone())],
                Some(None) => Vec::new(),
                None => vec![Answer::Account(AccountLookupResult::Unavailable(
                    NO_POLICY_BACKEND.to_owned(),
                ))],
            },
            Action::XQuery { target, query, .. } => {
                match self.servers.get(&target.to_ascii_lowercase()) {
                    Some(Server::Answers(queries)) => queries
                        .get(&query.to_ascii_lowercase())
                        .into_iter()
                        .flatten()
                        .map(|text| Answer::XReply {
                            from: target.clone(),
                            text: text.clone(),
                        })
                        .collect(),
                    Some(Server::Fails(reason)) => vec![Answer::XQueryFailed {
                        reason: reason.clone(),
                    }],
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn xquery_done(&mut self, id: ActionId) {
        self.xqueries_done.push(id);
    }
}

impl Inner {
    /// Sends the answers to confirmed `action` submitted as `id`, after its outcome.
    pub(super) fn answer(&mut self, shared: &Shared, id: ActionId, action: &Action) {
        for answer in self.scripts.answers(action) {
            self.emit(shared, MeshUpdate::Answer { id, answer });
        }
    }
}

impl FakeControl {
    /// Scripts the policy backend's answer to lookups of the account `name` (any case): `Some(result)` answers with
    /// it, `None` never answers. An unscripted name is `Unavailable` ([`NO_POLICY_BACKEND`]).
    pub fn script_account(&self, name: &str, result: Option<AccountLookupResult>) {
        self.shared
            .lock()
            .scripts
            .accounts
            .insert(name.to_ascii_lowercase(), result);
    }

    /// Scripts the server `target` (any case) to answer the `XQUERY` `query` (any case) with `lines`, one
    /// `XReply` each; a query it has no script for gets no reply. An `XQUERY` to a server with no script at all is
    /// refused (`no such server: <target>`).
    pub fn script_xquery(&self, target: &str, query: &str, lines: Vec<String>) {
        let mut inner = self.shared.lock();
        let server = inner
            .scripts
            .servers
            .entry(target.to_ascii_lowercase())
            .or_insert_with(|| Server::Answers(BTreeMap::new()));
        match server {
            Server::Answers(queries) => {
                queries.insert(query.to_ascii_lowercase(), lines);
            }
            Server::Fails(_) => {
                *server = Server::Answers(BTreeMap::from([(query.to_ascii_lowercase(), lines)]));
            }
        }
    }

    /// Makes every `XQUERY` to the server `target` (any case) fail after it is sent ([`Answer::XQueryFailed`] with
    /// `reason`).
    pub fn fail_xqueries(&self, target: &str, reason: &str) {
        self.shared.lock().scripts.servers.insert(
            target.to_ascii_lowercase(),
            Server::Fails(reason.to_owned()),
        );
    }

    /// The ids of the `XQUERY`s closed by `MeshCommand::XQueryDone`, in order.
    pub fn xqueries_done(&self) -> Vec<ActionId> {
        self.shared.lock().scripts.xqueries_done.clone()
    }
}
