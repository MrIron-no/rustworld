//! mod.debug: the GNUWorld debug module ported to RustWorld.
//!
//! Commands come by PRIVMSG to the module's stealth name or pseudo-user, from an account listed in `permit_user`.
//! Anyone else, channel messages and NOTICEs are ignored silently (GNUWorld triggers on `OnPrivateMessage` only; ignoring
//! NOTICEs also prevents notice loops).
//!
//! Accounts are compared ASCII case-insensitively, like GNUWorld's `strcasecmp`: `[]\~` and `{}|^` stay distinct.
//!
//! # Access
//!
//! The gate is the sender's services account, not their nick or host. A message from someone not logged in, or logged
//! in to an account outside `permit_user`, gets no reply at all (only a DEBUG log line), so the module's existence is
//! not revealed. `permit_user` is the only setting applied live by a config reload.
//!
//! # Commands
//!
//! Read-only, available to every permitted account: `USERINFO`, `CHANINFO`, `SERVERS`, `SERVERINFO`, `NETCONFIG`,
//! `DBSTATUS`, and `LOGLEVEL` without arguments. They read the latest live network state (the core's snapshot), which a
//! later correction in the mesh may still change. These need core control, which the module declares in its
//! manifest: `SHUTDOWN`, `REHASH`, `STATUS`, and `LOGLEVEL <target> <level>`. Without the grant (only in tests) they
//! answer `<COMMAND> not permitted: module has no control grant`; `DBSTATUS` shows no pools.
//! Handlers are registered in [`commands::table`].
//!
//! # Redaction
//!
//! Output can reach IRC and HTTP clients, so credentials must not appear in it. `CHANINFO` prints `<key set>` instead
//! of a channel key, and `NETCONFIG` hides values whose field name looks like a credential (see [`netconfig`]).
//! Untrusted text is stripped of control characters before it is sent ([`rustworld_util::text::sanitize`]).
//!
//! # HTTP
//!
//! [`routes`] exposes the read-only commands as JSON under `/api/<instance>/`. Each route calls the same formatter as
//! its IRC command, so the two views cannot drift apart.

#![warn(missing_docs)]

pub mod chaninfo;
pub mod commands;
pub mod diag;
pub mod format;
pub mod netconfig;
pub mod routes;
pub mod servers;
pub mod userinfo;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rustworld_core::grant::NetworkNeeds;
use rustworld_core::metrics::CounterVec;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, Manifest, Module, ModuleError, NetEvent, Presence, Scope,
    Subscription,
};
use rustworld_mesh::{InboundMessage, InboundTarget, MsgKind, MsgTarget, Source};
use rustworld_util::command::{AccountGate, CommandTable};
use rustworld_util::irc;
use serde::Deserialize;

use crate::commands::{Handler, Shared};

/// Factory kind of this module.
pub const KIND: &str = "debug";

/// `presence` in `modules/debug.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceKind {
    /// Stealth `name@member` names.
    #[default]
    Stealth,
    /// A pseudo-user.
    Pseudo,
}

/// `modules/debug.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// `stealth` (default) or `pseudo`.
    #[serde(default)]
    pub presence: PresenceKind,
    /// Stealth names (stealth presence).
    #[serde(default = "default_stealth_names")]
    pub stealth_names: Vec<String>,
    /// Nickname; required for pseudo presence.
    pub nick: Option<String>,
    /// Ident; defaults to the nick.
    pub ident: Option<String>,
    /// Hostname; defaults to [`DEFAULT_HOST`].
    pub host: Option<String>,
    /// Real name; defaults to [`DEFAULT_REALNAME`].
    pub realname: Option<String>,
    /// User modes.
    #[serde(default = "default_umodes")]
    pub umodes: String,
    /// Channels the pseudo-user joins; the first one receives netconfig notices.
    #[serde(default)]
    pub channels: Vec<String>,
    /// Accounts allowed to use the module, compared ASCII case-insensitively.
    #[serde(default)]
    pub permit_user: Vec<String>,
    /// Reserved; unused.
    #[serde(default)]
    pub migrations: Option<toml::Value>,
}

