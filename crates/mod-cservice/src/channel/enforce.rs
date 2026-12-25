//! GNUWorld's channel enforcement helpers: `deVoiceAllOnChan` (cservice.cc 4516-4549), `deopAllOnChan` (4556-4593),
//! `deopAllUnAuthedOnChan` (4618-4668), `deopSuspendedOnChan` (4670-4705), `doAutoTopic` (5406-5421) and
//! `doTheRightThing` (4739-4793).
//!
//! The four deop and devoice helpers do nothing unless the channel is registered, X is in it (`in_chan`) and X is
//! opped on it. NOVOICE is never read (T2): `doTheRightThing` never devoices.

use rustworld_core::Ctx;
use rustworld_mesh::{Action, SessionId, Source, State};
use tracing::Level;

use super::modes::{Filtered, change_modes};
use super::{LEVEL_OP, net_channel, split_modes};
use crate::Cservice;
use crate::cache::records::channel_flags;

/// The `variables` row that makes `doTheRightThing` check the bans of a channel's members (cservice.cc 4778).
pub const BAN_CHECK_ON_BURST: &str = "BAN_CHECK_ON_BURST";

impl Cservice {
    /// The guard of the deop and devoice helpers on network channel `name`: the registered channel's id (looked up as
    /// `getChannelRecord`, so it is marked used) when X is in it and opped there.
    fn opped_in(&mut self, ctx: &Ctx, net: &State, name: &str, now_db: i64) -> Option<i32> {
        let chan = net_channel(net, name)?;
        let id = self.touch_channel(name, now_db)?;
        if !self.cache.channel(id)?.rt.in_chan {
            return None;
        }
        let me = ctx.my_pseudo()?;
        chan.members.get(&me).filter(|m| m.op).map(|_| id)
    }

    /// The members of network channel `name` with `pick`, in session order.
    fn members_where(
        net: &State,
        name: &str,
        pick: impl Fn(SessionId, bool, bool) -> bool,
    ) -> Vec<SessionId> {
        net_channel(net, name).map_or_else(Vec::new, |c| {
            c.members
                .iter()
                .filter(|(s, m)| pick(**s, m.op, m.voice))
                .map(|(s, _)| *s)
                .collect()
        })
    }

    /// Whether `session` is a channel service (`+k`).
    fn is_service(net: &State, session: SessionId) -> bool {
        net.users.get(&session).is_some_and(|u| u.umodes.chserv)
    }

    /// `deVoiceAllOnChan(theChan)` (cservice.cc 4516-4549): every voiced member devoiced, `+k` ones too.
    pub fn devoice_all_on_chan(&mut self, ctx: &Ctx, net: &State, name: &str, now_db: i64) {
        if self.opped_in(ctx, net, name, now_db).is_none() {
            return;
        }
        let list = Self::members_where(net, name, |_, _, voice| voice);
        self.change_members(ctx, net, name, 'v', false, &list);
    }

    /// `deopAllOnChan(theChan)` (cservice.cc 4556-4593): every opped member deopped but channel services (`+k`).
    pub fn deop_all_on_chan(&mut self, ctx: &Ctx, net: &State, name: &str, now_db: i64) {
        if self.opped_in(ctx, net, name, now_db).is_none() {
            return;
        }
        let list = Self::all_ops(net, name);
        self.change_members(ctx, net, name, 'o', false, &list);
    }

    /// The members `deopAllOnChan` deops on network channel `name`: every op but channel services.
    pub(crate) fn all_ops(net: &State, name: &str) -> Vec<SessionId> {
        Self::members_where(net, name, |s, op, _| op && !Self::is_service(net, s))
    }

    /// `deopAllUnAuthedOnChan(theChan)` (cservice.cc 4618-4668): every opped member who is not logged in, or whose
    /// effective access is under 100 (`level::op`), deopped but channel services (`+k`).
    pub fn deop_all_unauthed_on_chan(&mut self, ctx: &Ctx, net: &State, name: &str, now_db: i64) {
        let Some(id) = self.opped_in(ctx, net, name, now_db) else {
            return;
        };
        let list = self.unauthed_ops(ctx, net, name, id, now_db);
        self.change_members(ctx, net, name, 'o', false, &list);
    }

    /// The members `deopAllUnAuthedOnChan` deops on network channel `name` of registered channel `id`: every op not
    /// logged in or with an effective access under 100, but channel services.
    pub(crate) fn unauthed_ops(
        &mut self,
        ctx: &Ctx,
        net: &State,
        name: &str,
        id: i32,
        now_db: i64,
    ) -> Vec<SessionId> {
        let mut list = Vec::new();
        for s in Self::members_where(net, name, |_, op, _| op) {
            let low = match self.cache.bound_user(s) {
                None => true,
                Some(user_id) => {
                    self.effective_access_level(ctx, user_id, id, false, now_db) < LEVEL_OP
                }
            };
            if low && !Self::is_service(net, s) {
                list.push(s);
            }
        }
        list
    }

    /// `deopSuspendedOnChan(theChan, theUser)` (cservice.cc 4670-4705): every session of user `user_id` opped on the
    /// channel deopped but channel services (`+k`), in binding order.
    pub fn deop_suspended_on_chan(
        &mut self,
        ctx: &Ctx,
        net: &State,
        name: &str,
        user_id: i32,
        now_db: i64,
    ) {
        if self.opped_in(ctx, net, name, now_db).is_none() {
            return;
        }
        let Some(chan) = net_channel(net, name) else {
            return;
        };
        let sessions = self
            .cache
            .user(user_id)
            .map(|u| u.rt.sessions.clone())
            .unwrap_or_default();
        let list: Vec<SessionId> = sessions
            .into_iter()
            .filter(|s| chan.members.get(s).is_some_and(|m| m.op) && !Self::is_service(net, *s))
            .collect();
        self.change_members(ctx, net, name, 'o', false, &list);
    }

