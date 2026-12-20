//! mod.s3test: **test and dev only.** Do not enable it on a production network.
//!
//! It exercises actions sourced by the service's own server rather than by a pseudo-user ("S3" in the ircu3 interface
//! contract): channel modes, OPMODE, CLEARMODE, WALLOPS and a broadcast NOTICE, each sent with this member's server as
//! the source. It exists so these paths can be tried against a real ircu3 server; it has no other use.
//!
//! Commands come by PRIVMSG to the module's stealth name, from an account listed in `permit_user` (compared ASCII
//! case-insensitively, like mod.debug). Anyone else, channel messages and NOTICEs are ignored silently.
//!
//! Each command submits one action with [`Ctx::submit_wait`] from a spawned task and replies
//! `<CMD> -> Confirmed`, `<CMD> -> Refused: <reason>` or `<CMD> -> TimedOut`. A local refusal (scope not granted, host
//! queue full or gone) comes back from `submit_wait` as `Refused` too. The manifest requests every scope its
//! commands need; a scope the network's grant lacks is refused by the network (and warned about at start).

#![warn(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};

use rustworld_core::grant::NetworkNeeds;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, Manifest, Module, ModuleError, NetEvent, Presence, Scope,
    Subscription,
};
use rustworld_mesh::{Action, InboundMessage, InboundTarget, MsgKind, MsgTarget, Outcome, Source};
use rustworld_util::command::{AccountGate, Tokens};
use serde::Deserialize;

/// Factory kind of this module.
pub const KIND: &str = "s3test";

/// `presence` in `modules/s3test.toml`: stealth only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceKind {
    /// Stealth `name@member` names.
    #[default]
    Stealth,
}

/// `modules/s3test.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Must be `stealth` (the default).
    #[serde(default)]
    pub presence: PresenceKind,
    /// Stealth names.
    #[serde(default = "default_stealth_names")]
    pub stealth_names: Vec<String>,
    /// Accounts allowed to use the module, compared ASCII case-insensitively.
    #[serde(default)]
    pub permit_user: Vec<String>,
}

fn default_stealth_names() -> Vec<String> {
    vec!["s3test".to_owned()]
}

impl Config {
    /// Parses and validates a config table.
    pub fn parse(table: &toml::Table) -> Result<Config, ModuleError> {
        table.clone().try_into().map_err(|e: toml::de::Error| {
            ModuleError::Config(rustworld_core::config::toml_error_message(&e))
        })
    }

    /// The gate built from `permit_user`.
    pub fn permitted(&self) -> AccountGate {
        AccountGate::new(&self.permit_user)
    }
}

/// The server-action test module (test and dev only).
pub struct S3Test {
    names: Vec<String>,
    /// Who may use the commands.
    permit: AccountGate,
}

impl S3Test {
    /// The module from its parsed config.
    pub fn new(cfg: &Config) -> S3Test {
        S3Test {
            names: cfg.stealth_names.clone(),
            permit: cfg.permitted(),
        }
    }

    fn on_message(&self, ctx: &Ctx, msg: &InboundMessage) {
        if msg.kind != MsgKind::Privmsg || matches!(msg.target, InboundTarget::Channel(_)) {
            return;
        }
        if !self.permit.allows(msg.from_account.as_deref()) {
            tracing::debug!(instance = %ctx.instance(), "ignored {}: not permitted", msg.from_nick);
            return;
        }
        dispatch(ctx, msg);
    }
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(S3Test::new(&Config::parse(table)?)))
}

/// Why it needs each scope: the command that uses it.
const SCOPE_NOTES: [(Scope, &str); 6] = [
    (Scope::ServerNotice, "its replies, sent by the server"),
    (Scope::ChannelMode, "MODE"),
    (Scope::ChannelOpmode, "OPMODE"),
    (Scope::ChannelClearmode, "CLEARMODE"),
    (Scope::Wallops, "WALLOPS"),
    (Scope::Broadcast, "BROADCAST"),
];

