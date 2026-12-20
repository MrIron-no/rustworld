//! The connection loop shared by the metrics listener and the API's TLS listener.
//!
//! It accepts up to [`ServeLimits::max_connections`] connections at once, and up to
//! [`ServeLimits::max_connections_per_ip`] from one address (one more is closed at once). A TLS handshake must end
//! within [`ServeLimits::handshake_timeout`]. Each connection speaks HTTP/1.1 or HTTP/2 (chosen by what the client
//! sends; at most [`MAX_H2_STREAMS`] streams at once) and is closed once it makes no progress:
//!
//! - progress is a request starting or ending, and every frame of a response body the peer takes. A peer that takes
//!   nothing (an HTTP/2 peer that gives no flow-control credit, an HTTP/1 peer that does not read) makes none, even
//!   with a request still open;
//! - a connection without progress for [`ServeLimits::idle_timeout`], or without a first request for
//!   [`ServeLimits::first_request_timeout`], is asked to close (HTTP/2: a GOAWAY), unless a handler is still working
//!   on a request (the metrics scrape has a timeout of its own); one still open after [`ServeLimits::grace`] is
//!   dropped.
//!
//! Shutdown is a [`Latch`]: once fired it stays fired, so a second signal changes nothing (unlike axum_server's
//! handle, where a later call replaces the grace of the first), and every connection sees it, whenever it looks. The
//! listener then stops accepting, and connections get [`ServeLimits::grace`] to finish; any left are dropped.
//! Aborting the returned task stops everything at once.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::response::Response;
use hyper::body::{Frame, Incoming, SizeHint};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use tokio::time::Instant;
use tower::ServiceExt;

/// HTTP/2 streams one connection may have open at once.
pub(crate) const MAX_H2_STREAMS: u32 = 32;

/// How often at most a resource error of `accept` (out of descriptors, buffers) is logged at WARN.
const ACCEPT_WARN_EVERY: Duration = Duration::from_secs(60);

/// The bounds a listener puts on its connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServeLimits {
    /// Connections open at once; one more is closed as soon as it is accepted.
    pub max_connections: usize,
    /// Connections open at once from one address; one more is closed as soon as it is accepted.
    pub max_connections_per_ip: usize,
    /// How long a TLS handshake may take.
    pub handshake_timeout: Duration,
    /// How long a connection may go without its first request (at most `idle_timeout`).
    pub first_request_timeout: Duration,
    /// How long a connection may go without progress (see the module docs) before it is asked to close.
    pub idle_timeout: Duration,
    /// How long an HTTP/1 client may take to send its request headers (`None`: hyper's default).
    pub header_read_timeout: Option<Duration>,
    /// How long a connection asked to close, or every connection once shutdown fires, may still run.
    pub grace: Duration,
}

/// A shutdown signal that stays fired: [`Latch::fire`] may be called any number of times, and [`Latch::fired`]
/// completes at once for a waiter that comes after the first fire.
#[derive(Debug, Clone)]
pub(crate) struct Latch(Arc<watch::Sender<bool>>);

impl Latch {
    pub(crate) fn new() -> Latch {
        Latch(Arc::new(watch::Sender::new(false)))
    }

    /// Fires the latch; later calls are harmless.
    pub(crate) fn fire(&self) {
        self.0.send_replace(true);
    }

    /// Completes once the latch has fired (at once if it already has).
    pub(crate) async fn fired(&self) {
        let mut rx = self.0.subscribe();
        // The sender lives in `self`, so `wait_for` cannot fail while we hold it.
        let _ = rx.wait_for(|fired| *fired).await;
    }
}

/// Aborts a task when dropped.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a connection is doing: handlers at work, and a counter bumped on every bit of progress (a request starting,
/// a handler ending, a response body frame taken, a response body dropped), so a waiter sees any.
#[derive(Debug, Clone, Copy, Default)]
struct Activity {
    handling: usize,
    changes: u64,
}

type Tracker = Arc<watch::Sender<Activity>>;

fn bump(activity: &Tracker) {
    activity.send_modify(|a| a.changes += 1);
}

/// Counts a handler at work, from the request's start until the handler returns (or is dropped).
struct Handling(Tracker);

impl Handling {
    fn enter(activity: &Tracker) -> Handling {
        activity.send_modify(|a| {
            a.handling += 1;
            a.changes += 1;
        });
        Handling(Arc::clone(activity))
    }
}

impl Drop for Handling {
    fn drop(&mut self) {
        self.0.send_modify(|a| {
            a.handling = a.handling.saturating_sub(1);
            a.changes += 1;
        });
    }
}

/// A response body that counts every frame the connection takes from it, and its end, as progress.
struct Tracked {
    inner: Body,
    activity: Tracker,
}

impl http_body::Body for Tracked {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(Some(_)) = &polled {
            bump(&self.activity);
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        bump(&self.activity);
    }
}