    /// `doAutoTopic(theChan)` (cservice.cc 5406-5421) on registered channel `channel_id`: with AUTOTOPIC, the
    /// description, and ` ( <url> )` when the url is set, as X's topic when the channel exists on the network; the
    /// last topic time set to `now_db` whether or not it does.
    pub fn do_auto_topic(&mut self, ctx: &Ctx, net: &State, channel_id: i32, now_db: i64) {
        let Some(c) = self.cache.channel_mut(channel_id) else {
            return;
        };
        if !c.record.has(channel_flags::F_AUTOTOPIC) {
            return;
        }
        let mut text = c.record.description.clone();
        if !c.record.url.is_empty() {
            text.push_str(&format!(" ( {} )", c.record.url));
        }
        c.rt.last_topic = now_db;
        let name = c.record.name.clone();
        if let (Some(chan), Some(me)) = (net_channel(net, &name), ctx.my_pseudo()) {
            self.act(
                ctx,
                Action::Topic {
                    source: Source::PseudoAct(me),
                    channel: chan.name.clone(),
                    text,
                },
            );
        }
    }

    /// `doTheRightThing(tmpChan)` (cservice.cc 4739-4793) on network channel `name`, which must exist and be a
    /// registered channel X is in and on. In GNUWorld's order:
    ///
    /// 1. X not opped: the server sets `+R` (T13: without the TS until G2) and ops X, X sets the channel's modes
    ///    (`channel_mode` with its arguments, unstripped, through `changeModes`' filter: [`super::modes`]) when there
    ///    are any and the filter leaves some, and "Performed reop for channel %s" is
    ///    logged at INFO;
    /// 2. the auto-topic ([`Cservice::do_auto_topic`]);
    /// 3. the members' bans when `BAN_CHECK_ON_BURST` is 1 (inert until phase 8, T3);
    /// 4. NOOP or SUSPEND: every op deopped ([`Cservice::deop_all_on_chan`]);
    /// 5. STRICTOP: the ops without access deopped ([`Cservice::deop_all_unauthed_on_chan`]).
    ///
    /// Steps 4 and 5 read X's op from the snapshot: after a reop they run when X's op comes back as a member status,
    /// which runs this again.
    pub fn do_the_right_thing(&mut self, ctx: &Ctx, net: &State, name: &str, now_db: i64) {
        let Some(chan) = net_channel(net, name) else {
            return;
        };
        let Some(id) = self.touch_channel(name, now_db) else {
            return;
        };
        let Some(record) = self
            .cache
            .channel(id)
            .filter(|c| c.rt.in_chan)
            .map(|c| c.record.clone())
        else {
            return;
        };
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        let Some(mine) = chan.members.get(&me) else {
            return;
        };
        if !mine.op {
            for action in Self::reop(ctx, net, &chan.name, me, &record.channel_mode) {
                self.act(ctx, action);
            }
        }
        self.do_auto_topic(ctx, net, id, now_db);
        if self.texts().variable_int(BAN_CHECK_ON_BURST) == 1 {
            self.do_all_bans_on_chan(ctx, net, name);
        }
        if record.has(channel_flags::F_NOOP) || record.has(channel_flags::F_SUSPEND) {
            self.deop_all_on_chan(ctx, net, name, now_db);
        }
        if record.has(channel_flags::F_STRICTOP) {
            self.deop_all_unauthed_on_chan(ctx, net, name, now_db);
        }
    }

    /// `doTheRightThing`'s reop of X (`me`) on network channel `channel` (its step 1): the server's `+R` and `+o`,
    /// X's `channel_mode` when it is set and `changeModes`' filter leaves some of it ([`super::modes`]), and "Performed
    /// reop for channel %s" logged at INFO. The acts are returned.
    pub(crate) fn reop(
        ctx: &Ctx,
        net: &State,
        channel: &str,
        me: SessionId,
        channel_mode: &str,
    ) -> Vec<Action> {
        let nick = net
            .users
            .get(&me)
            .map(|u| u.nick.clone())
            .unwrap_or_default();
        let mut acts = vec![
            Action::Mode {
                source: Source::Server,
                channel: channel.to_owned(),
                modes: "+R".to_owned(),
                args: Vec::new(),
            },
            Action::Mode {
                source: Source::Server,
                channel: channel.to_owned(),
                modes: "+o".to_owned(),
                args: vec![nick],
            },
        ];
        // T23: through `changeModes`' filter (`xServer::Mode`), against the network as the snapshot has it.
        let filtered = net_channel(net, channel).map(|c| {
            let (modes, args) = split_modes(channel_mode);
            change_modes(net, c, &modes, &args)
        });
        if let (false, Some(Filtered::Send { modes, args })) = (channel_mode.is_empty(), filtered) {
            acts.push(Action::Mode {
                source: Source::PseudoAct(me),
                channel: channel.to_owned(),
                modes,
                args,
            });
        }
        ctx.log_event(
            Level::INFO,
            None,
            &format!("Performed reop for channel {channel}"),
        );
        acts
    }
}
