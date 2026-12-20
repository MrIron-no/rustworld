//! Tests of the commands against a recording [`Net`].

use std::collections::BTreeSet;

use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use ircu3_core::service::ServiceGrant;
use rustworld_core::{PoolEvent, Scope};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, MsgTarget, ServerId, SessionId, Source, State};
use rustworld_util::irc::casefold;
use rustworld_util::join::JoinRefusal;

use super::*;

/// The sender.
pub(super) const USER: u128 = 0x20;
/// The first clone; the clones are `CLONE..CLONE + 4`.
pub(super) const CLONE: u128 = 0x100;
/// How many clones [`state`] holds.
pub(super) const CLONES: u128 = 4;
/// `visitor`, a user of the hub.
pub(super) const VISITOR: u128 = 0x21;
/// `X`, a `+k` service of the hub.
pub(super) const SERVICE: u128 = 0x22;
/// `Cloner`, the module's own pseudo-user (on the hub here, so only its session tells it apart).
pub(super) const PSEUDO: u128 = 0x23;

/// A recording [`Net`].
pub(super) struct FakeNet {
    pub(super) state: State,
    pub(super) granted: BTreeSet<Scope>,
    pub(super) replies: Vec<String>,
    pub(super) actions: Vec<Action>,
    pub(super) quits: Vec<(SessionId, String)>,
    /// Clones whose quit the core does not take.
    pub(super) stuck: BTreeSet<SessionId>,
    /// Joins skipped, by refusal.
    pub(super) skipped: Vec<JoinRefusal>,
    /// Pool users the core counts as on their way (the clones pending, asked of the core).
    pub(super) on_way: usize,
    /// Batches of actions submitted together ([`Net::act_all`]), by size.
    pub(super) batches: Vec<usize>,
    /// Batches of quits asked together ([`Net::quit_all`]), by size.
    pub(super) quit_batches: Vec<usize>,
    /// The module's own pseudo-user.
    pub(super) own: Option<SessionId>,
    /// Whether a bulk batch is still running.
    pub(super) running: bool,
    /// Whether the host is too busy to take a batch.
    pub(super) busy: bool,
}

impl Net for FakeNet {
    fn state(&self) -> &State {
        &self.state
    }
    fn granted(&self) -> &BTreeSet<Scope> {
        &self.granted
    }
    fn member_name(&self) -> &str {
        "test.member"
    }
    fn pool_fit(&self) -> usize {
        rustworld_core::pool::grant_fit(&self.state, "test.member", self.on_way)
    }
    fn reply(&mut self, text: &str) {
        self.replies.push(text.to_owned());
    }
    fn act(&mut self, action: Action) -> bool {
        self.actions.push(action);
        true
    }
    fn quit(&mut self, session: SessionId, reason: &str) -> bool {
        if self.stuck.contains(&session) {
            return false;
        }
        self.quits.push((session, reason.to_owned()));
        true
    }
    fn act_all(&mut self, actions: Vec<Action>) -> Result<usize, Busy> {
        if self.busy {
            return Err(Busy);
        }
        self.batches.push(actions.len());
        let n = actions.len();
        self.actions.extend(actions);
        Ok(n)
    }
    fn quit_all(&mut self, sessions: Vec<SessionId>, reason: &str) -> Vec<SessionId> {
        self.quit_batches.push(sessions.len());
        sessions
            .into_iter()
            .filter(|s| self.quit(*s, reason))
            .collect()
    }
    fn own_session(&self) -> Option<SessionId> {
        self.own
    }
    fn join_skipped(&mut self, refusal: &JoinRefusal) {
        self.skipped.push(*refusal);
    }
    fn bulk_running(&mut self) -> bool {
        self.running
    }
}

fn member(id: u32, name: &str, role: NetRole) -> NetMember {
    NetMember {
        id: ServerId(id),
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }
}

