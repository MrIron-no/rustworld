//! Oper channels are for IRC operators only, as in GNUWorld.
//!
//! The oper channels are the pseudo-user's `channels`, `msgchan` and `limitschan`: they carry the module's log and
//! the connection-limit reports, which name users, addresses and operators' commands. So:
//!
//! - once the pseudo-user is in an oper channel, the channel is made secret and closed to outside messages (`+ns`,
//!   any other mode kept), from the member itself;
//! - a user who joins an oper channel and is not an IRC operator is kicked from the member with GNUWorld's reason
//!   ([`KICK_REASON`]);
//! - when the pseudo-user lands in an oper channel, and on `Ready` and `Resync` (joins may have been missed), every
//!   member who is not an IRC operator is kicked the same way.
//!
//! Network services (`+k`) and the users of this RustWorld member (its modules' pseudo-users, which are no IRC
//! operators and may carry no `+k`) are never kicked, except the member's pool users (a module's clones), which are
//! kicked like anyone who is no IRC operator, `+k` or not. A user of this member is told by its server, so the member must
//! be found among the servers of the network config; while it is not (no config yet, or a config that does not name
//! this member), nobody is kicked and a warning is logged, rather than risk kicking another module's pseudo-user.
//!
//! Clearing a channel kicks its members in paced batches ([`KICK_BURST`] every [`KICK_INTERVAL`]); a user joining is
//! kicked at once.

use std::collections::BTreeSet;
use std::time::Duration;

use rustworld_core::Ctx;
use rustworld_mesh::{Action, ServerId, SessionId, Source, State};
use rustworld_util::irc::casefold;
use tracing::Level;

use crate::config::Config;

/// The reason a user who is not an IRC operator is kicked from an oper channel with (GNUWorld's).
pub const KICK_REASON: &str = "This is now an IRC Operator only channel";

/// How many members a clearing of an oper channel kicks per [`KICK_INTERVAL`].
pub const KICK_BURST: u32 = 5;

/// The pause between two bursts of kicks clearing an oper channel.
pub const KICK_INTERVAL: Duration = Duration::from_secs(1);

/// The casefolded names of the oper channels of `config`: `channels`, `msgchan` and `limitschan` when set.
pub fn oper_channels(config: &Config) -> BTreeSet<String> {
    config
        .channels
        .iter()
        .chain([&config.msgchan, &config.limitschan])
        .filter(|c| !c.is_empty())
        .map(|c| casefold(c))
        .collect()
}

/// The server id of this member in `ctx`'s view of the network, if the network config names it.
pub(crate) fn own_server(ctx: &Ctx) -> Option<ServerId> {
    ctx.net()
        .servers()
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(ctx.member_name()))
        .map(|s| s.id)
}

/// What the oper-channel guard keeps between events.
#[derive(Debug, Default)]
pub struct OperChannels {
    /// The warning that this member is not in the network config was logged, and the member has not been found since.
    unknown_member_warned: bool,
}

/// Whether `session` of `net` may stay in an oper channel: an IRC operator, a network service (`+k`), the pseudo-user
/// or another user of this member's server `own`. A pool user of this member (a clone) is no module's pseudo-user:
/// only an IRC operator among them may stay, whatever its user modes. A user the state does not know is left alone.
fn may_stay(ctx: &Ctx, net: &State, own: ServerId, session: SessionId) -> bool {
    if ctx.my_pseudo() == Some(session) {
        return true;
    }
    let Some(user) = net.users.get(&session) else {
        return true;
    };
    if ctx.is_pool_user(session) {
        return user.oper.is_some();
    }
    user.oper.is_some() || user.umodes.chserv || user.owner.server == own
}

/// The server-sourced kick of `session` from `channel`.
fn kick_action(channel: &str, session: SessionId) -> Action {
    Action::Kick {
        source: Source::Server,
        channel: channel.to_owned(),
        target: session,
        reason: KICK_REASON.to_owned(),
    }
}

/// Kicks `session` from `channel`, server-sourced; a failure to submit is logged.
fn kick(ctx: &Ctx, net: &State, channel: &str, session: SessionId) {
    if let Err(e) = ctx.submit(kick_action(channel, session)) {
        let nick = net.users.get(&session).map_or("?", |u| u.nick.as_str());
        let text = format!("kicking {nick} from oper channel {channel} failed: {e}");
        ctx.log_event(Level::WARN, None, &text);
    }
}

