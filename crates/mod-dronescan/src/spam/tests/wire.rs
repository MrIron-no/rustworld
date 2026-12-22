//! The engine through `handle`: the inputs, the `[S]` line, the actions, the timers and the `joinasservice` joins, on
//! tokio's paused clock, without a database (`dc` = dronescan.cc).

use std::sync::Arc;
use std::time::Duration;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, JoinKind, Module, NetEvent, StateSeq};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, Outcome, SessionId,
    Source, State,
};

use super::*;
use crate::Dronescan;
use crate::config::Config;

const ME: SessionId = SessionId(99);
const CONSOLE: &str = "#ds.console";

/// 1 `spammer` (10.1.1.1), 2 `oper` (an IRC operator), 3 `gated` (behind the gateway 192.0.2.10), 4 `service`
/// (`+k`); `#spam` (1, 2, 3, 4 and the pseudo-user), `#Two` (1), `#quiet` (1); the pseudo-user `E` in the console.
pub(super) fn builder() -> StateBuilder {
    StateBuilder::new()
        .user(1, "spammer", "sp", "spam.example", "10.1.1.1")
        .user(2, "oper", "op", "oper.example", "10.2.2.2")
        .oper(2, "opers")
        .user(3, "gated", "gate", "gw.example", "192.0.2.10")
        .user(4, "service", "svc", "svc.example", "10.4.4.4")
        .umodes(4, "+k")
        .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
        .channel(CONSOLE)
        .member(CONSOLE, 99, true, false)
        .channel("#spam")
        .member("#spam", 1, false, false)
        .member("#spam", 2, false, false)
        .member("#spam", 3, false, false)
        .member("#spam", 4, false, false)
        .member("#spam", 99, true, false)
        .channel("#Two")
        .member("#Two", 1, false, false)
        .channel("#quiet")
        .member("#quiet", 1, false, false)
}

pub(super) struct T {
    pub(super) m: Dronescan,
    pub(super) ctx: Ctx,
    log: HostLog,
    pub(super) net: Arc<State>,
}

impl T {
    /// A module RUNNING with `tables` loaded; the live state of its context is `live` (the delivery's is
    /// [`builder`]'s).
    pub(super) async fn with_live(tables: &SpamTables, live: State) -> T {
        crate::testlog::install();
        let net = Arc::new(builder().build());
        let mut m = Dronescan::new(Config::parse(&toml::from_str("").unwrap()).unwrap());
        assert!(m.spam.load(tables).is_empty());
        let (ctx, log) = Ctx::new_for_test_answering(
            "dronescan",
            m.manifest().scopes,
            Some(ME),
            Arc::new(live),
            |_: &Action| Outcome::Confirmed,
        );
        m.arm_flood_timers(&ctx);
        m.arm_spam_sweep(&ctx);
        let mut t = T { m, ctx, log, net };
        t.deliver(NetEvent::Ready).await;
        t.take().await;
        t
    }

    pub(super) async fn new(tables: &SpamTables) -> T {
        T::with_live(tables, builder().build()).await
    }

