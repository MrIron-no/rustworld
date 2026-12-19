//! The flood state through `handle`: events, timers, the console and the G-lines sent, on tokio's paused clock. No
//! database: no channel is exceptional (the command tests cover exceptional channels).

use std::sync::Arc;
use std::time::Duration;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, Module, NetEvent};
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, SessionId, Source, State};
use rustworld_util::time::now_unix_ms;

use super::flood_net;
use crate::Dronescan;
use crate::config::Config;
use crate::flood::gline::RECENT_WINDOW;

const ME: SessionId = SessionId(99);

/// The flood settings of these tests: a cutoff of 5, G-lines on above 5 joins and parts, 2 per second.
const FLOOD: &str = "console_level = 0\njc_cutoff = 5\njc_gline_enable = true\njc_min_jf_size_to_gline = 5\n\
                     nc_cutoff = 3\n";

/// `#Flood` with 30 users, user `n` on `10.0.0.<n % 3>`, and the pseudo-user in the console.
fn net() -> Arc<State> {
    Arc::new(
        flood_net(30, |n| format!("10.0.0.{}", n % 3))
            .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
            .umodes(99, "+k")
            .member("#ds.console", 99, true, false)
            .build(),
    )
}

struct T {
    m: Dronescan,
    ctx: Ctx,
    log: HostLog,
    net: Arc<State>,
}

impl T {
    fn new(config: &str) -> T {
        let net = net();
        let m = Dronescan::new(Config::parse(&toml::from_str(config).unwrap()).unwrap());
        let (ctx, log) = Ctx::new_for_test_answering(
            "dronescan",
            m.manifest().scopes,
            Some(ME),
            Arc::clone(&net),
            |_: &Action| Outcome::Confirmed,
        );
        let mut t = T { m, ctx, log, net };
        t.m.arm_flood_timers(&t.ctx);
        t
    }

    async fn deliver(&mut self, event: NetEvent) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(&self.net),
            seq: None,
        };
        self.m.handle(&self.ctx, d).await.unwrap();
    }

    /// `Ready`, then the grace period passes; the console emptied.
    async fn running(config: &str) -> T {
        let mut t = T::new(config);
        t.deliver(NetEvent::Ready).await;
        tokio::time::advance(Duration::from_secs(6)).await;
        t.take().await;
        t
    }

    async fn joins(&mut self, sessions: impl IntoIterator<Item = u128>) {
        for s in sessions {
            self.deliver(NetEvent::Join {
                channel: "#Flood".to_owned(),
                session: SessionId(s),
                kind: rustworld_core::JoinKind::Live,
            })
            .await;
        }
    }

    async fn parts(&mut self, sessions: impl IntoIterator<Item = u128>) {
        for s in sessions {
            self.deliver(NetEvent::Part {
                channel: "#flood".to_owned(),
                session: SessionId(s),
                reason: String::new(),
            })
            .await;
        }
    }

    async fn timer(&mut self, id: Option<u64>) {
        self.deliver(NetEvent::Timer { id: id.unwrap() }).await;
    }

    /// The console lines and the other actions since the last call.
    async fn take(&mut self) -> (Vec<String>, Vec<Action>) {
        let mut console = Vec::new();
        let mut other = Vec::new();
        for a in self.log.take().await.0 {
            match a {
                Action::Message {
                    source: Source::Pseudo(ME),
                    target: MsgTarget::Channel(c),
                    kind: MsgKind::Privmsg,
                    text,
                } if c == "#ds.console" => console.push(text),
                a => other.push(a),
            }
        }
        (console, other)
    }

    /// A flood of `#Flood` by sessions 1 to 10, with parts, and the join counter's timer.
    async fn flood(&mut self) -> Vec<String> {
        self.joins(1..=10).await;
        self.parts(1..=10).await;
        let id = self.m.join_timer;
        self.timer(id).await;
        self.take().await.0
    }
}

