//! Tests of the channel commands and the op given on joining an oper channel, run against a module on a test database.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use rustworld_core::ctx::{HostLog, RecordedPaced};
use rustworld_core::{CtxParts, Delivery, HostRequest, Module, NetEvent, Scope};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, Outcome, Source};
use rustworld_util::command::Tokens;

use super::*;
use crate::CControl;
use crate::access::command_info;
use crate::store::{NomodeChannel, Store};

/// Decides the outcome of a submitted action.
type Policy = fn(&Action) -> Outcome;

fn confirm(_: &Action) -> Outcome {
    Outcome::Confirmed
}

/// The scopes a channel command needs.
fn channel_scopes() -> BTreeSet<Scope> {
    BTreeSet::from([
        Scope::ChannelMode,
        Scope::ChannelOpmode,
        Scope::ChannelClearmode,
        Scope::ChannelKick,
        Scope::ChannelTopic,
        Scope::ChannelInvite,
    ])
}

/// A context whose host answers every action by `policy` and records what it was sent.
/// The module's pseudo-user (not in [`net`]): GNUWorld's bot acts are made on the grant's authority from it.
const UWORLD: SessionId = SessionId(90);

fn host(policy: Policy, granted: BTreeSet<Scope>) -> (Ctx, HostLog) {
    Ctx::new_for_test_answering("ccontrol", granted, Some(UWORLD), Arc::new(net()), policy)
}

/// Session 1 `alice` (IRC operator, account alice), 2 `bob`, 3 `X` (+k), 4 `carol`, 5 `dave` (account dave, not
/// an IRC operator). `#chan`: alice (op), bob, X (op), carol. `#opers`: alice, carol. `#bad` (a NOMODE channel): bob, X.
fn net() -> State {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .user(3, "X", "cservice", "undernet.org", "10.0.0.3")
        .umodes(3, "+k")
        .user(4, "carol", "c", "c.example", "10.0.0.4")
        .user(5, "dave", "d", "d.example", "10.0.0.5")
        .account(5, "dave", 5, 0)
        .member("#chan", 1, true, false)
        .member("#chan", 2, false, false)
        .member("#chan", 3, true, false)
        .member("#chan", 4, false, false)
        .member("#opers", 1, false, false)
        .member("#opers", 4, false, false)
        .member("#bad", 2, false, false)
        .member("#bad", 3, false, false)
        .build()
}

/// The cached tables: `#bad` is a NOMODE channel.
fn snapshot() -> Snapshot {
    let mut s = Snapshot::default();
    s.nomode.insert(
        "#bad".to_owned(),
        NomodeChannel {
            name: "#bad".to_owned(),
            reason: "abuse".to_owned(),
            added_by: "alice".to_owned(),
            added_at: None,
        },
    );
    s
}

/// Runs `line` (command word first) as alice against `net`, the host answering by `policy` with the channel
/// scopes granted; returns the reply, the actions and the paced batches.
async fn run_on(
    net: &State,
    policy: Policy,
    line: &str,
) -> (Reply, Vec<Action>, Vec<RecordedPaced>) {
    run_with(net, host(policy, channel_scopes()), line).await
}

async fn run_with(
    net: &State,
    (ctx, log): (Ctx, HostLog),
    line: &str,
) -> (Reply, Vec<Action>, Vec<RecordedPaced>) {
    let tokens = Tokens::new(line);
    let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    let args = &words[1..];
    let store = snapshot();
    let channels = vec!["#opers".to_owned()];
    let env = Env {
        ctx: &ctx,
        net,
        store: &store,
        oper_channels: &channels,
        sender: SessionId(1),
        sender_nick: "alice",
        command: command_info(&words[0]).unwrap(),
    };
    let reply = match words[0].as_str() {
        "MODE" => mode(&env, args).await,
        "OP" => op(&env, args).await,
        "DEOP" => deop(&env, args).await,
        "MODERATE" => moderate(&env, args).await,
        "UNMODERATE" => unmoderate(&env, args).await,
        "INVITE" => invite(&env, args).await,
        "KICK" => kick(&env, args, tokens.rest(3)).await,
        "TOPIC" => topic(&env, args, tokens.rest(2)).await,
        "REOP" => reop(&env, args).await,
        "CLEARCHAN" => clearchan(&env, args).await,
        other => panic!("no such command {other}"),
    };
    let (actions, paced) = log.take().await;
    (reply, actions, paced)
}

