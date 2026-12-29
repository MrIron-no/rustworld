//! X in its registered channels (phase 5, specs/2026-12-23-mod-cservice-phase-5.md): the helpers the presence and the
//! channel commands share.
//!
//! - [`Cservice::touch_channel`]: GNUWorld's `getChannelRecord` (cservice.cc 1552-1582) as the cache lookup that marks
//!   the channel used (`setLastUsed(currentTime())`, T5), which keeps X from parting it as idle;
//! - [`strip_modes`] (libgnuworld/misc.cc 618-660);
//! - [`bans`]: `banMatch` and `isBannedOnChan` over the cached bans (T3), and the inert ban checks of phase 8;
//! - [`enforce`]: the deop and devoice helpers, `doAutoTopic` and `doTheRightThing`;
//! - [`modes`]: `changeModes`' filter of a mode change (src/server.cc 2037-2096), for MODE and the stored modes;
//! - [`Cservice::join_registered_channel`] and [`Cservice::part_registered_channel`]: X in or out of a registered
//!   channel, as JOIN, PART and SET AUTOJOIN do it.
//!
//! # Network acts
//!
//! GNUWorld's bot acts as itself, `xClient::Op` and the like going through `xServer::changeMembers` (src/server.cc
//! 2135-2170): its acts are `Source::PseudoAct` from X, which needs no op in the channel. What GNUWorld sends as the
//! server (`MyUplink->Mode(NULL, …)`, `MyUplink->Op`) is `Source::Server`. A member change is filtered as
//! `changeMembers` and `changeModes` (2037-2096) filter it: a target not on the channel, a deop of a channel service
//! (`+k`) or of X itself and a change that changes nothing are dropped, and so is a target named twice (GNUWorld sends
//! it twice; the network applies it once). The rest goes as one `Mode` act; the mesh splits it into lines of six.
//!
//! The network is read from the delivery's snapshot, where GNUWorld reads its own tables, which change as soon as it
//! sends: a change X has just sent is not in the snapshot until the network applies it.

pub mod bans;
pub mod enforce;
pub mod modes;
pub mod presence;
pub mod sweep;

use rustworld_core::Ctx;
use rustworld_mesh::{Action, Channel as NetChannel, SessionId, Source, State};
use rustworld_util::irc::casefold;
use tracing::Level;

use crate::Cservice;

/// `level::op` (levels.h 65): the access STRICTOP asks for.
pub const LEVEL_OP: i32 = 100;

/// The response ids of GNUWorld's enforcement notices (T12, user decision 2026-12-23), hard-coded in English there,
/// looked up in the recipient's language with GNUWorld's text as the default. Two have GNUWorld ids, translated in
/// every language of `doc/cservice.translations.sql`: [`responses::WARN_NOOP`] and [`responses::WARN_STRICTOP`]. The
/// rest are RustWorld's own ([`responses::DEFAULTS`]), free in GNUWorld's `responses.h` (which ends at 234, then 9998
/// and 9999), its `doc/cservice.translations.sql` and the web's translation migrations; no row is shipped for them, so
/// the default shows until one is added.
pub mod responses {
    /// `The user %s (%s) has been suspended by a CService Administrator.` (OPCommand.cc 205, cservice.cc 4234).
    pub const USER_SUSPENDED: i32 = 1001;
    /// `%s isn't allowed to be opped on %s` (OPCommand.cc 248, cservice.cc 4276).
    pub const ISNT_ALLOWED_OPPED: i32 = 1002;
    /// `You are not allowed to be opped on %s` (cservice.cc 4271).
    pub const NOT_ALLOWED_OPPED: i32 = 1003;
    /// GNUWorld's `warn_noop` (responses.h 93), `The NOOP flag is set on %s`, for cservice.cc 4307 (OP's own refusal
    /// is response 84).
    pub const WARN_NOOP: i32 = 59;
    /// GNUWorld's `warn_strictop` (responses.h 94), `The STRICTOP flag is set on %s`, for cservice.cc 4312.
    pub const WARN_STRICTOP: i32 = 60;
    /// `Can't invite you to channel %s, you are banned` (INVITECommand.cc 107, cservice.cc 8651).
    pub const CANT_INVITE_BANNED: i32 = 1006;

    /// GNUWorld's English texts of GNUWorld's ids used here, the defaults (as its English rows).
    const GNUWORLD_DEFAULTS: [(i32, &str); 2] = [
        (WARN_NOOP, "The NOOP flag is set on %s"),
        (WARN_STRICTOP, "The STRICTOP flag is set on %s"),
    ];

