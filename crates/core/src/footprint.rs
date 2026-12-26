//! The footprint of a live update: which parts of the network the update's hints could have changed.
//!
//! A full live update (a rewind, a released stall, a loaded log) can move the state by more than the events inserted
//! with it: an earlier event may now apply differently, or not at all. [`crate::derive::derive_live`] keeps only the
//! derived events inside the footprint of the inserted events, so modules hear about what was just inserted and not
//! about the corrections a reorder made elsewhere (those are applied silently, in the snapshot).
//!
//! The footprint is built from the hint payloads by an exhaustive match: a payload ircu3 adds later fails to compile
//! here until it is classified.

use std::collections::BTreeSet;

use ircu3_core::event::{Payload, ServiceAct};
use rustworld_mesh::{Event, SessionId, State};
use rustworld_util::irc::casefold;

use crate::event::NetEvent;

/// What a set of hints (and the two states' side and config) could have changed. Channel names are casefolded.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Footprint {
    /// Network-wide: every event is admitted.
    pub(crate) all: bool,
    /// The network config version changed: config and link events are admitted.
    pub(crate) config: bool,
    /// A G-line may have removed users: every quit and kill is admitted.
    pub(crate) any_quit: bool,
    /// Users whose events are admitted.
    pub(crate) sessions: BTreeSet<SessionId>,
    /// (channel, member) pairs whose membership events are admitted.
    pub(crate) members: BTreeSet<(String, SessionId)>,
    /// Channels whose channel events are admitted.
    pub(crate) channels: BTreeSet<String>,
    /// G-line events are admitted.
    pub(crate) glines: bool,
}

impl Footprint {
    /// The footprint of `hints` for the update from `old` to `new`.
    pub(crate) fn of(hints: &[Event], old: &State, new: &State) -> Self {
        let mut fp = Footprint::default();
        for e in hints {
            fp.add(&e.payload);
        }
        // A departure the hints explain takes the user's memberships with it, so the channels it empties may be
        // destroyed: cover each of its memberships in `old` (no join, part or kick can follow for a user gone from
        // `new`, so this admits only the destruction).
        for session in old.users.keys() {
            if new.users.contains_key(session) || !fp.admits_departure(session) {
                continue;
            }
            for (key, channel) in &old.channels {
                if channel.members.contains_key(session) {
                    fp.member(key, *session);
                }
            }
        }
        if old.side != new.side {
            fp.all = true;
        }
        if old.network.as_ref().map(|n| n.version) != new.network.as_ref().map(|n| n.version) {
            fp.config = true;
        }
        fp
    }

    /// Whether the removal of `session` (a quit or a kill) is admitted.
    fn admits_departure(&self, session: &SessionId) -> bool {
        self.any_quit || self.sessions.contains(session)
    }

    fn session(&mut self, session: SessionId) {
        self.sessions.insert(session);
    }

    fn member(&mut self, channel: &str, session: SessionId) {
        self.members.insert((casefold(channel), session));
    }

    fn channel(&mut self, channel: &str) {
        self.channels.insert(casefold(channel));
    }

    fn gline(&mut self) {
        self.glines = true;
        self.any_quit = true;
    }