impl OperChannels {
    /// This member's server, or `None` with a warning (once, until the member is found again) that oper channels are
    /// not cleared (see the module documentation).
    fn own_server_or_warn(&mut self, ctx: &Ctx) -> Option<ServerId> {
        let own = own_server(ctx);
        match own {
            Some(_) => self.unknown_member_warned = false,
            None if !std::mem::replace(&mut self.unknown_member_warned, true) => {
                let text = format!(
                    "not clearing the oper channels of non-operators: this member ({}) is not in the network config, \
                     so its own pseudo-users cannot be told apart",
                    ctx.member_name()
                );
                ctx.log_event(Level::WARN, None, &text);
            }
            None => {}
        }
        own
    }

    /// `session` joined `channel` (in `net`): when it is an oper channel, the pseudo-user landing secures it
    /// (`secure`) and anyone else who may not stay is kicked. Returns whether `session` was kicked.
    pub fn on_join(
        &mut self,
        ctx: &Ctx,
        net: &State,
        config: &Config,
        channel: &str,
        session: SessionId,
    ) -> bool {
        if !oper_channels(config).contains(&casefold(channel)) {
            return false;
        }
        if ctx.my_pseudo() == Some(session) {
            self.secure(ctx, net, channel);
            return false;
        }
        let Some(own) = self.own_server_or_warn(ctx) else {
            return false;
        };
        if may_stay(ctx, net, own, session) {
            return false;
        }
        kick(ctx, net, channel, session);
        true
    }

    /// Secures every oper channel the pseudo-user is in (on `Ready` and `Resync`).
    pub fn secure_all(&mut self, ctx: &Ctx, net: &State, config: &Config) {
        for channel in oper_channels(config) {
            self.secure(ctx, net, &channel);
        }
    }