    pub(super) async fn deliver(&mut self, event: NetEvent) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(&self.net),
            seq: None,
        };
        self.m.handle(&self.ctx, d).await.unwrap();
    }

    async fn deliver_at(&mut self, event: NetEvent, snapshot: &Arc<State>, seq: u64) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(snapshot),
            seq: Some(StateSeq(seq)),
        };
        self.m.handle(&self.ctx, d).await.unwrap();
    }

    async fn message(&mut self, from: u128, target: InboundTarget, kind: MsgKind, text: &str) {
        let msg = InboundMessage {
            id: MessageId(1),
            from: SessionId(from),
            from_nick: "x".to_owned(),
            from_account: None,
            secure: false,
            target,
            kind,
            text: text.to_owned(),
            seen_by: Vec::new(),
        };
        self.deliver(NetEvent::Message(msg)).await;
    }

    pub(super) async fn chan(&mut self, from: u128, text: &str) {
        let target = InboundTarget::Channel("#spam".to_owned());
        self.message(from, target, MsgKind::Privmsg, text).await;
    }

    /// The console's `[S]` lines with their continuations (WARN records the console channel's sink forwards, without
    /// the level) and the
    /// actions since the last call (CTCP answers left out). The module sends the console channel nothing itself.
    pub(super) async fn take(&mut self) -> (Vec<String>, Vec<Action>) {
        let mut other = Vec::new();
        for a in self.log.take().await.0 {
            match a {
                Action::Message {
                    target: MsgTarget::Channel(ref c),
                    ..
                } if c == CONSOLE => panic!("a message to the console channel: {a:?}"),
                Action::Message {
                    target: MsgTarget::User(_),
                    ..
                } => {}
                a => other.push(a),
            }
        }
        let console = crate::testlog::console()
            .into_iter()
            // The `[S]` lines and their continuations (S55), at WARN.
            .filter_map(|l| {
                l.strip_prefix("[W] ")
                    .filter(|t| t.starts_with("[S]") || t.starts_with("  "))
                    .map(str::to_owned)
            })
            .collect();
        (console, other)
    }

    async fn gline_timer(&mut self) {
        let id = self.m.gline_timer.unwrap();
        self.deliver(NetEvent::Timer { id }).await;
    }
}

/// A rule `r1` (threshold 1) over a TEXT event `e1` on `pattern` for `bits`, with `#spam` and `#two` monitored.
pub(super) fn tables(pattern: &str, bits: i32) -> SpamTables {
    let mut t = one_rule(pattern, 1, 1);
    t.events[0].target = bits;
    t.monitored.push(monitored(2, "#two"));
    t
}

/// [`tables`] with the action `kind` bound to `r1`.
pub(super) fn with_action(pattern: &str, bits: i32, act: SpamAction) -> SpamTables {
    let mut t = tables(pattern, bits);
    t.rule_actions.push(bind(1, 1, act.id, &act.action_type));
    t.actions.push(act);
    t
}

/// dc:786-790 and dc:3376-3412: a channel PRIVMSG the pseudo-user sees fires the rule, reported by the pseudo-user in
/// the console as a plain line; a GLINE action goes to the queue and out at the queue's pace (dc:3466-3472,
/// dc:1541-1592).
#[tokio::test(start_paused = true)]
async fn a_channel_message_fires_reports_and_glines() {
    let mut t = T::new(&with_action(
        "buy",
        target::CHAN_PRIV,
        action(1, "g", "GLINE"),
    ))
    .await;
    t.chan(1, "buy pills").await;
    let (console, other) = t.take().await;
    assert_eq!(
        console,
        [
            "[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> GLINE 3600s (now) - \"buy pills\""
        ]
    );
    assert!(other.is_empty(), "{other:?}");
    assert_eq!(t.m.floods.queue.len(), 1);
    t.gline_timer().await;
    let (_, other) = t.take().await;
    let [
        Action::Gline {
            source,
            mask,
            reason,
            ..
        },
    ] = other.as_slice()
    else {
        panic!("{other:?}");
    };
    assert_eq!((source, mask.as_str()), (&Source::Server, "*@10.1.1.1"));
    assert!(
        reason.starts_with("AUTO [1] Spam detected - ID: E"),
        "{reason}"
    );
}

/// dc:2959-2967 and dc:3466-3467: a GATEWAYIP exclusion makes the G-line `<ident>@<ip>`; without `prefix_auto` the
/// reason has no `AUTO ` (glineData.h, dc:1576).
#[tokio::test(start_paused = true)]
async fn a_gateway_address_is_glined_by_ident() {
    let mut act = action(1, "g", "GLINE");
    act.prefix_auto = false;
    act.reason = Some("go away".to_owned());
    let mut tb = with_action("buy", target::CHAN_PRIV, act);
    tb.exclusions
        .push(exclusion(1, "GATEWAYIP", "192.0.2.0/24"));
    let mut t = T::new(&tb).await;
    t.chan(3, "buy").await;
    t.take().await;
    t.gline_timer().await;
    let (_, other) = t.take().await;
    let [Action::Gline { mask, reason, .. }] = other.as_slice() else {
        panic!("{other:?}");
    };
    assert_eq!(mask, "gate@192.0.2.10");
    assert!(reason.starts_with("[1] go away - ID: E"), "{reason}");
}

