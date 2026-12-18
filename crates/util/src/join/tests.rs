use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::hlc::Stamp;
use ircu3_core::ids::{Generation, Incarnation, OriginId, ServerId, SessionId};
use ircu3_core::state::{
    AccountMeta, Channel, ChannelModes, ListEntry, Membership, User, UserModes,
};

use super::{JoinRefusal, join_allowed};

const HIDDEN: Option<&str> = Some("users.example.net");

fn user() -> User {
    User {
        nick: "Clone1".into(),
        ident: "clone".into(),
        host: "clones.example.org".into(),
        owner: OriginId {
            server: ServerId(1),
            incarnation: Incarnation(1),
        },
        generation: Generation(0),
        realname: String::new(),
        account: None,
        away: None,
        channels: BTreeSet::new(),
        invisible: false,
        nick_ts: Stamp::ZERO,
        hydra: None,
        ip: String::new(),
        umodes: UserModes::default(),
        oper: None,
        silence: Vec::new(),
        resume: None,
        bot: false,
        account_meta: AccountMeta::default(),
        connected_ms: 0,
    }
}

fn channel() -> Channel {
    Channel {
        name: "#Chan".into(),
        created: Stamp::ZERO,
        members: BTreeMap::new(),
        modes: ChannelModes::default(),
        topic: None,
        bans: BTreeMap::new(),
        excepts: BTreeMap::new(),
        invites: BTreeSet::new(),
    }
}

fn with_members(mut chan: Channel, n: u128) -> Channel {
    for i in 0..n {
        chan.members.insert(SessionId(i), Membership::default());
    }
    chan
}

fn with_ban(mut chan: Channel, mask: &str) -> Channel {
    chan.bans.insert(
        crate::irc::casefold(mask),
        ListEntry {
            mask: mask.into(),
            set_by: "op".into(),
            set_at: Stamp::ZERO,
        },
    );
    chan
}

#[test]
fn open_channel_allows() {
    assert_eq!(
        join_allowed(&with_members(channel(), 3), &user(), HIDDEN),
        Ok(())
    );
}

#[test]
fn member_refused() {
    let mut u = user();
    u.channels.insert("#chan".into());
    assert_eq!(
        join_allowed(&channel(), &u, HIDDEN),
        Err(JoinRefusal::AlreadyMember)
    );
}

#[test]
fn membership_checked_first() {
    let mut u = user();
    u.channels.insert("#chan".into());
    let mut chan = channel();
    chan.modes.invite_only = true;
    assert_eq!(
        join_allowed(&chan, &u, HIDDEN),
        Err(JoinRefusal::AlreadyMember)
    );
}

#[test]
fn invite_only_refused() {
    let mut chan = channel();
    chan.modes.invite_only = true;
    assert_eq!(
        join_allowed(&chan, &user(), HIDDEN),
        Err(JoinRefusal::InviteOnly)
    );
}

#[test]
fn key_refused() {
    let mut chan = channel();
    chan.modes.key = Some("secret".into());
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Err(JoinRefusal::Key));
}

#[test]
fn limit_reached_refused() {
    let mut chan = with_members(channel(), 5);
    chan.modes.limit = Some(5);
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Err(JoinRefusal::Full));
}

#[test]
fn limit_with_room_allows() {
    let mut chan = with_members(channel(), 4);
    chan.modes.limit = Some(5);
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Ok(()));
}

#[test]
fn zero_limit_refused() {
    let mut chan = channel();
    chan.modes.limit = Some(0);
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Err(JoinRefusal::Full));
}

#[test]
fn key_checked_before_limit() {
    let mut chan = with_members(channel(), 5);
    chan.modes.key = Some("secret".into());
    chan.modes.limit = Some(5);
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Err(JoinRefusal::Key));
}

#[test]
fn registered_only_refuses_without_account() {
    let mut chan = channel();
    chan.modes.reg_only = true;
    assert_eq!(
        join_allowed(&chan, &user(), HIDDEN),
        Err(JoinRefusal::RegisteredOnly)
    );
    let mut u = user();
    u.account = Some("acct".into());
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Ok(()));
}

