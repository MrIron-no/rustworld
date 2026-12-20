//! The connection loop shared by the metrics listener and the API's TLS listener.
//!
//! It accepts up to [`ServeLimits::max_connections`] connections at once (one more is closed at once), serves each
//! with HTTP/1.1 or HTTP/2 (chosen by what the client sends), and closes a connection that has had no request in
//! flight for [`ServeLimits::idle_timeout`] (HTTP/2 included, with a GOAWAY first).
//!
//! Shutdown is a [`Latch`]: once fired it stays fired, so a second signal changes nothing (unlike axum_server's
//! handle, where a later call replaces the grace of the first), and every connection sees it, whenever it looks. The
//! listener then stops accepting, and connections get [`ServeLimits::grace`] to finish; any left are dropped.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tower::{Service, ServiceExt};

/// The bounds a listener puts on its connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServeLimits {
    /// Connections open at once; one more is closed as soon as it is accepted.
    pub max_connections: usize,
    /// How long a connection may go without a request in flight before it is closed. Also bounds a TLS handshake.
    pub idle_timeout: Duration,
    /// How long an HTTP/1 client may take to send its request headers (`None`: hyper's default).
    pub header_read_timeout: Option<Duration>,
    /// How long connections may still run once shutdown fires.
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

/// What a connection is doing: requests in flight, and a counter bumped on every request start and end, so a waiter
/// sees any activity.
#[derive(Debug, Clone, Copy, Default)]
struct Activity {
    in_flight: usize,
    changes: u64,
}

/// Counts a request from its start until its response body is dropped.
struct InFlight(Arc<watch::Sender<Activity>>);

impl InFlight {
    fn enter(activity: &Arc<watch::Sender<Activity>>) -> InFlight {
        activity.send_modify(|a| {
            a.in_flight += 1;
            a.changes += 1;
        });
        InFlight(Arc::clone(activity))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.send_modify(|a| {
            a.in_flight = a.in_flight.saturating_sub(1);
            a.changes += 1;
        });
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
    let mut builder = Builder::new(TokioExecutor::new());
    let mut http1 = builder.http1();
    http1.timer(TokioTimer::new());
    if let Some(t) = limits.header_read_timeout {
        http1.header_read_timeout(t);
    }
    builder.http2().timer(TokioTimer::new());
    let builder = Arc::new(builder);
    let accept = Arc::new(accept);
    tokio::spawn(async move {
        let permits = Arc::new(Semaphore::new(limits.max_connections));
        let mut conns = JoinSet::new();
        loop {
            let stream = tokio::select! {
                biased;
                () = latch.fired() => break,
                Some(_) = conns.join_next(), if !conns.is_empty() => continue,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        // Out of descriptors and the like: wait a little rather than spin.
                        tracing::debug!(target: "rustworld::api", error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
            };
            let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                tracing::debug!(target: "rustworld::api", max = limits.max_connections, "connection limit reached; closing a new connection");
                drop(stream);
                continue;
            };
            let (accept, builder, app, latch) = (
                Arc::clone(&accept),
                Arc::clone(&builder),
                app.clone(),
                latch.clone(),
            );
            conns.spawn(async move {
                let _permit = permit;
                let handshake = tokio::time::timeout(limits.idle_timeout, accept(stream));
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
        watcher.abort();
        // Each connection bounds its own grace; this only collects them.
        while conns.join_next().await.is_some() {}
        Ok(())
    })
}

/// Serves one connection until it ends, idles out, or shutdown's grace runs out.
async fn connection<Io>(
    io: Io,
    builder: &Builder<TokioExecutor>,
    app: Router,
    latch: &Latch,
    limits: ServeLimits,
) where
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let activity = Arc::new(watch::Sender::new(Activity::default()));
    let mut seen = activity.subscribe();
    let counted = Arc::clone(&activity);
    let service = tower::service_fn(move |req: Request<Incoming>| {
        let guard = InFlight::enter(&counted);
        let app = app.clone();
        async move {
            let resp: Response = app.oneshot(req.map(Body::new)).await?;
            Ok::<_, Infallible>(resp.map(|body| {
                Body::new(body.map_frame(move |frame| {
                    let _ = &guard;
                    frame
                }))
            }))
        }
    });
    let conn = builder.serve_connection_with_upgrades(TokioIo::new(io), service_to_hyper(service));
    tokio::pin!(conn);

    // Serving: until the connection ends, shutdown fires, or it idles out.
    let closing = loop {
        let idle = seen.borrow_and_update().in_flight == 0;
        tokio::select! {
            biased;
            _ = conn.as_mut() => return,
            () = latch.fired() => break true,
            changed = seen.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(limits.idle_timeout), if idle => break false,
        }
    };
    if !closing {
        tracing::trace!(target: "rustworld::api", "closing an idle connection");
    }
    // Closing: ask for a graceful close (HTTP/1: close once idle; HTTP/2: GOAWAY), and again whenever a request
    // starts or ends, which is harmless and keeps the ask in force whatever state the connection was in, all within
    // the grace.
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

fn service_to_hyper<S>(service: S) -> TowerToHyperService<S>
where
    S: Service<Request<Incoming>> + Clone,
{
    TowerToHyperService::new(service)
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
}