impl Module for S3Test {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::Stealth {
                names: self.names.clone(),
            },
            subscription: Subscription {
                kinds: BTreeSet::from([EventKind::Message]),
                channels: None,
            },
            scopes: BTreeSet::from([
                Scope::ServerNotice,
                Scope::ChannelMode,
                Scope::ChannelOpmode,
                Scope::ChannelClearmode,
                Scope::Wallops,
                Scope::Broadcast,
            ]),
            network: NetworkNeeds {
                scope_notes: BTreeMap::from(SCOPE_NOTES.map(|(s, n)| (s, n.to_owned()))),
                ..NetworkNeeds::default()
            },
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        tracing::warn!(
            instance = %ctx.instance(),
            "mod.s3test is for testing only; do not run it on a production network"
        );
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if let NetEvent::Message(msg) = &d.event {
                self.on_message(ctx, msg);
            }
            Ok(())
        })
    }

    /// Applies only `permit_user` live; the rest of the file takes effect on reload.
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        self.permit = Config::parse(raw)?.permitted();
        Ok(())
    }
}

/// Builds the action for command `word` (upper-case) with `args`, or the line to reply instead (usage or unknown
/// command).
fn parse_command(word: &str, args: &[&str]) -> Result<Action, String> {
    let owned = |s: &[&str]| s.iter().map(|a| (*a).to_owned()).collect::<Vec<String>>();
    match (word, args) {
        ("MODE", [channel, modes, rest @ ..]) => Ok(Action::Mode {
            source: Source::Server,
            channel: (*channel).to_owned(),
            modes: (*modes).to_owned(),
            args: owned(rest),
        }),
        ("MODE", _) => Err("Usage: MODE <#chan> <modes> [args]".to_owned()),
        ("OPMODE", [channel, modes, rest @ ..]) => Ok(Action::OpMode {
            source: Source::Server,
            channel: (*channel).to_owned(),
            modes: (*modes).to_owned(),
            args: owned(rest),
        }),
        ("OPMODE", _) => Err("Usage: OPMODE <#chan> <modes> [args]".to_owned()),
        ("CLEARMODE", [channel, modes]) => Ok(Action::ClearMode {
            source: Source::Server,
            channel: (*channel).to_owned(),
            modes: (*modes).to_owned(),
        }),
        ("CLEARMODE", _) => Err("Usage: CLEARMODE <#chan> <modes>".to_owned()),
        ("WALLOPS", [_, ..]) => Ok(Action::Wallops {
            source: Source::Server,
            text: args.join(" "),
        }),
        ("WALLOPS", []) => Err("Usage: WALLOPS <text>".to_owned()),
        ("BROADCAST", [_, ..]) => Ok(Action::Message {
            source: Source::Server,
            target: MsgTarget::Broadcast,
            kind: MsgKind::Notice,
            text: args.join(" "),
        }),
        ("BROADCAST", []) => Err("Usage: BROADCAST <text>".to_owned()),
        _ => Err(format!("Invalid command: {word}")),
    }
}

/// `<CMD> -> <Confirmed|Refused: reason|TimedOut>`.
fn outcome_line(word: &str, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Confirmed => format!("{word} -> Confirmed"),
        Outcome::Refused(reason) => format!("{word} -> Refused: {reason}"),
        Outcome::TimedOut => format!("{word} -> TimedOut"),
    }
}

/// Sends one reply line to `msg`'s sender; a failure is logged at WARN.
fn send_reply(ctx: &Ctx, msg: &InboundMessage, line: &str) {
    if let Err(e) = ctx.reply(msg, line) {
        tracing::warn!(instance = %ctx.instance(), "reply to {} failed: {e}", msg.from_nick);
    }
}