/// A network config whose grant for `test.member` (server 1, owning every user of the test state) allows `max`
/// pseudo-users with user modes `umodes`.
fn netconfig(max: u16, umodes: &str) -> NetConfig {
    NetConfig {
        version: 1,
        name: "testnet".into(),
        admin_key: [0; 32],
        members: vec![
            member(1, "test.member", NetRole::Service),
            member(2, "hub.example.net", NetRole::Hub),
        ],
        links: vec![],
        features: Default::default(),
        limits: Default::default(),
        quorum: Default::default(),
        settings: Default::default(),
        nick_jupes: Vec::new(),
        oper_classes: ircu3_core::oper::default_oper_classes(),
        p10: None,
        registration_checks: Vec::new(),
        sline: None,
        services: vec![ServiceGrant {
            max_pseudo_users: max,
            umodes: umodes.to_owned(),
            ..ServiceGrant::new("test.member", &[])
        }],
    }
}

/// The sender `someone` (a user of the service member), clones `clone0`..`clone3` (on `#here`), [`VISITOR`],
/// [`SERVICE`] and [`PSEUDO`] (users of the hub), the channels `#open`, `#here`, `#invite` (`+i`)
/// and `#banned` (banning `clone1`), and a grant of `max` pseudo-users with user modes `umodes`.
fn state_with(max: u16, umodes: &str) -> State {
    let mut b = StateBuilder::new()
        .user(USER, "someone", "some", "host.example", "10.0.0.1")
        .member("#open", USER, true, false)
        .member("#invite", USER, true, false)
        .ban("#banned", "clone1!*@*", "someone")
        .netconfig(netconfig(max, umodes));
    for i in 0..CLONES {
        b = b
            .user(
                CLONE + i,
                &format!("clone{i}"),
                "bill",
                "clone.example",
                &format!("10.1.0.{i}"),
            )
            .member("#here", CLONE + i, false, false);
    }
    let mut state = b
        .user(VISITOR, "visitor", "v", "visitor.example", "10.0.0.2")
        .user(SERVICE, "X", "cservice", "undernet.org", "10.0.0.3")
        .umodes(SERVICE, "+k")
        .user(PSEUDO, "Cloner", "cloner", "undernet.org", "10.0.0.4")
        .build();
    for s in [VISITOR, SERVICE, PSEUDO] {
        if let Some(u) = state.users.get_mut(&SessionId(s)) {
            u.owner.server = ServerId(2);
        }
    }
    if let Some(c) = state.channels.get_mut(&casefold("#invite")) {
        c.modes.invite_only = true;
    }
    state
}

fn state() -> State {
    state_with(100, "dkxo")
}

fn net_with(state: State, granted: &[Scope]) -> FakeNet {
    FakeNet {
        state,
        granted: granted.iter().copied().collect(),
        replies: Vec::new(),
        actions: Vec::new(),
        quits: Vec::new(),
        stuck: BTreeSet::new(),
        skipped: Vec::new(),
        on_way: 0,
        batches: Vec::new(),
        quit_batches: Vec::new(),
        own: Some(SessionId(PSEUDO)),
        running: false,
        busy: false,
    }
}

pub(super) fn net() -> FakeNet {
    net_with(state(), &[Scope::Pseudo, Scope::AccountSet])
}

pub(super) fn sid(i: u128) -> SessionId {
    SessionId(CLONE + i)
}

/// Clones with the four landed clones of [`state`].
pub(super) fn landed() -> Clones {
    let mut c = Clones::new();
    for i in 0..CLONES {
        c.clones.push(sid(i));
    }
    c
}

/// Runs `text` and returns the replies.
pub(super) fn cmd(clones: &mut Clones, net: &mut FakeNet, text: &str) -> Vec<String> {
    run(clones, 100, net, text);
    std::mem::take(&mut net.replies)
}

