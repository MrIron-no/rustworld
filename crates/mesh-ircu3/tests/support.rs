//! An in-process ircu3 mesh for the adapter's tests, after `ircu3/crates/service/tests/echo.rs` (ircu3 exports
//! no test mesh, so `MemConnector`, `hub()`, `ask` and `wait_until` are copied from there).
//!
//! Hubs h1 and h2 (each an ircu3 `Server` under the ircu3 tokio runner) and the service member x (the adapter under
//! test) linked to h1, over in-memory links. The hubs are [`TestHub`]s: `ServerHost` plus the bytes sent to their
//! clients, so tests can open real IRC clients and read their lines.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ircu3_core::ids::{Incarnation, ServerId, SessionId, Time};
use ircu3_core::netconfig;
use ircu3_core::service::{Scope, ServiceGrant};
use ircu3_irc::config::ServerConfig;
use ircu3_irc::conn::PeerInfo;
use ircu3_irc::server::{ConnId, Server, ServerInput, ServerOutput, ServerTimer};
use ircu3_node::config::{LinkSpec, Member, NetworkConfig, NodeConfig, Role};
use ircu3_node::io::{Input, LinkId, Message, Output, RequestId};
use ircu3_service::runner::{BoxFuture, BoxStream, Clock};
use ircu3_service::{Action, Connector, Host, Runner, RunnerHandle};
use rustworld_core::config::{Backend, MemberConfig};
use rustworld_mesh::{MeshHandle, MeshUpdate};
use rustworld_mesh_ircu3::{Ircu3Mesh, Ircu3Status, StartOptions};

pub const SECRET: [u8; 32] = [7; 32];
/// The service member's name and id.
pub const X: &str = "x";
pub const X_ID: u32 = 9;
/// The service member's client-visible server name (`netconfig::client_server_name`).
pub const X_SERVER: &str = "x.testnet";

pub fn network() -> NetworkConfig {
    let member = |name: &str, id: u32, role: Role| Member {
        name: name.into(),
        id: ServerId(id),
        role,
        address: (role != Role::Service).then(|| format!("{name}:7000")),
        cert_sha256: vec![format!("{id:0>64}")],
        key_sha256: Vec::new(),
        votes: None,
        client_address: None,
    };
    let link = |a: &str, b: &str| LinkSpec {
        a: a.into(),
        b: b.into(),
    };
    NetworkConfig {
        name: "testnet".into(),
        casemapping: "rfc1459".into(),
        members: vec![
            member("h1", 1, Role::Hub),
            member("h2", 2, Role::Hub),
            member(X, X_ID, Role::Service),
        ],
        links: vec![link("h1", "h2"), link(X, "h1")],
    }
}

/// [`network`] as the `network.toml` the adapter reads.
pub const NETWORK_TOML: &str = r#"
[network]
name = "testnet"

[[member]]
name = "h1"
id = 1
role = "hub"
address = "h1:7000"
cert_sha256 = "0000000000000000000000000000000000000000000000000000000000000001"

[[member]]
name = "h2"
id = 2
role = "hub"
address = "h2:7000"
cert_sha256 = "0000000000000000000000000000000000000000000000000000000000000002"

[[member]]
name = "x"
id = 9
role = "service"
cert_sha256 = "0000000000000000000000000000000000000000000000000000000000000009"

[[link]]
a = "h1"
b = "h2"

[[link]]
a = "x"
b = "h1"
"#;

/// A hub's node config: the released rules (the node default), as on a real network. A service member needs no
/// unreleased rules.
pub fn node_config(name: &str, id: u32) -> NodeConfig {
    let mut c = NodeConfig::with_defaults(name, ServerId(id), network());
    c.admin_key = Some(netconfig::public_key(&SECRET));
    c
}

/// A hub: an ordinary member's `Server` under the runner, as ircu3's `ServerHost`, keeping what it sends its
/// clients and the mesh messages delivered to it.
pub struct TestHub {
    pub server: Server,
    pub dial: Vec<(Member, String)>,
    pub delivered: Vec<Message>,
    pub client_bytes: BTreeMap<ConnId, Vec<u8>>,
    pub closed: Vec<ConnId>,
    actions: Vec<Action>,
}

impl TestHub {
    pub fn handle(&mut self, now: Time, input: ServerInput) {
        let out = self.server.handle(now, input);
        self.absorb(out);
    }

