//! User pools: batches of users the module owns and acts as (see [`crate::pool`]).

use std::collections::BTreeSet;

use rustworld_mesh::SessionId;
use rustworld_util::text::sanitize;

use crate::pool::{self, SpawnError, SpawnRequest, UserSpec};

use super::{Ctx, HostRequest};

impl Ctx {
    /// Asks the core to introduce `users` as this module's pool users; see [`crate::pool`]. Never blocks. The batch is
    /// taken whole or refused whole, with nothing sent: [`SpawnError::NotAllowed`] when the grant lacks `pseudo`, or
    /// `account.set` for a user with an account; [`SpawnError::Invalid`] for a malformed nick, ident or host, a real
    /// name, user modes or account name over its bound, or a tag given twice; [`SpawnError::NotLinked`] while the link is not ready; [`SpawnError::TooMany`] when the batch does
    /// not fit the network grant's `max_pseudo_users` (`TooMany { fit: 0 }` for a grant of none; no service grant for
    /// the member at all is `NotAllowed`); [`SpawnError::Host`] when the host's queue is full or the host is gone. An
    /// empty batch does nothing.
    ///
    /// Each user then comes back, by its tag, as `NetEvent::PoolUser` with `PoolEvent::Landed` (with its session) or
    /// `PoolEvent::Refused`, and a landed one later as `PoolEvent::Gone`, for the kinds the module subscribes to; a
    /// module that missed some of these (its inbox was full) gets `PoolEvent::Resync` instead.
    pub fn spawn_users(&self, users: Vec<UserSpec>) -> Result<(), SpawnError> {
        let parts = &self.inner.parts;
        let users = pool::prepare(&parts.instance, &parts.granted, users)?;
        if users.is_empty() {
            return Ok(());
        }
        if !parts.pool.linked() {
            return Err(SpawnError::NotLinked);
        }
        let state = self.snapshot();
        let max = pool::max_pseudo_users(&state, &parts.member_name).ok_or_else(|| {
            SpawnError::NotAllowed(format!(
                "the network config has no service grant for {}",
                parts.member_name
            ))
        })?;
        // The users already on the member are counted from the state as published when the reservation is made, not
        // from `state`: a user landing in between is then counted as pending or in the state (see `PoolShared`).
        let on_member = || pool::users_on_member(&self.snapshot(), &parts.member_name);
        let reservation = parts
            .pool
            .reserve(&parts.instance, users.len(), max, on_member)
            .map_err(|fit| SpawnError::TooMany { fit })?;
        // On failure the request, and with it the reservation, is dropped: the users are no longer counted.
        parts
            .host
            .try_send(HostRequest::SpawnUsers {
                instance: parts.instance.clone(),
                generation: parts.generation,
                request: SpawnRequest { users, reservation },
            })
            .map_err(|e| SpawnError::Host(e.into()))
    }

    /// How many more pool users fit the network grant's `max_pseudo_users` now: the grant less the users of the
    /// member in the published state and every user on its way (every instance's pool users pending, its own
    /// included, and the core's own introductions). The count [`SpawnError::TooMany`] gives; 0 without a grant.
    pub fn pool_fit(&self) -> usize {
        let parts = &self.inner.parts;
        let Some(max) = pool::max_pseudo_users(&self.snapshot(), &parts.member_name) else {
            return 0;
        };
        // As for a reservation: the state is read under the pool lock (see `PoolShared`).
        let on_member = || pool::users_on_member(&self.snapshot(), &parts.member_name);
        parts.pool.fit(max, on_member)
    }

    /// The module's landed pool users.
    pub fn pool_users(&self) -> Vec<SessionId> {
        let parts = &self.inner.parts;
        parts.pool.sessions(&parts.instance).into_iter().collect()
    }

    /// The module's landed pool users with their tags, by session: what a module reconciles its own list against
    /// (see `PoolEvent::Resync`).
    pub fn pool_landed(&self) -> Vec<(u64, SessionId)> {
        let parts = &self.inner.parts;
        parts.pool.landed_users(&parts.instance)
    }

