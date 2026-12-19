//! Server tracking: ADDSERVER, REMSERVER, LEARNNET and CHECKNET, and the link events that keep the `servers` table
//! current.
//!
//! The servers worth tracking are the members of the network config: GNUWorld learns a server from the network
//! before it may be added, and here the config is what names the network's servers, so ADDSERVER only accepts a
//! configured member (linked or not). Whether a server is linked, and since when a missing one has been away, is read
//! from the live network state; the table keeps what the state cannot: which servers are expected, whether a missing
//! one is reported, and the last link and split times seen.
//!
//! GNUWorld's server pings, time sync and version polling are not ported: the mesh watches its members' health
//! itself.

use rustworld_core::{BoxFuture, Ctx, ServerInfo};
use rustworld_util::mask::glob_match;
use rustworld_util::time::{format_ago, now_unix_ms};
use tracing::Level;

use crate::cmd_opers::SERVER_MAX_NAME;
use crate::commands::{CommandCtx, Reply};
use crate::store::{Store, StoreError, TrackedServer};

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// Logs a failed store call of the running command to the module's log target.
fn log_failure(cx: &CommandCtx<'_>, what: &str, e: &StoreError) {
    let text = format!("{} {what}: {e}", cx.command.name);
    cx.ctx.log_event(Level::WARN, None, &text);
}

/// The tracked server named `name` (ASCII case-insensitively) in `servers`.
fn tracked<'s>(servers: &'s [TrackedServer], name: &str) -> Option<&'s TrackedServer> {
    servers.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

/// The configured member `pattern` names, or the refusal to reply: with a `*`, the first linked member it matches
/// (GNUWorld's `findExpandedServerName`, ADDSERVERCommand.cc:52-62); else the member of that name, which GNUWorld
/// does not check (only members of the network config are tracked here).
fn pick_member(pattern: &str, members: &[ServerInfo]) -> Result<String, String> {
    if pattern.contains('*') {
        return members
            .iter()
            .filter(|m| m.linked)
            .find(|m| glob_match(pattern, &m.name))
            .map(|m| m.name.clone())
            .ok_or_else(|| format!("I can't find a linked server that matches {pattern}"));
    }
    members
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(pattern))
        .map(|m| m.name.clone())
        .ok_or_else(|| format!("Server '{pattern}' is not a member of the network"))
}

/// ADDSERVER <server> [-nr]: starts tracking a member of the network; `-nr` keeps it out of the missing reports.
pub(crate) fn addserver_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { vec![addserver_reply(cx).await] })
}

/// ADDSERVER as ADDSERVERCommand.cc:36-108.
async fn addserver_reply(cx: &mut CommandCtx<'_>) -> String {
    let Some(pattern) = cx.args.first() else {
        return cx.usage();
    };
    if pattern.len() > SERVER_MAX_NAME {
        return format!("Server name can't be more than {SERVER_MAX_NAME} characters in length.");
    }
    let name = match pick_member(pattern, &cx.ctx.net().servers()) {
        Ok(name) => name,
        Err(refusal) => return refusal,
    };
    cx.chan_log(&format!("ADDSERVER {name}"));
    // As in GNUWorld, any second word but `-nr` is ignored.
    let report = !cx
        .args
        .get(1)
        .is_some_and(|o| o.eq_ignore_ascii_case("-nr"));
    match cx.store.add_server(&name, report, now_ms()).await {
        Ok(_) => format!("Server '{name}' has been added successfully"),
        Err(StoreError::Exists(_)) => format!("Server '{name}' is already in my database!"),
        Err(e) => {
            log_failure(cx, &name, &e);
            format!("Database error while adding server '{name}'")
        }
    }
}

/// REMSERVER <server>: stops tracking a server; refused while opers belong to it.
pub(crate) fn remserver_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { vec![remserver_reply(cx).await] })
}