/// msg_P.cc 229-279 and dc:465-470: a channel PRIVMSG framed by `\1` is a CTCP, checked as the text between the
/// first `\1`s and only by CTCP_CHAN events; msg_O.cc: a channel NOTICE is never a CTCP, its text checked whole.
#[tokio::test(start_paused = true)]
async fn channel_ctcps_and_notices_are_their_own_sources() {
    let mut t = T::new(&tables("^ACTION buys$", target::CTCP_CHAN)).await;
    t.chan(1, "\u{1}ACTION buys\u{1}").await;
    assert_eq!(t.take().await.0.len(), 1);
    let mut t = T::new(&tables("ACTION", target::CHAN_PRIV)).await;
    t.chan(1, "\u{1}ACTION buys\u{1}").await;
    assert!(t.take().await.0.is_empty());
    let mut t = T::new(&tables("^\u{1}ACTION", target::CHAN_NOT)).await;
    let chan = InboundTarget::Channel("#spam".to_owned());
    t.message(1, chan, MsgKind::Notice, "\u{1}ACTION x\u{1}")
        .await;
    assert_eq!(t.take().await.0.len(), 1);
}

/// dc:592-594 (a PRIVMSG to the bot, operators left out), dc:835-838 (a NOTICE, anyone), dc:425-427 (a CTCP, anyone,
/// as its text): the `[S]` line shows the monitored channels the sender is in.
#[tokio::test(start_paused = true)]
async fn private_texts_are_checked_as_gnuworld_checks_them() {
    let all = target::PRIVMSG | target::NOTICE | target::CTCP_PRIV;
    let mut t = T::new(&tables("^(buy|PING 1)$", all)).await;
    let me = InboundTarget::Pseudo(ME);
    t.message(2, me.clone(), MsgKind::Privmsg, "buy").await;
    assert!(t.take().await.0.is_empty());
    t.message(2, me.clone(), MsgKind::Notice, "buy").await;
    assert_eq!(
        t.take().await.0,
        ["[S] r1: oper!op@oper.example 10.2.2.2 in #spam by E -> report only - \"buy\""]
    );
    t.message(2, me.clone(), MsgKind::Privmsg, "\u{1}PING 1\u{1}")
        .await;
    assert_eq!(t.take().await.0.len(), 1);
    t.message(1, me, MsgKind::Privmsg, "buy").await;
    assert_eq!(
        t.take().await.0,
        ["[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam, #Two by E -> report only - \"buy\""]
    );
}

/// dc:2977 (and every handler's `currentState == RUN`): nothing is checked before the network is whole.
#[tokio::test(start_paused = true)]
async fn nothing_is_checked_before_ready() {
    let mut t = T::new(&tables("buy", target::CHAN_PRIV)).await;
    t.m.state = crate::RunState::Burst;
    t.chan(1, "buy").await;
    assert!(t.take().await.0.is_empty());
    assert!(t.m.spam.scores.is_empty());
}

/// dc:577-587: a part reason that is not empty is checked for the channel parted.
#[tokio::test(start_paused = true)]
async fn part_reasons_are_checked() {
    let mut t = T::new(&tables("bye spam", target::PART)).await;
    for reason in ["", "bye spam"] {
        t.deliver(NetEvent::Part {
            channel: "#SPAM".to_owned(),
            session: SessionId(1),
            reason: reason.to_owned(),
        })
        .await;
    }
    assert_eq!(
        t.take().await.0,
        ["[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> report only - \"bye spam\""]
    );
}

