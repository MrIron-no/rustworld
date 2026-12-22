//! What a module gets from its manifest and its file's `[core]` table: scopes, core control, temporary nicks, the
//! inbox, its own database pool and its log channels; and that old `[[module]]` keys still apply.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, LogChannel, Manifest, Module, ModuleError, Presence, Registry, Scope,
    Subscription, TempError, TempPseudo,
};
use rustworld_db::{DbRegistry, NotifyHub};
use rustworld_log::LogHandle;
use rustworld_log::config::LogConfig;
use rustworld_mesh::fake::{FakeControl, FakeMesh, SESSION_BASE};
use rustworld_mesh::{Action, MsgKind, MsgTarget, ServerId, SessionId, Source};
use tokio::time::Instant;
use tracing::Level;

/// Each probe's `Ctx`, by tag, as its `init` sees it.
static CTXS: LazyLock<Mutex<BTreeMap<String, Ctx>>> = LazyLock::new(Default::default);
static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique(name: &str) -> String {
    format!(
        "{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

/// A probe whose manifest is read from its table: `scopes`, `control`, `temp_nicks`, `log_channel` (one channel for
/// every record of the instance) and `nick` (a pseudo-user in `#rw-log`; stealth without).
struct Probe {
    tag: String,
    manifest: Manifest,
}

fn strings(raw: &toml::Table, key: &str) -> Vec<String> {
    raw.get(key)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let presence = match raw.get("nick").and_then(|v| v.as_str()) {
        Some(nick) => Presence::Pseudo {
            nick: nick.into(),
            ident: "svc".into(),
            host: "services.test".into(),
            realname: "Probe".into(),
            umodes: "+ik".into(),
            channels: vec!["#rw-log".into()],
            join: Default::default(),
        },
        None => Presence::Stealth {
            names: vec![raw.get("tag").and_then(|v| v.as_str()).unwrap_or("").into()],
        },
    };
    let manifest = Manifest {
        presence,
        subscription: Subscription::all(),
        scopes: strings(raw, "scopes")
            .iter()
            .map(|s| s.parse().unwrap())
            .collect(),
        control: raw
            .get("control")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        temp_nicks: strings(raw, "temp_nicks"),
        log_channels: raw
            .get("log_channel")
            .and_then(|v| v.as_str())
            .map(LogChannel::all)
            .into_iter()
            .collect(),
        ..Manifest::default()
    };
    Ok(Box::new(Probe {
        tag: raw.get("tag").and_then(|v| v.as_str()).unwrap_or("").into(),
        manifest,
    }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            CTXS.lock().unwrap().insert(self.tag.clone(), ctx.clone());
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async { Ok(()) })
    }
}

fn registry() -> Registry {
    let mut r = Registry::new();
    r.register("probe", probe);
    r
}

/// Writes `rustworld.toml` (with `core_extra`) and `svc.toml` (the probe's `module` keys, tagged) for instance `svc`
/// with `entry_extra` in its `[[module]]` entry; returns the directory, the config path and the tag.
fn write(core_extra: &str, entry_extra: &str, module: &str) -> (PathBuf, PathBuf, String) {
    let dir = std::env::temp_dir().join(unique("rw-needs"));
    std::fs::create_dir_all(&dir).unwrap();
    let tag = unique("svc");
    std::fs::write(dir.join("svc.toml"), format!("tag = \"{tag}\"\n{module}")).unwrap();
    let path = dir.join("rustworld.toml");
    std::fs::write(
        &path,
        format!(
            "[member]\nname = \"rw.test\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n{core_extra}\n\
             [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\n{entry_extra}\n"
        ),
    )
    .unwrap();
    (dir, path, tag)
}

/// Starts a core from `path` on a fake mesh (linked) with `log` and an empty database registry.
fn start(path: &Path, log: Option<LogHandle>) -> (CoreHandle, FakeControl, DbRegistry) {
    let loaded = config::load(path).unwrap();
    let (mesh, fake) = FakeMesh::new("rw.test", ServerId(7));
    let db = DbRegistry::connect(&BTreeMap::new());
    let services = Services {
        log,
        db: Some(db.clone()),
        notify: Some(NotifyHub::new(db.clone())),
        config_path: Some(path.to_path_buf()),
        ..Services::default()
    };
    let core = Core::start(loaded, mesh, registry(), services);
    fake.link();
    (core, fake, db)
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn ctx_of(tag: &str) -> Ctx {
    until("init", || CTXS.lock().unwrap().contains_key(tag)).await;
    CTXS.lock().unwrap().get(tag).cloned().unwrap()
}

#[tokio::test]
async fn the_manifest_scopes_and_control_are_granted() {
    let (_, path, tag) = write(
        "",
        "",
        "scopes = [\"server.notice\", \"gline\"]\ncontrol = true\n",
    );
    let (_core, _fake, _) = start(&path, None);
    let ctx = ctx_of(&tag).await;
    assert_eq!(
        *ctx.granted(),
        [Scope::ServerNotice, Scope::Gline].into_iter().collect()
    );
    assert!(ctx.control().is_some());

    let (_, path, tag) = write("", "", "scopes = [\"server.notice\"]\n");
    let (_core, _fake, _) = start(&path, None);
    let ctx = ctx_of(&tag).await;
    assert!(ctx.control().is_none());
}

#[tokio::test]
async fn old_entry_keys_still_apply() {
    let (_, path, tag) = write(
        "",
        "scopes = [\"server.notice\"]\ncontrol = true\ninbox = 32\ntemp_nicks = [\"Old*\"]\n",
        "scopes = [\"server.notice\", \"gline\", \"pseudo\"]\n",
    );
    let (core, _fake, _) = start(&path, None);
    let ctx = ctx_of(&tag).await;
    // Old `scopes` still limits what the manifest declares; old `control = true` still grants it.
    assert_eq!(
        ctx.granted().iter().copied().collect::<Vec<_>>(),
        [Scope::ServerNotice]
    );
    assert!(ctx.control().is_some());
    assert_eq!(core.modules().await.unwrap()[0].inbox_cap, 32);
    // Each old key is warned about, naming where it lives now.
    let warnings = config::warnings(&config::load(&path).unwrap().core);
    for key in ["`scopes`", "`control`", "`inbox`", "`temp_nicks`"] {
        assert!(
            warnings.iter().any(|w| w.contains(key)),
            "{key}: {warnings:?}"
        );
    }
}

#[tokio::test]
async fn the_inbox_comes_from_the_module_file() {
    let (_, path, _) = write("", "inbox = 32", "[core]\ninbox = 48\n");
    let (core, _fake, _) = start(&path, None);
    // The module file wins over the old key.
    assert_eq!(core.modules().await.unwrap()[0].inbox_cap, 48);
    let (_, path, _) = write("", "", "");
    let (core, _fake, _) = start(&path, None);
    assert_eq!(
        core.modules().await.unwrap()[0].inbox_cap,
        config::DEFAULT_INBOX
    );
}

#[tokio::test]
async fn the_manifest_temp_nicks_are_allowed() {
    let lines = || {
        vec![(
            MsgTarget::Channel("#x".into()),
            MsgKind::Privmsg,
            "hi".to_owned(),
        )]
    };
    let spec = |nick: &str| TempPseudo {
        nick: nick.into(),
        ident: "a".into(),
        host: "h.test".into(),
        realname: "A".into(),
    };
    let (_, path, tag) = write("", "", "scopes = [\"pseudo\"]\ntemp_nicks = [\"A\"]\n");
    let (_core, _fake, _) = start(&path, None);
    let ctx = ctx_of(&tag).await;
    assert!(matches!(
        ctx.send_as_temp(spec("B"), lines(), "bye".into()),
        Err(TempError::NotAllowed(_))
    ));
    assert!(ctx.send_as_temp(spec("A"), lines(), "bye".into()).is_ok());
}

#[tokio::test]
async fn a_module_database_is_opened_under_its_instance_and_replaced_on_reload() {
    let module = |max: u32| {
        format!(
            "[core.database]\nurl = \"postgres://rw:rw@127.0.0.1:1/rw\"\nmax_connections = {max}\n"
        )
    };
    let (dir, path, tag) = write("", "", &module(3));
    let (core, _fake, db) = start(&path, None);
    let ctx = ctx_of(&tag).await;
    assert_eq!(ctx.database_name(), Some("svc"));
    assert_eq!(ctx.database().unwrap().options().get_max_connections(), 3);
    assert!(ctx.db("svc").is_some());
    let names: Vec<String> = db.status().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["svc"]);

    // A changed pool takes effect when the module is reloaded.
    let tag2 = unique("svc");
    std::fs::write(
        dir.join("svc.toml"),
        format!("tag = \"{tag2}\"\n{}", module(5)),
    )
    .unwrap();
    core.reload("svc").await.unwrap();
    let ctx = ctx_of(&tag2).await;
    assert_eq!(ctx.database().unwrap().options().get_max_connections(), 5);
    assert_eq!(db.get("svc").unwrap().options().get_max_connections(), 5);
}

#[tokio::test]
async fn a_shared_database_is_named_in_the_module_file() {
    let (_, path, tag) = write(
        "[database.shared]\nurl = \"postgres://rw:rw@127.0.0.1:1/rw\"\n",
        "",
        "[core]\ndatabase = \"shared\"\n",
    );
    let loaded = config::load(&path).unwrap();
    let (mesh, _fake) = FakeMesh::new("rw.test", ServerId(7));
    let db = DbRegistry::connect(&BTreeMap::from([(
        "shared".to_owned(),
        rustworld_db::DbConfig {
            url: "postgres://rw:rw@127.0.0.1:1/rw".into(),
            max_connections: 2,
            min_connections: 0,
            connect_timeout_secs: 1,
        },
    )]));
    let services = Services {
        db: Some(db),
        config_path: Some(path.clone()),
        ..Services::default()
    };
    let _core = Core::start(loaded, mesh, registry(), services);
    let ctx = ctx_of(&tag).await;
    assert_eq!(ctx.database_name(), Some("shared"));
    assert!(ctx.database().is_some());
    assert!(ctx.db("other").is_none());
}

#[derive(serde::Deserialize)]
struct Root {
    logging: LogConfig,
}

fn logger(src: &str) -> (tracing::Dispatch, LogHandle) {
    let cfg = toml::from_str::<Root>(&format!("[logging]\ndefault = \"info\"\n{src}"))
        .unwrap()
        .logging;
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    (tracing::Dispatch::new(sub), handle)
}

fn posted(fake: &FakeControl, session: SessionId, channel: &str) -> Vec<String> {
    fake.submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Message {
                source: Source::Pseudo(s),
                target: MsgTarget::Channel(c),
                kind: MsgKind::Privmsg,
                text,
            } if s == session && c == channel => Some(text),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_declared_log_channel_is_posted_by_the_pseudo_user_while_the_module_runs() {
    let (dispatch, log) = logger("");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let (_, path, tag) = write(
        "",
        "",
        "nick = \"Svc\"\nscopes = [\"pseudo\"]\nlog_channel = \"#rw-log\"\n[core.log]\nlevel = \"warn\"\n",
    );
    let (core, fake, _) = start(&path, Some(log.clone()));
    let ctx = ctx_of(&tag).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    assert_eq!(log.channels(), 1);

    ctx.log_event(Level::INFO, None, "below the channel level");
    ctx.log_event(Level::WARN, None, "hello channel");
    until("posted", || {
        posted(&fake, session, "#rw-log").contains(&"[WARN] module::svc: hello channel".to_owned())
    })
    .await;
    assert_eq!(posted(&fake, session, "#rw-log").len(), 1);

    // Unloaded: the channel is gone from the logger.
    core.unload("svc").await.unwrap();
    assert_eq!(log.channels(), 0);
}

#[tokio::test]
async fn a_per_channel_override_sets_the_level_of_the_declared_channel() {
    let (dispatch, log) = logger("");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    // The table caps at warn; the override for the declared channel (in another case) lets info through, and the one
    // for a channel the module does not declare changes nothing.
    let (_, path, tag) = write(
        "",
        "",
        "nick = \"Svc\"\nscopes = [\"pseudo\"]\nlog_channel = \"#rw-log\"\n[core.log]\nlevel = \"warn\"\n\
         [core.log.channel.\"#RW-Log\"]\nlevel = \"info\"\n[core.log.channel.\"#elsewhere\"]\nlevel = \"trace\"\n",
    );
    let (_core, fake, _) = start(&path, Some(log.clone()));
    let ctx = ctx_of(&tag).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    assert_eq!(log.channels(), 1);

    ctx.log_event(Level::DEBUG, None, "below the override");
    ctx.log_event(Level::INFO, None, "at the override");
    until("posted", || {
        posted(&fake, session, "#rw-log")
            .contains(&"[INFO] module::svc: at the override".to_owned())
    })
    .await;
    assert_eq!(posted(&fake, session, "#rw-log").len(), 1);
}

#[tokio::test]
async fn a_configured_sink_for_the_same_channel_is_left_to_post() {
    let (dispatch, log) = logger(
        "[[logging.sink]]\nkind = \"irc\"\nchannel = \"#rw-log\"\nvia = \"svc\"\ntargets = [\"module::svc\"]\n",
    );
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let (_, path, tag) = write(
        "",
        "",
        "nick = \"Svc\"\nscopes = [\"pseudo\"]\nlog_channel = \"#rw-log\"\n",
    );
    let (_core, _fake, _) = start(&path, Some(log.clone()));
    let _ctx = ctx_of(&tag).await;
    // The configured sink posts; no second channel would post the same lines twice.
    assert_eq!(log.channels(), 0);
}