async fn remserver_reply(cx: &mut CommandCtx<'_>) -> String {
    let Some(arg) = cx.args.first() else {
        return cx.usage();
    };
    // REMSERVERCommand.cc:51-54.
    if arg.len() > SERVER_MAX_NAME {
        return format!("Server name can't be longer than {SERVER_MAX_NAME} characters");
    }
    let servers = match cx.store.servers().await {
        Ok(servers) => servers,
        Err(e) => {
            log_failure(cx, arg, &e);
            return "Database error, unable to remove the server.".to_owned();
        }
    };
    let Some(server) = tracked(&servers, arg) else {
        return format!("Server {arg} is not in my database!");
    };
    let name = server.name.clone();
    // REMSERVERCommand.cc:63.
    cx.chan_log_command();
    let users = cx
        .store
        .opers()
        .filter(|o| {
            o.server
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(&name))
        })
        .count();
    if users > 0 {
        return format!("There are {users} users added to that server, please remove them first");
    }
    let by = cx
        .net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
    cx.chan_log(&format!(
        "Removing server '{name}' from the database at the request of {by}"
    ));
    match cx.store.remove_server(&name).await {
        Ok(()) => format!("Server \u{2}{name}\u{2} has been successfully removed"),
        Err(e) => {
            log_failure(cx, &name, &e);
            format!("Database error while removing server \u{2}{name}\u{2}")
        }
    }
}

/// LEARNNET: tracks every linked member of the network that is not tracked yet, except RustWorld's own member.
pub(crate) fn learnnet_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { vec![learnnet_reply(cx).await] })
}

/// LEARNNET as LEARNNETCommand.cc:44-104, with GNUWorld's msgchan lines.
async fn learnnet_reply(cx: &mut CommandCtx<'_>) -> String {
    cx.chan_log("LEARNNET ");
    let by = cx
        .net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
    cx.chan_log(&format!("Learning network status at the request of: {by}"));
    let own = cx.ctx.member_name();
    let mut added = 0;
    for member in cx.ctx.net().servers() {
        if !member.linked || member.name.eq_ignore_ascii_case(own) {
            continue;
        }
        // A member already tracked is refused by the table and skipped.
        match cx.store.add_server(&member.name, true, now_ms()).await {
            Ok(_) => added += 1,
            Err(StoreError::Exists(_)) => {}
            Err(e) => {
                log_failure(cx, &member.name, &e);
                cx.chan_log(&format!("Error while learning server: {}", member.name));
            }
        }
    }
    let text = format!("Finished learning the network. Learned a total of {added} servers");
    cx.chan_log(&text);
    text
}

/// CHECKNET: lists the tracked servers whose missing reports are on and that are not linked, between GNUWorld's
/// header and total (CHECKNETCommand.cc:38-127).
pub(crate) fn checknet_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { checknet_reply(cx).await })
}

/// GNUWorld's line for a missing server (CHECKNETCommand.cc:55-80): `[<unix time>] <age> ago` for the last split and
/// the last link, ` unknown ` for a time it does not have. The mesh gives no split reason, so that is empty.
fn missing_line(name: &str, split: Option<u64>, linked: Option<u64>, now: u64) -> String {
    let mut line = format!("Server \u{2}{name}\u{2} Is missing, Last split: ");
    match split {
        Some(t) => line.push_str(&format!(
            "[{}] {} ago, Split Reason:",
            t / 1000,
            format_ago(t, now)
        )),
        None => line.push_str(" unknown "),
    }
    line.push_str(" Last connected: ");
    match linked {
        Some(t) => line.push_str(&format!("[{}] {} ago", t / 1000, format_ago(t, now))),
        None => line.push_str(" unknown "),
    }
    line
}