/// dc:508-531: a quit reason is checked once for each monitored channel the user was in, read in the state before
/// the quit; a kill is not checked.
#[tokio::test(start_paused = true)]
async fn quit_reasons_are_checked_in_each_monitored_channel_the_user_was_in() {
    let mut t = T::new(&tables("spam site", target::QUIT)).await;
    let before = Arc::new(builder().build());
    let after = Arc::new(
        StateBuilder::new()
            .user(99, "E", "dronescan", "undernet.org", "")
            .build(),
    );
    let join = NetEvent::Join {
        channel: "#quiet".to_owned(),
        session: SessionId(1),
        kind: JoinKind::Live,
    };
    t.deliver_at(join, &before, 1).await;
    let quit = |reason: &str| NetEvent::UserQuit {
        session: SessionId(1),
        nick: "spammer".to_owned(),
        reason: reason.to_owned(),
        hinted: true,
    };
    t.deliver_at(quit("visit spam site"), &after, 2).await;
    let (console, _) = t.take().await;
    assert_eq!(
        console,
        [
            "[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> report only - \"visit spam site\"",
            "[S] r1: spammer!sp@spam.example 10.1.1.1 in #Two by E -> report only - \"visit spam site\"",
        ]
    );
    let kill = NetEvent::UserKilled {
        session: SessionId(1),
        nick: "spammer".to_owned(),
        by: None,
        reason: "spam site".to_owned(),
    };
    t.deliver_at(kill, &after, 3).await;
    assert!(t.take().await.0.is_empty());
}

/// dc:3483-3505: a KILL is a server-sourced kill of the actor's session; skipped when the user has gone, and for a
/// channel service (`+k`, GNUWorld's `xClient::Kill`).
#[tokio::test(start_paused = true)]
async fn kill_actions_kill_the_session_unless_it_is_gone_or_a_service() {
    let mut act = action(1, "k", "KILL");
    act.reason = Some("spamming".to_owned());
    let tb = with_action("buy", target::CHAN_PRIV, act);
    let mut t = T::new(&tb).await;
    t.chan(1, "buy").await;
    t.chan(4, "buy").await;
    let (console, other) = t.take().await;
    assert_eq!(console.len(), 2);
    assert_eq!(
        console[0],
        "[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> KILL (now) - \"buy\""
    );
    assert_eq!(
        other,
        [Action::Kill {
            source: Source::Server,
            target: SessionId(1),
            reason: "spamming".to_owned()
        }]
    );
    let live = StateBuilder::new()
        .user(99, "E", "dronescan", "undernet.org", "")
        .build();
    let mut t = T::with_live(&tb, live).await;
    t.chan(1, "buy").await;
    let (console, other) = t.take().await;
    assert_eq!(
        console,
        ["[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> KILL (now) - \"buy\""]
    );
    assert!(other.is_empty(), "{other:?}");
}

/// dc:3393-3446: a delayed action is reported with its planned delay at once and runs when its timer fires.
#[tokio::test(start_paused = true)]
async fn a_delayed_action_runs_on_its_timer() {
    let mut act = action(1, "k", "KILL");
    act.delay = 30;
    let mut t = T::new(&with_action("buy", target::CHAN_PRIV, act)).await;
    t.chan(1, "buy").await;
    let (console, other) = t.take().await;
    assert_eq!(
        console,
        ["[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> KILL (in 30s) - \"buy\""]
    );
    assert!(other.is_empty());
    let id = *t.m.spam_pending.keys().next().unwrap();
    t.deliver(NetEvent::Timer { id }).await;
    let (_, other) = t.take().await;
    assert!(
        matches!(
            other.as_slice(),
            [Action::Kill {
                target: SessionId(1),
                ..
            }]
        ),
        "{other:?}"
    );
    assert!(t.m.spam_pending.is_empty());
}

/// dc:3371-3375: a silent rule reports nothing when it has no enabled action, and reports when it has one.
#[tokio::test(start_paused = true)]
async fn a_silent_rule_hides_only_report_only_fires() {
    let mut tb = tables("buy", target::CHAN_PRIV);
    tb.rules[0].silent = true;
    let mut t = T::new(&tb).await;
    t.chan(1, "buy").await;
    assert!(t.take().await.0.is_empty());
    let mut tb = with_action("buy", target::CHAN_PRIV, action(1, "k", "KILL"));
    tb.rules[0].silent = true;
    let mut t = T::new(&tb).await;
    t.chan(1, "buy").await;
    assert_eq!(t.take().await.0.len(), 1);
}

