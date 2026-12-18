//! The core and the ircu3 member together across a hot upgrade, in one process, against the in-process mesh of
//! `support.rs`: a module with a pseudo-user and a pending timer, frozen and then either rolled back in place (the old
//! process's path) or restored into a second core and member (the new process's path). The pseudo-user never quits,
//! the module keeps its state and its timer, and it goes on answering.
#![allow(clippy::unwrap_used)]

mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::service::Scope as IrcScope;
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Registry, Scope,
    Subscription, handover,
};
use rustworld_mesh::SessionId;
use rustworld_mesh_ircu3::{FrozenMember, Ircu3Mesh, Ircu3Status, StartOptions};
use support::*;

/// What the module saw, by tag.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Ready(Option<SessionId>),
    Ping(u64),
    Timer,
}

static SEEN: LazyLock<Mutex<BTreeMap<String, Vec<Seen>>>> = LazyLock::new(Default::default);

fn record(tag: &str, s: Seen) {
    SEEN.lock()
        .unwrap()
        .entry(tag.to_owned())
        .or_default()
        .push(s);
}

fn seen(tag: &str) -> Vec<Seen> {
    SEEN.lock().unwrap().get(tag).cloned().unwrap_or_default()
}

/// A pseudo-user `Svc` on `#svc` that counts the `ping`s it gets and sets a 2 s timer on the first.
struct Svc {
    tag: String,
    pings: u64,
}

fn svc(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Svc {
        tag: raw
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
        pings: 0,
    }))
}

impl Module for Svc {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::Pseudo {
                nick: "Svc".into(),
                ident: "svc".into(),
                host: "services.testnet".into(),
                realname: "Svc".into(),
                umodes: "+i".into(),
                channels: vec!["#svc".into()],
                join: Default::default(),
            },
            subscription: Subscription::all(),
            scopes: [Scope::Pseudo].into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            match &d.event {
                NetEvent::Ready => record(&self.tag, Seen::Ready(ctx.my_pseudo())),
                NetEvent::Message(m) if m.text == "ping" => {
                    self.pings += 1;
                    record(&self.tag, Seen::Ping(self.pings));
                    if self.pings == 1 {
                        ctx.set_timer(Duration::from_secs(2))?;
                    }
                }
                NetEvent::Timer { .. } => record(&self.tag, Seen::Timer),
                _ => {}
            }
            Ok(())
        })
    }

    fn save_state(&self) -> Option<(u32, Vec<u8>)> {
        Some((1, self.pings.to_le_bytes().to_vec()))
    }

    fn restore_state(&mut self, _version: u32, bytes: &[u8]) -> Result<(), ModuleError> {
        let raw: [u8; 8] = bytes
            .try_into()
            .map_err(|_| ModuleError::State("bad length".into()))?;
        self.pings = u64::from_le_bytes(raw);
        Ok(())
    }
}

fn registry() -> Registry {
    let mut r = Registry::new();
    r.register("svc", svc);
    r
}

/// `rustworld.toml` for member x with the `svc` module tagged `tag`, next to the network config.
fn write_config(tag: &str) -> (PathBuf, LoadedConfig) {
    let dir = temp_dir();
    std::fs::write(dir.join("svc.toml"), format!("tag = \"{tag}\"\n")).unwrap();
    let path = dir.join("rustworld.toml");
    let admin_key = member_config().network_admin_key.unwrap();
    std::fs::write(
        &path,
        format!(
            "[member]\nname = \"{X}\"\nid = {X_ID}\ncert = \"x.crt\"\nkey = \"x.key\"\nnetwork_config = \"network.toml\"\n\
             network_admin_key = \"{admin_key}\"\n\
             [[module]]\ninstance = \"svc\"\nkind = \"svc\"\nconfig = \"svc.toml\"\n"
        ),
    )
    .unwrap();
    let loaded = config::load(&path).unwrap();
    (path, loaded)
}

fn options(mesh: &Mesh) -> StartOptions {
    StartOptions {
        module_scopes: ["pseudo".to_string()].into(),
        connector: Some(mesh.connector()),
        ..StartOptions::default()
    }
}

fn services(path: &std::path::Path) -> Services {
    Services {
        config_path: Some(path.to_path_buf()),
        ..Services::default()
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

fn readies(tag: &str) -> Vec<Option<SessionId>> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Ready(p) => Some(p),
            _ => None,
        })
        .collect()
}

fn pings(tag: &str) -> Vec<u64> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Ping(n) => Some(n),
            _ => None,
        })
        .collect()
}