async fn checknet_reply(cx: &mut CommandCtx<'_>) -> Reply {
    let now = now_unix_ms();
    let mut lines = vec![format!("Checking network status as at {}", now / 1000)];
    cx.chan_log("CHECKNET");
    let servers = match cx.store.servers().await {
        Ok(servers) => servers,
        Err(e) => {
            log_failure(cx, "reading the servers", &e);
            lines.push("Database error while checking the network".to_owned());
            return lines;
        }
    };
    let members = cx.ctx.net().servers();
    let mut missing = 0;
    for server in servers.iter().filter(|s| s.report_missing) {
        let member = members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&server.name));
        // A tracked server that left the network config is missing too.
        if member.is_some_and(|m| m.linked) {
            continue;
        }
        // The live state knows best since when a member is away; the table remembers the last split it saw.
        let split = member
            .and_then(|m| m.absent_since_ms)
            .or_else(|| server.last_split.and_then(|t| u64::try_from(t).ok()));
        let linked = server.last_linked.and_then(|t| u64::try_from(t).ok());
        lines.push(missing_line(&server.name, split, linked, now));
        missing += 1;
    }
    lines.push("Finished checking the status of the network.".to_owned());
    lines.push(format!("Found a total of {missing} missing servers"));
    lines
}

/// A member linked again: records the time if the server is tracked and reports it to the msgchan otherwise.
///
/// GNUWorld's report names the uplink too ("... via <uplink>"). The mesh has none to name: the live state records
/// which members are on this member's side of the network, not through which link a member joined it, so the report
/// names the server only.
pub(crate) async fn on_linked(ctx: &Ctx, store: &Store, name: &str) {
    match store.mark_linked(name, now_ms()).await {
        Ok(true) => {}
        Ok(false) => ctx.log_event(
            Level::INFO,
            None,
            &format!("Unknown server just connected: {name}"),
        ),
        Err(e) => ctx.log_event(
            Level::WARN,
            None,
            &format!("recording the link of {name}: {e}"),
        ),
    }
}

/// A member split: records the time it left (or now, when the state does not say) if the server is tracked. As in
/// GNUWorld (ccontrol.cc:1137-1160) nothing is logged.
pub(crate) async fn on_split(ctx: &Ctx, store: &Store, name: &str, since_ms: Option<u64>) {
    let at = since_ms.map_or_else(now_ms, |t| i64::try_from(t).unwrap_or(i64::MAX));
    if let Err(e) = store.mark_split(name, at).await {
        let text = format!("recording the split of {name}: {e}");
        ctx.log_event(Level::WARN, None, &text);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};

    use rustworld_core::{Delivery, Module, NetEvent};
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{ServerId, Stamp, State};
    use tracing::Event;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, Registry};

    use super::*;
    use crate::commands::tests::Fixture;
    use crate::{CControl, Config};

    /// The network config: `hub.example.net` (1), `leaf.example.net` (2) and RustWorld's own member `test.member`
    /// (3), the member name of a test context.
    const NETWORK: &str = r#"
version = 1
name = "testnet"
admin_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
links = []

[[members]]
id = 1
name = "hub.example.net"
role = "hub"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"

[[members]]
id = 2
name = "leaf.example.net"
role = "leaf"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"

