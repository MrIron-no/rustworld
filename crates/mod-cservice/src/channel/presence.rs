//! X's presence: `BurstChannels` (cservice.cc 414-481), X's own join (`OnJoin(chanName)`, 3105-3115), a client's
//! join (`handleChannelJoin`, 4804-5007), mode enforcement (`OnChannelModeO`, 4180-4330; `OnChannelModeV`, 4120-4177,
//! does nothing here, T2), the reop pass (`performReops`, 2489-2502, T10) and the idle part (`cacheExpireLevels`,
//! 2459-2477, T6).
//!
//! # The burst (T8)
//!
//! GNUWorld bursts its channels when it links. The port does when X appears: at the `UserConnected` of its own
//! pseudo-user (the core delivers it, from the introduce, once the user is in the state), or at a `Ready` whose
//! snapshot already holds it when this load has not burst yet (a hot upgrade). A pseudo-user that stays in the state
//! across a link loss keeps its channels, and nothing is joined again.
//!
//! X joins each AUTOJOIN channel with `BurstJoin` itself, opped, with the channel's TS and modes; `in_chan` and the
//! join count are set at once, as GNUWorld does, and `doTheRightThing` runs when X's join comes back; a channel held
//! already (a second link-up) is not counted again. A channel X is already on (after a hot upgrade) is not joined
//! again: `doTheRightThing` runs at once. A channel X is on that this load does not hold it in (not AUTOJOIN) is
//! parted, as a restart would leave X out of it (T18).
//!
//! # The sweep
//!
//! After a `Resync`, or a `Ready` once this load has burst, `doTheRightThing` runs on every channel X is in, so the
//! member status events a full inbox or a lost link dropped are made up for.
//!
//! # Member status (T11)
//!
//! GNUWorld gets one `OnChannelModeO` per mode line, the derive one `MemberStatus` per member: each is handled on its
//! own, as a mode of one target. X's own op in the update that brought its join is the burst's, which GNUWorld never
//! sees as a mode: it is skipped (the join already ran `doTheRightThing`).

use rustworld_core::{Ctx, StateSeq};
use rustworld_mesh::{Action, SessionId, Source, State};
use rustworld_util::irc::casefold;
use tracing::Level;

use super::{AutoMode, LEVEL_OP, auto_mode, net_channel, responses, split_modes, strip_modes};
use crate::Cservice;
use crate::access::ADMIN_CHANNEL;
use crate::cache::records::{channel_flags, user_flags};
use crate::store::texts::Arg;

/// `sqlChannel::EV_IDLE` (sqlChannel.cc 91).
pub const EV_IDLE: i32 = 11;

/// The idle part's reason (cservice.cc 2477).
pub const IDLE_PART_REASON: &str = "So long! (And thanks for all the fish)";

/// The ban level at or under which a ban keeps a user from being opped (cservice.cc 4262).
pub const BAN_NO_OP_LEVEL: i32 = 75;

/// A plain server `+R` on `channel` (T13: without the registration TS until G2).
fn plus_r(channel: &str) -> Action {
    Action::Mode {
        source: Source::Server,
        channel: channel.to_owned(),
        modes: "+R".to_owned(),
        args: Vec::new(),
    }
}

/// `tempModes` of `BurstChannels` (cservice.cc 443-452) from `channel_mode`: `+` when empty, `R` added unless there,
/// `l` and its argument stripped under FLOATLIM. GNUWorld appends the `R` after the arguments when there are any
/// (`"+k key"` becomes `"+k keyR"`, a key of `keyR`); the port adds it to the letters.
pub fn burst_modes(channel_mode: &str, floatlim: bool) -> String {
    let (mut letters, args) = split_modes(channel_mode);
    if letters.is_empty() {
        letters.push('+');
    }
    if !letters.contains('R') {
        letters.push('R');
    }
    let modes = std::iter::once(letters)
        .chain(args)
        .collect::<Vec<_>>()
        .join(" ");
    if floatlim {
        strip_modes(&modes, "l")
    } else {
        modes
    }
}