    fn absorb(&mut self, out: Vec<ServerOutput>) {
        for o in out {
            let action = match o {
                ServerOutput::Node(Output::Deliver { message, .. }) => {
                    self.delivered.push(message);
                    continue;
                }
                ServerOutput::ClientSend { conn, data, .. } => {
                    self.client_bytes.entry(conn).or_default().extend(data);
                    continue;
                }
                ServerOutput::ClientClose { conn, .. } => {
                    self.closed.push(conn);
                    continue;
                }
                ServerOutput::Node(Output::Send { link, data }) => Action::Send { link, data },
                ServerOutput::Node(Output::Close { link, reason }) => {
                    Action::Close { link, reason }
                }
                ServerOutput::Node(Output::SetTimer { timer, at_mono_ns }) => Action::SetTimer {
                    timer: ServerTimer::Node(timer),
                    at_mono_ns,
                },
                ServerOutput::Node(Output::NetworkChanged { config }) => {
                    Action::NetworkChanged { network: config }
                }
                ServerOutput::SetSweep { at_mono_ns } => Action::SetTimer {
                    timer: ServerTimer::Sweep,
                    at_mono_ns,
                },
                _ => continue,
            };
            self.actions.push(action);
        }
    }

    /// The complete lines sent to `conn` so far.
    pub fn lines(&self, conn: ConnId) -> Vec<String> {
        let data = self.client_bytes.get(&conn).cloned().unwrap_or_default();
        String::from_utf8_lossy(&data)
            .split("\r\n")
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }
}

impl Host for TestHub {
    fn link_up(&mut self, now: Time, link: LinkId, peer: ServerId) {
        self.handle(now, ServerInput::Node(Input::LinkUp { link, peer }));
    }
    fn link_down(&mut self, now: Time, link: LinkId) {
        self.handle(now, ServerInput::Node(Input::LinkDown { link }));
    }
    fn bytes(&mut self, now: Time, link: LinkId, data: Vec<u8>) {
        self.handle(now, ServerInput::Node(Input::Bytes { link, data }));
    }
    fn timer(&mut self, now: Time, timer: ServerTimer) {
        let input = match timer {
            ServerTimer::Node(timer) => ServerInput::Node(Input::TimerFired { timer }),
            ServerTimer::Sweep => ServerInput::Sweep,
        };
        self.handle(now, input);
    }
    fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }
    fn dial_targets(&self) -> Vec<(Member, String)> {
        self.dial.clone()
    }
    fn shutdown(&mut self, now: Time) {
        self.handle(now, ServerInput::Node(Input::Shutdown));
    }
}

/// In-memory links: a dial hands the far end to the dialled hub's runner as an inbound link from `me`.
pub struct MemConnector {
    pub me: ServerId,
    pub hubs: BTreeMap<ServerId, RunnerHandle<TestHub>>,
}

impl Connector for MemConnector {
    fn connect(&self, peer: &Member, _address: &str) -> BoxFuture<io::Result<BoxStream>> {
        let hub = self.hubs.get(&peer.id).cloned();
        let me = self.me;
        Box::pin(async move {
            let hub = hub.ok_or_else(|| io::Error::other("no such hub"))?;
            let (a, b) = tokio::io::duplex(1 << 20);
            hub.incoming(me, Box::new(b));
            Ok(Box::new(a) as BoxStream)
        })
    }
}

pub fn hub(name: &str, id: u32, dial: Vec<(Member, String)>, now: Time) -> TestHub {
    let node = node_config(name, id);
    let mut cfg = ServerConfig::new(&format!("{name}.testnet"), "testnet");
    // WALLOPS to every `+w` client, not only operators, so a plain test client sees them.
    cfg.his.wallops = false;
    let (server, out) = Server::new(node, cfg, Incarnation(now.wall_ms + u64::from(id)), now);
    let mut h = TestHub {
        server,
        dial,
        delivered: Vec::new(),
        client_bytes: BTreeMap::new(),
        closed: Vec::new(),
        actions: Vec::new(),
    };
    h.absorb(out);
    h
}

/// Runs `f` on a runner's host and returns its result.
pub async fn ask<H: Send + 'static, T: Send + 'static>(
    handle: &RunnerHandle<H>,
    f: impl FnOnce(&mut H, Time) -> T + Send + 'static,
) -> T {
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.call(move |h, now| {
        let _ = tx.send(f(h, now));
    });
    rx.await.expect("runner alive")
}