    /// Widens the footprint by one hint payload.
    fn add(&mut self, payload: &Payload) {
        match payload {
            Payload::UserConnect { session, .. }
            | Payload::UserRegister { session, .. }
            | Payload::UserIntroduce { session, .. }
            | Payload::NickChange { session, .. }
            | Payload::UserQuit { session, .. }
            | Payload::UserAway { session, .. }
            | Payload::UserMode { session, .. }
            | Payload::UserAccount { session, .. }
            | Payload::UserRealname { session, .. }
            | Payload::UserAddress { session, .. }
            | Payload::UserSilence { session, .. }
            | Payload::ResumeToken { session, .. }
            | Payload::ResumeHold { session, .. }
            | Payload::ResumeTake { session, .. }
            | Payload::ResumeExpire { session, .. }
            | Payload::HydraEnable { session, .. }
            | Payload::HydraAttach { session, .. }
            | Payload::HydraAck { session, .. }
            | Payload::HydraDetach { session, .. }
            | Payload::HydraPromote { session, .. }
            | Payload::HydraRekey { session, .. }
            | Payload::HydraIntroduce { session, .. }
            // A fingerprint is no part of what derive compares; admitting its user is the conservative choice.
            | Payload::UserTlsFingerprint { session, .. } => self.session(*session),
            Payload::UserKill { target, .. } => self.session(*target),
            Payload::ChannelJoin {
                session, channel, ..
            }
            | Payload::ChannelPart {
                session, channel, ..
            }
            | Payload::ChannelReveal { session, channel } => self.member(channel, *session),
            Payload::ChannelKick {
                channel, target, ..
            } => self.member(channel, *target),
            Payload::ChannelMode { channel, .. }
            | Payload::OperMode { channel, .. }
            | Payload::ClearMode { channel, .. }
            | Payload::ChannelTopic { channel, .. } => self.channel(channel),
            Payload::GlineSet { .. } => self.gline(),
            Payload::NetworkConfig { .. }
            | Payload::ActivateRules { .. }
            | Payload::Partition { .. }
            | Payload::Merge { .. }
            | Payload::P10Ops { .. }
            | Payload::Exclude { .. }
            | Payload::Readmit { .. }
            | Payload::ServerRestarted { .. }
            | Payload::Netsplit { .. }
            | Payload::P10HandoffDone { .. }
            | Payload::JupeSet { .. } => self.all = true,
            // Change nothing derive compares (a reload only notices operators).
            Payload::Probe { .. }
            | Payload::ChannelInvite { .. }
            | Payload::ServerReloaded { .. } => {}
            Payload::ServiceAct { act, .. } => match act {
                ServiceAct::Kill { target, .. } | ServiceAct::UserOpMode { target, .. } => {
                    self.session(*target)
                }
                ServiceAct::Kick {
                    channel, target, ..
                } => self.member(channel, *target),
                ServiceAct::Mode { channel, .. }
                | ServiceAct::OpMode { channel, .. }
                // An older timestamp becomes the channel's without a wipe: only the channel's modes and status.
                | ServiceAct::ModeTs { channel, .. }
                | ServiceAct::OpModeTs { channel, .. }
                | ServiceAct::ClearMode { channel, .. }
                | ServiceAct::Topic { channel, .. } => self.channel(channel),
                // A join, the channel's modes and (an older TS) every member's status.
                ServiceAct::BurstJoin { channel, .. } => self.channel(channel),
                ServiceAct::Gline { .. } => self.gline(),
                ServiceAct::Jupe { .. } => self.all = true,
                ServiceAct::Invite { .. } | ServiceAct::Sline { .. } => {}
            },
        }
    }