impl Cservice {
    /// The burst's trigger at a `UserConnected` of `session` (T8).
    pub(crate) fn burst_on_connect(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        now_db: i64,
    ) {
        if ctx.my_pseudo() == Some(session) {
            self.burst_channels(ctx, net, now_db);
        }
    }

    /// The burst's trigger at a `Ready` (T8): X already in the state, and this load not yet burst. Once it has burst,
    /// a `Ready` (a link up again) sweeps X's channels instead ([`Cservice::sweep_channels`]).
    pub(crate) fn burst_on_ready(&mut self, ctx: &Ctx, net: &State, now_db: i64) {
        if self.bursted {
            self.sweep_channels(ctx, net, now_db);
        } else if ctx
            .my_pseudo()
            .is_some_and(|me| net.users.contains_key(&me))
        {
            self.burst_channels(ctx, net, now_db);
        }
    }

    /// `BurstChannels` (cservice.cc 414-481): for each held channel but `*`, an older network channel's TS taken
    /// (in memory); an AUTOJOIN channel joined (see the module documentation), any other one that exists on the network
    /// set `+R` by the server; then "Channel join complete." at INFO.
    pub fn burst_channels(&mut self, ctx: &Ctx, net: &State, now_db: i64) {
        self.bursted = true;
        let me = ctx.my_pseudo();
        let ids: Vec<i32> = self
            .cache
            .channels()
            .filter(|c| c.record.name != ADMIN_CHANNEL && c.record.registered())
            .map(|c| c.record.id)
            .collect();
        for id in ids {
            let Some(c) = self.cache.channel_mut(id) else {
                continue;
            };
            let netchan = net_channel(net, &c.record.name);
            if let Some(n) = netchan {
                let created = i64::try_from(n.created.wall_ms / 1000).unwrap_or(i64::MAX);
                if created < c.record.channel_ts {
                    c.record.channel_ts = created;
                }
            }
            let name = c.record.name.clone();
            if !c.record.has(channel_flags::F_AUTOJOIN) {
                let in_chan = c.rt.in_chan;
                if let Some(n) = netchan {
                    self.act(ctx, plus_r(&n.name));
                    // T18: after a hot upgrade X may still be on a channel this load does not hold it in (one it
                    // joined by JOIN); a restart would not have joined it, so X leaves it.
                    if let Some(me) = me.filter(|me| !in_chan && n.members.contains_key(me)) {
                        self.act(
                            ctx,
                            Action::Part {
                                session: me,
                                channel: n.name.clone(),
                                reason: String::new(),
                            },
                        );
                    }
                }
                continue;
            }
            let modes = burst_modes(
                &c.record.channel_mode,
                c.record.has(channel_flags::F_FLOATLIM),
            );
            let ts = u64::try_from(c.record.channel_ts).ok().filter(|t| *t > 0);
            // A burst at a second link-up finds the channel held already: counted once.
            let counted = std::mem::replace(&mut c.rt.in_chan, true);
            if !counted {
                self.count_join(ctx, 1);
            }
            let Some(me) = me else {
                continue;
            };
            if netchan.is_some_and(|n| n.members.contains_key(&me)) {
                self.do_the_right_thing(ctx, net, &name, now_db);
                continue;
            }
            let (modes, args) = split_modes(&modes);
            self.act(
                ctx,
                Action::BurstJoin {
                    session: me,
                    channel: name,
                    ts,
                    modes,
                    args,
                    op: true,
                    voice: false,
                },
            );
        }
        ctx.log_event(Level::INFO, None, "Channel join complete.");
    }