pub async fn wait_until<H: Send + 'static>(
    handle: &RunnerHandle<H>,
    what: &str,
    f: impl Fn(&mut H) -> bool + Send + Sync + Clone + 'static,
) {
    for _ in 0..600 {
        let g = f.clone();
        if ask(handle, move |h, _| g(h)).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

/// The two hubs, running.
pub struct Mesh {
    pub clock: Clock,
    pub h1: RunnerHandle<TestHub>,
    pub h2: RunnerHandle<TestHub>,
}

impl Mesh {
    pub async fn start() -> Mesh {
        let clock = Clock::new();
        let now = clock.now();
        let h1_member = network().member_by_name("h1").expect("h1").clone();
        let h1 = Runner::with_clock(
            hub("h1", 1, Vec::new(), now),
            Arc::new(MemConnector {
                me: ServerId(1),
                hubs: BTreeMap::new(),
            }),
            clock,
        );
        let h1_handle = h1.handle();
        let h2 = Runner::with_clock(
            hub("h2", 2, vec![(h1_member, "h1:7000".into())], now),
            Arc::new(MemConnector {
                me: ServerId(2),
                hubs: BTreeMap::from([(ServerId(1), h1_handle.clone())]),
            }),
            clock,
        );
        let h2_handle = h2.handle();
        tokio::spawn(h1.run(|_, _, _| {}));
        tokio::spawn(h2.run(|_, _, _| {}));
        Mesh {
            clock,
            h1: h1_handle,
            h2: h2_handle,
        }
    }

    /// The connector the service member dials its hub with.
    pub fn connector(&self) -> Arc<dyn Connector> {
        Arc::new(MemConnector {
            me: ServerId(X_ID),
            hubs: BTreeMap::from([(ServerId(1), self.h1.clone())]),
        })
    }

    /// Waits until h1 can decide a config change (ready, linked to h2 and x), applies the signed config that makes x a
    /// service member with `grant`, and waits until h2 holds it. Waiting on readiness, not on a rules version: the
    /// node refuses a proposal while it is not ready or has no majority ("not ready", "no majority"), and the hub
    /// drops the refusal, so a premature proposal would only show up as x never becoming ready.
    pub async fn sign(&self, grant: ServiceGrant) {
        wait_until(
            &self.h1,
            "h1 ready and linked to h2 and x",
            |h: &mut TestHub| {
                let node = h.server.node();
                let peers = node.linked_peers();
                node.ready() && peers.contains(&ServerId(2)) && peers.contains(&ServerId(X_ID))
            },
        )
        .await;
        let mut c = network().to_net_config(1, netconfig::public_key(&SECRET));
        for m in &mut c.members {
            if m.role == netconfig::NetRole::Service {
                m.address = None;
            }
        }
        c.services = vec![grant];
        assert_eq!(c.check(), Ok(()));
        let signature = c.sign(&SECRET);
        ask(&self.h1, move |h: &mut TestHub, now| {
            h.handle(
                now,
                ServerInput::Node(Input::ProposeNetworkConfig {
                    request: RequestId(1),
                    config: c,
                    signature,
                    expect_head: None,
                }),
            );
        })
        .await;
        wait_until(
            &self.h2,
            "the signed config with x's grant on h2",
            |h: &mut TestHub| {
                h.server
                    .state()
                    .network
                    .as_ref()
                    .is_some_and(|n| n.services.iter().any(|g| g.member == X))
            },
        )
        .await;
    }

    pub fn stop(&self) {
        self.h1.stop();
        self.h2.stop();
    }
}

/// A grant for x with `scopes`, any nick and the user modes `oikw`.
pub fn grant(scopes: &[Scope]) -> ServiceGrant {
    ServiceGrant {
        nicks: vec!["*".into()],
        umodes: "oikw".into(),
        ..ServiceGrant::new(X, scopes)
    }
}

static UNIQUE: AtomicU64 = AtomicU64::new(0);

/// A fresh dir holding `network.toml`.
pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-mesh-ircu3-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("network.toml"), NETWORK_TOML).unwrap();
    dir
}

/// `[member]` for x (the cert and key are never read: the tests pass a connector).
pub fn member_config() -> MemberConfig {
    MemberConfig {
        name: X.into(),
        id: X_ID,
        cert: "x.crt".into(),
        key: "x.key".into(),
        network_config: Some("network.toml".into()),
        network_cache: None,
        seed: Vec::new(),
        allow_unreleased_rules: false,
        backend: Backend::Ircu3,
        network_admin_key: Some(
            netconfig::public_key(&SECRET)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        ),
        max_rules_version: None,
        channel_service: None,
        peer: Vec::new(),
    }
}

/// Starts the adapter for x on `mesh` with channel capacity `capacity`.
pub fn start_adapter(mesh: &Mesh, capacity: usize) -> (MeshHandle, Ircu3Status) {
    let dir = temp_dir();
    Ircu3Mesh::start_with(
        &member_config(),
        &dir,
        StartOptions {
            module_scopes: ["pseudo".to_string(), "jupe".to_string()].into(),
            connector: Some(mesh.connector()),
            capacity,
        },
    )
    .expect("adapter starts")
}