fn masks(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Gline { mask, .. } => Some(mask.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_join_flood_is_reported_queued_and_glined_at_the_pace() {
    let mut t = T::running(FLOOD).await;
    t.joins(1..=5).await;
    assert_eq!(t.take().await.0, ["[W] #Flood is being join flooded."]);
    t.joins(6..=10).await;
    t.parts(1..=10).await;
    let id = t.m.join_timer;
    t.timer(id).await;
    let (console, other) = t.take().await;
    assert!(other.is_empty());
    assert_eq!(
        console,
        [
            "[W] Join flood over in #Flood. Total joins: 10. Total parts: 10. Total size: 30",
            "[W] Glining the following clients from #Flood:  10.0.0.0[3]<u3,u6,u9> 10.0.0.1[4]<u1,u4,u7,u10> \
             10.0.0.2[3]<u2,u5,u8>",
            "[W] Glining 10 floodbots from 3 different ips",
            "[D] Clearing 1 records from the join counter.",
        ]
    );
    assert_eq!(t.m.floods.queue.len(), 3);
    assert_ne!(
        t.m.join_timer, id,
        "the join counter's timer is armed again"
    );
    // The queue's timer sends two a time.
    let wall = now_unix_ms();
    let gt = t.m.gline_timer;
    t.timer(gt).await;
    let (console, sent) = t.take().await;
    assert_eq!(masks(&sent), ["*@10.0.0.0", "*@10.0.0.1"]);
    assert_eq!(
        console,
        [
            "[D] Processing gline queue",
            "[D] Processed 2 glines from the gline queue, 1 glines are left in the queue",
        ]
    );
    let Action::Gline {
        source,
        reason,
        expire_ms,
        lifetime_ms,
        active,
        ..
    } = &sent[0]
    else {
        panic!("{sent:?}");
    };
    assert_eq!(source, &Source::Server);
    let prefix = "AUTO [10] Flooding is not tolerated on this network - ID: E";
    assert!(reason.starts_with(prefix), "{reason}");
    let id = &reason[prefix.len() - 1..];
    assert!(
        id[1..]
            .split_once('-')
            .is_some_and(|(secs, n)| secs.parse::<u64>().is_ok() && n.parse::<u64>().is_ok()),
        "{id}"
    );
    assert!((wall + 3_600_000..wall + 3_700_000).contains(expire_ms));
    assert_eq!((lifetime_ms, active), (&None, &None));
    assert_ne!(t.m.gline_timer, gt, "armed again");
    let gt = t.m.gline_timer;
    t.timer(gt).await;
    let (_, sent) = t.take().await;
    assert_eq!(masks(&sent), ["*@10.0.0.2"]);
    assert!(t.m.floods.queue.is_empty());
    // The timer runs every gb_interval whatever the queue holds (dronescan.cc 1221-1226); on an empty queue it says
    // nothing (1541-1543).
    let empty = t.m.gline_timer;
    assert!(
        empty.is_some() && empty != gt,
        "armed again on an empty queue"
    );
    t.timer(empty).await;
    assert_eq!(t.take().await, (vec![], vec![]));
    assert!(t.m.gline_timer.is_some() && t.m.gline_timer != empty);
    // A stale timer does nothing.
    let current = t.m.gline_timer;
    t.timer(gt).await;
    assert_eq!(t.take().await, (vec![], vec![]));
    assert_eq!(t.m.gline_timer, current);
}

/// The G-line queue's timer is armed from init, before anything is queued (dronescan.cc 1221-1226, OnAttach 357).
#[tokio::test(start_paused = true)]
async fn the_gline_queue_timer_runs_from_init() {
    let t = T::new(FLOOD);
    assert!(t.m.gline_timer.is_some());
}

#[tokio::test(start_paused = true)]
async fn an_ip_glined_less_than_120_seconds_ago_is_not_glined_again() {
    let mut t = T::running(&format!("{FLOOD}gb_count = 5\n")).await;
    t.flood().await;
    let gt = t.m.gline_timer;
    t.timer(gt).await;
    assert_eq!(masks(&t.take().await.1).len(), 3);
    // The same IPs flood again a minute later: queued, then dropped by the queue's timer.
    tokio::time::advance(Duration::from_secs(60)).await;
    t.flood().await;
    assert_eq!(t.m.floods.queue.len(), 3);
    let gt = t.m.gline_timer;
    t.timer(gt).await;
    let (console, sent) = t.take().await;
    assert!(masks(&sent).is_empty());
    assert_eq!(
        console[1],
        "[D] Processed 0 glines from the gline queue, 0 glines are left in the queue"
    );
    // Past the 120 seconds they are G-lined again.
    tokio::time::advance(RECENT_WINDOW).await;
    t.flood().await;
    let gt = t.m.gline_timer;
    t.timer(gt).await;
    assert_eq!(masks(&t.take().await.1).len(), 3);
}

#[tokio::test(start_paused = true)]
async fn joins_count_only_while_running_and_after_the_grace() {
    let mut t = T::new(FLOOD);
    t.joins(1..=10).await;
    assert_eq!(t.m.floods.windows().count(), 0, "BURSTING");
    t.deliver(NetEvent::Ready).await;
    t.take().await;
    t.joins(1..=10).await;
    assert_eq!(
        t.m.floods.windows().count(),
        0,
        "within the grace after Ready"
    );
    tokio::time::advance(Duration::from_secs(6)).await;
    t.joins(1..=2).await;
    assert_eq!(t.m.floods.windows().count(), 1);
    // A server linking starts the grace again.
    t.deliver(NetEvent::ServerLinked {
        name: "hub.example".to_owned(),
    })
    .await;
    t.joins(3..=10).await;
    assert_eq!(t.m.floods.windows().next().unwrap().1.joins, 2);
    // A lost link is BURSTING again.
    tokio::time::advance(Duration::from_secs(6)).await;
    t.deliver(NetEvent::LinkLost {
        reason: "x".to_owned(),
    })
    .await;
    t.joins(3..=10).await;
    t.parts(1..=2).await;
    let w = t.m.floods.windows().next().unwrap().1;
    assert_eq!((w.joins, w.parts), (2, 0));
}

/// GNUWorld's OnJoin returns for a create or a burst join (dronescan.cc 555-561): neither counts towards a flood.
#[tokio::test(start_paused = true)]
async fn burst_and_create_joins_are_not_counted() {
    let mut t = T::running(FLOOD).await;
    for kind in [
        rustworld_core::JoinKind::Burst,
        rustworld_core::JoinKind::Create,
    ] {
        for s in 1..=10 {
            t.deliver(NetEvent::Join {
                channel: "#Flood".to_owned(),
                session: SessionId(s),
                kind,
            })
            .await;
        }
    }
    assert_eq!(t.m.floods.windows().count(), 0);
    assert_eq!(t.take().await, (vec![], vec![]));
}

/// Within half the grace after a split the flood is reported but not G-lined. (The cross-channel tracker does not
/// wait for a split, as in GNUWorld: its threshold is out of reach here.)
#[tokio::test(start_paused = true)]
async fn a_split_holds_the_glines_back() {
    let mut t = T::running(&format!("{FLOOD}jc_min_joins_per_ip_to_gline = 100\n")).await;
    t.deliver(NetEvent::ServerSplit {
        name: "leaf.example".to_owned(),
        since_ms: None,
    })
    .await;
    let console = t.flood().await;
    assert!(
        console[2].starts_with("[W] Suppose to gline the following clients from #Flood:"),
        "{console:?}"
    );
    assert!(t.m.floods.queue.is_empty());
    tokio::time::advance(Duration::from_secs(3)).await;
    let console = t.flood().await;
    assert!(
        console[2].starts_with("[W] Glining the following"),
        "{console:?}"
    );
    assert_eq!(t.m.floods.queue.len(), 3);
}

/// With G-lines off the flood is listed as "Suppose to gline" and nothing is queued.
#[tokio::test(start_paused = true)]
async fn with_glines_off_nothing_is_queued() {
    let mut t =
        T::running(&FLOOD.replace("jc_gline_enable = true", "jc_gline_enable = false")).await;
    let console = t.flood().await;
    assert!(
        console[2].starts_with("[W] Suppose to gline"),
        "{console:?}"
    );
    assert_eq!(console[3], "[W] Glining 0 floodbots from 0 different ips");
    assert!(t.m.floods.queue.is_empty() && t.m.floods.per_ip.is_empty());
}

#[tokio::test(start_paused = true)]
async fn nick_floods_are_reported() {
    let mut t = T::running(FLOOD).await;
    for s in 1..=4 {
        t.deliver(NetEvent::NickChange {
            session: SessionId(s),
            old: "a".to_owned(),
            new: "b".to_owned(),
        })
        .await;
    }
    let (console, _) = t.take().await;
    assert_eq!(
        console
            .iter()
            .filter(|l| l.contains("nick flooded"))
            .collect::<Vec<_>>(),
        ["[W] #Flood is being nick flooded."]
    );
    let id = t.m.nick_timer;
    t.timer(id).await;
    assert_eq!(
        t.take().await.0,
        [
            "[W] Nick flood over in #Flood. Total nick changes: 4. Total size: 30",
            "[D] Clearing 1 records from the nick counter.",
        ]
    );
    assert_ne!(t.m.nick_timer, id);
}