/// Default pseudo-user hostname: a deployment-specific default (the Undernet services host). Set `host` to
/// override it.
pub const DEFAULT_HOST: &str = "uworld.undernet.org";
/// Default pseudo-user real name.
pub const DEFAULT_REALNAME: &str = "RustWorld debug";

fn default_stealth_names() -> Vec<String> {
    vec!["debug".to_owned()]
}

fn default_umodes() -> String {
    "+ik".to_owned()
}

impl Config {
    /// Parses and validates a config table.
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        let cfg: Config = table.clone().try_into().map_err(|e: toml::de::Error| {
            ModuleError::Config(rustworld_core::config::toml_error_message(&e))
        })?;
        if cfg.presence == PresenceKind::Pseudo && cfg.nick.as_deref().is_none_or(str::is_empty) {
            return Err(ModuleError::Config(
                "nick: required when presence = \"pseudo\"".to_owned(),
            ));
        }
        if cfg.presence == PresenceKind::Pseudo {
            cfg.check_pseudo_names()?;
        }
        Ok(cfg)
    }

    /// Checks the pseudo-user's nick, ident and host against the network's name rules. The ident checked is the one
    /// [`Config::presence`] uses, so a nick too long to serve as the default ident needs an explicit `ident`.
    fn check_pseudo_names(&self) -> Result<(), ModuleError> {
        let nick = self.nick.as_deref().unwrap_or_default();
        if !irc::valid_nick(nick) {
            return Err(ModuleError::Config(format!(
                "nick: not a valid nick: {nick:?}"
            )));
        }
        let ident = self.ident.as_deref().unwrap_or(nick);
        if !irc::valid_ident(ident) {
            let what = if self.ident.is_some() {
                "not a valid ident"
            } else {
                "the nick is not a valid ident (set `ident`)"
            };
            return Err(ModuleError::Config(format!("ident: {what}: {ident:?}")));
        }
        let host = self.host.as_deref().unwrap_or(DEFAULT_HOST);
        if !irc::valid_host(host) {
            return Err(ModuleError::Config(format!(
                "host: not a valid hostname: {host:?}"
            )));
        }
        Ok(())
    }

    /// The presence this config declares.
    pub fn presence(&self) -> Presence {
        match self.presence {
            PresenceKind::Stealth => Presence::Stealth {
                names: self.stealth_names.clone(),
            },
            PresenceKind::Pseudo => {
                let nick = self.nick.clone().unwrap_or_default();
                Presence::Pseudo {
                    ident: self.ident.clone().unwrap_or_else(|| nick.clone()),
                    nick,
                    host: self.host.clone().unwrap_or_else(|| DEFAULT_HOST.to_owned()),
                    realname: self
                        .realname
                        .clone()
                        .unwrap_or_else(|| DEFAULT_REALNAME.to_owned()),
                    umodes: self.umodes.clone(),
                    channels: self.channels.clone(),
                    join: Default::default(),
                }
            }
        }
    }

    /// The gate built from `permit_user`.
    pub fn permitted(&self) -> AccountGate {
        AccountGate::new(&self.permit_user)
    }
}

/// The debug module.
pub struct Debug {
    presence: Presence,
    /// Who may use the commands.
    permit: AccountGate,
    shared: Arc<Shared>,
    table: CommandTable<Handler>,
    /// `rustworld_module_debug_commands_total{command}`, registered in `init`.
    served: Option<CounterVec>,
}

impl Debug {
    /// The module from its parsed config.
    pub fn new(cfg: &Config) -> Debug {
        let permit = cfg.permitted();
        let shared = Arc::new(Shared::default());
        shared
            .permitted
            .store(permit.permitted.len(), Ordering::Relaxed);
        Debug {
            presence: cfg.presence(),
            permit,
            shared,
            table: commands::table(),
            served: None,
        }
    }