    /// A `Join` of `session` to `channel`, from the update numbered `seq`: X's own (`OnJoin(chanName)`, cservice.cc
    /// 3105-3115: `doTheRightThing`), or a client's ([`Cservice::handle_channel_join`]).
    pub(crate) fn on_channel_join(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        session: SessionId,
        seq: Option<StateSeq>,
        now_db: i64,
    ) {
        if ctx.my_pseudo() == Some(session) {
            self.own_join = Some((casefold(channel), seq));
            self.do_the_right_thing(ctx, net, channel, now_db);
            return;
        }
        self.handle_channel_join(ctx, net, channel, session, now_db);
    }

    /// `handleChannelJoin(theChan, theClient)` (cservice.cc 4804-5007) for a registered channel, in GNUWorld's order
    /// (the judge's pending channels are phase 12):
    ///
    /// 1. `+R` set by the server when the channel lacks it, even when X is not in it (T13);
    /// 2. nothing more unless X is in it;
    /// 3. a ban on the client ends it (inert until phase 8, T3);
    /// 4. the auto-topic, once `topic_duration` has passed since the last;
    /// 5. the join limit (phase 9);
    /// 6. nothing more for a client not logged in, 7. with an effective access of 0, 8. without a level row;
    /// 9. the auto-mode ([`auto_mode`], the login's rule, T12): AUTOOP opped unless NOOP, or STRICTOP below 100; else
    ///    AUTOVOICE voiced (NOVOICE never read, T2).
    pub fn handle_channel_join(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        session: SessionId,
        now_db: i64,
    ) {
        let (Some(id), Some(netchan)) = (
            self.touch_channel(channel, now_db),
            net_channel(net, channel),
        ) else {
            return;
        };
        if !netchan.modes.registered {
            self.act(ctx, plus_r(&netchan.name));
        }
        let Some(record) = self
            .cache
            .channel(id)
            .filter(|c| c.rt.in_chan)
            .map(|c| (c.record.clone(), c.rt.last_topic))
        else {
            return;
        };
        let (chan, last_topic) = record;
        if self.check_bans_on_join(ctx, net, id, session) {
            return;
        }
        let duration = i64::try_from(self.config.topic_duration.as_secs()).unwrap_or(i64::MAX);
        if chan.has(channel_flags::F_AUTOTOPIC) && last_topic.saturating_add(duration) <= now_db {
            self.do_auto_topic(ctx, net, id, now_db);
        }
        let Some(user_id) = self.cache.bound_user(session) else {
            return;
        };
        let access = self.effective_access_level(ctx, user_id, id, false, now_db);
        if access == 0 {
            return;
        }
        let Some(flags) = self.cache.level(user_id, id).map(|l| l.record.flags) else {
            return;
        };
        match auto_mode(flags, chan.flags, access) {
            Some(AutoMode::Op) => self.change_members(ctx, net, channel, 'o', true, &[session]),
            Some(AutoMode::Voice) => self.change_members(ctx, net, channel, 'v', true, &[session]),
            None => {}
        }
    }

    /// `checkBansOnJoin(netChan, theChan, theClient)` (cservice.cc 5051-5075): phase 8. Until then it reports no ban
    /// (T3).
    pub(crate) fn check_bans_on_join(
        &mut self,
        _ctx: &Ctx,
        _net: &State,
        _channel_id: i32,
        _session: SessionId,
    ) -> bool {
        false
    }