pub(super) fn joins(net: &FakeNet) -> Vec<(SessionId, String)> {
    net.actions
        .iter()
        .filter_map(|a| match a {
            Action::Join { session, channel } => Some((*session, channel.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn usage_replies() {
    let mut c = landed();
    let mut n = net();
    for (text, usage) in [
        ("LOADCLONES", "Usage: LOADCLONES <# of clones> [-iorkx]"),
        ("CYCLE", "Usage: CYCLE <OFF | time:pct>"),
        ("CYCLE 10", "Usage: CYCLE <OFF | time:pct>"),
        ("CYCLE 10:5:5", "Usage: CYCLE <OFF | time:pct>"),
        (
            "JOIN",
            "Usage: JOIN <#channel> [# of clones] [-d # of clones per second]",
        ),
        ("PART", "Usage: PART <#channel> [# of clones] [reason]"),
        ("QUIT", "Usage: QUIT <#> [reason]"),
        ("QUIT x", "Usage: QUIT <#> [reason]"),
        (
            "SAYALL #open",
            "Usage: SAYALL <#channel/nickname> <message>",
        ),
        ("MSGALL", "Usage: MSGALL <#channel/nickname> <message>"),
        ("ACTALL #open", "Usage: ACTALL <#channel/nickname> <action>"),
        ("DOALL #open", "Usage: DOALL <#channel/nickname> <action>"),
        (
            "DESCRIBEALL #open",
            "Usage: DESCRIBEALL <#channel/nickname> <action>",
        ),
        (
            "NOTICEALL #open",
            "Usage: NOTICEALL <#channel/nickname> <notice>",
        ),
    ] {
        assert_eq!(cmd(&mut c, &mut n, text), [usage], "{text}");
    }
    assert!(n.actions.is_empty());
    assert_eq!(c.total(), 4);
}

#[test]
fn commands_are_case_insensitive_and_unknown_ones_ignored() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "showcommands"),
        [
            "_-=[Cloner Commands]=-_",
            "LOADCLONES CYCLE JOIN PART QUIT KILLALL/QUITALL SAYALL/MSGALL ACTALL/DOALL/DESCRIBEALL NOTICEALL",
            "_-=[End of Cloner Commands]=-_",
        ]
    );
    assert_eq!(cmd(&mut c, &mut n, "LoadClones 2"), ["Queuing 2 Clones"]);
    assert_eq!(cmd(&mut c, &mut n, "cycle off"), ["Cycle not running."]);
    assert!(cmd(&mut c, &mut n, "FROBNICATE").is_empty());
    assert!(cmd(&mut c, &mut n, "   ").is_empty());
}

#[test]
fn help_topics() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "help showcommands"),
        ["SHOWCOMMANDS - Shows a list of all commands"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "HELP help"),
        ["HELP <topic> - Gives help on a topic"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "HELP LOADCLONES"),
        [
            "LOADCLONES <# of clones> [-iorkx] - Queue creation   of clone(s)",
            "-i: the clones will be unidented (~)",
            "-o: the clones will be IRC operators",
            "-k: the clones will be network services",
            "-r: the clones will be logged into an account",
            "-x: the clones will be +x (hidden host)",
        ]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "HELP CYCLE"),
        [
            "CYCLE <OFF | time:pst> - Cycling (quitting and reconnecting)   of clone(s)",
            "time: the number of seconds to run a cycle",
            "pst : the percentage of clones to be cycled",
        ]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "HELP JOIN"),
        [
            "JOIN <#channel> [# of clones] [-d # of clones per second]- Make clones /join a #channel. If # is not \
             specified, all loaded clones will /join."
        ]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "HELP PART"),
        [
            "PART <#channel> [# of clones] [reason] - Make clones /part a #channel with an optional reason. If # is \
             not specified, all loaded clones will /part."
        ]
    );
    for topic in ["KILLALL", "QUITALL"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("HELP {topic}")),
            [format!(
                "{topic} [reason] - Make all clones /quit with an optional reason"
            )]
        );
    }
    for topic in ["SAYALL", "MSGALL"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("HELP {topic}")),
            [format!(
                "{topic} <#channel/nickname> <message> - Make all clones /msg a #channel or nickname"
            )]
        );
    }
    for topic in ["ACTALL", "DOALL", "DESCRIBEALL"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("help {}", topic.to_lowercase())),
            [format!(
                "{topic} <#channel/nickname> <action> - Make all clones /me a channel or nickname"
            )]
        );
    }
    assert_eq!(
        cmd(&mut c, &mut n, "HELP NOTICEALL"),
        ["NOTICEALL <#channel/nickname> <notice> - Make all clones /notice a #channel or nickname"]
    );
    assert!(cmd(&mut c, &mut n, "HELP").is_empty());
    assert!(cmd(&mut c, &mut n, "HELP QUIT").is_empty());
}