/// The connections open per address.
#[derive(Debug, Default, Clone)]
struct PerIp(Arc<Mutex<BTreeMap<IpAddr, usize>>>);

/// One connection's place in [`PerIp`], given back on drop.
struct IpSlot(PerIp, IpAddr);

impl PerIp {
    /// A place for one more connection from `ip`, if it has fewer than `max` open.
    fn take(&self, ip: IpAddr, max: usize) -> Option<IpSlot> {
        let ip = ip.to_canonical();
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let n = open.entry(ip).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(IpSlot(self.clone(), ip))
    }
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut open = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = open.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

/// Whether an `accept` error concerns one connection only (it went away before it was accepted), so the next accept
/// may follow at once; any other (out of descriptors or buffers) wants a pause.
fn connection_error(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
    )
}

/// Logs resource errors of `accept` at WARN at most once per [`ACCEPT_WARN_EVERY`], with how many were not logged.
#[derive(Debug, Default)]
struct AcceptWarnings {
    last: Option<Instant>,
    unlogged: u64,
}

impl AcceptWarnings {
    fn note(&mut self, e: &io::Error) {
        let now = Instant::now();
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < ACCEPT_WARN_EVERY)
        {
            self.unlogged += 1;
            return;
        }
        self.last = Some(now);
        let unlogged = std::mem::take(&mut self.unlogged);
        tracing::warn!(target: "rustworld::api", error = %e, unlogged, "cannot accept connections; retrying");
    }
}

/// Serves `app` on `listener` within `limits` until `shutdown` completes, then for at most `limits.grace`. `accept`
/// turns an accepted TCP stream into the stream to speak HTTP on (a TLS handshake, or the stream itself). Must be
/// called within a tokio runtime.
pub(crate) fn spawn<A, Fut, Io>(
    listener: TcpListener,
    app: Router,
    accept: A,
    limits: ServeLimits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<io::Result<()>>
where
    A: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = io::Result<Io>> + Send + 'static,
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let latch = Latch::new();
    let trigger = latch.clone();
    let watcher = tokio::spawn(async move {
        shutdown.await;
        trigger.fire();
    });
    let watcher = AbortOnDrop(watcher.abort_handle());
    let mut builder = Builder::new(TokioExecutor::new());
    let mut http1 = builder.http1();
    http1.timer(TokioTimer::new());
    if let Some(t) = limits.header_read_timeout {
        http1.header_read_timeout(t);
    }
    builder
        .http2()
        .timer(TokioTimer::new())
        .max_concurrent_streams(MAX_H2_STREAMS);
    let builder = Arc::new(builder);
    let accept = Arc::new(accept);
    tokio::spawn(async move {
        // Dropped with this task, aborted or not: the watcher and every connection go with it.
        let _watcher = watcher;
        let permits = Arc::new(Semaphore::new(limits.max_connections));
        let per_ip = PerIp::default();
        let mut warnings = AcceptWarnings::default();
        let mut conns = JoinSet::new();
        loop {
            let (stream, peer) = tokio::select! {
                biased;
                () = latch.fired() => break,
                Some(_) = conns.join_next(), if !conns.is_empty() => continue,
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(e) if connection_error(e.kind()) => continue,
                    Err(e) => {
                        warnings.note(&e);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
            };
            let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                tracing::debug!(target: "rustworld::api", max = limits.max_connections, "connection limit reached; closing a new connection");
                continue;
            };
            let Some(slot) = per_ip.take(peer.ip(), limits.max_connections_per_ip) else {
                tracing::debug!(target: "rustworld::api", ip = %peer.ip(), max = limits.max_connections_per_ip, "connection limit of an address reached; closing a new connection");
                continue;
            };
            let (accept, builder, app, latch) = (
                Arc::clone(&accept),
                Arc::clone(&builder),
                app.clone(),
                latch.clone(),
            );
            conns.spawn(async move {
                let _held = (permit, slot);
                let handshake = tokio::time::timeout(limits.handshake_timeout, accept(stream));
                let io = tokio::select! {
                    () = latch.fired() => return,
                    io = handshake => match io {
                        Ok(Ok(io)) => io,
                        Ok(Err(_)) | Err(_) => return,
                    },
                };
                connection(io, &builder, app, &latch, limits).await;
            });
        }
        drop(listener);
        // Each connection bounds its own grace; this only collects them.
        while conns.join_next().await.is_some() {}
        Ok(())
    })
}