    /// GNUWorld's English texts of RustWorld's own ids, the defaults.
    pub const DEFAULTS: [(i32, &str); 4] = [
        (
            USER_SUSPENDED,
            "The user %s (%s) has been suspended by a CService Administrator.",
        ),
        (ISNT_ALLOWED_OPPED, "%s isn't allowed to be opped on %s"),
        (NOT_ALLOWED_OPPED, "You are not allowed to be opped on %s"),
        (
            CANT_INVITE_BANNED,
            "Can't invite you to channel %s, you are banned",
        ),
    ];

    /// The default of `id` (empty for an id not listed).
    pub fn default_of(id: i32) -> &'static str {
        DEFAULTS
            .iter()
            .chain(GNUWORLD_DEFAULTS.iter())
            .find(|(i, _)| *i == id)
            .map_or("", |(_, t)| *t)
    }
}

/// The letters whose argument `stripModes` knows (libgnuworld/misc.cc 632).
const MODES_WITH_ARGS: &str = "lkAU";

/// What a join or a login gives a member ([`auto_mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoMode {
    /// Opped.
    Op,
    /// Voiced.
    Voice,
}

/// The auto-mode of a join and a login (T12, user decision 2026-12-23), from the level's flags `level_flags`, the
/// channel's flags `channel_flags` and the user's effective access `access`: AUTOOP when the channel has no NOOP and
/// STRICTOP is met (an access of 100 or more); else AUTOVOICE. A user with both is opped; NOOP and STRICTOP do not
/// stop AUTOVOICE (NOVOICE is never read, T2). GNUWorld's join tries AUTOVOICE first and stops on NOOP or STRICTOP
/// (cservice.cc 4985-5006); its login tries AUTOOP first, skips the channel under NOOP and has no STRICTOP check
/// (8645-8684).
pub fn auto_mode(level_flags: u32, channel_flags: u32, access: i32) -> Option<AutoMode> {
    use crate::cache::records::channel_flags::{F_NOOP, F_STRICTOP};
    use crate::cache::records::level_flags::{F_AUTOOP, F_AUTOVOICE};
    let strict_ok = channel_flags & F_STRICTOP == 0 || access >= LEVEL_OP;
    if level_flags & F_AUTOOP != 0 && channel_flags & F_NOOP == 0 && strict_ok {
        Some(AutoMode::Op)
    } else if level_flags & F_AUTOVOICE != 0 {
        Some(AutoMode::Voice)
    } else {
        None
    }
}

/// `stripModes(modes, letters)` (libgnuworld/misc.cc 618-660): `modes` (`<letters> [<args>…]`) without `letters` and
/// their arguments. Each of `l k A U` takes the next argument in order while there is one; a letter given twice keeps
/// the last of its arguments, written for each time it stays (as GNUWorld's map does). The result is the letters,
/// then each argument after a space: `stripModes("+ntkl key 12", "l")` is `+ntk key`.
pub fn strip_modes(modes: &str, letters: &str) -> String {
    let mut words = modes.split_whitespace();
    let flags = words.next().unwrap_or_default();
    let args: Vec<&str> = words.collect();
    let mut taken: Vec<(char, &str)> = Vec::new();
    let mut next = 0;
    for c in flags.chars() {
        if MODES_WITH_ARGS.contains(c)
            && let Some(arg) = args.get(next)
        {
            next += 1;
            taken.retain(|(k, _)| *k != c);
            taken.push((c, arg));
        }
    }
    let mut out = String::new();
    let mut out_args: Vec<&str> = Vec::new();
    for c in flags.chars().filter(|c| !letters.contains(*c)) {
        out.push(c);
        if MODES_WITH_ARGS.contains(c)
            && let Some((_, arg)) = taken.iter().find(|(k, _)| *k == c)
        {
            out_args.push(arg);
        }
    }
    for arg in out_args {
        out.push(' ');
        out.push_str(arg);
    }
    out
}

/// `modes` as GNUWorld's `xServer::Mode` reads a mode string (src/server.cc 2535): its first word the letters, the
/// rest their arguments.
pub fn split_modes(modes: &str) -> (String, Vec<String>) {
    let mut words = modes.split_whitespace();
    let letters = words.next().unwrap_or_default().to_owned();
    (letters, words.map(str::to_owned).collect())
}