    /// Asks the core to quit `session`, one of the module's landed pool users, with `reason` (sanitised). Never
    /// blocks. `PoolEvent::Gone` follows once it has left the state. [`SpawnError::NotAllowed`] when `session` is not
    /// one of its landed pool users, [`SpawnError::NotLinked`] while the link is not ready, [`SpawnError::Host`] when
    /// the host's queue is full or the host is gone.
    pub fn quit_user(&self, session: SessionId, reason: &str) -> Result<(), SpawnError> {
        self.quit_users(vec![session], reason)
    }

    /// Asks the core to quit every one of `sessions`, the module's landed pool users, with `reason` (sanitised), in
    /// one request to the host however many there are: the way to quit many at once without filling the host's
    /// queue. Never blocks. Taken whole or refused whole, with nothing sent: [`SpawnError::NotAllowed`] when one of
    /// `sessions` is not one of its landed pool users, [`SpawnError::NotLinked`] while the link is not ready,
    /// [`SpawnError::Host`] when the host's queue is full or the host is gone. An empty batch does nothing. A session
    /// listed more than once is sent once, so a batch is never longer than the module's pool.
    /// `PoolEvent::Gone` follows for each once it has left the state.
    pub fn quit_users(&self, sessions: Vec<SessionId>, reason: &str) -> Result<(), SpawnError> {
        let parts = &self.inner.parts;
        let mut seen = BTreeSet::new();
        let sessions: Vec<SessionId> = sessions.into_iter().filter(|s| seen.insert(*s)).collect();
        if let Some(session) = sessions
            .iter()
            .find(|s| !parts.pool.owns(&parts.instance, **s))
        {
            return Err(SpawnError::NotAllowed(format!(
                "session {session} is not a pool user of {}",
                parts.instance
            )));
        }
        if sessions.is_empty() {
            return Ok(());
        }
        if !parts.pool.linked() {
            return Err(SpawnError::NotLinked);
        }
        parts
            .host
            .try_send(HostRequest::QuitPoolUser {
                instance: parts.instance.clone(),
                generation: parts.generation,
                sessions,
                reason: sanitize(reason),
            })
            .map_err(|e| SpawnError::Host(e.into()))
    }

