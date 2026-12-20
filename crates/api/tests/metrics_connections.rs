//! The metrics listener's connection bounds: a cap on open connections, an idle timeout (HTTP/1.1 and cleartext
//! HTTP/2), and a shutdown that also reaches connections still waiting for their first bytes.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustworld_api::MetricsServer;
use rustworld_api::metrics::{MetricsLimits, Render};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const REQUEST: &[u8] = b"GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n";

fn render() -> Render {
    Arc::new(|| Box::pin(async { "# TYPE x gauge\nx 1\n# EOF\n".to_owned() }))
}

struct Running {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

fn start(limits: MetricsLimits) -> Running {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let task = MetricsServer::new(None, render())
        .with_limits(limits)
        .serve_listener(listener, async move {
            let _ = stopped.await;
        })
        .unwrap();
    Running { addr, stop, task }
}

/// Everything the server sends until it closes the connection; panics if it is still open after `within`.
async fn until_closed(conn: &mut TcpStream, within: Duration) -> Vec<u8> {
    let mut out = Vec::new();
    tokio::time::timeout(within, conn.read_to_end(&mut out))
        .await
        .expect("the server closes the connection")
        .ok();
    out
}

#[tokio::test]
async fn connections_past_the_cap_are_closed_at_once() {
    let server = start(MetricsLimits {
        max_connections: 2,
        ..MetricsLimits::default()
    });
    let first = TcpStream::connect(server.addr).await.unwrap();
    let _second = TcpStream::connect(server.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = TcpStream::connect(server.addr).await.unwrap();
    let got = until_closed(&mut third, Duration::from_secs(2)).await;
    assert!(got.is_empty());
    // A closed connection frees its place.
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut fourth = TcpStream::connect(server.addr).await.unwrap();
    fourth.write_all(REQUEST).await.unwrap();
    let mut head = [0u8; 15];
    fourth.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200 OK");
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn one_address_gets_only_its_share_of_the_connections() {
    let server = start(MetricsLimits {
        max_connections_per_ip: 2,
        ..MetricsLimits::default()
    });
    let first = TcpStream::connect(server.addr).await.unwrap();
    let _second = TcpStream::connect(server.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = TcpStream::connect(server.addr).await.unwrap();
    assert!(
        until_closed(&mut third, Duration::from_secs(2))
            .await
            .is_empty()
    );
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut fourth = TcpStream::connect(server.addr).await.unwrap();
    fourth.write_all(REQUEST).await.unwrap();
    let mut head = [0u8; 15];
    fourth.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200 OK");
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_connection_without_a_first_request_is_closed_before_the_idle_timeout() {
    let server = start(MetricsLimits {
        first_request_timeout: Duration::from_millis(200),
        idle_timeout: Duration::from_secs(30),
        header_read_timeout: Duration::from_secs(30),
        ..MetricsLimits::default()
    });
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    assert!(
        until_closed(&mut conn, Duration::from_secs(3))
            .await
            .is_empty()
    );
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_connection_that_sends_nothing_is_closed_when_idle() {
    let server = start(MetricsLimits {
        idle_timeout: Duration::from_millis(200),
        header_read_timeout: Duration::from_secs(30),
        ..MetricsLimits::default()
    });
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    assert!(
        until_closed(&mut conn, Duration::from_secs(3))
            .await
            .is_empty()
    );
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_idle_keep_alive_connection_is_closed() {
    let server = start(MetricsLimits {
        idle_timeout: Duration::from_millis(300),
        header_read_timeout: Duration::from_secs(30),
        ..MetricsLimits::default()
    });
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    conn.write_all(REQUEST).await.unwrap();
    let got = until_closed(&mut conn, Duration::from_secs(3)).await;
    let got = String::from_utf8_lossy(&got);
    assert!(got.starts_with("HTTP/1.1 200 OK"), "{got}");
    assert!(got.contains("x 1"), "{got}");
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

/// Reads HTTP/2 frames until the server closes the connection, acknowledging its PINGs as a client does; returns
/// the frame types seen. Panics if the connection is still open after `within`.
async fn h2_frames_until_closed(conn: &mut TcpStream, within: Duration) -> Vec<u8> {
    const PING: u8 = 0x6;
    let read = async {
        let mut types = Vec::new();
        loop {
            let mut head = [0u8; 9];
            if conn.read_exact(&mut head).await.is_err() {
                return types;
            }
            let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
            let mut payload = vec![0u8; len];
            if conn.read_exact(&mut payload).await.is_err() {
                return types;
            }
            types.push(head[3]);
            if head[3] == PING && head[4] & 0x1 == 0 {
                let mut ack = vec![0, 0, 8, PING, 0x1, 0, 0, 0, 0];
                ack.extend_from_slice(&payload);
                let _ = conn.write_all(&ack).await;
            }
        }
    };
    tokio::time::timeout(within, read)
        .await
        .expect("the server closes the connection")
}

#[tokio::test]
async fn an_idle_cleartext_http2_connection_gets_a_goaway_and_is_closed() {
    const GOAWAY: u8 = 0x7;
    let server = start(MetricsLimits {
        idle_timeout: Duration::from_millis(300),
        ..MetricsLimits::default()
    });
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    // The HTTP/2 preface with prior knowledge, then an empty SETTINGS frame; no request.
    conn.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        .await
        .unwrap();
    conn.write_all(&[0, 0, 0, 0x4, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let types = h2_frames_until_closed(&mut conn, Duration::from_secs(3)).await;
    assert!(types.contains(&GOAWAY), "frames {types:?}");
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

/// A peer that gives no flow-control credit holds a response body unsent: that is no activity, so the connection
/// still idles out (a GOAWAY, then dropped after the 5 s grace) rather than being held forever.
#[tokio::test]
async fn an_http2_peer_that_never_takes_the_response_body_is_closed() {
    let server = start(MetricsLimits {
        idle_timeout: Duration::from_millis(300),
        ..MetricsLimits::default()
    });
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    conn.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        .await
        .unwrap();
    // SETTINGS: INITIAL_WINDOW_SIZE (0x4) = 0.
    conn.write_all(&[0, 0, 6, 0x4, 0, 0, 0, 0, 0, 0, 0x4, 0, 0, 0, 0])
        .await
        .unwrap();
    // HEADERS on stream 1, END_STREAM | END_HEADERS: GET http://x/metrics (HPACK: :method GET, :scheme http,
    // :path /metrics and :authority x as literals with indexed names).
    let mut block = vec![0x82, 0x86, 0x44, 8];
    block.extend_from_slice(b"/metrics");
    block.extend_from_slice(&[0x41, 1, b'x']);
    let len = u8::try_from(block.len()).unwrap();
    conn.write_all(&[0, 0, len, 0x1, 0x5, 0, 0, 0, 1])
        .await
        .unwrap();
    conn.write_all(&block).await.unwrap();
    let types = h2_frames_until_closed(&mut conn, Duration::from_secs(8)).await;
    // The response's HEADERS went out, its DATA could not.
    assert!(types.contains(&0x1), "frames {types:?}");
    assert!(!types.contains(&0x0), "frames {types:?}");
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn shutdown_closes_a_connection_waiting_for_its_first_bytes_at_once() {
    let server = start(MetricsLimits::default());
    let mut conn = TcpStream::connect(server.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.stop.send(()).unwrap();
    // Well before the 5 s grace: the connection had no request, so it is closed at once, and the server ends.
    assert!(
        until_closed(&mut conn, Duration::from_secs(2))
            .await
            .is_empty()
    );
    tokio::time::timeout(Duration::from_secs(2), server.task)
        .await
        .expect("the server ends once its connections have")
        .unwrap()
        .unwrap();
}