/// The network channel `name` (`Network->findChannel`, rfc1459 case).
pub fn net_channel<'a>(net: &'a State, name: &str) -> Option<&'a NetChannel> {
    net.channels.get(&casefold(name))
}

/// The channel acts refused while one event is handled: how many, and the last reason ([`Cservice::act`]).
#[derive(Debug, Default)]
pub(crate) struct Refusals(std::sync::Mutex<(u64, String)>);

impl Refusals {
    /// Counts a refusal for `why`.
    pub(crate) fn note(&self, why: String) {
        if let Ok(mut r) = self.0.lock() {
            r.0 += 1;
            r.1 = why;
        }
    }

    /// The count and the last reason since the last call, and the count reset.
    pub(crate) fn take(&self) -> (u64, String) {
        self.0
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default()
    }
}

impl Cservice {
    /// Submits `action`; a refusal is counted, and the count logged once when the event has been handled
    /// ([`Cservice::log_refusals`]): GNUWorld's sends do not fail, and a pass over many channels (the burst, the
    /// sweep, the reops) must not log a line per act when the host's queue is full.
    pub(crate) fn act(&self, ctx: &Ctx, action: Action) {
        if let Err(e) = ctx.submit(action) {
            self.refusals.note(e.to_string());
        }
    }

    /// Logs the channel acts refused since the last call, once, as a count with the last reason.
    pub(crate) fn log_refusals(&self, ctx: &Ctx) {
        let (n, why) = self.refusals.take();
        if n > 0 {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("{n} channel act(s) refused, the last: {why}"),
            );
        }
    }
}