#[test]
fn tls_only_refuses_without_tls() {
    let mut chan = channel();
    chan.modes.tls_only = true;
    assert_eq!(
        join_allowed(&chan, &user(), HIDDEN),
        Err(JoinRefusal::TlsOnly)
    );
    let mut u = user();
    u.umodes.tls = true;
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Ok(()));
}

#[test]
fn ban_on_host_refused() {
    let chan = with_ban(channel(), "*!*@*.example.org");
    assert_eq!(
        join_allowed(&chan, &user(), HIDDEN),
        Err(JoinRefusal::Banned)
    );
}

#[test]
fn ban_on_ip_refused() {
    let chan = with_ban(channel(), "*!*@192.0.2.*");
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Ok(()));
    let mut u = user();
    u.ip = "192.0.2.7".into();
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
}

#[test]
fn ipv6_ban_refused() {
    let mut u = user();
    u.ip = "2001:db8:0:0:0:0:0:7".into();
    let chan = with_ban(channel(), "*!*@2001:db8::7");
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
    let chan = with_ban(channel(), "*!*@2001:db8::/32");
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
    let chan = with_ban(channel(), "*!*@2001:db9::/32");
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Ok(()));
}

#[test]
fn cidr_ban_refused() {
    let chan = with_ban(channel(), "*!*@192.0.2.0/24");
    let mut u = user();
    u.ip = "192.0.2.7".into();
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
    u.ip = "198.51.100.7".into();
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Ok(()));
}

#[test]
fn ban_with_other_ident_allows() {
    let chan = with_ban(channel(), "*!other@*");
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Ok(()));
    let chan = with_ban(channel(), "*!clone@*");
    assert_eq!(
        join_allowed(&chan, &user(), HIDDEN),
        Err(JoinRefusal::Banned)
    );
}

#[test]
fn ban_without_at_matches_nobody() {
    let chan = with_ban(channel(), "Clone1!*");
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Ok(()));
}

#[test]
fn hidden_host_ban_refuses_account_user_without_x() {
    let chan = with_ban(channel(), "*!*@acct.users.example.net");
    let mut u = user();
    u.account = Some("acct".into());
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
}

#[test]
fn hidden_host_ban_refuses_x_user() {
    let chan = with_ban(channel(), "*!*@acct.users.example.net");
    let mut u = user();
    u.account = Some("acct".into());
    u.umodes.hidden_host = true;
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
}

#[test]
fn real_host_ban_refuses_x_user() {
    let chan = with_ban(channel(), "*!*@clones.example.org");
    let mut u = user();
    u.account = Some("acct".into());
    u.umodes.hidden_host = true;
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
    assert_eq!(join_allowed(&chan, &u, None), Err(JoinRefusal::Banned));
}

#[test]
fn hidden_host_ban_skipped_without_account_or_suffix() {
    let chan = with_ban(channel(), "*!*@acct.users.example.net");
    assert_eq!(join_allowed(&chan, &user(), HIDDEN), Ok(()));
    let mut u = user();
    u.account = Some("acct".into());
    assert_eq!(join_allowed(&chan, &u, None), Ok(()));
}

#[test]
fn ban_match_is_casefolded() {
    let mut u = user();
    u.nick = "Cl[one]".into();
    let chan = with_ban(channel(), "cl{ONE}!*@*");
    assert_eq!(join_allowed(&chan, &u, HIDDEN), Err(JoinRefusal::Banned));
}

#[test]
fn display_texts() {
    let texts = [
        (JoinRefusal::AlreadyMember, "already on the channel"),
        (JoinRefusal::InviteOnly, "invite only"),
        (JoinRefusal::Key, "key set"),
        (JoinRefusal::Full, "channel full"),
        (JoinRefusal::RegisteredOnly, "registered users only"),
        (JoinRefusal::TlsOnly, "TLS users only"),
        (JoinRefusal::Banned, "banned"),
    ];
    for (refusal, text) in texts {
        assert_eq!(refusal.to_string(), text);
    }
}