    /// A `MemberStatus` of `session` on `channel` (`by` its actor, `was_op` its op before) from the update numbered
    /// `seq`: `OnChannelModeO` (cservice.cc 4180-4330) for an op or a deop, of a channel X is in. A voice change only
    /// marks the channel used (`OnChannelModeV`, T2).
    ///
    /// An op is undone under NOOP (but for a channel service), for a user suspended globally (the setter told
    /// [`responses::USER_SUSPENDED`]), under STRICTOP for a client not logged in or below 100 (but for a channel
    /// service), and for a client banned at 75 or less (but for a channel service; it is told
    /// [`responses::NOT_ALLOWED_OPPED`], the setter [`responses::ISNT_ALLOWED_OPPED`]). All but NOOP make the setter
    /// bad. Each notice is in its recipient's language, GNUWorld's English text the default (T12). X's own op runs
    /// `doTheRightThing`. X's deop is relayed as "I've been deopped on %s!" and X ops itself again.
    ///
    /// Then a bad setter that is not a channel service is deopped too; when there is anyone to deop, the setter is told
    /// [`responses::NOOP_IS_SET`] and [`responses::STRICTOP_IS_SET`] as they are set, and the deops go as one act.
    /// MASSDEOPPRO is phase 9. Notices to X itself (its own acts) are not sent.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_member_status(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel: &str,
        session: SessionId,
        op: bool,
        was_op: bool,
        by: Option<SessionId>,
        seq: Option<StateSeq>,
        now_db: i64,
    ) {
        let me = ctx.my_pseudo();
        if op && Some(session) == me && self.own_join == Some((casefold(channel), seq)) {
            return;
        }
        let Some(id) = self.touch_channel(channel, now_db) else {
            return;
        };
        if op == was_op {
            return;
        }
        let Some(chan) = self
            .cache
            .channel(id)
            .filter(|c| c.rt.in_chan)
            .map(|c| c.record.clone())
        else {
            return;
        };
        let setter = by.filter(|s| Some(*s) != me);
        let service = |s: SessionId| net.users.get(&s).is_some_and(|u| u.umodes.chserv);
        let nick = |s: SessionId| {
            net.users
                .get(&s)
                .map(|u| u.nick.clone())
                .unwrap_or_default()
        };
        let mut deops: Vec<SessionId> = Vec::new();
        let mut bad = false;
        if op {
            if chan.has(channel_flags::F_NOOP) && !service(session) {
                deops.push(session);
            }
            let authed = self
                .cache
                .bound_user(session)
                .and_then(|u| self.cache.user(u))
                .map(|u| u.record.clone());
            if let Some(user) = authed
                .as_ref()
                .filter(|u| u.has(user_flags::F_GLOBAL_SUSPEND))
            {
                if let Some(s) = setter {
                    let target = nick(session);
                    let args = [Arg::Str(&user.user_name), Arg::Str(&target)];
                    self.notice_response(ctx, s, responses::USER_SUSPENDED, &args);
                }
                deops.push(session);
                bad = true;
            }
            if chan.has(channel_flags::F_STRICTOP) {
                let low = match &authed {
                    None => true,
                    Some(u) => self.effective_access_level(ctx, u.id, id, false, now_db) < LEVEL_OP,
                };
                if low {
                    if !service(session) {
                        deops.push(session);
                    }
                    bad = true;
                }
            }
            let banned = self
                .is_banned_on_chan(net, id, session)
                .is_some_and(|b| b.level <= BAN_NO_OP_LEVEL);
            if banned && !service(session) {
                deops.push(session);
                bad = true;
                let args = [Arg::Str(&chan.name)];
                self.notice_response(ctx, session, responses::NOT_ALLOWED_OPPED, &args);
                if let Some(s) = setter {
                    let target = nick(session);
                    let args = [Arg::Str(&target), Arg::Str(&chan.name)];
                    self.notice_response(ctx, s, responses::ISNT_ALLOWED_OPPED, &args);
                }
            }
            if Some(session) == me {
                self.do_the_right_thing(ctx, net, channel, now_db);
            }
        } else if Some(session) == me {
            self.log_admin_message(ctx, net, &format!("I've been deopped on {}!", chan.name));
            self.change_members(ctx, net, channel, 'o', true, &[session]);
        }
        if let Some(s) = setter.filter(|s| bad && !service(*s)) {
            deops.push(s);
        }
        if deops.is_empty() {
            return;
        }
        if let Some(s) = setter {
            let args = [Arg::Str(&chan.name)];
            if chan.has(channel_flags::F_NOOP) {
                self.notice_response(ctx, s, responses::NOOP_IS_SET, &args);
            }
            if chan.has(channel_flags::F_STRICTOP) {
                self.notice_response(ctx, s, responses::STRICTOP_IS_SET, &args);
            }
        }
        self.change_members(ctx, net, channel, 'o', false, &deops);
    }

    /// The sweep after a `Resync`, or a `Ready` once this load has burst: `doTheRightThing` on every channel X is in
    /// (`in_chan`), so an op, a NOOP or a STRICTOP whose member status event was missed (an inbox that overflowed, a
    /// link lost) is enforced again. GNUWorld, which misses no mode line, has no such pass.
    pub(crate) fn sweep_channels(&mut self, ctx: &Ctx, net: &State, now_db: i64) {
        let names: Vec<String> = self
            .cache
            .channels()
            .filter(|c| c.rt.in_chan)
            .map(|c| c.record.name.clone())
            .collect();
        for name in names {
            self.do_the_right_thing(ctx, net, &name, now_db);
        }
    }

    /// `performReops` (cservice.cc 2489-2502, T10): `doTheRightThing` on every network channel X is on without op.
    pub fn perform_reops(&mut self, ctx: &Ctx, net: &State, now_db: i64) {
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        let names: Vec<String> = net
            .channels
            .values()
            .filter(|c| c.members.get(&me).is_some_and(|m| !m.op))
            .map(|c| c.name.clone())
            .collect();
        for name in names {
            self.do_the_right_thing(ctx, net, &name, now_db);
        }
    }

    /// `cacheExpireLevels`' idle part (cservice.cc 2459-2477, T6) at database time `now_db`: each held channel X is in,
    /// not SPECIAL, unused for `part_idle_chan` or more, is parted: `in_chan` cleared, AUTOJOIN cleared and written,
    /// the join count down, a channellog `EV_IDLE` row with an empty message, "I've just left %s because its too
    /// quiet." at INFO, and the part with [`IDLE_PART_REASON`]. GNUWorld compares the time since the last use as an
    /// `unsigned int`, so a last use in the future (after the database's clock went back) parts the channel; the port
    /// counts it as no time.
    pub(crate) async fn part_idle_channels(&mut self, ctx: &Ctx, net: &State, now_db: i64) {
        let idle = i64::try_from(self.config.part_idle_chan.as_secs()).unwrap_or(i64::MAX);
        let ids: Vec<i32> = self
            .cache
            .channels()
            .filter(|c| {
                c.record.registered()
                    && now_db.saturating_sub(c.rt.last_used).max(0) >= idle
                    && c.rt.in_chan
                    && !c.record.has(channel_flags::F_SPECIAL)
            })
            .map(|c| c.record.id)
            .collect();
        for id in ids {
            let Some(c) = self.cache.channel_mut(id) else {
                continue;
            };
            c.rt.in_chan = false;
            let mut flags = c.record.flags & !channel_flags::F_AUTOJOIN;
            let name = c.record.name.clone();
            if let Some(store) = &self.store {
                match crate::store::channels::clear_flags(
                    store.pool(),
                    id,
                    channel_flags::F_AUTOJOIN,
                )
                .await
                {
                    Ok(Some(written)) => flags = written,
                    Ok(None) => {}
                    Err(e) => ctx.log_event(
                        Level::WARN,
                        None,
                        &format!("writing the flags of channel {name}: {e}"),
                    ),
                }
            }
            if let Some(c) = self.cache.channel_mut(id) {
                c.record.flags = flags;
            }
            if let Some(me) = ctx.my_pseudo() {
                self.write_channel_log(ctx, net, id, me, EV_IDLE, "", now_db)
                    .await;
            }
            ctx.log_event(
                Level::INFO,
                None,
                &format!("I've just left {name} because its too quiet."),
            );
            self.part_registered_channel(ctx, id, IDLE_PART_REASON);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
