//! Command parsing, access checks and dispatch.
//!
//! Commands live in a dispatch table ([`table`]), looked up case-insensitively by command word. A later command is
//! added by inserting one entry there. A handler gets a [`CommandCtx`] and returns its [`Reply`] lines, which the dispatcher
//! sends in order, one NOTICE per line. A handler that must send a line *before* doing something else (SHUTDOWN) uses
//! [`CommandCtx::reply`] directly; one that must wait (REHASH) spawns a task with a cloned [`Ctx`] and replies from
//! there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rustworld_core::Ctx;
use rustworld_mesh::InboundMessage;
use rustworld_util::command::{CommandSpec, CommandTable, Tokens};
use rustworld_util::time::now_unix_ms;

use crate::chaninfo::chaninfo_lines;
use crate::diag::{dbstatus, loglevel, status};
use crate::netconfig::netconfig_lines;
use crate::servers::{serverinfo_lines, servers_lines};
use crate::userinfo::userinfo_lines;

/// Reply lines, sent in order, one NOTICE each.
pub type Reply = Vec<String>;

/// A command handler.
pub type Handler = fn(&CommandCtx<'_>) -> Reply;

/// How long REHASH waits for the core's rehash to resolve.
pub const REHASH_TIMEOUT: Duration = Duration::from_secs(10);

/// Module state shared with commands and the tasks they spawn.
#[derive(Debug, Default)]
pub struct Shared {
    /// Number of permitted accounts, updated by `reload_config`.
    pub permitted: AtomicUsize,
    /// Set while a REHASH is in flight; cleared by `RehashGuard` when its task ends.
    pub rehash_in_flight: AtomicBool,
}

/// Clears [`Shared::rehash_in_flight`] on drop, so every way out of the REHASH task (reply, failure, timeout, panic)
/// releases it.
struct RehashGuard(Arc<Shared>);

impl RehashGuard {
    /// Claims the in-flight flag; `None` if a REHASH already holds it.
    fn claim(shared: &Arc<Shared>) -> Option<RehashGuard> {
        shared
            .rehash_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| RehashGuard(Arc::clone(shared)))
    }
}

impl Drop for RehashGuard {
    fn drop(&mut self) {
        self.0.rehash_in_flight.store(false, Ordering::Release);
    }
}

impl Shared {
    /// Number of permitted accounts.
    pub fn permitted(&self) -> usize {
        self.permitted.load(Ordering::Relaxed)
    }
}

/// Everything a handler sees: the module context, the message, the sender's account and the arguments.
pub struct CommandCtx<'a> {
    /// The module context.
    pub ctx: &'a Ctx,
    /// The message that carried the command.
    pub msg: &'a InboundMessage,
    /// The sender's account (permitted).
    pub account: &'a str,
    /// The words after the command word.
    pub args: &'a [&'a str],
    /// Module state shared with commands.
    pub shared: &'a Arc<Shared>,
}

impl CommandCtx<'_> {
    /// Sends one reply line now.
    pub fn reply(&self, line: &str) {
        send_reply(self.ctx, self.msg, line);
    }
}

/// Sends one reply line to `msg`'s sender; a failure is logged at WARN.
pub fn send_reply(ctx: &Ctx, msg: &InboundMessage, line: &str) {
    if let Err(e) = ctx.reply(msg, line) {
        tracing::warn!(instance = %ctx.instance(), "reply to {} failed: {e}", msg.from_nick);
    }
}

