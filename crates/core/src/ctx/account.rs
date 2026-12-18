//! An account's ID, online or not: [`Ctx::account_id`].

use std::time::Duration;

use rustworld_mesh::{AccountLookupResult, Action, Answer, Outcome, State};
use rustworld_util::irc::valid_account;
use tokio::sync::mpsc;

use crate::module::BoxFuture;
use crate::scope::Scope;

use super::ask::AskReply;
use super::{Ctx, isuser};

/// The longest a whole [`Ctx::account_id`] takes.
pub const ACCOUNT_ID_TIMEOUT: Duration = Duration::from_secs(30);

/// Why [`Ctx::account_id`] has no ID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LookupError {
    /// The name is no plausible account name (`rustworld_util::irc::valid_account`); nothing was asked.
    #[error("'{0}' is not a valid account name")]
    InvalidAccount(String),
    /// The policy backend or the channel service says the account does not exist.
    #[error("no such account")]
    NotFound,
    /// Nobody could say, with each source's reason (`; `-separated).
    #[error("account lookup unavailable: {0}")]
    Unavailable(String),
    /// No answer within [`ACCOUNT_ID_TIMEOUT`].
    #[error("account lookup timed out")]
    TimedOut,
}

/// What one source said.
enum Said {
    Id(u64),
    NotFound,
    /// It could not say, and why.
    Unknown(String),
}

impl Ctx {
    /// The ID of the network account `account` (ircu2's `acc_id`), whether or not anyone is logged in to it:
    ///
    /// 1. a client of the live state logged in to it (the name compared ASCII case-insensitively) with a non-zero ID;
    /// 2. else, with `account.lookup`, the network's policy backend (ircu3 `account_lookup`): its ID, or
    ///    [`LookupError::NotFound`];
    /// 3. else, when that is unavailable and `[member] channel_service` names a server, with `query.xquery`, an
    ///    `XQUERY ISUSER +<account>` to it (GNUWorld's mod.cservice): its ID, or [`LookupError::NotFound`].
    ///
    /// Without either answer it is [`LookupError::Unavailable`] with the reasons. The whole call takes at most
    /// [`ACCOUNT_ID_TIMEOUT`]. Nothing is asked before the future is polled; dropping it stops asking.
    pub fn account_id(&self, account: &str) -> BoxFuture<'static, Result<u64, LookupError>> {
        let ctx = self.clone();
        let account = account.to_owned();
        Box::pin(async move {
            if !valid_account(&account) {
                return Err(LookupError::InvalidAccount(account));
            }
            if let Some(id) = online_id(&ctx.snapshot(), &account) {
                return Ok(id);
            }
            tokio::time::timeout(ACCOUNT_ID_TIMEOUT, ctx.look_up(&account))
                .await
                .unwrap_or(Err(LookupError::TimedOut))
        })
    }

    /// Steps 2 and 3 of [`Self::account_id`].
    async fn look_up(&self, account: &str) -> Result<u64, LookupError> {
        let mut why = Vec::new();
        if self.granted().contains(&Scope::AccountLookup) {
            match self.ask_backend(account).await {
                Said::Id(id) => return Ok(id),
                Said::NotFound => return Err(LookupError::NotFound),
                Said::Unknown(reason) => why.push(format!("policy backend: {reason}")),
            }
        } else {
            why.push("policy backend: account.lookup not granted".to_owned());
        }
        match &self.inner.parts.channel_service {
            None => why.push("channel service: none configured".to_owned()),
            Some(_) if !self.granted().contains(&Scope::QueryXquery) => {
                why.push("channel service: query.xquery not granted".to_owned());
            }
            Some(server) => match self.ask_channel_service(server, account).await {
                Said::Id(id) => return Ok(id),
                Said::NotFound => return Err(LookupError::NotFound),
                Said::Unknown(reason) => why.push(format!("channel service: {reason}")),
            },
        }
        Err(LookupError::Unavailable(why.join("; ")))
    }

    /// Asks the policy backend.
    async fn ask_backend(&self, account: &str) -> Said {
        let name = account.to_owned();
        let mut replies = match self.ask(|_| Action::AccountLookup { name }) {
            Ok(rx) => rx,
            Err(e) => return Said::Unknown(e.to_string()),
        };
        loop {
            match next_answer(&mut replies).await {
                Ok(Answer::Account(AccountLookupResult::Found { id, .. })) if id > 0 => {
                    return Said::Id(id);
                }
                Ok(Answer::Account(AccountLookupResult::Found { .. })) => {
                    return Said::Unknown("the account has no ID".to_owned());
                }
                Ok(Answer::Account(AccountLookupResult::NotFound)) => return Said::NotFound,
                Ok(Answer::Account(AccountLookupResult::Unavailable(reason))) => {
                    return Said::Unknown(reason);
                }
                Ok(_) => {}
                Err(reason) => return Said::Unknown(reason),
            }
        }
    }

    /// Asks the channel service `server` with `XQUERY ISUSER`, reading its lines up to `EOL`.
    async fn ask_channel_service(&self, server: &str, account: &str) -> Said {
        let target = server.to_owned();
        let query = isuser::query(account);
        let mut replies = match self.ask(|id| Action::XQuery {
            target,
            routing: format!("rw{}", id.0),
            query,
        }) {
            Ok(rx) => rx,
            Err(e) => return Said::Unknown(e.to_string()),
        };
        let mut said = None;
        loop {
            match next_answer(&mut replies).await {
                Ok(Answer::XReply { text, .. }) => match isuser::line(account, &text) {
                    isuser::Line::Found(id) => said = Some(Said::Id(id)),
                    isuser::Line::BadId => {
                        said = Some(Said::Unknown("the account has no valid ID".to_owned()));
                    }
                    isuser::Line::NotFound => said = Some(Said::NotFound),
                    isuser::Line::Eol => {
                        return said.unwrap_or_else(|| {
                            Said::Unknown("no answer for the account before EOL".to_owned())
                        });
                    }
                    isuser::Line::Other => {}
                },
                Ok(Answer::XQueryFailed { reason }) => return Said::Unknown(reason),
                Ok(Answer::Account(_)) => {}
                Err(reason) => return Said::Unknown(reason),
            }
        }
    }
}

/// The next answer of a question: skips its `Confirmed`; any other outcome, or the host gone, is the reason it ended.
async fn next_answer(replies: &mut mpsc::Receiver<AskReply>) -> Result<Answer, String> {
    loop {
        match replies.recv().await {
            Some(AskReply::Answer(answer)) => return Ok(answer),
            Some(AskReply::Outcome(Outcome::Confirmed)) => {}
            Some(AskReply::Outcome(Outcome::Refused(reason))) => return Err(reason),
            Some(AskReply::Outcome(Outcome::TimedOut)) => return Err("not sent in time".to_owned()),
            None => return Err("host: gone".to_owned()),
        }
    }
}

/// The non-zero ID of a client of `state` logged in to `account` (ASCII case-insensitive).
fn online_id(state: &State, account: &str) -> Option<u64> {
    state
        .users
        .values()
        .filter(|u| {
            u.account
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(account))
        })
        .map(|u| u.account_meta.id)
        .find(|id| *id > 0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