    fn on_message(&self, ctx: &Ctx, msg: &InboundMessage) {
        if msg.kind != MsgKind::Privmsg || matches!(msg.target, InboundTarget::Channel(_)) {
            return;
        }
        let Some(account) = msg
            .from_account
            .as_deref()
            .filter(|&a| self.permit.allows(Some(a)))
        else {
            tracing::debug!(instance = %ctx.instance(), "ignored {}: not permitted", msg.from_nick);
            return;
        };
        commands::dispatch(&self.table, ctx, msg, account, &self.shared);
        if let (Some(served), Some(word)) = (&self.served, msg.text.split_whitespace().next()) {
            // The canonical name of a known command, never the word the user typed.
            let name = self.table.lookup(word).map_or("unknown", |s| s.name);
            served.inc(&[&name.to_ascii_lowercase()]);
        }
    }

    fn on_netconfig(&self, ctx: &Ctx, version: u64) {
        let Presence::Pseudo { channels, .. } = &self.presence else {
            return;
        };
        let (Some(channel), Some(own)) = (channels.first(), ctx.my_pseudo()) else {
            return;
        };
        let text = format!("Network config changed to version {version}");
        if let Err(e) = ctx.notice(
            Source::Pseudo(own),
            MsgTarget::Channel(channel.clone()),
            &text,
        ) {
            tracing::warn!(instance = %ctx.instance(), "netconfig notice to {channel} failed: {e}");
        }
    }
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Debug::new(&Config::parse(table)?)))
}