#[test]
fn loadclones_queues_with_flags() {
    let mut c = Clones::new();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 0"),
        ["LOADCLONES: Invalid number of clones"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES abc"),
        ["LOADCLONES: Invalid number of clones"]
    );
    // The count is digits only: no trailing text or sign.
    for bad in ["5x", "-3", "+3"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("LOADCLONES {bad}")),
            ["LOADCLONES: Invalid number of clones"]
        );
    }
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 2 -ikxro"),
        ["Queuing 2 Clones"]
    );
    assert_eq!(cmd(&mut c, &mut n, "LOADCLONES 1"), ["Queuing 1 Clones"]);
    // Flags count only as the third and last word, starting with `-`.
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 1 ikx"),
        ["Queuing 1 Clones"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 1 -k extra"),
        ["Queuing 1 Clones"]
    );
    let all = CloneSettings {
        ident: true,
        mode_o: true,
        mode_k: true,
        mode_r: true,
        mode_x: true,
        retries: 0,
        channels: Vec::new(),
    };
    let queued: Vec<CloneSettings> = c.drain(10).into_iter().map(|(_, s)| s).collect();
    assert_eq!(
        queued,
        [
            all.clone(),
            all,
            CloneSettings::default(),
            CloneSettings::default(),
            CloneSettings::default(),
        ]
    );
}

#[test]
fn loadclones_o_needs_the_mode_in_the_grant() {
    let mut c = Clones::new();
    let mut n = net_with(state_with(100, "dkx"), &[Scope::Pseudo, Scope::AccountSet]);
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 3 -o"),
        ["LOADCLONES: -o needs the user mode o in the network grant"]
    );
    assert_eq!(c.total(), 0);
    let mut n = net_with(State::new(), &[Scope::Pseudo, Scope::AccountSet]);
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 3 -xo"),
        ["LOADCLONES: -o needs the user mode o in the network grant"]
    );
    assert_eq!(c.total(), 0);
}

#[test]
fn loadclones_r_needs_account_set() {
    let mut c = Clones::new();
    let mut n = net_with(state(), &[Scope::Pseudo]);
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 3 -r"),
        ["LOADCLONES: -r needs the account.set scope"]
    );
    assert_eq!(c.total(), 0);
    assert_eq!(cmd(&mut c, &mut n, "LOADCLONES 3 -x"), ["Queuing 3 Clones"]);
}

#[test]
fn loadclones_stops_at_the_grant() {
    // The member holds the sender and the four clones: 5 of 10, so 5 fit.
    let mut c = landed();
    let mut n = net_with(state_with(10, "d"), &[Scope::Pseudo]);
    assert_eq!(cmd(&mut c, &mut n, "LOADCLONES 3"), ["Queuing 3 Clones"]);
    c.drain(1);
    // Asked of the core, it counts it as on its way.
    n.on_way = 1;
    // One pending and two queued: 2 fit.
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 5"),
        ["Queuing 2 Clones (5 asked; the network grant allows 2 more)"]
    );
    assert_eq!(c.total(), 9);
    assert_eq!(
        cmd(&mut c, &mut n, "LOADCLONES 1"),
        ["Queuing 0 Clones (1 asked; the network grant allows 0 more)"]
    );
    // No grant for the member: none fit.
    let mut n = net_with(State::new(), &[Scope::Pseudo]);
    assert_eq!(
        cmd(&mut Clones::new(), &mut n, "LOADCLONES 2"),
        ["Queuing 0 Clones (2 asked; the network grant allows 0 more)"]
    );
}

#[test]
fn loadclones_stops_at_max_clones() {
    let mut c = landed();
    let mut n = net();
    run(&mut c, 6, &mut n, "LOADCLONES 5");
    assert_eq!(n.replies, ["Queuing 2 Clones (5 asked; max_clones is 6)"]);
    assert_eq!(c.total(), 6);
    n.replies.clear();
    run(&mut c, 6, &mut n, "LOADCLONES 1");
    assert_eq!(n.replies, ["Queuing 0 Clones (1 asked; max_clones is 6)"]);
}