    /// If the pseudo-user is in `channel` (in `net`): sets `+n` and `+s` when missing and kicks every member who may not
    /// stay.
    fn secure(&mut self, ctx: &Ctx, net: &State, channel: &str) {
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        let Some(chan) = net.channels.get(&casefold(channel)) else {
            return;
        };
        if !chan.members.contains_key(&me) {
            return;
        }
        let mut modes = String::new();
        if !chan.modes.no_external {
            modes.push('n');
        }
        if !chan.modes.secret {
            modes.push('s');
        }
        if !modes.is_empty() {
            let action = Action::Mode {
                source: Source::Server,
                channel: chan.name.clone(),
                modes: format!("+{modes}"),
                args: Vec::new(),
            };
            if let Err(e) = ctx.submit(action) {
                let text = format!("setting +{modes} on oper channel {} failed: {e}", chan.name);
                ctx.log_event(Level::WARN, None, &text);
            }
        }
        let Some(own) = self.own_server_or_warn(ctx) else {
            return;
        };
        let kicks: Vec<Action> = chan
            .members
            .keys()
            .filter(|s| !may_stay(ctx, net, own, **s))
            .map(|s| kick_action(&chan.name, *s))
            .collect();
        if kicks.is_empty() {
            return;
        }
        if let Err(e) = ctx.submit_paced(kicks, KICK_BURST, KICK_INTERVAL) {
            let text = format!(
                "clearing oper channel {} of non-operators failed: {e}",
                chan.name
            );
            ctx.log_event(Level::WARN, None, &text);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use rustworld_core::Scope;
    use rustworld_core::ctx::HostLog;
    use rustworld_mesh::Outcome;
    use rustworld_mesh::testkit::{StateBuilder, sid};

    use super::*;

    const ME: SessionId = SessionId(99);

    fn config() -> Config {
        Config::parse(
            &toml::from_str(
                r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#Opers", "#log", "#limits"]
msgchan = "#log"
limitschan = "#limits"
"##,
            )
            .unwrap(),
        )
        .unwrap()
    }

    /// A network config naming this member (`test.member`) as server 3.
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
id = 3
name = "test.member"
role = "service"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"
"#;

    /// Session 1 `oper` (an IRC operator), 2 `joe` (not), 3 `X` (a `+k` service), 4 `Other` (another module's
    /// pseudo-user, set on this member by [`build`]), the pseudo-user [`ME`]; with the network config.
    fn builder() -> StateBuilder {
        StateBuilder::new()
            .user(1, "oper", "o", "o.example", "10.0.0.1")
            .oper(1, "opers")
            .user(2, "joe", "j", "j.example", "10.0.0.2")
            .user(3, "X", "cservice", "undernet.org", "10.0.0.3")
            .umodes(3, "+k")
            .user(4, "Other", "other", "rustworld.example", "")
            .user(99, "uworld", "uworld", "uworld.example.net", "")
            .netconfig(toml::from_str(NETWORK).unwrap())
    }

    /// The state of `b`, `Other` a user of this member.
    fn build(b: StateBuilder) -> State {
        let mut state = b.build();
        state.users.get_mut(&sid(4)).unwrap().owner.server = ServerId(3);
        state
    }

    /// Every action, those of paced batches included.
    async fn all(log: &HostLog) -> Vec<Action> {
        let (mut actions, paced) = log.take().await;
        for batch in paced {
            assert_eq!(
                (batch.per_interval, batch.interval),
                (KICK_BURST, KICK_INTERVAL)
            );
            actions.extend(batch.actions);
        }
        actions
    }

    fn ctx(net: &State) -> (Ctx, HostLog) {
        Ctx::new_for_test_answering(
            "ccontrol",
            BTreeSet::from([Scope::ChannelKick, Scope::ChannelMode]),
            Some(ME),
            Arc::new(net.clone()),
            |_: &Action| Outcome::Confirmed,
        )
    }

    fn kicked(actions: &[Action]) -> Vec<(String, SessionId)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Kick {
                    source: Source::Server,
                    channel,
                    target,
                    reason,
                } => {
                    assert_eq!(reason, KICK_REASON);
                    Some((channel.clone(), *target))
                }
                _ => None,
            })
            .collect()
    }

    fn modes(actions: &[Action]) -> Vec<(String, String)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Mode {
                    source: Source::Server,
                    channel,
                    modes,
                    args,
                } => {
                    assert!(args.is_empty());
                    Some((channel.clone(), modes.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_oper_channels_are_the_channels_the_log_and_the_limits_channel() {
        assert_eq!(
            oper_channels(&config()),
            BTreeSet::from(["#opers".to_owned(), "#log".to_owned(), "#limits".to_owned()])
        );
    }

    #[tokio::test]
    async fn only_irc_operators_services_and_the_pseudo_user_may_join() {
        let net = builder()
            .member("#Opers", 99, true, false)
            .member("#Opers", 1, false, false)
            .member("#Opers", 2, false, false)
            .member("#Opers", 3, false, false)
            .member("#Opers", 4, false, false)
            .member("#elsewhere", 2, false, false);
        let net = build(net);
        let (ctx, log) = ctx(&net);
        for session in [1, 2, 3, 4] {
            OperChannels::default().on_join(&ctx, &net, &config(), "#OPERS", sid(session));
        }
        OperChannels::default().on_join(&ctx, &net, &config(), "#elsewhere", sid(2));
        // The limits channel is an oper channel even though the pseudo-user does not sit in it.
        OperChannels::default().on_join(&ctx, &net, &config(), "#limits", sid(2));
        let (actions, paced) = log.take().await;
        assert!(paced.is_empty(), "a joining user is kicked at once");
        assert_eq!(
            kicked(&actions),
            [
                ("#OPERS".to_owned(), sid(2)),
                ("#limits".to_owned(), sid(2))
            ]
        );
        assert!(modes(&actions).is_empty());
    }

    #[tokio::test]
    async fn the_pseudo_user_landing_secures_the_channel_and_clears_it_of_non_operators() {
        let net = builder()
            .member("#Opers", 1, true, false)
            .member("#Opers", 2, false, false)
            .member("#Opers", 3, false, false)
            .member("#Opers", 4, false, false)
            .member("#Opers", 99, false, false);
        let net = build(net);
        let (ctx, log) = ctx(&net);
        OperChannels::default().on_join(&ctx, &net, &config(), "#Opers", ME);
        let actions = all(&log).await;
        assert_eq!(modes(&actions), [("#Opers".to_owned(), "+ns".to_owned())]);
        assert_eq!(kicked(&actions), [("#Opers".to_owned(), sid(2))]);
    }

    #[tokio::test]
    async fn ready_secures_every_oper_channel_the_pseudo_user_is_in_keeping_set_modes() {
        let net = builder()
            .member("#Opers", 99, true, false)
            .member("#Opers", 2, false, false)
            .member("#log", 99, true, false)
            .member("#log", 1, false, false)
            .member("#limits", 2, false, false);
        let mut net = build(net);
        let log_chan = net.channels.get_mut("#log").unwrap();
        log_chan.modes.secret = true;
        log_chan.modes.no_external = true;
        net.channels.get_mut("#opers").unwrap().modes.secret = true;
        let (ctx, log) = ctx(&net);
        OperChannels::default().secure_all(&ctx, &net, &config());
        let actions = all(&log).await;
        // #opers lacks only +n; #log has both; #limits is not secured: the pseudo-user is not in it.
        assert_eq!(modes(&actions), [("#Opers".to_owned(), "+n".to_owned())]);
        assert_eq!(kicked(&actions), [("#Opers".to_owned(), sid(2))]);
    }

    #[tokio::test]
    async fn nothing_is_secured_before_the_pseudo_user_is_on_the_network() {
        let net = builder()
            .member("#Opers", 2, false, false)
            .member("#Opers", 99, false, false);
        let net = build(net);
        let (ctx, log) = Ctx::new_for_test_answering(
            "ccontrol",
            BTreeSet::from([Scope::ChannelKick, Scope::ChannelMode]),
            None,
            Arc::new(net.clone()),
            |_: &Action| Outcome::Confirmed,
        );
        OperChannels::default().secure_all(&ctx, &net, &config());
        assert!(all(&log).await.is_empty());
    }

    /// A pool user of this member (a clone, even one with `+k`) is no module's pseudo-user: it is kicked like any
    /// other user who is no IRC operator.
    #[tokio::test]
    async fn pool_users_of_this_member_are_kicked() {
        let mut net = build(
            builder()
                .user(5, "clone", "clone", "clone.example", "")
                .umodes(5, "+k")
                .member("#Opers", 99, true, false)
                .member("#Opers", 4, false, false)
                .member("#Opers", 5, false, false),
        );
        net.users.get_mut(&sid(5)).unwrap().owner.server = ServerId(3);
        let (ctx, log) = Ctx::new_for_test_answering_with(
            "ccontrol",
            BTreeSet::from([Scope::ChannelKick, Scope::ChannelMode]),
            Some(ME),
            Arc::new(net.clone()),
            |_: &Action| Outcome::Confirmed,
            |parts| parts.pool.land_for_test("cloner", sid(5)),
        );
        let mut guard = OperChannels::default();
        assert!(guard.on_join(&ctx, &net, &config(), "#Opers", sid(5)));
        assert!(!guard.on_join(&ctx, &net, &config(), "#Opers", sid(4)));
        assert_eq!(kicked(&all(&log).await), [("#Opers".to_owned(), sid(5))]);
    }

    /// Without this member in the network config its own pseudo-users cannot be told apart: nobody is kicked, and a
    /// warning says why. The modes are still set.
    #[tokio::test]
    async fn nobody_is_kicked_while_this_member_is_unknown() {
        let mut net = build(
            builder()
                .member("#Opers", 99, true, false)
                .member("#Opers", 2, false, false),
        );
        net.network = None;
        let (ctx, log) = ctx(&net);
        let mut guard = OperChannels::default();
        guard.on_join(&ctx, &net, &config(), "#Opers", sid(2));
        // Warned once: the flag holds until the member is found again.
        assert!(guard.unknown_member_warned);
        guard.secure_all(&ctx, &net, &config());
        assert!(guard.unknown_member_warned);
        let known = build(builder());
        let (known_ctx, _) = super::tests::ctx(&known);
        assert!(guard.own_server_or_warn(&known_ctx).is_some());
        assert!(!guard.unknown_member_warned);
        let actions = all(&log).await;
        assert!(kicked(&actions).is_empty(), "{actions:?}");
        assert_eq!(modes(&actions), [("#Opers".to_owned(), "+ns".to_owned())]);
    }
}