impl Module for Debug {
    fn manifest(&self) -> Manifest {
        // As a pseudo-user it speaks as that user; in stealth it answers with server notices only.
        let scopes = match self.presence {
            Presence::Pseudo { .. } => BTreeSet::from([Scope::Pseudo, Scope::ServerNotice]),
            _ => BTreeSet::from([Scope::ServerNotice]),
        };
        let scope_notes = [
            (Scope::Pseudo, "its pseudo-user (presence = \"pseudo\")"),
            (Scope::ServerNotice, "replies sent by the server"),
        ]
        .into_iter()
        .filter(|(scope, _)| scopes.contains(scope))
        .map(|(scope, note)| (scope, note.to_owned()))
        .collect::<BTreeMap<_, _>>();
        Manifest {
            presence: self.presence.clone(),
            subscription: Subscription {
                kinds: BTreeSet::from([EventKind::Message, EventKind::NetConfigChanged]),
                channels: None,
            },
            scopes,
            // SHUTDOWN, REHASH, STATUS, LOGLEVEL changes and DBSTATUS.
            control: true,
            network: NetworkNeeds {
                scope_notes,
                ..NetworkNeeds::default()
            },
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let served = ctx
                .metrics()
                .counter(
                    "commands",
                    "Commands served, by command (unknown for an unknown one)",
                    &["command"],
                )
                .map_err(|e| ModuleError::Other(e.to_string()))?;
            self.served = Some(served);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            match &d.event {
                NetEvent::Message(msg) => self.on_message(ctx, msg),
                NetEvent::NetConfigChanged { version } => self.on_netconfig(ctx, *version),
                _ => {}
            }
            Ok(())
        })
    }

    /// Read-only JSON routes (see [`routes`]), mounted by the core under `/api/<instance>/`.
    fn routes(&self, ctx: Ctx) -> Option<axum::Router> {
        Some(routes::router(ctx))
    }

    /// Applies only `permit_user` live; the rest of the file takes effect on reload.
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        let cfg = Config::parse(raw)?;
        self.permit = cfg.permitted();
        self.shared
            .permitted
            .store(self.permit.permitted.len(), Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::RwLock;

    use rustworld_core::{ControlRequest, CtxParts, HostRequest};
    use rustworld_mesh::{Action, MessageId, SessionId, State};
    use tokio::sync::mpsc;

    use super::*;

    const OWN: SessionId = SessionId(0x10);
    const USER: SessionId = SessionId(0x20);

    fn table(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    fn module(permit: &str) -> Debug {
        Debug::new(&Config::parse(&table(&format!("permit_user = {permit}"))).unwrap())
    }

    fn ctx(control: bool) -> (Ctx, mpsc::Receiver<HostRequest>) {
        let (mut parts, rx) = CtxParts::for_test("debug");
        parts.granted = BTreeSet::from([Scope::Pseudo, Scope::ServerNotice]);
        parts.own_pseudo = Arc::new(RwLock::new(Some(OWN)));
        parts.control = control;
        (Ctx::new(parts), rx)
    }

    fn msg(account: Option<&str>, target: InboundTarget, kind: MsgKind, text: &str) -> NetEvent {
        NetEvent::Message(InboundMessage {
            id: MessageId(1),
            from: USER,
            from_nick: "someone".to_owned(),
            from_account: account.map(str::to_owned),
            secure: false,
            target,
            kind,
            text: text.to_owned(),
            seen_by: Vec::new(),
        })
    }

    fn privmsg(account: Option<&str>, text: &str) -> NetEvent {
        msg(
            account,
            InboundTarget::Stealth("debug".to_owned()),
            MsgKind::Privmsg,
            text,
        )
    }

    fn delivery(event: NetEvent) -> Delivery {
        Delivery {
            event,
            snapshot: Arc::new(State::new()),
            seq: None,
        }
    }

    /// The text of a submitted `Message` action, with its source and target.
    fn submitted(req: HostRequest) -> (Source, MsgTarget, MsgKind, String) {
        match req {
            HostRequest::Submit {
                action:
                    Action::Message {
                        source,
                        target,
                        kind,
                        text,
                    },
                ..
            } => (source, target, kind, text),
            other => panic!("expected a submitted message, got {:?}", other.origin()),
        }
    }

    fn reply_text(rx: &mut mpsc::Receiver<HostRequest>) -> String {
        let (source, target, kind, text) = submitted(rx.try_recv().unwrap());
        assert_eq!(source, Source::Server);
        assert_eq!(target, MsgTarget::User(USER));
        assert_eq!(kind, MsgKind::Notice);
        text
    }

    async fn run(m: &mut Debug, ctx: &Ctx, event: NetEvent) {
        m.handle(ctx, delivery(event)).await.unwrap();
    }

    #[test]
    fn stealth_defaults_apply() {
        let cfg = Config::parse(&table("presence = \"stealth\"")).unwrap();
        assert_eq!(cfg.stealth_names, vec!["debug".to_owned()]);
        assert_eq!(cfg.umodes, "+ik");
        assert!(cfg.channels.is_empty());
        assert!(cfg.permit_user.is_empty());
        assert_eq!(
            cfg.presence(),
            Presence::Stealth {
                names: vec!["debug".to_owned()]
            }
        );
        // Presence defaults to stealth.
        assert_eq!(Config::parse(&toml::Table::new()).unwrap(), cfg);
    }

    #[test]
    fn pseudo_presence_requires_nick() {
        let err = Config::parse(&table("presence = \"pseudo\""))
            .err()
            .unwrap();
        assert!(
            matches!(err, ModuleError::Config(ref s) if s.contains("nick")),
            "{err}"
        );
        assert!(factory(&table("presence = \"pseudo\"")).is_err());
    }

    #[test]
    fn pseudo_nick_ident_and_host_must_be_valid() {
        // The name rules themselves are tested in `rustworld_util::irc`; here, that each key is checked.
        for (key, extra) in [
            ("nick", "nick = \"1dbg\""),
            ("ident", "nick = \"dbg\"\nident = \":x\""),
            ("ident", "nick = \"debugservice\""),
            ("host", "nick = \"dbg\"\nhost = \"a!b\""),
            ("host", "nick = \"dbg\"\nhost = \"\""),
        ] {
            let err = Config::parse(&table(&format!("presence = \"pseudo\"\n{extra}")))
                .err()
                .unwrap();
            assert!(
                matches!(err, ModuleError::Config(ref s) if s.starts_with(key)),
                "{extra:?}: {err}"
            );
        }
        assert!(
            Config::parse(&table(
                "presence = \"pseudo\"\nnick = \"[dbg]-2\"\nident = \"dbg\""
            ))
            .is_ok()
        );
        // Stealth mode ignores the pseudo-only keys, so they are not checked.
        assert!(Config::parse(&table("nick = \"1dbg\"\nhost = \"a!b\"")).is_ok());
    }

    #[test]
    fn unknown_keys_and_bad_presence_are_config_errors() {
        assert!(matches!(
            Config::parse(&table("bogus = 1")),
            Err(ModuleError::Config(_))
        ));
        assert!(matches!(
            Config::parse(&table("presence = \"none\"")),
            Err(ModuleError::Config(_))
        ));
    }

    #[test]
    fn pseudo_config_builds_presence_and_manifest() {
        let cfg = Config::parse(&table(
            "presence = \"pseudo\"\nnick = \"dbg\"\nchannels = [\"#rw-log\"]\nmigrations = \"x\"",
        ))
        .unwrap();
        assert_eq!(
            cfg.presence(),
            Presence::Pseudo {
                nick: "dbg".to_owned(),
                ident: "dbg".to_owned(),
                host: DEFAULT_HOST.to_owned(),
                realname: DEFAULT_REALNAME.to_owned(),
                umodes: "+ik".to_owned(),
                channels: vec!["#rw-log".to_owned()],
                join: Default::default(),
            }
        );
        let m = factory(&table("presence = \"pseudo\"\nnick = \"dbg\"")).unwrap();
        let man = m.manifest();
        assert!(matches!(man.presence, Presence::Pseudo { .. }));
        assert_eq!(
            man.subscription.kinds,
            BTreeSet::from([EventKind::Message, EventKind::NetConfigChanged])
        );
        assert_eq!(man.subscription.channels, None);
        assert_eq!(
            man.scopes,
            BTreeSet::from([Scope::Pseudo, Scope::ServerNotice])
        );
        let stealth = factory(&table(
            "presence = \"stealth\"\nstealth_names = [\"debug\"]",
        ))
        .unwrap();
        assert_eq!(
            stealth.manifest().scopes,
            BTreeSet::from([Scope::ServerNotice])
        );
        assert_eq!(KIND, "debug");
    }

    /// Every scope it asks for says why, in either presence; it needs nothing else from the grant.
    #[test]
    fn network_needs_note_every_scope() {
        for raw in [
            "presence = \"pseudo\"\nnick = \"dbg\"",
            "presence = \"stealth\"\nstealth_names = [\"debug\"]",
        ] {
            let man = factory(&table(raw)).unwrap().manifest();
            let noted: BTreeSet<Scope> = man.network.scope_notes.keys().copied().collect();
            assert_eq!(noted, man.scopes, "{raw}");
            assert!(man.network.registration_check.is_none());
            assert!(man.network.oper_classes.is_empty());
            assert_eq!(man.network.extra_pseudo_users, 0);
        }
    }

    /// Commands served are counted by canonical name; an unknown word counts as `unknown`, never by itself.
    #[tokio::test]
    async fn commands_served_are_counted_by_name() {
        let mut m = module("[\"admin\"]");
        let (ctx, _rx) = ctx(false);
        m.init(&ctx).await.unwrap();
        run(&mut m, &ctx, privmsg(Some("admin"), "bogus")).await;
        run(&mut m, &ctx, privmsg(Some("admin"), "dbstatus")).await;
        run(&mut m, &ctx, privmsg(Some("admin"), "DBSTATUS now")).await;
        // Not permitted: not served, not counted.
        run(&mut m, &ctx, privmsg(Some("nobody"), "dbstatus")).await;
        let served = m.served.clone().unwrap();
        assert_eq!(served.with(&["dbstatus"]).get(), 2);
        assert_eq!(served.with(&["unknown"]).get(), 1);
        assert_eq!(served.with(&["bogus"]).get(), 0);
    }

    #[tokio::test]
    async fn permitted_account_is_answered_case_insensitively() {
        let mut m = module("[\"MrIron\"]");
        let (ctx, mut rx) = ctx(false);
        run(&mut m, &ctx, privmsg(Some("mriRON"), "bogus")).await;
        assert_eq!(reply_text(&mut rx), "Invalid command: BOGUS");
        let mut m = module("[\"admin\"]");
        run(&mut m, &ctx, privmsg(Some("ADMIN"), "x")).await;
        assert_eq!(reply_text(&mut rx), "Invalid command: X");
        // ASCII only, like GNUWorld's strcasecmp: `{` does not fold `[`.
        let mut m = module("[\"a[b\"]");
        run(&mut m, &ctx, privmsg(Some("A{B"), "x")).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn pseudo_target_is_answered_from_the_pseudo() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(false);
        run(
            &mut m,
            &ctx,
            msg(
                Some("mriron"),
                InboundTarget::Pseudo(OWN),
                MsgKind::Privmsg,
                "nope",
            ),
        )
        .await;
        let (source, target, _, text) = submitted(rx.try_recv().unwrap());
        assert_eq!(source, Source::Pseudo(OWN));
        assert_eq!(target, MsgTarget::User(USER));
        assert_eq!(text, "Invalid command: NOPE");
    }

    #[tokio::test]
    async fn unpermitted_or_anonymous_sender_is_ignored_silently() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("other"), "SHUTDOWN")).await;
        run(&mut m, &ctx, privmsg(None, "SHUTDOWN")).await;
        run(&mut m, &ctx, privmsg(Some("mriron2"), "bogus")).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn anonymous_sender_to_pseudo_is_ignored() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        let event = msg(
            None,
            InboundTarget::Pseudo(OWN),
            MsgKind::Privmsg,
            "SHUTDOWN",
        );
        run(&mut m, &ctx, event).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn secure_connection_without_account_is_ignored() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        let mut event = privmsg(None, "SHUTDOWN");
        if let NetEvent::Message(inner) = &mut event {
            inner.secure = true;
        }
        run(&mut m, &ctx, event).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn notice_and_channel_messages_are_ignored() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        let notice = msg(
            Some("mriron"),
            InboundTarget::Stealth("debug".to_owned()),
            MsgKind::Notice,
            "bogus",
        );
        run(&mut m, &ctx, notice).await;
        let chan = msg(
            Some("mriron"),
            InboundTarget::Channel("#rw".to_owned()),
            MsgKind::Privmsg,
            "bogus",
        );
        run(&mut m, &ctx, chan).await;
        run(&mut m, &ctx, privmsg(Some("mriron"), "   ")).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unknown_command_reply() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(false);
        run(&mut m, &ctx, privmsg(Some("mriron"), "frob a b")).await;
        assert_eq!(reply_text(&mut rx), "Invalid command: FROB");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn rehash_with_control_replies_reloaded_count() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("mriron"), "rehash")).await;
        let reply = match rx.recv().await.unwrap() {
            HostRequest::Control {
                request: ControlRequest::Rehash { reply },
                ..
            } => reply,
            other => panic!("expected rehash, got {:?}", other.origin()),
        };
        // The core reloads every module's config, then answers the rehash.
        m.reload_config(
            &ctx,
            &table("permit_user = [\"mriron\", \"admin2\", \"third\"]"),
        )
        .unwrap();
        assert!(m.permit.allows(Some("ADMIN2")));
        reply.send(Ok(())).unwrap();
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert_eq!(text, "Rehashed: 3 permitted accounts");
    }

    #[tokio::test]
    async fn rehash_failure_is_reported() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        let Some(HostRequest::Control {
            request: ControlRequest::Rehash { reply },
            ..
        }) = rx.recv().await
        else {
            panic!("expected rehash");
        };
        reply.send(Err("bad file".to_owned())).unwrap();
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert_eq!(text, "REHASH failed: control: bad file");
    }

    /// Takes the pending rehash request's reply sender.
    async fn rehash_request(
        rx: &mut mpsc::Receiver<HostRequest>,
    ) -> tokio::sync::oneshot::Sender<Result<(), String>> {
        match rx.recv().await.unwrap() {
            HostRequest::Control {
                request: ControlRequest::Rehash { reply },
                ..
            } => reply,
            other => panic!("expected rehash, got {:?}", other.origin()),
        }
    }

    #[tokio::test]
    async fn second_rehash_while_in_flight_is_refused() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        let reply = rehash_request(&mut rx).await;
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        assert_eq!(reply_text(&mut rx), "REHASH already in progress");
        // Failure clears the guard too.
        reply.send(Err("bad file".to_owned())).unwrap();
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert_eq!(text, "REHASH failed: control: bad file");
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        let reply = rehash_request(&mut rx).await;
        reply.send(Ok(())).unwrap();
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert_eq!(text, "Rehashed: 1 permitted accounts");
        // Success clears the guard.
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        drop(rehash_request(&mut rx).await);
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert!(text.starts_with("REHASH failed"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn rehash_timeout_clears_the_guard() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        let _pending = rehash_request(&mut rx).await;
        let (_, _, _, text) = submitted(rx.recv().await.unwrap());
        assert_eq!(text, "REHASH failed: timed out");
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        let _next = rehash_request(&mut rx).await;
    }

    #[test]
    fn routes_are_provided() {
        let m = module("[\"mriron\"]");
        let (ctx, _rx) = ctx(false);
        assert!(m.routes(ctx).is_some());
    }

    #[tokio::test]
    async fn rehash_without_control_is_refused() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(false);
        run(&mut m, &ctx, privmsg(Some("mriron"), "REHASH")).await;
        assert_eq!(
            reply_text(&mut rx),
            "REHASH not permitted: module has no control grant"
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn reload_config_rejects_invalid_and_keeps_permit() {
        let mut m = module("[\"mriron\"]");
        let (ctx, _rx) = ctx(false);
        assert!(m.reload_config(&ctx, &table("bogus = 1")).is_err());
        assert!(m.permit.allows(Some("mriron")));
        assert_eq!(m.shared.permitted(), 1);
    }

    #[tokio::test]
    async fn shutdown_with_control_replies_then_requests_shutdown() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(
            &mut m,
            &ctx,
            privmsg(Some("mriron"), "shutdown going  down now"),
        )
        .await;
        assert_eq!(reply_text(&mut rx), "Shutting down: going down now");
        match rx.try_recv().unwrap() {
            HostRequest::Control {
                instance,
                request: ControlRequest::Shutdown { reason },
                ..
            } => {
                assert_eq!(instance, "debug");
                assert_eq!(reason, "going down now");
            }
            other => panic!("expected shutdown, got {:?}", other.origin()),
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn shutdown_default_reason_names_account() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(true);
        run(&mut m, &ctx, privmsg(Some("MrIron"), "SHUTDOWN")).await;
        assert_eq!(reply_text(&mut rx), "Shutting down: SHUTDOWN by MrIron");
        assert!(matches!(
            rx.try_recv().unwrap(),
            HostRequest::Control {
                request: ControlRequest::Shutdown { reason },
                ..
            } if reason == "SHUTDOWN by MrIron"
        ));
    }

    #[tokio::test]
    async fn shutdown_without_control_is_refused() {
        let mut m = module("[\"mriron\"]");
        let (ctx, mut rx) = ctx(false);
        run(&mut m, &ctx, privmsg(Some("mriron"), "SHUTDOWN")).await;
        assert_eq!(
            reply_text(&mut rx),
            "SHUTDOWN not permitted: module has no control grant"
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn netconfig_change_notices_first_channel_of_pseudo() {
        let cfg = "presence = \"pseudo\"\nnick = \"dbg\"\nchannels = [\"#rw-log\", \"#other\"]";
        let mut m = Debug::new(&Config::parse(&table(cfg)).unwrap());
        let (ctx, mut rx) = ctx(false);
        run(&mut m, &ctx, NetEvent::NetConfigChanged { version: 7 }).await;
        let (source, target, kind, text) = submitted(rx.try_recv().unwrap());
        assert_eq!(source, Source::Pseudo(OWN));
        assert_eq!(target, MsgTarget::Channel("#rw-log".to_owned()));
        assert_eq!(kind, MsgKind::Notice);
        assert_eq!(text, "Network config changed to version 7");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn netconfig_change_is_silent_without_channel_or_pseudo() {
        let (ctx, mut rx) = ctx(false);
        let mut stealth = module("[]");
        run(
            &mut stealth,
            &ctx,
            NetEvent::NetConfigChanged { version: 7 },
        )
        .await;
        let mut no_chan =
            Debug::new(&Config::parse(&table("presence = \"pseudo\"\nnick = \"dbg\"")).unwrap());
        run(
            &mut no_chan,
            &ctx,
            NetEvent::NetConfigChanged { version: 7 },
        )
        .await;
        assert!(rx.try_recv().is_err());
    }
}