#[test]
fn cycle_is_parsed_and_stored() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(cmd(&mut c, &mut n, "CYCLE OFF"), ["Cycle not running."]);
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 0:50"),
        ["Cycle time must be greater than 0."]
    );
    for secs in ["abc", "10s", "-5"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("CYCLE {secs}:50")),
            ["Cycle time must be greater than 0."]
        );
    }
    assert_eq!(cmd(&mut c, &mut n, "CYCLE 10:abc"), ["Invalid percentage."]);
    for pct in ["nan", "inf", "-inf", "1e99", "-1e99"] {
        assert_eq!(
            cmd(&mut c, &mut n, &format!("CYCLE 10:{pct}")),
            ["Invalid percentage."],
            "{pct}"
        );
    }
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 10:101"),
        ["Cycle percentage must be between 0 and 100."]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 10:-1"),
        ["Cycle percentage must be between 0 and 100."]
    );
    assert!(c.cycle.is_none());
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 60:12.5"),
        ["Cycle set to 60:12.500000"]
    );
    assert_eq!(
        c.cycle,
        Some(Cycle {
            secs: 60,
            percent: 12.5
        })
    );
    // The percentage keeps its decimal value: 0.7% of 1000 clones is 7.
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 60:0.7"),
        ["Cycle set to 60:0.700000"]
    );
    assert_eq!(c.cycle.map(|y| y.percent), Some(0.7));
    let generation = c.cycle_generation();
    cmd(&mut c, &mut n, "CYCLE 60:0.7");
    assert_eq!(c.cycle_generation(), generation + 1);
    assert_eq!(
        cmd(&mut c, &mut n, "CYCLE 30:50"),
        ["Cycle set to 30:50.000000"]
    );
    assert_eq!(cmd(&mut c, &mut n, "cycle Off"), ["Cycle stopped."]);
    assert!(c.cycle.is_none());
}

#[test]
fn join_skips_refused_clones_and_prefixes_the_channel() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN banned"),
        ["Done. 3 clones joined."]
    );
    assert_eq!(joins(&n), [0, 2, 3].map(|i| (sid(i), "#banned".to_owned())));
    assert_eq!(n.skipped, [JoinRefusal::Banned]);
    n.actions.clear();
    n.skipped.clear();
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #invite"),
        ["Done. 0 clones joined."]
    );
    assert_eq!(n.skipped, [JoinRefusal::InviteOnly; 4]);
    n.skipped.clear();
    // Already on #here.
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #here"),
        ["Done. 0 clones joined."]
    );
    assert_eq!(n.skipped, [JoinRefusal::AlreadyMember; 4]);
    assert!(n.actions.is_empty());
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #OPEN 2"),
        ["Done. 2 clones joined."]
    );
    assert_eq!(joins(&n), [0, 1].map(|i| (sid(i), "#open".to_owned())));
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #nowhere"),
        ["Unable to locate that channel."]
    );
}

#[test]
fn join_with_d_queues_a_delayed_join() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN open 3 -d 2"),
        ["Queuing 2 clones per second (3 in total)."]
    );
    assert_eq!(
        c.delayed_join,
        Some(DelayedJoin {
            channel: "#open".to_owned(),
            per_second: 2,
            remaining: 3,
            busy_rounds: 0,
        })
    );
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #here -D 1"),
        ["Joining of clones ongoing. Please wait."]
    );
    assert!(n.actions.is_empty());
    c.delayed_join = None;
    // Without a count: every clone.
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #here -d 1"),
        ["Queuing 1 clones per second (4 in total)."]
    );
}

