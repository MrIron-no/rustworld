//! LISTEN/NOTIFY forwarding to modules.
//!
//! One [`PgListener`] per pool runs on its own task. Subscribers register channels through
//! [`NotifyHub::listen`]; the request reaches the running listener through a command channel.
//! When the listener connection is lost it reconnects with exponential backoff (1 s doubling
//! to 60 s), re-LISTENs every channel and sends each subscriber a synthetic
//! [`RECONNECTED_PAYLOAD`] notification per channel so it can refresh its state.
//! Delivery never blocks: a full subscriber loses the notification and its counter grows.
//!
//! Each connect attempt (LISTENs included) is bounded by the pool's connect timeout; a
//! timeout counts as a failed attempt and goes into backoff.
//!
//! Guarantees and limits subscribers must rely on:
//! - Notifications sent while the listener is disconnected are lost. PostgreSQL does not
//!   queue them for a later session; [`RECONNECTED_PAYLOAD`] is the only recovery signal.
//! - [`RECONNECTED_PAYLOAD`] is sent once per subscribed channel, so a subscriber of several
//!   channels on one pool receives it several times.
//! - It is also sent when the first connect fails and a later attempt succeeds, even though
//!   no connection was ever established before.
//! - The `dropped` counters are removed only by [`NotifyHub::unlisten_all`]; the host must
//!   call it when a module unloads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::{DbError, DbRegistry};

/// `(pool, channel, payload)`.
pub type Notification = (String, String, String);

/// Payload of the synthetic notification sent after a listener reconnect.
pub const RECONNECTED_PAYLOAD: &str = "__reconnected__";

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

struct Subscriber {
    tx: mpsc::Sender<Notification>,
}

#[derive(Default)]
struct Shared {
    /// pool -> channel -> subscriber id -> subscriber.
    subs: BTreeMap<String, BTreeMap<String, BTreeMap<u64, Subscriber>>>,
    /// subscriber id -> notifications dropped because its inbox was full.
    dropped: BTreeMap<u64, u64>,
}

type SharedRef = Arc<Mutex<Shared>>;

fn lock(shared: &SharedRef) -> MutexGuard<'_, Shared> {
    // Never held across an await; recover if poisoned anyway.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

enum Command {
    Listen(String),
    Unlisten(String),
}

struct PoolTask {
    cmd: mpsc::UnboundedSender<Command>,
    handle: JoinHandle<()>,
}

struct HubInner {
    registry: DbRegistry,
    shared: SharedRef,
    tasks: Mutex<BTreeMap<String, PoolTask>>,
}

impl Drop for HubInner {
    fn drop(&mut self) {
        let tasks = self.tasks.get_mut().unwrap_or_else(|e| e.into_inner());
        for task in tasks.values() {
            task.handle.abort();
        }
    }
}

/// Routes PostgreSQL notifications to subscribers. Cheap to clone; listener tasks stop when
/// the last clone is dropped.
#[derive(Clone)]
pub struct NotifyHub {
    inner: Arc<HubInner>,
}

impl std::fmt::Debug for NotifyHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifyHub").finish_non_exhaustive()
    }
}