/// dc:407-414: once the pseudo-user is in, it joins the enabled `joinasservice` channels it is not in, with op.
#[tokio::test(start_paused = true)]
async fn the_pseudo_user_joins_its_monitored_channels() {
    let mut tb = tables("buy", target::CHAN_PRIV);
    tb.monitored.push(MonitoredChannel {
        joinasservice: false,
        ..monitored(3, "#spied")
    });
    tb.monitored.push(MonitoredChannel {
        enabled: false,
        ..monitored(4, "#off")
    });
    let mut t = T::new(&tb).await;
    t.deliver(NetEvent::Join {
        channel: CONSOLE.to_owned(),
        session: ME,
        kind: JoinKind::Burst,
    })
    .await;
    let joins: Vec<Action> = t
        .take()
        .await
        .1
        .into_iter()
        .filter(|a| matches!(a, Action::BurstJoin { .. }))
        .collect();
    assert_eq!(
        joins,
        [Action::BurstJoin {
            session: ME,
            channel: "#two".to_owned(),
            ts: None,
            modes: String::new(),
            args: Vec::new(),
            op: true,
            voice: false,
        }]
    );
}

/// dc:1228-1242: the sweep runs every 60 seconds and drops expired repeats.
#[tokio::test(start_paused = true)]
async fn the_sweep_drops_expired_repeats_every_minute() {
    let mut tb = tables("buy", target::CHAN_PRIV);
    tb.events[0] = repeat_event(1, "e1", target::CHAN_PRIV, 5, 1, 10);
    let mut t = T::new(&tb).await;
    t.chan(1, "hello").await;
    assert_eq!(t.m.spam.repeats.len(), 1);
    tokio::time::advance(Duration::from_secs(61)).await;
    let id = t.m.spam_sweep_timer.unwrap();
    t.deliver(NetEvent::Timer { id }).await;
    assert!(t.m.spam.repeats.is_empty());
    assert_ne!(t.m.spam_sweep_timer, Some(id));
}

/// `builder()`'s state with session 1 out of `channel` (folded name).
fn without(channel: &str) -> Arc<State> {
    let mut st = builder().build();
    if let Some(c) = st.channels.get_mut(channel) {
        c.members.remove(&SessionId(1));
    }
    if let Some(u) = st.users.get_mut(&SessionId(1)) {
        u.channels.remove(channel);
    }
    Arc::new(st)
}

/// The state after session 1 left the network.
fn gone() -> Arc<State> {
    let mut st = builder().build();
    for c in st.channels.values_mut() {
        c.members.remove(&SessionId(1));
    }
    st.users.remove(&SessionId(1));
    Arc::new(st)
}

fn quit(reason: &str, hinted: bool) -> NetEvent {
    NetEvent::UserQuit {
        session: SessionId(1),
        nick: "spammer".to_owned(),
        reason: reason.to_owned(),
        hinted,
    }
}

/// msg_S.cc 95 (`removeServer` posts no `EVT_QUIT`) and dc:546-552: a removal no quit accounts for (a netsplit, a
/// merge, a refused kill: `hinted` false, reason `Quit`) is not checked; a real quit is.
#[tokio::test(start_paused = true)]
async fn a_netsplit_is_no_quit() {
    let mut tb = tables("(?i)quit", target::QUIT);
    tb.events[0] = SpamEvent {
        repeat_crossuser: true,
        ..repeat_event(1, "e1", target::QUIT, 1, 1, 60)
    };
    let mut t = T::new(&tb).await;
    t.deliver_at(NetEvent::Resync, &Arc::new(builder().build()), 1)
        .await;
    t.deliver_at(quit("Quit", false), &gone(), 2).await;
    assert!(t.take().await.0.is_empty());
    assert!(t.m.spam.repeats.is_empty());
    t.deliver_at(NetEvent::Resync, &Arc::new(builder().build()), 3)
        .await;
    t.deliver_at(quit("Quit", true), &gone(), 4).await;
    assert_eq!(t.take().await.0.len(), 2);
}