/// Dispatches a permitted message: the first word, ASCII upper-cased, is the command. An action is submitted from a spawned
/// task, which replies with its outcome; anything else is answered at once. An empty message is ignored.
fn dispatch(ctx: &Ctx, msg: &InboundMessage) {
    let tokens = Tokens::new(&msg.text);
    let Some(word) = tokens.upper(0) else {
        return;
    };
    let args: Vec<&str> = (1..tokens.len()).filter_map(|i| tokens.get(i)).collect();
    let action = match parse_command(&word, &args) {
        Ok(action) => action,
        Err(line) => {
            send_reply(ctx, msg, &line);
            return;
        }
    };
    let ctx = ctx.clone();
    let msg = msg.clone();
    tokio::spawn(async move {
        let outcome = ctx.submit_wait(action, None).await;
        send_reply(&ctx, &msg, &outcome_line(&word, &outcome));
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use rustworld_core::{CtxParts, HostRequest};
    use rustworld_mesh::{MessageId, SessionId, State};
    use tokio::sync::{mpsc, oneshot};

    use super::*;

    const USER: SessionId = SessionId(0x20);

    fn table(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    fn module() -> S3Test {
        S3Test::new(&Config::parse(&table("permit_user = [\"MrIron\"]")).unwrap())
    }

    /// A context granted the example config's scopes (no `broadcast`).
    fn ctx() -> (Ctx, mpsc::Receiver<HostRequest>) {
        let (mut parts, rx) = CtxParts::for_test("s3test");
        parts.granted = BTreeSet::from([
            Scope::ServerNotice,
            Scope::ChannelMode,
            Scope::ChannelOpmode,
            Scope::ChannelClearmode,
            Scope::Wallops,
        ]);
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
            InboundTarget::Stealth("s3test".to_owned()),
            MsgKind::Privmsg,
            text,
        )
    }

    async fn run(m: &mut S3Test, ctx: &Ctx, event: NetEvent) {
        let d = Delivery {
            event,
            snapshot: Arc::new(State::new()),
            seq: None,
        };
        m.handle(ctx, d).await.unwrap();
    }

    /// The next request must be a `submit_wait` submit; returns its action and reply sender.
    async fn next_submit(
        rx: &mut mpsc::Receiver<HostRequest>,
    ) -> (Action, oneshot::Sender<Outcome>) {
        match rx.recv().await.unwrap() {
            HostRequest::Submit {
                action,
                reply: Some(reply),
                ..
            } => (action, reply),
            other => panic!("expected a submit_wait, got {:?}", other.origin()),
        }
    }

    /// The next request must be a reply NOTICE from the server to the sender; returns its text.
    async fn next_reply(rx: &mut mpsc::Receiver<HostRequest>) -> String {
        match rx.recv().await.unwrap() {
            HostRequest::Submit {
                action:
                    Action::Message {
                        source: Source::Server,
                        target: MsgTarget::User(USER),
                        kind: MsgKind::Notice,
                        text,
                    },
                reply: None,
                ..
            } => text,
            other => panic!("expected a reply notice, got {:?}", other.origin()),
        }
    }

    /// Runs `text`, answers its submit with `outcome`; returns the action submitted and the reply line.
    async fn exchange(text: &str, outcome: Outcome) -> (Action, String) {
        let mut m = module();
        let (ctx, mut rx) = ctx();
        run(&mut m, &ctx, privmsg(Some("mriron"), text)).await;
        let (action, reply) = next_submit(&mut rx).await;
        reply.send(outcome).unwrap();
        let line = next_reply(&mut rx).await;
        assert!(rx.try_recv().is_err());
        (action, line)
    }

    #[tokio::test]
    async fn mode_submits_server_sourced_mode() {
        let (action, line) = exchange("mode #rw +ov a b", Outcome::Confirmed).await;
        assert_eq!(
            action,
            Action::Mode {
                source: Source::Server,
                channel: "#rw".to_owned(),
                modes: "+ov".to_owned(),
                args: vec!["a".to_owned(), "b".to_owned()],
            }
        );
        assert_eq!(line, "MODE -> Confirmed");
    }

    #[tokio::test]
    async fn opmode_submits_server_sourced_opmode() {
        let (action, line) = exchange("OPMODE #rw +o nick", Outcome::Confirmed).await;
        assert_eq!(
            action,
            Action::OpMode {
                source: Source::Server,
                channel: "#rw".to_owned(),
                modes: "+o".to_owned(),
                args: vec!["nick".to_owned()],
            }
        );
        assert_eq!(line, "OPMODE -> Confirmed");
    }

    #[tokio::test]
    async fn clearmode_submits_server_sourced_clearmode() {
        let (action, line) = exchange("CLEARMODE #rw ov", Outcome::TimedOut).await;
        assert_eq!(
            action,
            Action::ClearMode {
                source: Source::Server,
                channel: "#rw".to_owned(),
                modes: "ov".to_owned(),
            }
        );
        assert_eq!(line, "CLEARMODE -> TimedOut");
    }

    #[tokio::test]
    async fn wallops_submits_server_sourced_wallops() {
        let (action, line) = exchange("wallops hello  there all", Outcome::Confirmed).await;
        assert_eq!(
            action,
            Action::Wallops {
                source: Source::Server,
                text: "hello there all".to_owned(),
            }
        );
        assert_eq!(line, "WALLOPS -> Confirmed");
    }

    #[tokio::test]
    async fn host_refusal_is_reported() {
        let (action, line) = exchange(
            "MODE #rw +m",
            Outcome::Refused("no such channel".to_owned()),
        )
        .await;
        assert!(matches!(
            action,
            Action::Mode {
                source: Source::Server,
                ..
            }
        ));
        assert_eq!(line, "MODE -> Refused: no such channel");
    }

    #[tokio::test]
    async fn broadcast_is_refused_locally_and_never_reaches_the_host() {
        let mut m = module();
        let (ctx, mut rx) = ctx();
        run(&mut m, &ctx, privmsg(Some("mriron"), "broadcast hi all")).await;
        // The first request is the reply itself: no submit of the broadcast came before it.
        assert_eq!(
            next_reply(&mut rx).await,
            "BROADCAST -> Refused: scope: broadcast not granted to s3test"
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn broadcast_submits_server_notice_when_granted() {
        let (mut parts, mut rx) = CtxParts::for_test("s3test");
        parts.granted = BTreeSet::from([Scope::ServerNotice, Scope::Broadcast]);
        let ctx = Ctx::new(parts);
        let mut m = module();
        run(&mut m, &ctx, privmsg(Some("mriron"), "BROADCAST hi all")).await;
        let (action, reply) = next_submit(&mut rx).await;
        assert_eq!(
            action,
            Action::Message {
                source: Source::Server,
                target: MsgTarget::Broadcast,
                kind: MsgKind::Notice,
                text: "hi all".to_owned(),
            }
        );
        reply.send(Outcome::Confirmed).unwrap();
        assert_eq!(next_reply(&mut rx).await, "BROADCAST -> Confirmed");
    }

    #[tokio::test]
    async fn usage_lines() {
        let mut m = module();
        let (ctx, mut rx) = ctx();
        for (text, usage) in [
            ("MODE", "Usage: MODE <#chan> <modes> [args]"),
            ("MODE #rw", "Usage: MODE <#chan> <modes> [args]"),
            ("OPMODE #rw", "Usage: OPMODE <#chan> <modes> [args]"),
            ("CLEARMODE #rw", "Usage: CLEARMODE <#chan> <modes>"),
            ("CLEARMODE #rw ov extra", "Usage: CLEARMODE <#chan> <modes>"),
            ("WALLOPS", "Usage: WALLOPS <text>"),
            ("BROADCAST", "Usage: BROADCAST <text>"),
        ] {
            run(&mut m, &ctx, privmsg(Some("mriron"), text)).await;
            assert_eq!(next_reply(&mut rx).await, usage, "{text}");
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unknown_command_reply() {
        let mut m = module();
        let (ctx, mut rx) = ctx();
        run(&mut m, &ctx, privmsg(Some("mriron"), "kill someone")).await;
        assert_eq!(next_reply(&mut rx).await, "Invalid command: KILL");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unpermitted_notice_and_channel_messages_are_ignored() {
        let mut m = module();
        let (ctx, mut rx) = ctx();
        run(&mut m, &ctx, privmsg(Some("other"), "WALLOPS hi")).await;
        run(&mut m, &ctx, privmsg(None, "WALLOPS hi")).await;
        let notice = msg(
            Some("mriron"),
            InboundTarget::Stealth("s3test".to_owned()),
            MsgKind::Notice,
            "WALLOPS hi",
        );
        run(&mut m, &ctx, notice).await;
        let chan = msg(
            Some("mriron"),
            InboundTarget::Channel("#rw".to_owned()),
            MsgKind::Privmsg,
            "WALLOPS hi",
        );
        run(&mut m, &ctx, chan).await;
        run(&mut m, &ctx, privmsg(Some("mriron"), "   ")).await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
    }

    /// Every scope it asks for says why.
    #[test]
    fn network_needs_note_every_scope() {
        let man = factory(&toml::Table::new()).unwrap().manifest();
        let noted: BTreeSet<Scope> = man.network.scope_notes.keys().copied().collect();
        assert_eq!(noted, man.scopes);
        assert!(man.network.registration_check.is_none());
    }

    #[test]
    fn config_defaults_and_manifest() {
        let cfg = Config::parse(&toml::Table::new()).unwrap();
        assert_eq!(cfg.presence, PresenceKind::Stealth);
        assert_eq!(cfg.stealth_names, vec!["s3test".to_owned()]);
        assert!(cfg.permit_user.is_empty());
        let man = factory(&toml::Table::new()).unwrap().manifest();
        assert_eq!(
            man.presence,
            Presence::Stealth {
                names: vec!["s3test".to_owned()]
            }
        );
        assert_eq!(man.subscription.kinds, BTreeSet::from([EventKind::Message]));
        assert_eq!(man.subscription.channels, None);
        assert_eq!(
            man.scopes,
            BTreeSet::from([
                Scope::ServerNotice,
                Scope::ChannelMode,
                Scope::ChannelOpmode,
                Scope::ChannelClearmode,
                Scope::Wallops,
                Scope::Broadcast,
            ])
        );
        assert_eq!(KIND, "s3test");
    }

    #[test]
    fn non_stealth_presence_and_unknown_keys_are_rejected() {
        for bad in [
            "presence = \"pseudo\"",
            "presence = \"none\"",
            "nick = \"x\"",
        ] {
            assert!(
                matches!(Config::parse(&table(bad)), Err(ModuleError::Config(_))),
                "{bad}"
            );
            assert!(factory(&table(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn reload_config_updates_permit_and_rejects_invalid() {
        let mut m = module();
        let (ctx, _rx) = ctx();
        assert!(m.reload_config(&ctx, &table("bogus = 1")).is_err());
        assert!(m.permit.allows(Some("MrIron")));
        m.reload_config(&ctx, &table("permit_user = [\"Admin2\"]"))
            .unwrap();
        assert_eq!(m.permit.permitted, BTreeSet::from(["admin2".to_owned()]));
    }

    fn examples() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples"))
    }

    #[test]
    fn example_module_config_parses() {
        let raw = std::fs::read_to_string(examples().join("modules/s3test.toml")).unwrap();
        let cfg = Config::parse(&table(&raw)).unwrap();
        assert_eq!(cfg.presence, PresenceKind::Stealth);
        assert_eq!(cfg.stealth_names, vec!["s3test".to_owned()]);
        assert_eq!(cfg.permit_user, vec!["mriron".to_owned()]);
    }

    #[test]
    fn example_core_config_lists_s3test_disabled() {
        let loaded = rustworld_core::config::load(&examples().join("rustworld.toml")).unwrap();
        let entry = loaded
            .core
            .module
            .iter()
            .find(|m| m.instance == "s3test")
            .unwrap();
        assert_eq!(entry.kind, KIND);
        assert!(!entry.enabled);
    }
}