impl Cservice {
    /// Notices `to` response `id` of [`responses`] in `to`'s language (English when it is not logged in), filled with
    /// `args`.
    pub(crate) fn notice_response(
        &mut self,
        ctx: &Ctx,
        to: SessionId,
        id: i32,
        args: &[crate::store::texts::Arg<'_>],
    ) {
        let lang = self.authed_user(to).map(|u| u.language_id);
        let text = self.texts().response(lang, id, responses::default_of(id));
        self.notice(ctx, to, &crate::store::texts::fill(&text, args));
    }

    /// `getChannelRecord(name)` (cservice.cc 1552-1582) as the lookup that marks the record used: the id of the held
    /// channel `name` (ASCII case-insensitive), its `last_used` set to database time `now_db` (T5).
    pub fn touch_channel(&mut self, name: &str, now_db: i64) -> Option<i32> {
        let id = self.cache.channel_by_name(name)?.record.id;
        if let Some(c) = self.cache.channel_mut(id) {
            c.rt.last_used = now_db;
        }
        Some(id)
    }

    /// The channels X joined (GNUWorld's `joinCount`, cservice.h 280, kept by `incrementJoinCount` and
    /// `decrementJoinCount`). `STATUS *` counts X's channels on the network instead (S7).
    pub fn join_count(&self) -> i64 {
        self.join_count
    }

    /// Moves the join count (GNUWorld's `incrementJoinCount` and `decrementJoinCount`) by `delta`, and sets the
    /// `channels_joined` gauge to it.
    pub(crate) fn count_join(&mut self, ctx: &Ctx, delta: i64) {
        self.join_count += delta;
        crate::metrics::channels_joined(ctx, self.join_count);
    }

    /// `changeMembers(chan, letter, set, targets, X)` (src/server.cc 2135-2170) through `changeModes`' filter (see
    /// the module documentation): one `Mode` act from X of `+` or `-` and `letter` (`o` or `v`) for each target kept,
    /// on network channel `name`. Nothing when X is not on the network, the channel does not exist or no target is
    /// kept.
    pub(crate) fn change_members(
        &self,
        ctx: &Ctx,
        net: &State,
        name: &str,
        letter: char,
        set: bool,
        targets: &[SessionId],
    ) {
        if let Some(action) = Self::member_change(ctx, net, name, letter, set, targets) {
            self.act(ctx, action);
        }
    }

    /// The act of [`Cservice::change_members`], returned instead of sent.
    pub(crate) fn member_change(
        ctx: &Ctx,
        net: &State,
        name: &str,
        letter: char,
        set: bool,
        targets: &[SessionId],
    ) -> Option<Action> {
        let (Some(me), Some(chan)) = (ctx.my_pseudo(), net_channel(net, name)) else {
            return None;
        };
        let mut kept: Vec<SessionId> = Vec::new();
        for t in targets {
            let (Some(member), Some(user)) = (chan.members.get(t), net.users.get(t)) else {
                continue;
            };
            // X never deops itself, `+k` or not; nor a channel service.
            if letter == 'o' && !set && (user.umodes.chserv || *t == me) {
                continue;
            }
            let has = if letter == 'o' {
                member.op
            } else {
                member.voice
            };
            if has != set && !kept.contains(t) {
                kept.push(*t);
            }
        }
        if kept.is_empty() {
            return None;
        }
        let sign = if set { '+' } else { '-' };
        let modes: String = std::iter::once(sign)
            .chain(std::iter::repeat_n(letter, kept.len()))
            .collect();
        let args = kept
            .iter()
            .filter_map(|s| net.users.get(s).map(|u| u.nick.clone()))
            .collect();
        Some(Action::Mode {
            source: Source::PseudoAct(me),
            channel: chan.name.clone(),
            modes,
            args,
        })
    }

    /// X into registered channel `channel_id`, as JOIN (JOINCommand.cc 87-89) and SET AUTOJOIN ON (SETCommand.cc
    /// 1341-1343) do it: `in_chan` set, a burst join with op, `+R` and the channel's TS (`xClient::Join(name, "+R",
    /// channel_ts, true)`; a TS of 0 is the channel's own), the join count up unless X was in it already. When X is
    /// already a member of the network channel the join is not sent: `JoinChannel` (server.cc 1474-1479) logs "Client
    /// attempted to join channel more than once" and sends nothing; `in_chan` and the count are still set.
    pub fn join_registered_channel(&mut self, ctx: &Ctx, net: &State, channel_id: i32) {
        let Some(c) = self.cache.channel_mut(channel_id) else {
            return;
        };
        let counted = std::mem::replace(&mut c.rt.in_chan, true);
        let (name, ts) = (c.record.name.clone(), c.record.channel_ts);
        if !counted {
            self.count_join(ctx, 1);
        }
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        if net_channel(net, &name).is_some_and(|chan| chan.members.contains_key(&me)) {
            return;
        }
        self.act(
            ctx,
            Action::BurstJoin {
                session: me,
                channel: name,
                ts: u64::try_from(ts).ok().filter(|t| *t > 0),
                modes: "+R".to_owned(),
                args: Vec::new(),
                op: true,
                voice: false,
            },
        );
    }

    /// X out of a channel no longer registered, network channel `name`, as PURGE does it (PURGECommand.cc 224-235):
    /// the server sets `-R` when the channel exists on the network; when X was in it (`in_chan`), X parts it with no
    /// reason and the join count goes down. Used for a purge from the web (the cache's `ChannelPurged`); PURGE
    /// (phase 10) is to call it too. GNUWorld's PURGE parts and counts down whether or not X was in it. When another
    /// held row still has the name (`channel_by_name` resolves it after the purge), the `-R` and the part are skipped,
    /// and only the purged row's join is counted down.
    pub fn leave_purged_channel(&mut self, ctx: &Ctx, net: &State, name: &str, in_chan: bool) {
        // Another held row with the same casefolded name keeps the channel registered: its `+R` and X stay.
        let clash = self.cache.channel_by_name(name).is_some();
        if clash {
            if in_chan {
                self.count_join(ctx, -1);
            }
            return;
        }
        let channel = net_channel(net, name).map(|c| c.name.clone());
        if let Some(channel) = &channel {
            self.act(
                ctx,
                Action::Mode {
                    source: Source::Server,
                    channel: channel.clone(),
                    modes: "-R".to_owned(),
                    args: Vec::new(),
                },
            );
        }
        if !in_chan {
            return;
        }
        self.count_join(ctx, -1);
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        self.act(
            ctx,
            Action::Part {
                session: me,
                channel: channel.unwrap_or_else(|| name.to_owned()),
                reason: String::new(),
            },
        );
    }

    /// X out of registered channel `channel_id` with `reason`, as PART (PARTCommand.cc 83-102), SET AUTOJOIN OFF
    /// (SETCommand.cc 1357-1360) and the idle part do it: `in_chan` cleared, the join count down, the part.
    pub fn part_registered_channel(&mut self, ctx: &Ctx, channel_id: i32, reason: &str) {
        let Some(c) = self.cache.channel_mut(channel_id) else {
            return;
        };
        c.rt.in_chan = false;
        let name = c.record.name.clone();
        self.count_join(ctx, -1);
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        self.act(
            ctx,
            Action::Part {
                session: me,
                channel: name,
                reason: reason.to_owned(),
            },
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