/// dc:521-531: the channels are the user's just before the quit; one it was kicked from or parted is not checked.
#[tokio::test(start_paused = true)]
async fn a_channel_left_before_the_quit_is_not_checked() {
    for left in [
        NetEvent::Kick {
            channel: "#spam".to_owned(),
            target: SessionId(1),
            by: None,
            reason: "out".to_owned(),
        },
        NetEvent::Part {
            channel: "#spam".to_owned(),
            session: SessionId(1),
            reason: String::new(),
        },
    ] {
        let mut t = T::new(&tables("spam site", target::QUIT)).await;
        t.deliver_at(NetEvent::Resync, &Arc::new(builder().build()), 1)
            .await;
        t.deliver_at(left, &without("#spam"), 2).await;
        t.deliver_at(quit("spam site", true), &gone(), 3).await;
        assert_eq!(
            t.take().await.0,
            [
                "[S] r1: spammer!sp@spam.example 10.1.1.1 in #Two by E -> report only - \"spam site\""
            ]
        );
    }
}

/// dc:2985 with dc:521: the OPER exclusion of a quit reads the operator status just before it.
#[tokio::test(start_paused = true)]
async fn a_quit_reads_the_operator_status_just_before_it() {
    let mut tb = tables("spam site", target::QUIT);
    tb.exclusions.push(exclusion(1, "OPER", "*"));
    let mut t = T::new(&tb).await;
    t.deliver_at(NetEvent::Resync, &Arc::new(builder().build()), 1)
        .await;
    let opered = Arc::new(builder().oper(1, "opers").build());
    let change = NetEvent::OperChange {
        session: SessionId(1),
        oper: true,
    };
    t.deliver_at(change, &opered, 2).await;
    t.deliver_at(quit("spam site", true), &gone(), 3).await;
    assert!(t.take().await.0.is_empty());
}

/// dc:524 and dc:3083: a monitored channel is checked and evaluated whether it is enabled or not.
#[tokio::test(start_paused = true)]
async fn a_disabled_monitored_channel_is_still_checked() {
    let mut tb = tables("buy", target::CHAN_PRIV);
    tb.monitored[0].enabled = false;
    let mut t = T::new(&tb).await;
    t.chan(1, "buy").await;
    assert_eq!(t.take().await.0.len(), 1);
}

/// dc:593-594 then 597: the text is checked before it is read as a command, so a command to the bot from a client that
/// is not an IRC operator is scored as a PRIVMSG.
#[tokio::test(start_paused = true)]
async fn command_text_is_checked_as_a_privmsg() {
    let mut t = T::new(&tables("^STATUS$", target::PRIVMSG)).await;
    t.message(1, InboundTarget::Pseudo(ME), MsgKind::Privmsg, "STATUS")
        .await;
    assert_eq!(t.take().await.0.len(), 1);
}

/// dc:3466-3472 with an address the state cannot parse: no G-line is queued (proposed deviation S32).
#[tokio::test(start_paused = true)]
async fn an_actor_without_an_address_is_not_glined() {
    let tb = with_action("buy", target::CHAN_PRIV, action(1, "g", "GLINE"));
    let mut t = T::new(&tb).await;
    let mut st = builder().build();
    st.users.get_mut(&SessionId(1)).unwrap().ip = "not an ip".to_owned();
    t.net = Arc::new(st);
    t.chan(1, "buy").await;
    assert_eq!(
        t.take().await.0,
        ["[S] r1: spammer!sp@spam.example not an ip in #spam by E -> GLINE 3600s (now) - \"buy\""]
    );
    assert!(t.m.floods.queue.is_empty());
}

/// S55: a long `[S]` line is split at 400 bytes (with the sink's prefix), continuations led by two spaces, so the
/// sink posts each record whole.
#[tokio::test(start_paused = true)]
async fn a_long_report_line_is_split() {
    let mut tb = tables("^x", target::CHAN_PRIV);
    tb.rules[0].name = format!("long-{}", "name ".repeat(40));
    let mut t = T::new(&tb).await;
    let text = format!("x {}", "word ".repeat(60));
    t.chan(1, &text).await;
    let console = t.take().await.0;
    assert_eq!(console.len(), 2, "{console:?}");
    assert!(console[0].starts_with("[S] long-") && console[1].starts_with("  "));
    assert!(console.iter().all(|l| {
        format!("[WARN] module::dronescan: {l}").len() <= rustworld_util::text::LINE_MAX
    }));
}