/// The dispatch table. Every command takes zero or more arguments as far as the table is concerned; handlers answer
/// their own usage lines.
pub fn table() -> CommandTable<Handler> {
    let commands: [(&'static str, Handler, &'static str, &'static str); 10] = [
        ("SHUTDOWN", shutdown, "[reason]", "Shut the daemon down"),
        ("REHASH", rehash, "", "Reload every config"),
        ("USERINFO", userinfo, "<nick>", "Show a user's details"),
        (
            "CHANINFO",
            chaninfo,
            "<#channel>",
            "Show a channel's details",
        ),
        ("SERVERS", servers, "", "List the network members"),
        (
            "SERVERINFO",
            serverinfo,
            "<name|glob>",
            "Show network members in full",
        ),
        (
            "NETCONFIG",
            netconfig,
            "[section]",
            "Show the network config",
        ),
        (
            "LOGLEVEL",
            loglevel,
            "[<target> <level>]",
            "Show or set log levels",
        ),
        ("DBSTATUS", dbstatus, "", "Show database pool health"),
        ("STATUS", status, "", "Show the core's status"),
    ];
    let mut t = CommandTable::new();
    for (name, handler, syntax, help) in commands {
        t.add(CommandSpec {
            name,
            handler,
            min_args: 0,
            syntax,
            help,
        });
    }
    t
}

/// Dispatches `text`: the first word selects the handler (case-insensitively); the rest are its arguments. An unknown
/// command is answered `Invalid command: <WORD>`; an empty message is ignored.
pub fn dispatch(
    table: &CommandTable<Handler>,
    ctx: &Ctx,
    msg: &InboundMessage,
    account: &str,
    shared: &Arc<Shared>,
) {
    let tokens = Tokens::new(&msg.text);
    let Some(word) = tokens.upper(0) else {
        return;
    };
    let args: Vec<&str> = (1..tokens.len()).filter_map(|i| tokens.get(i)).collect();
    let cx = CommandCtx {
        ctx,
        msg,
        account,
        args: &args,
        shared,
    };
    let lines = match table.lookup(&word) {
        Some(spec) => (spec.handler)(&cx),
        None => vec![format!("Invalid command: {word}")],
    };
    for line in &lines {
        cx.reply(line);
    }
}

/// `SHUTDOWN [reason]`: replies `Shutting down: <reason>`, then asks the core to shut down. Does not wait: the core
/// waits for modules to stop during shutdown.
fn shutdown(cx: &CommandCtx<'_>) -> Reply {
    let Some(control) = cx.ctx.control() else {
        return vec!["SHUTDOWN not permitted: module has no control grant".to_owned()];
    };
    let reason = if cx.args.is_empty() {
        format!("SHUTDOWN by {}", cx.account)
    } else {
        cx.args.join(" ")
    };
    cx.reply(&format!("Shutting down: {reason}"));
    tracing::info!(instance = %cx.ctx.instance(), "SHUTDOWN by {}: {reason}", cx.account);
    match control.shutdown(&reason) {
        Ok(()) => Vec::new(),
        Err(e) => vec![format!("SHUTDOWN failed (not shutting down): {e}")],
    }
}

/// `REHASH`: asks the core to reload every config (this module's `reload_config` updates `permit_user`), then replies
/// `Rehashed: <n> permitted accounts` from a spawned task, so `handle` does not block. While one is in flight, another
/// is answered `REHASH already in progress`.
fn rehash(cx: &CommandCtx<'_>) -> Reply {
    let Some(control) = cx.ctx.control() else {
        return vec!["REHASH not permitted: module has no control grant".to_owned()];
    };
    let Some(guard) = RehashGuard::claim(cx.shared) else {
        return vec!["REHASH already in progress".to_owned()];
    };
    let ctx = cx.ctx.clone();
    let msg = cx.msg.clone();
    let shared = Arc::clone(cx.shared);
    tokio::spawn(async move {
        let _guard = guard;
        let line = match tokio::time::timeout(REHASH_TIMEOUT, control.rehash()).await {
            Ok(Ok(())) => format!("Rehashed: {} permitted accounts", shared.permitted()),
            Ok(Err(e)) => format!("REHASH failed: {e}"),
            Err(_) => "REHASH failed: timed out".to_owned(),
        };
        send_reply(&ctx, &msg, &line);
    });
    Vec::new()
}

/// `USERINFO <nick>`: the user's details from the latest live state (see [`userinfo_lines`]).
fn userinfo(cx: &CommandCtx<'_>) -> Reply {
    let Some(nick) = cx.args.first() else {
        return vec!["Usage: USERINFO <nick>".to_owned()];
    };
    userinfo_lines(&cx.ctx.snapshot(), nick, now_unix_ms()).unwrap_or_else(|e| vec![e.to_string()])
}

/// `CHANINFO <#channel>`: the channel's details from the latest live state (see [`chaninfo_lines`]).
fn chaninfo(cx: &CommandCtx<'_>) -> Reply {
    let Some(channel) = cx.args.first() else {
        return vec!["Usage: CHANINFO <#channel>".to_owned()];
    };
    chaninfo_lines(&cx.ctx.snapshot(), channel, now_unix_ms())
        .unwrap_or_else(|e| vec![e.to_string()])
}

/// `SERVERS`: every network member and the totals (see [`servers_lines`]).
fn servers(cx: &CommandCtx<'_>) -> Reply {
    servers_lines(&cx.ctx.snapshot()).unwrap_or_else(|e| vec![e.to_string()])
}

/// `SERVERINFO <name|glob>`: the matching network members in full (see [`serverinfo_lines`]).
fn serverinfo(cx: &CommandCtx<'_>) -> Reply {
    let Some(pattern) = cx.args.first() else {
        return vec!["Usage: SERVERINFO <name|glob>".to_owned()];
    };
    serverinfo_lines(&cx.ctx.snapshot(), pattern).unwrap_or_else(|e| vec![e.to_string()])
}

/// `NETCONFIG [section]`: one section of the network config (see [`netconfig_lines`]).
fn netconfig(cx: &CommandCtx<'_>) -> Reply {
    netconfig_lines(&cx.ctx.snapshot(), cx.args.first().copied())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::RwLock;

    use rustworld_core::{CtxParts, HostRequest, Scope};
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{Action, InboundTarget, MessageId, MsgKind, SessionId};
    use tokio::sync::mpsc;

    use super::*;

    /// Dispatches `text` from a permitted user against a context whose snapshot is `state`; returns the reply lines.
    fn run(state: rustworld_mesh::State, text: &str) -> Vec<String> {
        let (mut parts, mut rx): (CtxParts, mpsc::Receiver<HostRequest>) =
            CtxParts::for_test("debug");
        parts.granted = BTreeSet::from([Scope::ServerNotice]);
        parts.snapshot = Arc::new(RwLock::new(Arc::new(state)));
        let ctx = Ctx::new(parts);
        let msg = InboundMessage {
            id: MessageId(1),
            from: SessionId(0x20),
            from_nick: "someone".to_owned(),
            from_account: Some("admin".to_owned()),
            secure: false,
            target: InboundTarget::Stealth("debug".to_owned()),
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
            seen_by: Vec::new(),
        };
        dispatch(&table(), &ctx, &msg, "admin", &Arc::new(Shared::default()));
        let mut lines = Vec::new();
        while let Ok(req) = rx.try_recv() {
            match req {
                HostRequest::Submit {
                    action: Action::Message { text, .. },
                    ..
                } => lines.push(text),
                other => panic!("unexpected host request {:?}", other.origin()),
            }
        }
        lines
    }

    fn state() -> rustworld_mesh::State {
        StateBuilder::new()
            .user(5, "Alice", "alice", "a.host", "192.0.2.1")
            .member("#Chan", 5, true, false)
            .build()
    }

    #[test]
    fn userinfo_dispatch_replies_each_line() {
        let lines = run(state(), "userinfo alice");
        assert_eq!(lines.len(), 12, "{lines:?}");
        assert_eq!(lines[0], "USERINFO Alice!alice@a.host [192.0.2.1]");
        assert_eq!(lines[10], "Channels (1): @#Chan");
        assert_eq!(lines[11], "End of USERINFO");
    }

    #[test]
    fn chaninfo_dispatch_replies_each_line() {
        let lines = run(state(), "CHANINFO #chan");
        assert_eq!(lines[0], "CHANINFO #Chan Modes: +");
        assert_eq!(
            lines[4],
            "@ Alice!alice@a.host 00000000000000000000000000000005"
        );
        assert_eq!(lines.last().unwrap(), "End of CHANINFO");
    }

    #[test]
    fn usage_and_not_found() {
        assert_eq!(run(state(), "USERINFO"), vec!["Usage: USERINFO <nick>"]);
        assert_eq!(run(state(), "CHANINFO"), vec!["Usage: CHANINFO <#channel>"]);
        assert_eq!(run(state(), "USERINFO bob"), vec!["No such nick: bob"]);
        assert_eq!(
            run(state(), "CHANINFO #none"),
            vec!["No such channel: #none"]
        );
    }

    #[test]
    fn table_registers_this_tasks_commands() {
        let t = table();
        assert!(t.lookup("userinfo").is_some());
        assert!(t.lookup("NOPE").is_none());
        assert_eq!(
            t.iter().map(|c| c.name).collect::<Vec<_>>(),
            vec![
                "CHANINFO",
                "DBSTATUS",
                "LOGLEVEL",
                "NETCONFIG",
                "REHASH",
                "SERVERINFO",
                "SERVERS",
                "SHUTDOWN",
                "STATUS",
                "USERINFO"
            ]
        );
    }

    fn net_state() -> rustworld_mesh::State {
        StateBuilder::new()
            .user(5, "Alice", "alice", "a.host", "192.0.2.1")
            .netconfig(
                serde_json::from_value(serde_json::json!({
                    "version": 3,
                    "name": "net",
                    "admin_key": "ff".repeat(32),
                    "members": [{
                        "id": 1,
                        "name": "hub.example.net",
                        "role": "hub",
                        "votes": 1,
                        "cert_sha256": "00".repeat(32),
                    }],
                    "links": [],
                }))
                .unwrap(),
            )
            .build()
    }

    #[test]
    fn servers_serverinfo_netconfig_dispatch() {
        assert_eq!(
            run(net_state(), "servers"),
            vec![
                "hub.example.net id 1 role hub votes 1 users 1 linked",
                "Total: 1 servers, 1 users"
            ]
        );
        assert_eq!(
            run(net_state(), "SERVERINFO HUB.*"),
            vec![
                "hub.example.net id 1 role hub votes 1 address - client_address - cert 0000000000000000\u{2026} \
                 users 1 linked"
            ]
        );
        assert_eq!(
            run(net_state(), "NETCONFIG"),
            vec![
                "Network net config version 3",
                "Rules: active 1",
                "Members: 1",
                "Admin key: ffffffffffffffff\u{2026}",
                "Chain length: 0",
                "End of NETCONFIG",
            ]
        );
        assert_eq!(
            run(net_state(), "netconfig jupes"),
            vec!["Nick jupes: -", "Server jupes: -", "End of NETCONFIG"]
        );
    }

    #[test]
    fn servers_usage_not_found_and_no_config() {
        assert_eq!(
            run(net_state(), "SERVERINFO"),
            vec!["Usage: SERVERINFO <name|glob>"]
        );
        assert_eq!(
            run(net_state(), "SERVERINFO leaf*"),
            vec!["No such server: leaf*"]
        );
        assert_eq!(run(state(), "SERVERS"), vec!["No network config"]);
        assert_eq!(run(state(), "SERVERINFO *"), vec!["No network config"]);
        assert_eq!(
            run(state(), "NETCONFIG"),
            vec!["No network config", "End of NETCONFIG"]
        );
    }

    #[test]
    fn shared_counts_permitted() {
        let s = Shared::default();
        s.permitted.store(4, Ordering::Relaxed);
        assert_eq!(s.permitted(), 4);
    }

    #[test]
    fn rehash_guard_is_exclusive_and_released_on_drop() {
        let s = Arc::new(Shared::default());
        let g = RehashGuard::claim(&s).unwrap();
        assert!(s.rehash_in_flight.load(Ordering::Acquire));
        assert!(RehashGuard::claim(&s).is_none());
        drop(g);
        assert!(!s.rehash_in_flight.load(Ordering::Acquire));
        assert!(RehashGuard::claim(&s).is_some());
    }
}