async fn run(policy: Policy, line: &str) -> (Reply, Vec<Action>, Vec<RecordedPaced>) {
    run_on(&net(), policy, line).await
}

/// The reply of `line` when it is refused before anything is sent.
async fn refused(line: &str) -> Reply {
    let (reply, actions, paced) = run(confirm, line).await;
    assert!(
        actions.is_empty() && paced.is_empty(),
        "{line}: {actions:?}"
    );
    reply
}

fn mode_action(channel: &str, modes: &str, args: &[&str]) -> Action {
    Action::Mode {
        source: Source::Server,
        channel: channel.to_owned(),
        modes: modes.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn clear_action(channel: &str, modes: &str) -> Action {
    Action::ClearMode {
        source: Source::Server,
        channel: channel.to_owned(),
        modes: modes.to_owned(),
    }
}

/// A kick by the server, as KICK on a channel other than an oper channel.
fn kick_action(channel: &str, target: u128, reason: &str) -> Action {
    kick_from(Source::Server, channel, target, reason)
}

fn kick_from(source: Source, channel: &str, target: u128, reason: &str) -> Action {
    Action::Kick {
        source,
        channel: channel.to_owned(),
        target: SessionId(target),
        reason: reason.to_owned(),
    }
}

const NOMODE_TEXT: &str = "Sorry, but you can't change modes in this channel because: abuse";

#[tokio::test]
async fn mode_sets_modes_as_the_server() {
    let (reply, actions, _) = run(confirm, "MODE #CHAN +ml-v 10 carol").await;
    assert_eq!(actions, [mode_action("#chan", "+ml-v", &["10", "carol"])]);
    assert_eq!(reply, ["Set mode +ml-v 10 carol on #chan"]);
}

#[tokio::test]
async fn mode_refusals() {
    assert_eq!(
        refused("MODE #nowhere +m").await,
        ["Unable to find channel '#nowhere'"]
    );
    assert_eq!(refused("MODE #Bad +m").await, [NOMODE_TEXT]);
}

#[tokio::test]
async fn a_mesh_refusal_is_reported() {
    fn refuse(_: &Action) -> Outcome {
        Outcome::Refused("no such mode".to_owned())
    }
    let (reply, actions, _) = run(refuse, "MODE #chan +m").await;
    assert_eq!(actions.len(), 1);
    assert_eq!(
        reply,
        ["MODE on #chan failed: the network refused it (no such mode)"]
    );
    fn time_out(_: &Action) -> Outcome {
        Outcome::TimedOut
    }
    let (reply, _, _) = run(time_out, "MODERATE #chan").await;
    assert_eq!(
        reply,
        ["MODERATE on #chan failed: the network did not answer in time"]
    );
}

#[tokio::test]
async fn a_scope_refusal_is_reported() {
    let host = host(confirm, BTreeSet::new());
    let (reply, actions, _) = run_with(&net(), host, "MODE #chan +m").await;
    assert!(actions.is_empty());
    assert_eq!(reply.len(), 1);
    assert!(
        reply[0].starts_with("MODE on #chan failed: the network refused it ("),
        "{reply:?}"
    );
}

/// MODECommand.cc:68-75: the mode string goes to the network as given; no service check, no parsing.
#[tokio::test]
async fn mode_passes_the_mode_string_through() {
    for (line, modes, args) in [
        ("MODE #chan -o X", "-o", vec!["X"]),
        ("MODE #chan +q", "+q", vec![]),
        ("MODE #chan +m extra", "+m", vec!["extra"]),
    ] {
        let (reply, actions, _) = run(confirm, line).await;
        assert_eq!(actions, [mode_action("#chan", modes, &args)], "{line}");
        assert!(reply[0].starts_with("Set mode "), "{reply:?}");
    }
}

#[tokio::test]
async fn op_ops_the_members_found() {
    let (reply, actions, _) = run(confirm, "OP #chan BOB nobody carol bob dave").await;
    assert_eq!(actions, [mode_action("#chan", "+oo", &["bob", "carol"])]);
    assert_eq!(reply, ["Opped bob carol in #chan"]);
}

#[tokio::test]
async fn op_refusals() {
    assert_eq!(
        refused("OP #nowhere bob").await,
        ["Unable to find channel #nowhere"]
    );
    assert_eq!(refused("OP #bad bob").await, [NOMODE_TEXT]);
    assert_eq!(
        refused("OP #chan nobody dave").await,
        ["I'm sorry, I couldn't find anyone to op in #chan!"]
    );
}

/// DEOPCommand.cc:77-81: a nick longer than 64 characters ends DEOP.
#[tokio::test]
async fn deop_refuses_a_nick_longer_than_64() {
    assert_eq!(
        refused(&format!("DEOP #chan bob {}", "n".repeat(65))).await,
        ["Nick can't be more than 64 characters"]
    );
    let (_, actions, _) = run(confirm, &format!("DEOP #chan alice {}", "n".repeat(64))).await;
    assert_eq!(actions.len(), 1);
}

#[tokio::test]
async fn deop_skips_services() {
    let (reply, actions, _) = run(confirm, "DEOP #chan alice X").await;
    assert_eq!(actions, [mode_action("#chan", "-o", &["alice"])]);
    assert_eq!(reply, ["Deopped alice in #chan"]);
    assert_eq!(
        refused("DEOP #chan X").await,
        ["I couldn't find anyone to deop in #chan!"]
    );
    assert_eq!(
        refused("DEOP #bad bob").await,
        ["Sorry, but you can not change modes in this channel because: abuse"]
    );
    assert_eq!(
        refused("DEOP #nowhere bob").await,
        ["Unable to find channel #nowhere"]
    );
}

/// [`net`] with `#chan` moderated.
fn moderated() -> State {
    let mut net = net();
    net.channels.get_mut("#chan").unwrap().modes.moderated = true;
    net
}

#[tokio::test]
async fn moderate_and_unmoderate() {
    let (reply, actions, _) = run(confirm, "MODERATE #chan").await;
    assert_eq!(actions, [mode_action("#chan", "+m", &[])]);
    assert_eq!(reply, ["Channel #chan is now moderated"]);
    let (reply, actions, _) = run_on(&moderated(), confirm, "UNMODERATE #chan").await;
    assert_eq!(actions, [mode_action("#chan", "-m", &[])]);
    assert_eq!(reply, ["Channel #chan is no longer moderated"]);
}

#[tokio::test]
async fn moderate_refusals() {
    let (reply, actions, _) = run_on(&moderated(), confirm, "MODERATE #chan").await;
    assert!(actions.is_empty());
    assert_eq!(reply, ["Channel #chan is already moderated"]);
    assert_eq!(
        refused("UNMODERATE #chan").await,
        ["Channel #chan is not moderated"]
    );
    assert_eq!(refused("MODERATE #bad").await, [NOMODE_TEXT]);
    assert_eq!(refused("UNMODERATE #bad").await, [NOMODE_TEXT]);
    assert_eq!(
        refused("MODERATE #nowhere").await,
        ["Unable to find channel #nowhere"]
    );
    assert_eq!(
        refused("UNMODERATE #nowhere").await,
        ["Unable to find channel #nowhere"]
    );
}

#[tokio::test]
async fn invite_the_sender_or_a_nick() {
    // INVITECommand.cc:71-77: the channel is looked up as typed.
    assert_eq!(
        refused("INVITE chan").await,
        ["Channel 'chan' does not exist!"]
    );
    let (reply, actions, _) = run(confirm, "INVITE #chan").await;
    assert_eq!(
        actions,
        [Action::Invite {
            source: Source::PseudoAct(UWORLD),
            channel: "#chan".to_owned(),
            target: SessionId(1),
        }]
    );
    assert_eq!(reply, ["Invited alice to #chan"]);
    let (reply, actions, _) = run(confirm, "INVITE #bad DAVE").await;
    assert_eq!(
        actions,
        [Action::Invite {
            source: Source::PseudoAct(UWORLD),
            channel: "#bad".to_owned(),
            target: SessionId(5),
        }]
    );
    assert_eq!(reply, ["Invited dave to #bad"]);
}

#[tokio::test]
async fn invite_refusals() {
    assert_eq!(
        refused("INVITE #chan nobody").await,
        ["I cant find 'nobody' anywhere"]
    );
    assert_eq!(
        refused("INVITE #nowhere").await,
        ["Channel '#nowhere' does not exist!"]
    );
}

/// An invite comes from a user: with the pseudo-user off the network, INVITE says so and sends nothing (no fallback to
/// the server, which the network refuses).
#[tokio::test]
async fn invite_without_the_pseudo_user_is_refused() {
    let ctx =
        Ctx::new_for_test_answering("ccontrol", channel_scopes(), None, Arc::new(net()), confirm);
    let (reply, actions, _) = run_with(&net(), ctx, "INVITE #chan").await;
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(reply, [NO_PSEUDO_INVITE]);
}

#[tokio::test]
async fn kick_kicks_with_the_reason() {
    let (reply, actions, _) = run(confirm, "KICK chan CAROL go  away").await;
    assert_eq!(actions, [kick_action("#chan", 4, "go away")]);
    assert_eq!(reply, ["Kicking carol from channel #chan because go away"]);
}

/// On an oper channel the pseudo-user kicks (GNUWorld's bot is there already), elsewhere the server.
#[tokio::test]
async fn kick_on_an_oper_channel_is_the_pseudo_users() {
    let (reply, actions, _) = run(confirm, "KICK #opers carol out").await;
    assert_eq!(
        actions,
        [kick_from(Source::PseudoAct(UWORLD), "#opers", 4, "out")]
    );
    assert_eq!(reply, ["Kicking carol from channel #opers because out"]);
}

#[tokio::test]
async fn kick_refusals() {
    assert_eq!(
        refused("KICK #bad bob x").await,
        // KICKCommand.cc:63: two spaces.
        ["Sorry, you can't kick from  this channel because: abuse"]
    );
    assert_eq!(
        refused("KICK #nowhere bob x").await,
        ["Unable to find channel: #nowhere"]
    );
    assert_eq!(
        refused("KICK #chan nobody x").await,
        ["Unable to find nick: nobody"]
    );
    assert_eq!(
        refused("KICK #opers bob x").await,
        // KICKCommand.cc:71-76 names the channel as typed where the nick belongs.
        ["User #opers was not found on channel #opers"]
    );
    assert_eq!(
        refused("KICK #chan x x").await,
        ["Are you trying to get me in trouble with x?"]
    );
}

#[tokio::test]
async fn kick_refused_by_the_mesh() {
    fn refuse(_: &Action) -> Outcome {
        Outcome::Refused("target is a service".to_owned())
    }
    let (reply, _, _) = run(refuse, "KICK #chan bob bye").await;
    assert_eq!(
        reply,
        ["KICK on #chan failed: the network refused it (target is a service)"]
    );
}

fn topic_action(channel: &str, text: &str) -> Action {
    Action::Topic {
        source: Source::Server,
        channel: channel.to_owned(),
        text: text.to_owned(),
    }
}

#[tokio::test]
async fn topic_is_prefixed_with_the_nick() {
    // TOPICCommand.cc:56-70: the words joined by single spaces; the channel is looked up as typed.
    let (reply, actions, _) = run(confirm, "TOPIC #chan hello  world").await;
    assert_eq!(actions, [topic_action("#chan", "(alice) hello world")]);
    assert_eq!(reply, ["Topic of #chan changed"]);
    assert_eq!(
        refused("TOPIC chan hi").await,
        ["Channel 'chan' does not exist!"]
    );
    // Without text the topic is cleared; NOMODE does not stop TOPIC.
    let (_, actions, _) = run(confirm, "TOPIC #bad").await;
    assert_eq!(actions, [topic_action("#bad", "")]);
    assert_eq!(
        refused("TOPIC #nowhere hi").await,
        ["Channel '#nowhere' does not exist!"]
    );
}

#[tokio::test]
async fn a_topic_longer_than_145_bytes_is_refused() {
    // "(alice) " is 8 bytes: 137 more make 145, which is allowed.
    let (_, actions, _) = run(confirm, &format!("TOPIC #chan {}", "c".repeat(137))).await;
    assert_eq!(
        actions,
        [topic_action(
            "#chan",
            &format!("(alice) {}", "c".repeat(137))
        )]
    );
    // 136 ASCII bytes then "é" (2 bytes) end at byte 146.
    let text = format!("{}é", "a".repeat(136));
    assert_eq!(
        refused(&format!("TOPIC #chan {text}")).await,
        ["Topic cannot exceed 145 characters"]
    );
    // Checked before the channel is looked up, as GNUWorld does.
    assert_eq!(
        refused(&format!("TOPIC #nowhere {}", "b".repeat(300))).await,
        ["Topic cannot exceed 145 characters"]
    );
}

/// channel::MaxName (Constants.h:31) is 300; MODE, UNMODERATE and KICK go on after the notice (MODECommand.cc:49-51,
/// UNMODERATECommand.cc:44-46, KICKCommand.cc:49-52).
#[tokio::test]
async fn channel_names_longer_than_gnuworld_takes_are_refused() {
    let long = format!("#{}", "c".repeat(300));
    assert_eq!(
        refused(&format!("TOPIC {long} hi")).await,
        ["Channel name can't be more than 300 characters"]
    );
    assert_eq!(
        refused(&format!("CLEARCHAN {long}")).await,
        ["Channel name can't be more than 300 characters."]
    );
    const TOO_LONG: &str = "Channel name can't be more than 300 characters";
    for line in [
        format!("OP {long} bob"),
        format!("DEOP {long} bob"),
        format!("INVITE {long}"),
        format!("MODERATE {long}"),
        format!("REOP {long} bob"),
    ] {
        assert_eq!(refused(&line).await, [TOO_LONG], "{line}");
    }
    assert_eq!(
        refused(&format!("MODE {long} +m")).await,
        [
            "Channel can't be more than 300 characters".to_owned(),
            format!("Unable to find channel '{long}'")
        ]
    );
    assert_eq!(
        refused(&format!("UNMODERATE {long}")).await,
        [
            TOO_LONG.to_owned(),
            format!("Unable to find channel {long}")
        ]
    );
    assert_eq!(
        refused(&format!("KICK {long} bob go")).await,
        [
            TOO_LONG.to_owned(),
            format!("Unable to find channel: {long}")
        ]
    );
    // 300 characters is the limit: such a channel is looked up.
    let at_limit = format!("#{}", "c".repeat(299));
    assert_eq!(
        refused(&format!("CLEARCHAN {at_limit}")).await,
        [format!("Unable to find channel {at_limit}")]
    );
}

#[tokio::test]
async fn reop_clears_ops_then_ops_the_nick() {
    let (reply, actions, _) = run(confirm, "REOP #chan CAROL").await;
    assert_eq!(
        actions,
        [
            clear_action("#chan", "o"),
            Action::OpMode {
                source: Source::Server,
                channel: "#chan".to_owned(),
                modes: "+o".to_owned(),
                args: vec!["carol".to_owned()],
            }
        ]
    );
    assert_eq!(reply, ["Reopped carol in #chan"]);
}

#[tokio::test]
async fn reop_stops_when_the_clear_is_refused() {
    fn refuse(a: &Action) -> Outcome {
        match a {
            Action::ClearMode { .. } => Outcome::Refused("nope".to_owned()),
            _ => Outcome::Confirmed,
        }
    }
    let (reply, actions, _) = run(refuse, "REOP #chan carol").await;
    assert_eq!(actions, [clear_action("#chan", "o")]);
    assert_eq!(
        reply,
        ["REOP on #chan failed: the network refused it (nope)"]
    );
}

#[tokio::test]
async fn reop_refusals() {
    assert_eq!(
        refused("REOP #nowhere bob").await,
        ["Unable to find channel #nowhere"]
    );
    assert_eq!(
        refused("REOP #OPERS alice").await,
        ["You can't reop an oper channel."]
    );
    assert_eq!(
        refused("REOP #chan nobody").await,
        ["I can't find nobody online"]
    );
    assert_eq!(refused("REOP #bad bob").await, [NOMODE_TEXT]);
    assert_eq!(
        refused("REOP #chan dave").await,
        ["Sorry, but that user is not in the channel."]
    );
}

#[tokio::test]
async fn clearchan_modes() {
    let (reply, actions, _) = run(confirm, "CLEARCHAN #chan").await;
    assert_eq!(actions, [clear_action("#chan", "obklimrDZ")]);
    assert_eq!(reply, ["Cleared modes obklimrDZ in #chan"]);
    let (_, actions, _) = run(confirm, "CLEARCHAN #chan all").await;
    assert_eq!(actions, [clear_action("#chan", "obklimnsptrDCcuMZ")]);
    let (_, actions, _) = run(confirm, "CLEARCHAN #chan bkv").await;
    assert_eq!(actions, [clear_action("#chan", "bkv")]);
}

#[tokio::test]
async fn clearchan_refuses_letters_it_cannot_clear() {
    assert_eq!(
        refused("CLEARCHAN #chan bq").await,
        ["CLEARCHAN can't clear mode q (it clears ovpsmtinkblrDcCuMZ)"]
    );
    assert_eq!(
        refused("CLEARCHAN #chan +b").await,
        ["CLEARCHAN can't clear mode + (it clears ovpsmtinkblrDcCuMZ)"]
    );
    // R (registered) needs the channel.register scope.
    assert_eq!(
        refused("CLEARCHAN #chan bR").await,
        ["CLEARCHAN can't clear mode R without the channel.register scope"]
    );
    let mut scopes = channel_scopes();
    scopes.insert(Scope::ChannelRegister);
    let (_, actions, _) = run_with(&net(), host(confirm, scopes), "CLEARCHAN #chan bR").await;
    assert_eq!(actions, [clear_action("#chan", "bR")]);
}

#[tokio::test]
async fn clearchan_desynch_invites_only_and_kicks_paced() {
    let (reply, actions, paced) = run(confirm, "CLEARCHAN #chan -D").await;
    // No mode is cleared, as GNUWorld: +i is set and the members kicked.
    assert_eq!(actions, [mode_action("#chan", "+i", &[])]);
    // X (+k) stays.
    let [batch] = &paced[..] else {
        panic!("{paced:?}")
    };
    assert_eq!(
        batch.actions,
        [
            kick_from(Source::PseudoAct(UWORLD), "#chan", 1, "Desynch clearing"),
            kick_from(Source::PseudoAct(UWORLD), "#chan", 2, "Desynch clearing"),
            kick_from(Source::PseudoAct(UWORLD), "#chan", 4, "Desynch clearing"),
        ]
    );
    assert_eq!(batch.ids.len(), 3);
    assert_eq!(
        (batch.per_interval, batch.interval),
        (5, Duration::from_secs(5))
    );
    assert_eq!(reply, ["Clearing #chan: +i set, 3 kicks queued"]);
}

#[tokio::test]
async fn clearchan_desynch_stops_on_a_refusal() {
    fn refuse(a: &Action) -> Outcome {
        match a {
            Action::Mode { .. } => Outcome::Refused("nope".to_owned()),
            _ => Outcome::Confirmed,
        }
    }
    let (reply, actions, paced) = run(refuse, "CLEARCHAN #chan -d").await;
    assert_eq!(actions.len(), 1);
    assert!(paced.is_empty());
    assert_eq!(
        reply,
        ["CLEARCHAN on #chan failed: the network refused it (nope)"]
    );
}

#[tokio::test]
async fn clearchan_refusals() {
    assert_eq!(
        refused("CLEARCHAN #nowhere").await,
        ["Unable to find channel #nowhere"]
    );
    assert_eq!(
        refused("CLEARCHAN #opers").await,
        ["C'mon, you know you can't clear an oper channel."]
    );
    assert_eq!(
        refused("CLEARCHAN #bad -d").await,
        ["Sorry, you can't change modes in this channel because: abuse"]
    );
}

/// GNUWorld adds a leading `#` only in INVITE, KICK and TOPIC (INVITECommand.cc:57, KICKCommand.cc:47,
/// TOPICCommand.cc:54), and INVITE and TOPIC still look the channel up as typed: only KICK finds `#chan` from `chan`.
#[tokio::test]
async fn only_kick_adds_the_leading_hash() {
    for line in [
        "MODE chan +m",
        "OP chan bob",
        "DEOP chan alice",
        "MODERATE chan",
        "REOP chan bob",
        "CLEARCHAN chan",
    ] {
        let reply = refused(line).await;
        assert!(
            reply[0].starts_with("Unable to find channel "),
            "{line}: {reply:?}"
        );
    }
    let (reply, actions, _) = run(confirm, "KICK chan bob go away").await;
    assert_eq!(actions, [kick_action("#chan", 2, "go away")], "{reply:?}");
}

/// [`net`] with alice, bob, dave and X on `#opers`, none opped.
fn oper_channel_net() -> State {
    let mut net = net();
    let chan = net.channels.get_mut("#opers").unwrap();
    for s in [2, 3, 5] {
        chan.members.insert(SessionId(s), Default::default());
    }
    net
}

#[test]
fn op_on_join_ops_irc_operators_only() {
    let net = oper_channel_net();
    let chans = ["#Opers".to_owned()];
    // An IRC operator is opped, with or without an oper record.
    assert_eq!(
        op_on_join(&net, &chans, "#opers", SessionId(1)),
        Some("alice".to_owned())
    );
    // A logged-in oper who is no IRC operator is not: auto_op does not op in channels.
    assert_eq!(op_on_join(&net, &chans, "#OPERS", SessionId(5)), None);
    // Anyone else, other channels and members already opped are left alone.
    assert_eq!(op_on_join(&net, &chans, "#opers", SessionId(2)), None);
    assert_eq!(op_on_join(&net, &chans, "#chan", SessionId(4)), None);
    assert_eq!(
        op_on_join(&net, &["#chan".to_owned()], "#chan", SessionId(1)),
        None
    );
    // Not a member (left again) or unknown.
    assert_eq!(op_on_join(&net, &chans, "#opers", SessionId(4)), None);
    assert_eq!(op_on_join(&net, &chans, "#opers", SessionId(9)), None);
}

const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

#[tokio::test]
async fn a_joining_irc_operator_is_opped_in_an_oper_channel() {
    // By the pseudo-user (on the grant's authority) as GNUWorld's bot ops; by the server while it is away.
    const PSEUDO: SessionId = SessionId(99);
    for (pseudo, source) in [
        (Some(PSEUDO), Source::PseudoAct(PSEUDO)),
        (None, Source::Server),
    ] {
        let config = Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap();
        let mut module = CControl::new(config);
        let (mut parts, mut rx) = CtxParts::for_test("ccontrol");
        parts.granted = channel_scopes();
        parts.own_pseudo = Arc::new(std::sync::RwLock::new(pseudo));
        let ctx = Ctx::new(parts);
        let snapshot = Arc::new(oper_channel_net());
        for (channel, session) in [("#opers", 1), ("#opers", 2), ("#chan", 1)] {
            let d = Delivery {
                event: NetEvent::Join {
                    channel: channel.to_owned(),
                    session: SessionId(session),
                    kind: rustworld_core::JoinKind::Live,
                },
                snapshot: Arc::clone(&snapshot),
                seq: None,
            };
            module.handle(&ctx, d).await.unwrap();
        }
        let mut sent = Vec::new();
        while let Ok(req) = rx.try_recv() {
            if let HostRequest::Submit { action, .. } = req {
                sent.push(action);
            }
        }
        // Session 2 is no IRC operator and is not opped. (It is not kicked either: with no network config this
        // member's own users cannot be told apart, see `operchan`.)
        assert_eq!(
            sent,
            [Action::Mode {
                source,
                channel: "#opers".to_owned(),
                modes: "+o".to_owned(),
                args: vec!["alice".to_owned()],
            }]
        );
    }
}

use crate::commands::tests::Fixture;

async fn texts(f: &mut Fixture, from: u128, text: &str) -> Vec<String> {
    f.send(from, text)
        .await
        .into_iter()
        .map(|(_, t)| t)
        .collect()
}

#[tokio::test]
async fn nomode_adds_and_removes() {
    let Some(mut f) = Fixture::new("nomode_adds_and_removes").await else {
        return;
    };
    assert_eq!(
        texts(&mut f, 1, "NOMODE add #Spam  too  much spam").await,
        ["NOMODE for #Spam added successfully."]
    );
    // NOMODECommand.cc:49: the msgchan line.
    assert!(
        f.take_logs()
            .1
            .contains(&"NOMODE add #Spam too much spam".to_owned())
    );
    let store = Store::open(f.pool.clone()).await.unwrap();
    let entry = store.nomode("#SPAM").unwrap();
    assert_eq!(entry.reason, "too much spam");
    assert_eq!(entry.added_by, "alice");
    assert_eq!(
        texts(&mut f, 1, "NOMODE ADD #spam again").await,
        ["There is already a NOMODE entry for channel #spam"]
    );
    assert_eq!(
        texts(&mut f, 1, "NOMODE ADD #other").await,
        ["Usage:  NOMODE <ADD|REM> <#channel> [reason]"]
    );
    let long = format!("#{}", "c".repeat(300));
    for op in ["ADD", "REM", "x"] {
        assert_eq!(
            texts(&mut f, 1, &format!("NOMODE {op} {long} r")).await,
            ["Channel name can't be more than 300 characters"]
        );
    }
    assert_eq!(
        texts(&mut f, 1, "NOMODE rem #SPAM").await,
        ["NOMODE for #SPAM removed successfully."]
    );
    assert!(
        Store::open(f.pool.clone())
            .await
            .unwrap()
            .nomode("#spam")
            .is_none()
    );
    assert_eq!(
        texts(&mut f, 1, "NOMODE REM #spam").await,
        ["There is no NOMODE entry for channel #spam"]
    );
    assert_eq!(
        texts(&mut f, 1, "NOMODE list #spam").await,
        ["NOMODE must get ADD/REM as first parameter"]
    );
    // NOMODECommand.cc:51-75: the name is taken as typed, unchecked, no `#` added.
    assert_eq!(
        texts(&mut f, 1, "NOMODE ADD spam x").await,
        ["NOMODE for spam added successfully."]
    );
    assert_eq!(
        texts(&mut f, 1, "NOMODE REM spam").await,
        ["NOMODE for spam removed successfully."]
    );
}

/// A [`Fixture`] on [`net`] with the host answering by `policy`.
async fn fixture(test: &str, policy: Policy) -> Option<Fixture> {
    Some(
        Fixture::new(test)
            .await?
            .with_net(net())
            .with_policy(policy),
    )
}

async fn notices(f: &mut Fixture, text: &str) -> Vec<String> {
    f.send(1, text)
        .await
        .into_iter()
        .map(|(kind, t)| {
            assert_eq!(kind, MsgKind::Notice, "{t}");
            t
        })
        .collect()
}

#[tokio::test]
async fn kick_through_the_module() {
    let Some(mut f) = fixture("kick_through_the_module", confirm).await else {
        return;
    };
    assert_eq!(
        notices(&mut f, "KICK chan CAROL go  away").await,
        ["Kicking carol from channel #chan because go away"]
    );
    assert_eq!(f.sent(), (vec![kick_action("#chan", 4, "go away")], vec![]));
    assert_eq!(
        notices(&mut f, "KICK #chan carol").await,
        ["Usage:  KICK <#channel> <nick> <reason>"]
    );
    assert_eq!(f.sent(), (vec![], vec![]));
}

#[tokio::test]
async fn topic_through_the_module() {
    let Some(mut f) = fixture("topic_through_the_module", confirm).await else {
        return;
    };
    assert_eq!(
        notices(&mut f, "TOPIC #chan hello  world").await,
        ["Topic of #chan changed"]
    );
    assert_eq!(
        f.sent(),
        (vec![topic_action("#chan", "(alice) hello world")], vec![])
    );
    assert_eq!(
        notices(&mut f, "TOPIC #chan").await,
        ["Topic of #chan changed"]
    );
    assert_eq!(f.sent(), (vec![topic_action("#chan", "")], vec![]));
}

#[tokio::test]
async fn reop_through_the_module() {
    fn refuse_op(a: &Action) -> Outcome {
        match a {
            Action::OpMode { .. } => Outcome::Refused("nope".to_owned()),
            _ => Outcome::Confirmed,
        }
    }
    let Some(f) = fixture("reop_through_the_module", confirm).await else {
        return;
    };
    let op = Action::OpMode {
        source: Source::Server,
        channel: "#chan".to_owned(),
        modes: "+o".to_owned(),
        args: vec!["carol".to_owned()],
    };
    let mut f = f;
    assert_eq!(
        notices(&mut f, "REOP #chan carol").await,
        ["Reopped carol in #chan"]
    );
    assert_eq!(
        f.sent(),
        (vec![clear_action("#chan", "o"), op.clone()], vec![])
    );
    // The second wait sees the refusal of the op.
    let mut f = f.with_policy(refuse_op);
    assert_eq!(
        notices(&mut f, "REOP #chan carol").await,
        ["REOP on #chan failed: the network refused it (nope)"]
    );
    assert_eq!(f.sent(), (vec![clear_action("#chan", "o"), op], vec![]));
}

#[tokio::test]
async fn clearchan_desynch_through_the_module() {
    let Some(mut f) = fixture("clearchan_desynch_through_the_module", confirm).await else {
        return;
    };
    assert_eq!(
        notices(&mut f, "CLEARCHAN #chan -d").await,
        ["Clearing #chan: +i set, 3 kicks queued"]
    );
    // CLEARCHANCommand.cc:93-107: the other +k members are told `OPERPART <channel>` by a PRIVMSG from the bot.
    let (actions, paced) = f.sent();
    assert_eq!(
        actions,
        [
            mode_action("#chan", "+i", &[]),
            Action::Message {
                source: Source::Pseudo(f.ctx().my_pseudo().unwrap()),
                target: rustworld_mesh::MsgTarget::User(SessionId(3)),
                kind: rustworld_mesh::MsgKind::Privmsg,
                text: "OPERPART #chan".to_owned(),
            }
        ]
    );
    assert_eq!(paced.len(), 1);
    assert_eq!(paced[0].actions.len(), 3);
    // Without the kick scope nothing is queued and the reply says so.
    let mut f = f.with_scopes(BTreeSet::from([
        Scope::Pseudo,
        Scope::ChannelMode,
        Scope::ChannelClearmode,
    ]));
    let reply = notices(&mut f, "CLEARCHAN #chan -d").await;
    assert!(
        reply[0].starts_with("Clearing #chan: +i set, but the kicks could not be queued:"),
        "{reply:?}"
    );
    assert!(f.sent().1.is_empty());
}