    /// Whether `session` is a landed pool user of any module of this host (a clone, for instance): a user of
    /// RustWorld's own member that no module's pseudo-user is, and that no module should take for a service.
    pub fn is_pool_user(&self, session: SessionId) -> bool {
        self.inner.parts.pool.is_pool_user(session)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::{Arc, RwLock};

    use rustworld_mesh::{Action, MsgKind, MsgTarget, SessionId, Source, State};

    use crate::ctx::{Ctx, CtxParts, HostRequest};
    use crate::pool::{SpawnError, UserSpec};
    use crate::scope::{Scope, ScopeError};

    fn user(tag: u64, nick: &str) -> UserSpec {
        UserSpec {
            tls: true,
            tag,
            nick: nick.into(),
            ident: "clone".into(),
            host: "clone.test".into(),
            ip: None,
            realname: "a\r\nclone".into(),
            umodes: "+i".into(),
            account: None,
        }
    }

    /// A state whose network config grants `test.member` (the member of `CtxParts::for_test`) `max` pseudo-users.
    fn state(max: u16) -> State {
        let config = serde_json::from_value(serde_json::json!({
            "version": 1,
            "name": "testnet",
            "admin_key": "0123456789abcdef".repeat(4),
            "members": [{
                "id": 7, "name": "test.member", "role": "service", "votes": 1, "cert_sha256": "ab".repeat(32),
            }],
            "links": [],
            "services": [{"member": "test.member", "scopes": ["pseudo"], "max_pseudo_users": max}],
        }))
        .unwrap();
        State {
            network: Some(config),
            ..State::new()
        }
    }

    /// A linked context of instance `cloner` granted `scopes`, with the state of [`state`]`(max)`, and the parts of an
    /// instance `other` of the same host (sharing its pool state).
    fn ctx(
        scopes: &[Scope],
        max: u16,
    ) -> (Ctx, CtxParts, tokio::sync::mpsc::Receiver<HostRequest>) {
        let (mut parts, rx) = CtxParts::for_test("cloner");
        parts.granted = scopes.iter().copied().collect();
        parts.snapshot = Arc::new(RwLock::new(Arc::new(state(max))));
        parts.pool.set_linked(true);
        let (mut other, _) = CtxParts::for_test("other");
        other.pool = Arc::clone(&parts.pool);
        let ctx = Ctx::new(CtxParts {
            pool: Arc::clone(&parts.pool),
            ..parts
        });
        (ctx, other, rx)
    }

    #[test]
    fn spawn_users_refuses_an_account_without_account_set() {
        let (ctx, _, mut rx) = ctx(&[Scope::Pseudo], 10);
        let with_account = UserSpec {
            account: Some("acct".into()),
            ..user(2, "two")
        };
        let err = ctx
            .spawn_users(vec![user(1, "one"), with_account])
            .unwrap_err();
        assert!(
            matches!(&err, SpawnError::NotAllowed(e) if e.contains("account.set")),
            "{err:?}"
        );
        let (ctx, _, _) = self::ctx(&[], 10);
        assert!(matches!(
            ctx.spawn_users(vec![user(1, "one")]),
            Err(SpawnError::NotAllowed(e)) if e.contains("pseudo")
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn spawn_users_refuses_a_bad_nick() {
        let (ctx, _, mut rx) = ctx(&[Scope::Pseudo], 10);
        assert!(matches!(
            ctx.spawn_users(vec![user(1, "one"), user(2, "two words")]),
            Err(SpawnError::Invalid(e)) if e.contains("nick")
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn spawn_users_sends_a_checked_batch_and_counts_it() {
        let (ctx, _, mut rx) = ctx(&[Scope::Pseudo], 3);
        ctx.spawn_users(vec![user(1, "one"), user(2, "two")])
            .unwrap();
        let Ok(HostRequest::SpawnUsers {
            instance, request, ..
        }) = rx.try_recv()
        else {
            panic!("no request");
        };
        assert_eq!(instance, "cloner");
        assert_eq!(request.users.len(), 2);
        assert_eq!(request.users[0].realname, "a  clone");
        // Two of three are on their way: a batch of two does not fit, one does.
        assert_eq!(
            ctx.spawn_users(vec![user(3, "three"), user(4, "four")]),
            Err(SpawnError::TooMany { fit: 1 })
        );
        // Dropping the request releases its users.
        drop(request);
        ctx.spawn_users(vec![user(3, "three"), user(4, "four")])
            .unwrap();
        assert!(ctx.spawn_users(Vec::new()).is_ok());
    }

    /// `pool_fit` is what a batch may hold now: the grant less the member's users in the state and every
    /// instance's users on their way; 0 without a grant.
    #[test]
    fn pool_fit_counts_every_instance_on_its_way() {
        let (ctx, other, _rx) = ctx(&[Scope::Pseudo], 5);
        assert_eq!(ctx.pool_fit(), 5);
        ctx.spawn_users(vec![user(1, "one")]).unwrap();
        assert_eq!(ctx.pool_fit(), 4);
        let theirs = other.pool.reserve("other", 2, 5, || 0).unwrap();
        assert_eq!(ctx.pool_fit(), 2);
        drop(theirs);
        assert_eq!(ctx.pool_fit(), 4);
        assert_eq!(
            crate::pool::grant_fit(&state(5), "test.member", 1),
            4,
            "the state holds no user of the member"
        );
        assert_eq!(crate::pool::grant_fit(&state(5), "nobody", 0), 0);
        let (parts, _rx) = CtxParts::for_test("cloner");
        assert_eq!(Ctx::new(parts).pool_fit(), 0);
    }

    #[test]
    fn spawn_users_needs_the_link_and_a_grant() {
        let (parts, _rx) = CtxParts::for_test("cloner");
        let pool = Arc::clone(&parts.pool);
        let ctx = Ctx::new(CtxParts {
            granted: BTreeSet::from([Scope::Pseudo]),
            ..parts
        });
        assert_eq!(
            ctx.spawn_users(vec![user(1, "one")]),
            Err(SpawnError::NotLinked)
        );
        pool.set_linked(true);
        assert!(matches!(
            ctx.spawn_users(vec![user(1, "one")]),
            Err(SpawnError::NotAllowed(e)) if e.contains("no service grant")
        ));
        // A grant of no pseudo-users fits none.
        let (ctx, _, _) = self::ctx(&[Scope::Pseudo], 0);
        assert_eq!(
            ctx.spawn_users(vec![user(1, "one")]),
            Err(SpawnError::TooMany { fit: 0 })
        );
    }

    #[test]
    fn pool_users_are_owned_listed_and_quit() {
        let (ctx, other, mut rx) = ctx(&[Scope::Pseudo], 10);
        let (mine, theirs) = (SessionId(10), SessionId(20));
        other.pool.land_for_test("other", theirs);
        let pool = &ctx.inner.parts.pool;
        pool.land_for_test("cloner", mine);
        assert_eq!(ctx.pool_users(), [mine]);
        assert_eq!(ctx.pool_landed(), [(10, mine)]);
        let say = |s: SessionId| Action::Message {
            source: Source::Pseudo(s),
            target: MsgTarget::Channel("#c".into()),
            kind: MsgKind::Privmsg,
            text: "hi".into(),
        };
        ctx.submit(say(mine)).unwrap();
        ctx.submit(Action::Join {
            session: mine,
            channel: "#c".into(),
        })
        .unwrap();
        // Another instance's pool user is not owned.
        assert!(matches!(
            ctx.submit(say(theirs)),
            Err(crate::ctx::SubmitError::Scope(ScopeError::NotOwned { .. }))
        ));
        while rx.try_recv().is_ok() {}
        ctx.quit_user(mine, "bye\r\n").unwrap();
        let Ok(HostRequest::QuitPoolUser {
            sessions, reason, ..
        }) = rx.try_recv()
        else {
            panic!("no quit");
        };
        assert_eq!((sessions, reason.as_str()), (vec![mine], "bye  "));
        assert!(matches!(
            ctx.quit_user(theirs, "bye"),
            Err(SpawnError::NotAllowed(_))
        ));
        pool.set_linked(false);
        assert_eq!(ctx.quit_user(mine, "bye"), Err(SpawnError::NotLinked));
    }

    /// `quit_users` asks for every session in one request, whatever their number; a session that is not one of the
    /// module's pool users refuses the batch, with nothing sent.
    #[test]
    fn quit_users_sends_one_request_for_the_batch() {
        let (ctx, other, mut rx) = ctx(&[Scope::Pseudo], 10);
        let pool = &ctx.inner.parts.pool;
        let mine: Vec<SessionId> = (0..4096).map(|n| SessionId(1000 + n)).collect();
        for s in &mine {
            pool.land_for_test("cloner", *s);
        }
        ctx.quit_users(mine.clone(), "bye\r\n").unwrap();
        let Ok(HostRequest::QuitPoolUser {
            sessions, reason, ..
        }) = rx.try_recv()
        else {
            panic!("no quit");
        };
        assert_eq!((sessions, reason.as_str()), (mine.clone(), "bye  "));
        assert!(rx.try_recv().is_err(), "one request");
        other.pool.land_for_test("other", SessionId(20));
        assert!(matches!(
            ctx.quit_users(vec![mine[0], SessionId(20)], "bye"),
            Err(SpawnError::NotAllowed(_))
        ));
        assert!(rx.try_recv().is_err());
        assert_eq!(ctx.quit_users(Vec::new(), "bye"), Ok(()));
        assert!(rx.try_recv().is_err());
        // A session listed again is sent once, in the order first given.
        let twice = vec![mine[1], mine[0], mine[1], mine[0], mine[1]];
        ctx.quit_users(twice, "bye").unwrap();
        let Ok(HostRequest::QuitPoolUser { sessions, .. }) = rx.try_recv() else {
            panic!("no quit");
        };
        assert_eq!(sessions, [mine[1], mine[0]]);
        pool.set_linked(false);
        assert_eq!(ctx.quit_users(mine, "bye"), Err(SpawnError::NotLinked));
    }

    /// `is_pool_user` tells any instance's landed pool user, not only the module's own.
    #[test]
    fn is_pool_user_covers_every_instance() {
        let (ctx, other, _rx) = ctx(&[Scope::Pseudo], 10);
        ctx.inner.parts.pool.land_for_test("cloner", SessionId(10));
        other.pool.land_for_test("other", SessionId(20));
        assert!(ctx.is_pool_user(SessionId(10)));
        assert!(ctx.is_pool_user(SessionId(20)));
        assert!(!ctx.is_pool_user(SessionId(30)));
    }
}