/// A running core with the `svc` module on the ircu3 member, its pseudo-user on `#svc` with alice (a client on h2),
/// one `ping` counted and the module's timer pending.
struct Running {
    mesh: Mesh,
    path: PathBuf,
    core: CoreHandle,
    status: Ircu3Status,
    tag: String,
    session: SessionId,
    alice: ircu3_irc::server::ConnId,
}

async fn running(tag: &str) -> Running {
    let mesh = Mesh::start().await;
    let (path, loaded) = write_config(tag);
    let (handle, status) =
        Ircu3Mesh::start_with(&loaded.core.member, path.parent().unwrap(), options(&mesh)).unwrap();
    let core = Core::start(loaded, handle, registry(), services(&path));
    mesh.sign(grant(&[IrcScope::Pseudo])).await;
    until("Ready with a pseudo-user", || {
        readies(tag).iter().any(Option::is_some)
    })
    .await;
    let session = readies(tag).into_iter().flatten().next().unwrap();
    wait_until(&mesh.h2, "Svc on #svc", move |h: &mut TestHub| {
        h.server
            .state()
            .channels
            .get("#svc")
            .is_some_and(|c| c.members.contains_key(&session))
    })
    .await;
    let (alice, _) = client(&mesh.h2, 1, "alice").await;
    say(&mesh.h2, alice, "JOIN #svc").await;
    wait_line(&mesh.h2, alice, "JOIN #svc").await;
    say(&mesh.h2, alice, "PRIVMSG Svc :ping").await;
    until("ping 1", || pings(tag) == [1]).await;
    Running {
        mesh,
        path,
        core,
        status,
        tag: tag.to_owned(),
        session,
        alice,
    }
}

/// alice saw no QUIT, and Svc is still on h2 under its session.
async fn svc_stayed(r: &Running) {
    let conn = r.alice;
    let lines = ask(&r.mesh.h2, move |h: &mut TestHub, _| h.lines(conn)).await;
    assert!(
        !lines.iter().any(|l| l.contains("QUIT")),
        "alice saw a QUIT: {lines:#?}"
    );
    let session = r.session;
    let nick = ask(&r.mesh.h2, move |h: &mut TestHub, _| {
        h.server.state().users.get(&session).map(|u| u.nick.clone())
    })
    .await;
    assert_eq!(nick.as_deref(), Some("Svc"));
}

/// The rest of the test after the handover: a second Ready with the same session, the timer, another ping counted on
/// top of the first, and no QUIT.
async fn carries_on(r: &Running) {
    let tag = r.tag.clone();
    until("Ready again", || readies(&tag).len() >= 2).await;
    assert!(
        readies(&tag).iter().all(|p| *p == Some(r.session)),
        "{:?}",
        readies(&tag)
    );
    until("the timer", || seen(&tag).contains(&Seen::Timer)).await;
    say(&r.mesh.h2, r.alice, "PRIVMSG Svc :ping").await;
    until("ping 2", || pings(&tag).ends_with(&[2])).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    svc_stayed(r).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rolled_back_upgrade_leaves_the_module_and_its_pseudo_user_running() {
    let r = running("rollback").await;
    // The old process's freeze, then its rollback.
    let _blob = r.core.freeze().await.unwrap();
    let frozen = r.status.freeze().await.unwrap();
    r.status.resume(frozen).await.unwrap();
    r.core.thaw().await.unwrap();
    carries_on(&r).await;
    r.mesh.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_and_member_restored_elsewhere_carry_the_module_and_its_pseudo_user() {
    let r = running("restored").await;
    // The old process: freeze both, as bytes; then it ends without a word to the network.
    let blob = handover::encode(&r.core.freeze().await.unwrap()).unwrap();
    let member = r.status.freeze().await.unwrap().to_bytes().unwrap();
    r.core.shutdown_frozen().await.unwrap();

    // The new process: prepare, restore, start the member and a core from the blob.
    let loaded = config::load(&r.path).unwrap();
    let restored = Ircu3Mesh::prepare(
        &loaded.core.member,
        r.path.parent().unwrap(),
        options(&r.mesh),
    )
    .unwrap()
    .restore(FrozenMember::from_bytes(&member).unwrap())
    .unwrap();
    let (handle, _status) = restored.start();
    let core = Core::start_restored(
        loaded,
        handle,
        registry(),
        services(&r.path),
        handover::decode(&blob).unwrap(),
    );
    carries_on(&r).await;
    core.shutdown("test done").await.unwrap();
    r.mesh.stop();
}