    /// Whether `event` lies inside the footprint.
    pub(crate) fn admits(&self, event: &NetEvent) -> bool {
        if self.all {
            return true;
        }
        let member = |channel: &str, session: &SessionId| {
            self.members.contains(&(casefold(channel), *session))
        };
        let channel = |channel: &str| self.channels.contains(&casefold(channel));
        match event {
            NetEvent::NetConfigChanged { .. }
            | NetEvent::ServerSplit { .. }
            | NetEvent::ServerLinked { .. } => self.config,
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                self.admits_departure(session)
            }
            NetEvent::UserConnected { session, .. }
            | NetEvent::NickChange { session, .. }
            | NetEvent::AccountChange { session, .. }
            | NetEvent::UserModeChange { session, .. }
            | NetEvent::OperChange { session, .. }
            | NetEvent::HydraChange { session } => self.sessions.contains(session),
            NetEvent::Join {
                channel: ch,
                session,
                ..
            }
            | NetEvent::Part {
                channel: ch,
                session,
                ..
            }
            | NetEvent::Kick {
                channel: ch,
                target: session,
                ..
            } => member(ch, session),
            NetEvent::MemberStatus {
                channel: ch,
                session,
                ..
            } => member(ch, session) || channel(ch),
            NetEvent::ChannelModeChange { channel: ch, .. }
            | NetEvent::BanAdded { channel: ch, .. }
            | NetEvent::BanRemoved { channel: ch, .. }
            | NetEvent::TopicChange { channel: ch, .. } => channel(ch),
            NetEvent::ChannelCreated { channel: ch }
            | NetEvent::ChannelDestroyed { channel: ch } => {
                let key = casefold(ch);
                self.channels.contains(&key) || self.members.iter().any(|(c, _)| *c == key)
            }
            NetEvent::GlineAdded { .. }
            | NetEvent::GlineChanged { .. }
            | NetEvent::GlineRemoved { .. } => self.glines,
            // Jupe payloads are network-wide, so jupe events are admitted only through `all`.
            NetEvent::JupeAdded { .. }
            | NetEvent::JupeChanged { .. }
            | NetEvent::JupeRemoved { .. } => false,
            // Signals and module-to-module events are never derived from state. Listed one by one so that a new
            // variant has to be classified here.
            NetEvent::Ready
            | NetEvent::Resync
            | NetEvent::LinkLost { .. }
            | NetEvent::Message(_)
            | NetEvent::RegCheck { .. }
            | NetEvent::RegCheckDone { .. }
            | NetEvent::ActionOutcome { .. }
            | NetEvent::PacedDone { .. }
            | NetEvent::TempDone { .. }
            | NetEvent::PoolUser(_)
            | NetEvent::DbNotify { .. }
            | NetEvent::Timer { .. }
            | NetEvent::LogRecord { .. }
            | NetEvent::Custom { .. }
            | NetEvent::Shutdown { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustworld_mesh::testkit::sid;

    #[test]
    fn empty_footprint_admits_nothing_and_all_admits_everything() {
        let quit = NetEvent::UserQuit {
            session: sid(1),
            nick: "a".into(),
            reason: "Quit".into(),
            hinted: true,
        };
        let mut fp = Footprint::default();
        assert!(!fp.admits(&quit));
        fp.all = true;
        assert!(fp.admits(&quit));
    }

    /// Rules 2's payloads: a fingerprint admits its user, a timestamped service mode its channel.
    #[test]
    fn rules_2_payloads_widen_the_footprint() {
        let mut fp = Footprint::default();
        fp.add(&Payload::UserTlsFingerprint {
            session: sid(1),
            fingerprint: Some("0f".repeat(32)),
        });
        assert_eq!(fp.sessions, BTreeSet::from([sid(1)]));
        for act in [
            ServiceAct::ModeTs {
                channel: "#A".into(),
                changes: Vec::new(),
                ts: 1,
            },
            ServiceAct::OpModeTs {
                channel: "#B".into(),
                changes: Vec::new(),
                ts: 1,
            },
        ] {
            fp.add(&Payload::ServiceAct { act, by: None });
        }
        assert_eq!(fp.channels, BTreeSet::from(["#a".into(), "#b".into()]));
        assert!(!fp.all);
    }

    #[test]
    fn channel_keys_are_casefolded() {
        let mut fp = Footprint::default();
        fp.member("#A[", sid(1));
        assert!(fp.admits(&NetEvent::Join {
            channel: "#a{".into(),
            session: sid(1),
            kind: crate::event::JoinKind::Live,
        }));
        assert!(fp.admits(&NetEvent::ChannelCreated {
            channel: "#A{".into(),
        }));
        assert!(!fp.admits(&NetEvent::Join {
            channel: "#a{".into(),
            session: sid(2),
            kind: crate::event::JoinKind::Live,
        }));
        assert!(!fp.admits(&NetEvent::BanAdded {
            channel: "#a{".into(),
            mask: "*!*@*".into(),
        }));
    }
}