impl NotifyHub {
    /// A hub over the pools of `registry`. Listener tasks start on the first `listen` per pool.
    pub fn new(registry: DbRegistry) -> NotifyHub {
        NotifyHub {
            inner: Arc::new(HubInner {
                registry,
                shared: SharedRef::default(),
                tasks: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// Subscribes `subscriber_id` to `channel` on pool `pool_name`. Notifications arrive as
    /// `(pool, channel, payload)` on `subscriber`. Does not block; the LISTEN is issued by the
    /// pool's listener task shortly after. Must be called inside a tokio runtime.
    pub fn listen(
        &self,
        pool_name: &str,
        channel: &str,
        subscriber_id: u64,
        subscriber: mpsc::Sender<Notification>,
    ) -> Result<(), DbError> {
        let pool = self
            .inner
            .registry
            .get(pool_name)
            .ok_or_else(|| DbError::UnknownPool(pool_name.to_string()))?;
        // The command is sent while `shared` is still held (lock order: shared -> tasks), so
        // the listener sees Listen/Unlisten in the same order as the subscription changes.
        let mut shared = lock(&self.inner.shared);
        let subs = shared
            .subs
            .entry(pool_name.to_string())
            .or_default()
            .entry(channel.to_string())
            .or_default();
        let new_channel = subs.is_empty();
        subs.insert(subscriber_id, Subscriber { tx: subscriber });
        shared.dropped.entry(subscriber_id).or_insert(0);
        if new_channel {
            let mut tasks = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.entry(pool_name.to_string()).or_insert_with(|| {
                let (cmd, rx) = mpsc::unbounded_channel();
                let handle = tokio::spawn(run_listener(
                    pool_name.to_string(),
                    pool,
                    Arc::clone(&self.inner.shared),
                    rx,
                ));
                PoolTask { cmd, handle }
            });
            // The task only exits when the hub is dropped, so the send cannot fail here.
            let _ = task.cmd.send(Command::Listen(channel.to_string()));
        }
        drop(shared);
        tracing::debug!(
            target: "rustworld::db",
            pool = %pool_name,
            channel = %channel,
            subscriber = subscriber_id,
            "listen"
        );
        Ok(())
    }

    /// Removes every subscription of `subscriber_id`. Channels left without subscribers are
    /// UNLISTENed.
    pub fn unlisten_all(&self, subscriber_id: u64) {
        // Commands are sent while `shared` is still held (lock order: shared -> tasks); see
        // `listen`.
        let mut emptied = Vec::new();
        let mut shared = lock(&self.inner.shared);
        shared.dropped.remove(&subscriber_id);
        for (pool, channels) in shared.subs.iter_mut() {
            channels.retain(|channel, subs| {
                if subs.remove(&subscriber_id).is_some() && subs.is_empty() {
                    emptied.push((pool.clone(), channel.clone()));
                    false
                } else {
                    !subs.is_empty()
                }
            });
        }
        shared.subs.retain(|_, channels| !channels.is_empty());
        let tasks = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
        for (pool, channel) in emptied {
            if let Some(task) = tasks.get(&pool) {
                let _ = task.cmd.send(Command::Unlisten(channel));
            }
        }
        drop(tasks);
        drop(shared);
    }

    /// Restarts the listener of pool `pool_name` on the registry's current pool of that name, after
    /// [`DbRegistry::set`] replaced it: the old listener stops, and if any channel of the pool still has subscribers a
    /// new listener LISTENs on them (notifications sent in between are lost). Without subscribers the next
    /// [`Self::listen`] starts it. Must be called inside a tokio runtime.
    pub fn reset_pool(&self, pool_name: &str) {
        // Lock order: shared -> tasks, as in `listen`.
        let shared = lock(&self.inner.shared);
        let mut tasks = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = tasks.remove(pool_name) {
            task.handle.abort();
        }
        let channels: Vec<String> = shared
            .subs
            .get(pool_name)
            .map(|c| c.keys().cloned().collect())
            .unwrap_or_default();
        if channels.is_empty() {
            return;
        }
        let Some(pool) = self.inner.registry.get(pool_name) else {
            return;
        };
        let (cmd, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(run_listener(
            pool_name.to_string(),
            pool,
            Arc::clone(&self.inner.shared),
            rx,
        ));
        for channel in channels {
            let _ = cmd.send(Command::Listen(channel));
        }
        tasks.insert(pool_name.to_string(), PoolTask { cmd, handle });
        drop(tasks);
        drop(shared);
    }

    /// Notifications dropped for `subscriber_id` because its inbox was full.
    pub fn dropped(&self, subscriber_id: u64) -> u64 {
        lock(&self.inner.shared)
            .dropped
            .get(&subscriber_id)
            .copied()
            .unwrap_or(0)
    }
}

/// Sends `(pool, channel, payload)` to every subscriber of `channel` without blocking.
fn deliver(shared: &SharedRef, pool: &str, channel: &str, payload: &str) {
    let mut guard = lock(shared);
    let shared = &mut *guard;
    let Some(subs) = shared.subs.get_mut(pool).and_then(|c| c.get_mut(channel)) else {
        return;
    };
    let mut closed = Vec::new();
    for (id, sub) in subs.iter() {
        let n = (pool.to_string(), channel.to_string(), payload.to_string());
        match sub.tx.try_send(n) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                let dropped = shared.dropped.entry(*id).or_insert(0);
                *dropped += 1;
                tracing::warn!(
                    target: "rustworld::db",
                    pool = %pool,
                    channel = %channel,
                    subscriber = *id,
                    dropped = *dropped,
                    "subscriber inbox full; notification dropped"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => closed.push(*id),
        }
    }
    for id in closed {
        tracing::debug!(
            target: "rustworld::db",
            pool = %pool,
            channel = %channel,
            subscriber = id,
            "subscriber gone; removing"
        );
        subs.remove(&id);
    }
    // An emptied channel stays LISTENed until unlisten_all; harmless and rare.
}

fn apply(channels: &mut BTreeSet<String>, cmd: &Command) -> bool {
    match cmd {
        Command::Listen(c) => channels.insert(c.clone()),
        Command::Unlisten(c) => channels.remove(c),
    }
}

/// Connects a listener and LISTENs on `channels`, bounded by the pool's connect timeout.
/// A timeout is a failed attempt like any other.
async fn connect(pool: &PgPool, channels: &BTreeSet<String>) -> Result<PgListener, String> {
    let timeout = pool.options().get_acquire_timeout();
    match tokio::time::timeout(timeout, connect_unbounded(pool, channels)).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(format!(
            "notification listener connect timed out after {} s",
            timeout.as_secs()
        )),
    }
}

async fn connect_unbounded(
    pool: &PgPool,
    channels: &BTreeSet<String>,
) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    // Reconnects are ours (with backoff), not sqlx's.
    listener.eager_reconnect(false);
    if !channels.is_empty() {
        listener
            .listen_all(channels.iter().map(String::as_str))
            .await?;
    }
    Ok(listener)
}

enum Event {
    Command(Option<Command>),
    Received(Result<Option<sqlx::postgres::PgNotification>, sqlx::Error>),
}

/// The listener task of one pool.
async fn run_listener(
    pool_name: String,
    pool: PgPool,
    shared: SharedRef,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
) {
    let mut channels = BTreeSet::new();
    let mut listener: Option<PgListener> = None;
    let mut backoff = INITIAL_BACKOFF;
    // Delay before the next connect attempt; `None` connects immediately.
    let mut delay: Option<Duration> = None;
    // Whether a connection was lost or failed, making the next success a reconnect.
    let mut reconnecting = false;

    loop {
        let Some(l) = listener.as_mut() else {
            if let Some(d) = delay {
                let sleep = tokio::time::sleep(d);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        () = &mut sleep => break,
                        cmd = cmd_rx.recv() => match cmd {
                            Some(cmd) => {
                                apply(&mut channels, &cmd);
                            }
                            None => return,
                        },
                    }
                }
            }
            // Pick up commands queued while sleeping or before the first connect.
            while let Ok(cmd) = cmd_rx.try_recv() {
                apply(&mut channels, &cmd);
            }
            match connect(&pool, &channels).await {
                Ok(l) => {
                    tracing::info!(
                        target: "rustworld::db",
                        pool = %pool_name,
                        channels = channels.len(),
                        "notification listener connected"
                    );
                    listener = Some(l);
                    backoff = INITIAL_BACKOFF;
                    delay = None;
                    if reconnecting {
                        reconnecting = false;
                        for channel in &channels {
                            deliver(&shared, &pool_name, channel, RECONNECTED_PAYLOAD);
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(
                        target: "rustworld::db",
                        pool = %pool_name,
                        error = %e,
                        retry_secs = backoff.as_secs(),
                        "notification listener connect failed"
                    );
                    delay = Some(backoff);
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    reconnecting = true;
                }
            }
            continue;
        };

        let event = tokio::select! {
            cmd = cmd_rx.recv() => Event::Command(cmd),
            res = l.try_recv() => Event::Received(res),
        };

        let lost: Option<String> = match event {
            Event::Command(None) => return,
            Event::Command(Some(cmd)) => {
                if apply(&mut channels, &cmd) {
                    let res = match &cmd {
                        Command::Listen(c) => l.listen(c).await,
                        Command::Unlisten(c) => l.unlisten(c).await,
                    };
                    res.err().map(|e| e.to_string())
                } else {
                    None
                }
            }
            Event::Received(Ok(Some(n))) => {
                deliver(&shared, &pool_name, n.channel(), n.payload());
                None
            }
            Event::Received(Ok(None)) => Some("connection lost".to_string()),
            Event::Received(Err(sqlx::Error::PoolClosed)) => {
                tracing::info!(
                    target: "rustworld::db",
                    pool = %pool_name,
                    "pool closed; notification listener stopping"
                );
                return;
            }
            Event::Received(Err(e)) => Some(e.to_string()),
        };

        if let Some(reason) = lost {
            tracing::error!(
                target: "rustworld::db",
                pool = %pool_name,
                error = %reason,
                retry_secs = backoff.as_secs(),
                "notification listener disconnected; reconnecting"
            );
            listener = None;
            delay = Some(backoff);
            backoff = (backoff * 2).min(MAX_BACKOFF);
            reconnecting = true;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn connect_times_out_against_a_silent_server() {
        // Accepts TCP connections and never answers the startup handshake.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let accept = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = server.accept().await {
                held.push(sock);
            }
        });
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(500))
            .connect_lazy(&format!("postgres://rw:rw@127.0.0.1:{port}/rw"))
            .unwrap();
        let channels = BTreeSet::from(["chan".to_string()]);
        let result = tokio::time::timeout(Duration::from_secs(5), connect(&pool, &channels))
            .await
            .expect("connect was not bounded by the pool's timeout");
        assert!(result.is_err());
        accept.abort();
    }
}