/// Every update received so far, collected by a task that drains the receiver.
#[derive(Clone, Default)]
pub struct Updates(pub Arc<Mutex<Vec<MeshUpdate>>>);

impl Updates {
    pub fn collect(mut rx: tokio::sync::mpsc::Receiver<MeshUpdate>) -> (Updates, Arc<Mutex<bool>>) {
        let u = Updates::default();
        let closed = Arc::new(Mutex::new(false));
        let (u2, c2) = (u.clone(), closed.clone());
        tokio::spawn(async move {
            while let Some(x) = rx.recv().await {
                u2.0.lock().unwrap().push(x);
            }
            *c2.lock().unwrap() = true;
        });
        (u, closed)
    }

    pub fn snapshot(&self) -> Vec<MeshUpdate> {
        self.0.lock().unwrap().clone()
    }

    /// Waits until an update satisfies `f`, returns it.
    pub async fn wait(&self, what: &str, f: impl Fn(&MeshUpdate) -> bool) -> MeshUpdate {
        for _ in 0..600 {
            if let Some(u) = self.0.lock().unwrap().iter().find(|u| f(u)) {
                return u.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}: {:#?}", self.kinds());
    }

    /// A short description of every update, for failure messages.
    pub fn kinds(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|u| match u {
                MeshUpdate::Live { hints, full, .. } => {
                    format!("Live({}{})", hints.len(), if *full { ", full" } else { "" })
                }
                MeshUpdate::Snapshot { .. } => "Snapshot".into(),
                other => format!("{other:?}").chars().take(160).collect(),
            })
            .collect()
    }
}

/// Opens and registers client `nick` on a hub as connection `id`; its session.
pub async fn client(hub: &RunnerHandle<TestHub>, id: u64, nick: &str) -> (ConnId, SessionId) {
    client_with_caps(hub, id, nick, &[]).await
}

/// [`client`] that requests the IRCv3 capabilities `caps` while registering (and waits for their `ACK`).
pub async fn client_with_caps(
    hub: &RunnerHandle<TestHub>,
    id: u64,
    nick: &str,
    caps: &[&str],
) -> (ConnId, SessionId) {
    let conn = ConnId(id);
    let nick2 = nick.to_string();
    let cap_req = if caps.is_empty() {
        String::new()
    } else {
        format!("CAP REQ :{}\r\n", caps.join(" "))
    };
    let cap_end = if caps.is_empty() { "" } else { "CAP END\r\n" };
    ask(hub, move |h: &mut TestHub, now| {
        h.handle(
            now,
            ServerInput::ClientOpen {
                conn,
                peer: PeerInfo {
                    ip: format!("192.0.2.{id}"),
                    tls: false,
                    cert_sha256: None,
                    ..PeerInfo::default()
                },
            },
        );
        h.handle(
            now,
            ServerInput::ClientBytes {
                conn,
                data: format!(
                    "{cap_req}NICK {nick2}\r\nUSER {nick2} 0 * :Real {nick2}\r\n{cap_end}"
                )
                .into_bytes(),
            },
        );
    })
    .await;
    wait_until(hub, "client welcome", move |h: &mut TestHub| {
        h.lines(conn).iter().any(|l| l.contains(" 001 "))
    })
    .await;
    let session = ask(hub, move |h: &mut TestHub, _| h.server.session_of(conn))
        .await
        .expect("registered");
    (conn, session)
}

/// Sends a raw line from client `conn`.
pub async fn say(hub: &RunnerHandle<TestHub>, conn: ConnId, line: &str) {
    let data = format!("{line}\r\n").into_bytes();
    ask(hub, move |h: &mut TestHub, now| {
        h.handle(now, ServerInput::ClientBytes { conn, data });
    })
    .await;
}

/// Waits until client `conn` received a line containing `needle`.
pub async fn wait_line(hub: &RunnerHandle<TestHub>, conn: ConnId, needle: &str) {
    let n = needle.to_string();
    let what = format!("a line with {needle:?}");
    let probe = n.clone();
    let res = tokio::time::timeout(Duration::from_secs(30), async {
        wait_until(hub, &what, move |h: &mut TestHub| {
            h.lines(conn).iter().any(|l| l.contains(&probe))
        })
        .await;
    })
    .await;
    if res.is_err() {
        let lines = ask(hub, move |h: &mut TestHub, _| h.lines(conn)).await;
        panic!("no line with {n:?}: {lines:#?}");
    }
}