[[members]]
id = 3
name = "test.member"
role = "service"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"
"#;

    /// How long ago `leaf.example.net` split in [`net`] (ms).
    const LEAF_AWAY_MS: u64 = 5 * 60 * 1000;

    /// The fixture's users (`alice` a CODER, `bob` an OPER, both IRC operators) on the network of [`NETWORK`]; with
    /// `leaf_split`, `leaf.example.net` is away since [`LEAF_AWAY_MS`] ago.
    fn net(leaf_split: bool) -> State {
        let mut state = StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .oper(2, "opers")
            // The accounts the tests add, logged in (ADDUSER takes the account's ID from its client).
            .user(5, "erin", "e", "e.example", "10.0.0.5")
            .account(5, "erin", 5, 0)
            .user(6, "frank", "f", "f.example", "10.0.0.6")
            .account(6, "frank", 6, 0)
            .netconfig(toml::from_str(NETWORK).unwrap())
            .build();
        if leaf_split {
            state.side = Some(BTreeSet::from([ServerId(1), ServerId(3)]));
            let mut stamp = Stamp::ZERO;
            stamp.wall_ms = now_unix_ms() - LEAF_AWAY_MS;
            state.absent_since.insert(ServerId(2), stamp);
        }
        state
    }

    async fn fixture(test: &str, leaf_split: bool) -> Option<Fixture> {
        Some(Fixture::new(test).await?.with_net(net(leaf_split)))
    }

    async fn texts(f: &mut Fixture, from: u128, text: &str) -> Vec<String> {
        f.send(from, text)
            .await
            .into_iter()
            .map(|(_, text)| text)
            .collect()
    }

    async fn store(f: &Fixture) -> Store {
        Store::open(f.pool.clone()).await.unwrap()
    }

    async fn rows(f: &Fixture) -> Vec<TrackedServer> {
        store(f).await.servers().await.unwrap()
    }

    #[tokio::test]
    async fn addserver_tracks_a_member() {
        let Some(mut f) = fixture("addserver_tracks_a_member", false).await else {
            return;
        };
        assert_eq!(
            texts(&mut f, 1, "ADDSERVER HUB.example.net").await,
            ["Server 'hub.example.net' has been added successfully"]
        );
        assert_eq!(
            texts(&mut f, 1, "ADDSERVER leaf.* -NR").await,
            ["Server 'leaf.example.net' has been added successfully"]
        );
        let rows = rows(&f).await;
        let got: Vec<(&str, bool)> = rows
            .iter()
            .map(|s| (s.name.as_str(), s.report_missing))
            .collect();
        assert_eq!(
            got,
            [("hub.example.net", true), ("leaf.example.net", false)]
        );
        assert!(
            rows.iter()
                .all(|s| s.last_linked.is_none() && s.last_split.is_none())
        );
    }

    #[tokio::test]
    async fn addserver_refusals() {
        let Some(mut f) = fixture("addserver_refusals", false).await else {
            return;
        };
        assert_eq!(
            texts(&mut f, 1, "ADDSERVER nosuch.example.net").await,
            ["Server 'nosuch.example.net' is not a member of the network"]
        );
        // ADDSERVERCommand.cc:52-62: a mask takes the first linked server it matches.
        assert_eq!(
            texts(&mut f, 1, "ADDSERVER nosuch.*").await,
            ["I can't find a linked server that matches nosuch.*"]
        );
        // ADDSERVERCommand.cc:44-49.
        assert_eq!(
            texts(&mut f, 1, &format!("ADDSERVER {}.net", "s".repeat(60))).await,
            ["Server name can't be more than 63 characters in length."]
        );
        assert!(rows(&f).await.is_empty());
        texts(&mut f, 1, "ADDSERVER hub.example.net").await;
        assert_eq!(
            texts(&mut f, 1, "ADDSERVER Hub.Example.Net").await,
            ["Server 'hub.example.net' is already in my database!"]
        );
        // An OPER may not add servers.
        assert_ne!(
            texts(&mut f, 2, "ADDSERVER leaf.example.net").await,
            ["Server 'leaf.example.net' has been added successfully"]
        );
        assert_eq!(rows(&f).await.len(), 1);
    }

    #[tokio::test]
    async fn remserver_removes_a_server() {
        let Some(mut f) = fixture("remserver_removes_a_server", false).await else {
            return;
        };
        texts(&mut f, 1, "ADDSERVER hub.example.net").await;
        assert_eq!(
            texts(&mut f, 1, "REMSERVER HUB.example.net").await,
            ["Server \u{2}hub.example.net\u{2} has been successfully removed"]
        );
        assert!(rows(&f).await.is_empty());
        assert_eq!(
            texts(&mut f, 1, "REMSERVER hub.example.net").await,
            ["Server hub.example.net is not in my database!"]
        );
    }

    #[tokio::test]
    async fn remserver_is_refused_while_opers_belong_to_it() {
        let Some(mut f) = fixture("remserver_is_refused_while_opers_belong_to_it", false).await
        else {
            return;
        };
        texts(&mut f, 1, "ADDSERVER hub.example.net").await;
        for account in ["erin", "frank"] {
            assert_eq!(
                texts(
                    &mut f,
                    1,
                    &format!("ADDUSER {account} oper hub.example.net")
                )
                .await,
                ["Oper successfully added."]
            );
        }
        assert_eq!(
            texts(&mut f, 1, "REMSERVER hub.example.net").await,
            ["There are 2 users added to that server, please remove them first"]
        );
        assert_eq!(rows(&f).await.len(), 1);
        texts(&mut f, 1, "REMUSER erin").await;
        texts(&mut f, 1, "REMUSER frank").await;
        assert_eq!(
            texts(&mut f, 1, "REMSERVER hub.example.net").await,
            ["Server \u{2}hub.example.net\u{2} has been successfully removed"]
        );
    }

    #[tokio::test]
    async fn learnnet_adds_the_linked_members() {
        let Some(mut f) = fixture("learnnet_adds_the_linked_members", true).await else {
            return;
        };
        f.take_logs();
        // The leaf is split and the own member is skipped: only the hub is learned.
        assert_eq!(
            texts(&mut f, 1, "LEARNNET").await,
            ["Finished learning the network. Learned a total of 1 servers"]
        );
        let (_, log) = f.take_logs();
        assert!(
            log.contains(&"Finished learning the network. Learned a total of 1 servers".to_owned()),
            "{log:?}"
        );
        let names: Vec<String> = rows(&f).await.into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["hub.example.net"]);
        assert!(rows(&f).await[0].report_missing);
        // Known servers are not learned again, without a complaint; the leaf is once it links.
        let mut f = f.with_net(net(false));
        f.take_logs();
        assert_eq!(
            texts(&mut f, 1, "LEARNNET").await,
            ["Finished learning the network. Learned a total of 1 servers"]
        );
        assert_eq!(
            texts(&mut f, 1, "LEARNNET").await,
            ["Finished learning the network. Learned a total of 0 servers"]
        );
        let (_, log) = f.take_logs();
        assert!(
            !log.iter().any(|l| l.starts_with("Error while learning")),
            "{log:?}"
        );
        assert_eq!(rows(&f).await.len(), 2);
    }

    /// The CHECKNET reply without its first line, after checking that line is the header with the time.
    async fn checknet(f: &mut Fixture) -> Vec<String> {
        let before = now_unix_ms() / 1000;
        let mut lines = texts(f, 2, "CHECKNET").await;
        let header = lines.remove(0);
        let at: u64 = header
            .strip_prefix("Checking network status as at ")
            .unwrap()
            .parse()
            .unwrap();
        assert!(at >= before && at <= now_unix_ms() / 1000, "{header}");
        lines
    }

    #[tokio::test]
    async fn checknet_lists_the_missing_servers() {
        let Some(mut f) = fixture("checknet_lists_the_missing_servers", false).await else {
            return;
        };
        let none = [
            "Finished checking the status of the network.",
            "Found a total of 0 missing servers",
        ];
        assert_eq!(checknet(&mut f).await, none);
        let s = store(&f).await;
        s.add_server("hub.example.net", true, 0).await.unwrap();
        s.add_server("leaf.example.net", false, 0).await.unwrap();
        assert_eq!(checknet(&mut f).await, none);
        // A tracked server that left the network config is missing; its split time comes from the table. One whose
        // missing reports are off is left out.
        s.add_server("gone.example.net", true, 0).await.unwrap();
        let split = i64::try_from(now_unix_ms()).unwrap() - 2 * 3_600_000;
        s.mark_split("gone.example.net", split).await.unwrap();
        s.add_server("old.example.net", true, 0).await.unwrap();
        let mut f = f.with_net(net(true));
        assert_eq!(
            checknet(&mut f).await,
            [
                // CHECKNETCommand.cc:55-80.
                &format!(
                    "Server \u{2}gone.example.net\u{2} Is missing, Last split: [{}] 2h ago, Split Reason: Last \
                     connected:  unknown ",
                    split / 1000
                ),
                "Server \u{2}old.example.net\u{2} Is missing, Last split:  unknown  Last connected:  unknown ",
                "Finished checking the status of the network.",
                "Found a total of 2 missing servers",
            ]
        );
    }

    /// Every message the module logged to its own target.
    type Seen = Arc<Mutex<Vec<String>>>;

    struct Capture(Seen);

    struct Message(Option<String>);

    impl Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = Some(format!("{value:?}"));
            }
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "message" {
                self.0 = Some(value.to_owned());
            }
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            if event.metadata().target() != "module::ccontrol" {
                return;
            }
            let mut message = Message(None);
            event.record(&mut message);
            if let Some(text) = message.0 {
                self.0.lock().unwrap().push(text);
            }
        }
    }

    const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    /// Delivers `event` to `module` and returns the lines it logged.
    async fn deliver(module: &mut CControl, ctx: &Ctx, event: NetEvent) -> Vec<String> {
        let seen = Seen::default();
        let d = Delivery {
            event,
            snapshot: Arc::new(State::new()),
            seq: None,
        };
        let subscriber = Registry::default().with(Capture(Arc::clone(&seen)));
        {
            let _guard = tracing::subscriber::set_default(subscriber);
            module.handle(ctx, d).await.unwrap();
        }
        seen.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn link_events_update_the_table_and_report() {
        let Some(f) = Fixture::new("link_events_update_the_table_and_report").await else {
            return;
        };
        let s = store(&f).await;
        s.add_server("hub.example.net", true, 0).await.unwrap();
        s.add_server("leaf.example.net", false, 0).await.unwrap();
        let mut module = CControl::new(Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap());
        module.store = Some(store(&f).await);
        let (ctx, _rx) = Ctx::new_for_test("ccontrol", BTreeSet::new(), None);
        let by_name = |rows: Vec<TrackedServer>| -> BTreeMap<String, TrackedServer> {
            rows.into_iter().map(|s| (s.name.clone(), s)).collect()
        };

        // A split is recorded under its tracked name, with the time the state gives, and not logged
        // (ccontrol.cc:1137-1160).
        let lines = deliver(
            &mut module,
            &ctx,
            NetEvent::ServerSplit {
                name: "Hub.Example.Net".to_owned(),
                since_ms: Some(1_000),
            },
        )
        .await;
        assert!(lines.is_empty(), "{lines:?}");
        // A server with reports off splits silently; without a time the split is recorded as now.
        let before = i64::try_from(now_unix_ms()).unwrap();
        let lines = deliver(
            &mut module,
            &ctx,
            NetEvent::ServerSplit {
                name: "leaf.example.net".to_owned(),
                since_ms: None,
            },
        )
        .await;
        assert!(lines.is_empty(), "{lines:?}");
        let rows = by_name(s.servers().await.unwrap());
        assert_eq!(rows["hub.example.net"].last_split, Some(1_000));
        assert!(rows["leaf.example.net"].last_split.unwrap() >= before);

        // A tracked server linking is recorded and not reported.
        let lines = deliver(
            &mut module,
            &ctx,
            NetEvent::ServerLinked {
                name: "hub.example.net".to_owned(),
            },
        )
        .await;
        assert!(lines.is_empty(), "{lines:?}");
        let rows = by_name(s.servers().await.unwrap());
        assert!(rows["hub.example.net"].last_linked.unwrap() >= before);
        assert_eq!(rows["leaf.example.net"].last_linked, None);

        // An untracked server is reported when it links and ignored when it splits.
        let lines = deliver(
            &mut module,
            &ctx,
            NetEvent::ServerLinked {
                name: "new.example.net".to_owned(),
            },
        )
        .await;
        assert_eq!(lines, ["Unknown server just connected: new.example.net"]);
        let lines = deliver(
            &mut module,
            &ctx,
            NetEvent::ServerSplit {
                name: "new.example.net".to_owned(),
                since_ms: None,
            },
        )
        .await;
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(s.servers().await.unwrap().len(), 2);
    }
}