#[test]
fn part_counts_clones_on_the_channel() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "PART here 3 see you"),
        ["Done. 3 clones parted."]
    );
    let parts: Vec<_> = n
        .actions
        .iter()
        .map(|a| match a {
            Action::Part {
                session,
                channel,
                reason,
            } => (*session, channel.as_str(), reason.as_str()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(parts, [0, 1, 2].map(|i| (sid(i), "#here", "see you")));
    n.actions.clear();
    assert_eq!(
        cmd(&mut c, &mut n, "PART #here bye"),
        ["Done. 4 clones parted."]
    );
    assert!(matches!(&n.actions[0], Action::Part { reason, .. } if reason == "bye"));
    n.actions.clear();
    assert_eq!(
        cmd(&mut c, &mut n, "PART #open"),
        ["Done. 0 clones parted."]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "PART #nowhere"),
        ["Unable to locate that channel."]
    );
}

#[test]
fn quit_counts_and_forgets_the_clones() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(cmd(&mut c, &mut n, "QUIT 0"), ["Invalid number of clones."]);
    assert_eq!(cmd(&mut c, &mut n, "QUIT 5"), ["Invalid number of clones."]);
    // The first two are asked for in one batch; the one the core does not take stays, and is not replaced.
    n.stuck.insert(sid(0));
    assert_eq!(
        cmd(&mut c, &mut n, "QUIT 2 gone fishing"),
        ["Done. 1 clones have been killed."]
    );
    assert_eq!(n.quits, [(sid(1), "gone fishing".to_owned())]);
    assert_eq!(c.clones, [sid(0), sid(2), sid(3)]);
    n.quits.clear();
    assert_eq!(
        cmd(&mut c, &mut n, "killall"),
        ["Done. 2 clones have been killed."]
    );
    assert_eq!(n.quits, [(sid(2), String::new()), (sid(3), String::new())]);
    assert_eq!(c.clones, [sid(0)]);
    n.stuck.clear();
    assert_eq!(
        cmd(&mut c, &mut n, "QUITALL bye now"),
        ["Done. 1 clones have been killed."]
    );
    assert!(c.clones.is_empty());
}

#[test]
fn sayall_reports_unknown_targets() {
    let mut c = landed();
    let mut n = net();
    assert_eq!(
        cmd(&mut c, &mut n, "SAYALL #nowhere hello"),
        ["Unable to find channel: #nowhere"]
    );
    assert_eq!(
        cmd(&mut c, &mut n, "NOTICEALL nobody hello"),
        ["Unable to find nick: nobody"]
    );
    // No `#` prefixing: a bare name is a nick.
    assert_eq!(
        cmd(&mut c, &mut n, "ACTALL open waves"),
        ["Unable to find nick: open"]
    );
    assert!(n.actions.is_empty());
}

#[test]
fn sayall_family_sends_one_message_per_clone() {
    let mut c = landed();
    let mut n = net();
    let sent = |n: &mut FakeNet| -> Vec<(Source, MsgTarget, MsgKind, String)> {
        std::mem::take(&mut n.actions)
            .into_iter()
            .map(|a| match a {
                Action::Message {
                    source,
                    target,
                    kind,
                    text,
                } => (source, target, kind, text),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    assert!(cmd(&mut c, &mut n, "SAYALL #Open hello  there").is_empty());
    let msgs = sent(&mut n);
    assert_eq!(msgs.len(), 4);
    assert_eq!(
        msgs[0],
        (
            Source::Pseudo(sid(0)),
            MsgTarget::Channel("#open".to_owned()),
            MsgKind::Privmsg,
            "hello  there".to_owned()
        )
    );
    cmd(&mut c, &mut n, "MSGALL VISITOR hi");
    assert_eq!(
        sent(&mut n)[3],
        (
            Source::Pseudo(sid(3)),
            MsgTarget::User(SessionId(VISITOR)),
            MsgKind::Privmsg,
            "hi".to_owned()
        )
    );
    cmd(&mut c, &mut n, "DOALL #open waves");
    assert!(
        sent(&mut n)
            .iter()
            .all(|m| m.2 == MsgKind::Privmsg && m.3 == "\u{1}ACTION waves\u{1}")
    );
    cmd(&mut c, &mut n, "NOTICEALL #open psst");
    assert!(
        sent(&mut n)
            .iter()
            .all(|m| m.2 == MsgKind::Notice && m.3 == "psst")
    );
}

#[test]
fn pool_events_feed_the_clone_list() {
    let mut c = Clones::new();
    let mut n = net();
    cmd(&mut c, &mut n, "LOADCLONES 1");
    let [(tag, _)] = c.drain(1)[..] else {
        panic!("one clone");
    };
    c.on_pool(&PoolEvent::Landed {
        tag,
        session: sid(0),
    });
    assert_eq!(
        cmd(&mut c, &mut n, "JOIN #open"),
        ["Done. 1 clones joined."]
    );
}

#[test]
fn helpers_follow_gnuworld() {
    assert_eq!(with_channel_prefix("rw"), "#rw");
    assert_eq!(with_channel_prefix("#rw"), "#rw");
    assert_eq!(action_text("waves"), "\u{1}ACTION waves\u{1}");
}