/// Serves one connection until it ends, makes no progress, or shutdown's grace runs out.
async fn connection<Io>(
    io: Io,
    builder: &Builder<TokioExecutor>,
    app: Router,
    latch: &Latch,
    limits: ServeLimits,
) where
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let activity: Tracker = Arc::new(watch::Sender::new(Activity::default()));
    let mut seen = activity.subscribe();
    let counted = Arc::clone(&activity);
    let service = tower::service_fn(move |req: Request<Incoming>| {
        let handling = Handling::enter(&counted);
        let activity = Arc::clone(&counted);
        let app = app.clone();
        async move {
            let resp: Response = app.oneshot(req.map(Body::new)).await?;
            drop(handling);
            Ok::<_, Infallible>(resp.map(|inner| Body::new(Tracked { inner, activity })))
        }
    });
    let conn = builder.serve_connection(TokioIo::new(io), TowerToHyperService::new(service));
    tokio::pin!(conn);

    // Serving: until the connection ends, shutdown fires, or it makes no progress for its timeout.
    let first = limits.first_request_timeout.min(limits.idle_timeout);
    let closing = loop {
        let now = *seen.borrow_and_update();
        let quiet = if now.changes == 0 {
            first
        } else {
            limits.idle_timeout
        };
        tokio::select! {
            biased;
            _ = conn.as_mut() => return,
            () = latch.fired() => break true,
            changed = seen.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(quiet), if now.handling == 0 => break false,
        }
    };
    if !closing {
        tracing::trace!(target: "rustworld::api", "closing a connection without progress");
    }
    // Closing: ask for a graceful close (HTTP/1: close once idle; HTTP/2: GOAWAY), and again on every bit of progress,
    // which is harmless and keeps the ask in force whatever state the connection was in, all within the grace.
    let deadline = tokio::time::sleep(limits.grace);
    tokio::pin!(deadline);
    loop {
        conn.as_mut().graceful_shutdown();
        tokio::select! {
            biased;
            _ = conn.as_mut() => return,
            () = &mut deadline => return,
            changed = seen.changed() => if changed.is_err() { return },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_latch_stays_fired_and_a_second_fire_is_harmless() {
        let latch = Latch::new();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), latch.fired())
                .await
                .is_err(),
            "an unfired latch must not complete"
        );
        latch.fire();
        latch.fire();
        // A waiter that comes after the fire completes at once.
        tokio::time::timeout(Duration::from_secs(1), latch.fired())
            .await
            .unwrap_or_else(|_| panic!("a late waiter must see the fired latch"));
        let clone = latch.clone();
        tokio::time::timeout(Duration::from_secs(1), clone.fired())
            .await
            .unwrap_or_else(|_| panic!("a clone shares the latch"));
    }

    #[test]
    fn only_errors_of_one_connection_skip_the_accept_pause() {
        for kind in [
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::Interrupted,
        ] {
            assert!(connection_error(kind), "{kind:?}");
        }
        // EMFILE and ENFILE come as `Other` or `Uncategorized`; ENOBUFS as `OutOfMemory` or `Other`.
        for kind in [io::ErrorKind::Other, io::ErrorKind::OutOfMemory] {
            assert!(!connection_error(kind), "{kind:?}");
        }
        assert!(
            !connection_error(io::Error::from_raw_os_error(24).kind()),
            "EMFILE"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn accept_resource_errors_are_warned_at_most_once_a_minute() {
        let mut w = AcceptWarnings::default();
        let e = io::Error::from_raw_os_error(24);
        w.note(&e);
        assert!(w.last.is_some());
        w.note(&e);
        w.note(&e);
        assert_eq!(w.unlogged, 2);
        tokio::time::advance(ACCEPT_WARN_EVERY).await;
        w.note(&e);
        assert_eq!(w.unlogged, 0);
    }

    #[test]
    fn an_address_gets_its_cap_and_a_slot_comes_back_on_drop() {
        let per_ip = PerIp::default();
        let a: IpAddr = "192.0.2.1".parse().unwrap_or_else(|_| unreachable!());
        let mapped: IpAddr = "::ffff:192.0.2.1"
            .parse()
            .unwrap_or_else(|_| unreachable!());
        let b: IpAddr = "192.0.2.2".parse().unwrap_or_else(|_| unreachable!());
        let first = per_ip.take(a, 2);
        let second = per_ip.take(mapped, 2);
        assert!(first.is_some() && second.is_some());
        assert!(
            per_ip.take(a, 2).is_none(),
            "the IPv4-mapped form counts as the same address"
        );
        assert!(per_ip.take(b, 2).is_some());
        drop(first);
        assert!(per_ip.take(a, 2).is_some());
    }

    #[tokio::test]
    async fn aborting_the_server_task_aborts_the_shutdown_watcher() {
        struct Flag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Flag(Arc::clone(&dropped));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let limits = ServeLimits {
            max_connections: 1,
            max_connections_per_ip: 1,
            handshake_timeout: Duration::from_secs(1),
            first_request_timeout: Duration::from_secs(1),
            idle_timeout: Duration::from_secs(1),
            header_read_timeout: None,
            grace: Duration::from_secs(1),
        };
        let task = spawn(
            listener,
            Router::new(),
            |s| std::future::ready(Ok(s)),
            limits,
            async move {
                let _flag = flag;
                std::future::pending::<()>().await;
            },
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
        task.abort();
        let _ = task.await;
        for _ in 0..100 {
            if dropped.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the watcher (and the shutdown future it holds) outlived the server task");
    }
}
