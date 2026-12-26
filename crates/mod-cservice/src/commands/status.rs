//! STATUS (STATUSCommand.cc 39-370) and `STATUS *` (`doCoderStats`, cservice.cc 6712-6893).
//!
//! STATUS `<#channel>` needs a login and level 1 on the channel, an admin level or an IRC operator (85-96). It shows,
//! in GNUWorld's order: the members and operators of the network channel (132) and its modes (133, from level 200,
//! for an admin or an operator), whether X is in it, MassDeopPro, the flags (134; some for admins only, OPLOG and
//! NOTAKE from level 500), the FLOODPRO, FLOATLIM and JOINLIM lines, the active join mode (219), USERFLAGS (sent as
//! written, S9), the logged-in users with their levels (`Auth:`, a line sent before it would pass 400 bytes) and,
//! for admins, the forced levels.
//!
//! `STATUS *` is for a user with an admin or a coder level. It is ported line by line with RustWorld's equivalents
//! (S7): every user is cached (D1), the commands are counted from the load, the uptime runs from the load; GNUWorld's
//! user-cache hit-rate and memory lines have no equivalent and are left out; a percentage over 0 is 0.00%; the
//! variables are listed by name.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::{Channel, ChannelRuntime, FloodProLevel, channel_flags, user_flags};
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::dispatch::Request;
use crate::store::reads;
use crate::store::texts::{Arg, fill};
use crate::text::{mode_string, pretty_duration};

/// `language::status_chan_info` (responses.h 168).
pub const STATUS_CHAN_INFO: i32 = 132;
/// `language::status_mode` (responses.h 169).
pub const STATUS_MODE: i32 = 133;
/// `language::status_joinlim` (responses.h 252).
pub const STATUS_JOINLIM: i32 = 219;
/// `level::status` (levels.h): the level STATUS needs.
pub const LEVEL_STATUS: i32 = 1;
/// `level::status2` (levels.h): the level that sees the channel's modes.
pub const LEVEL_STATUS2: i32 = 200;
/// `level::set::floodpro` (levels.h): the level that sees the FLOODPRO line.
pub const LEVEL_SET_FLOODPRO: i32 = 450;
/// `level::set::oplog` (levels.h): the level that sees OPLOG.
pub const LEVEL_SET_OPLOG: i32 = 500;
/// `level::set::notake` (levels.h): the level that sees NOTAKE.
pub const LEVEL_SET_NOTAKE: i32 = 500;
/// STATUS' `Auth:` line is sent before it would pass this many bytes (STATUSCommand.cc 333).
pub const AUTH_FLUSH: usize = 400;

/// STATUS' flags (STATUSCommand.cc 146-197): those for admins first, then those anyone sees, OPLOG and NOTAKE by
/// level, NOTAKE with its revenge (the parenthesis closed with nothing in it for another value: S12 fixed, the user's
/// decision of 2026-12-26; GNUWorld leaves it open, STATUSCommand.cc 189-196).
pub fn status_flags(chan: &Channel, level: i32, admin: bool) -> String {
    let mut f = String::new();
    let mut add = |flag: u32, name: &str| {
        if chan.has(flag) {
            f.push_str(name);
        }
    };
    if admin {
        add(channel_flags::F_NOPURGE, "NOPURGE ");
        add(channel_flags::F_SPECIAL, "SPECIAL ");
        add(channel_flags::F_NOREG, "NOREG ");
        add(channel_flags::F_NEVREG, "NEVERREG ");
        add(channel_flags::F_CAUTION, "CAUTION ");
        add(channel_flags::F_LOCKED, "LOCKED ");
        add(channel_flags::F_MIA, "MIA ");
        add(channel_flags::F_NOFORCE, "NOFORCE ");
    }
    add(channel_flags::F_SUSPEND, "SUSPEND ");
    add(channel_flags::F_TEMP, "TEMP ");
    add(channel_flags::F_VACATION, "VACATION ");
    add(channel_flags::F_ALWAYSOP, "ALWAYSOP ");
    add(channel_flags::F_STRICTOP, "STRICTOP ");
    add(channel_flags::F_NOOP, "NOOP ");
    add(channel_flags::F_NOVOICE, "NOVOICE ");
    add(channel_flags::F_AUTOTOPIC, "AUTOTOPIC ");
    add(channel_flags::F_AUTOJOIN, "AUTOJOIN ");
    if (level >= LEVEL_SET_OPLOG || admin) && chan.has(channel_flags::F_OPLOG) {
        f.push_str("OPLOG ");
    }
    if (level >= LEVEL_SET_NOTAKE || admin) && chan.has(channel_flags::F_NOTAKE) {
        f.push_str("NOTAKE (\u{2}REV:\u{2}");
        f.push_str(match chan.no_take {
            1 => "NONE)",
            2 => "BAN)",
            3 => "SUSPEND)",
            _ => ")",
        });
    }
    f
}

/// STATUS' FLOODPRO line (STATUSCommand.cc 203-228).
pub fn floodpro_line(chan: &Channel, rt: &ChannelRuntime) -> String {
    let mut s = String::new();
    let level = rt.floodpro_level;
    if level != FloodProLevel::None {
        s.push_str(" FLOODPRO \u{2}(");
        s.push_str(match level {
            FloodProLevel::Kick => "KICK",
            FloodProLevel::Ban => "BAN",
            FloodProLevel::Gline => "GLINE",
            FloodProLevel::None => "",
        });
        s.push_str(")\u{2}");
    }
    if chan.has(channel_flags::F_FLOODPROGLINE) {
        s.push_str(" FLOODPROGLINE");
    }
    if level == FloodProLevel::None {
        s.push_str(" FLOODPRO");
    }
    let p = &chan.flood;
    s.push_str(&format!(
        " -- (\u{2}MSG:\u{2}{}, \u{2}NOTICE:\u{2}{}, \u{2}CTCP:\u{2}{}, \u{2}REP:\u{2}{}, \u{2}PERIOD:\u{2}{})",
        p.msg_period, p.notice_period, p.ctcp_period, p.repeat_count, p.flood_period
    ));
    s
}

/// `(float)a / (float)b * 100` as `%.2f` (S7: 0.00 when `b` is 0).
pub fn percent(a: usize, b: usize) -> String {
    if b == 0 {
        return "0.00".to_owned();
    }
    format!("{:.2}", a as f32 / b as f32 * 100.0)
}

/// STATUS.
pub async fn status(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    let not_reg = |m: &Cservice| {
        fill(
            &m.texts().response(lang, CHAN_NOT_REG, ""),
            &[Arg::Str(name)],
        )
    };
    if name == "*" {
        if m.admin_access_level(Some(ctx), &user, false, req.now_db) == 0
            && m.coder_access_level(Some(ctx), &user) == 0
        {
            let text = not_reg(m);
            m.notice(ctx, req.from, &text);
            return false;
        }
        m.coder_stats(ctx, net, req).await;
        return true;
    }
    m.touch_channel(name, req.now_db);
    let Some((chan, rt)) = m
        .cache
        .channel_by_name(name)
        .map(|c| (c.record.clone(), c.rt.clone()))
    else {
        let text = not_reg(m);
        m.notice(ctx, req.from, &text);
        return false;
    };
    let level = m.effective_access_level(ctx, user.id, chan.id, true, req.now_db);
    let adm = m.admin_access_level(Some(ctx), &user, false, req.now_db);
    if level < LEVEL_STATUS && adm <= 0 && !req.is_oper {
        let text = m.texts().response(lang, INSUF_ACCESS, "");
        m.notice(ctx, req.from, &text);
        return false;
    }
    let net_chan = net.channels.get(&rustworld_util::irc::casefold(&chan.name));
    let view = View {
        level,
        adm,
        oper: req.is_oper,
        lang,
        now: req.now,
    };
    let mut lines = presence_lines(m.texts(), &view, net_chan, rt.in_chan);
    lines.extend(settings_lines(m.texts(), &view, &chan, &rt));
    for line in lines {
        m.notice(ctx, req.from, &line);
    }
    let Some(pool) = m.store.as_ref().map(|s| s.pool().clone()) else {
        return false;
    };
    let Ok(levels) = reads::levels_by_access(&pool, chan.id).await else {
        return false;
    };
    let mut lines = m.auth_lines(net, net_chan, &levels, adm);
    if adm >= 1 {
        for (level, user_name) in rt.force.values() {
            lines.push(format!("Force: {user_name} ({level})"));
        }
    }
    for line in lines {
        m.notice(ctx, req.from, &line);
    }
    true
}

/// Who asks STATUS and what it may see.
struct View {
    /// The effective level on the channel.
    level: i32,
    /// The admin level.
    adm: i32,
    /// Whether the client is an IRC operator.
    oper: bool,
    /// The user's language.
    lang: Option<i32>,
    /// The local time.
    now: i64,
}

/// STATUS' lines on the network channel (STATUSCommand.cc 98-130): its members and operators (132), its modes from
/// level 200 (or for an admin or an operator, 133), and whether X is in it.
fn presence_lines(
    texts: &crate::store::Texts,
    v: &View,
    net_chan: Option<&rustworld_mesh::Channel>,
    in_chan: bool,
) -> Vec<String> {
    let not_in = "I'm \u{2}not\u{2} in this channel.".to_owned();
    let Some(c) = net_chan else {
        return vec![not_in];
    };
    let ops = c.members.values().filter(|ms| ms.op).count();
    let mut lines = vec![fill(
        &texts.response(
            v.lang,
            STATUS_CHAN_INFO,
            "Channel %s has %d users (%i operators)",
        ),
        &[
            Arg::Str(&c.name),
            Arg::Int(c.members.len() as i64),
            Arg::Int(ops as i64),
        ],
    )];
    if v.level >= LEVEL_STATUS2 || v.adm >= 1 || v.oper {
        lines.push(fill(
            &texts.response(v.lang, STATUS_MODE, "Mode is: %s"),
            &[Arg::Str(&mode_string(&c.modes))],
        ));
    }
    lines.push(if in_chan {
        "I'm currently in this channel.".to_owned()
    } else {
        not_in
    });
    lines
}

/// STATUS' lines on the channel's settings (STATUSCommand.cc 144-266): MassDeopPro, the flags, FLOODPRO, FLOATLIM,
/// JOINLIM, the active join mode and USERFLAGS.
fn settings_lines(
    texts: &crate::store::Texts,
    v: &View,
    chan: &Channel,
    rt: &ChannelRuntime,
) -> Vec<String> {
    let mut lines = vec![format!("MassDeopPro: {}", chan.mass_deop_pro)];
    let flags = status_flags(chan, v.level, v.adm > 0);
    lines.push(fill(
        &texts.response(
            v.lang,
            crate::commands::chaninfo::STATUS_FLAGS,
            "Flags set: %s",
        ),
        &[Arg::Str(&flags)],
    ));
    if (v.level >= LEVEL_SET_FLOODPRO || v.adm != 0) && chan.has(channel_flags::F_FLOODPRO) {
        lines.push(floodpro_line(chan, rt));
    }
    if chan.has(channel_flags::F_FLOATLIM) {
        lines.push(format!(
            " FLOATLIM (\u{2}MGN:\u{2}{}, \u{2}PRD:\u{2}{}, \u{2}GRC:\u{2}{}, \u{2}MAX:\u{2}{}) ",
            chan.limit_offset, chan.limit_period, chan.limit_grace, chan.limit_max
        ));
    }
    if chan.has(channel_flags::F_JOINLIM) {
        lines.push(format!(
            " JOINLIM (\u{2}MAX:\u{2}{}, \u{2}SECS:\u{2}{}, \u{2}PRD:\u{2}{}, \u{2}MODE:\u{2} {})",
            chan.limit_joinmax, chan.limit_joinsecs, chan.limit_joinperiod, chan.limit_joinmode
        ));
    }
    if rt.limit_joinactive {
        lines.push(fill(
            &texts.response(
                v.lang,
                STATUS_JOINLIM,
                "Active JOINMODE modes (+%s) will expire in %i seconds",
            ),
            &[
                Arg::Str(&rt.limit_joinmodeset),
                Arg::Int(rt.limit_jointimerexpire - v.now),
            ],
        ));
    }
    // S9: sent as written.
    match chan.userflags {
        1 => lines.push(" USERFLAGS=OP ".into()),
        2 => lines.push(" USERFLAGS=VOICE ".into()),
        _ => {}
    }
    lines
}

impl Cservice {
    /// STATUS' `Auth:` lines (STATUSCommand.cc 267-349) from the channel's `levels` (name, access): each logged-in
    /// user with the nicks of its sessions in the channel (all of them to an admin, also when the network channel is
    /// missing), a line sent before it would pass [`AUTH_FLUSH`] bytes, and always a last one.
    fn auth_lines(
        &self,
        net: &State,
        net_chan: Option<&rustworld_mesh::Channel>,
        levels: &[(String, i32)],
        adm: i32,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        let mut auth = String::new();
        for (name, access) in levels {
            let Some(sessions) = self
                .cache
                .user_by_name(name)
                .map(|u| u.rt.sessions.clone())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mut next = format!("{name}/\u{2}");
            for s in sessions {
                let shown = net_chan.is_some_and(|c| c.members.contains_key(&s)) || adm != 0;
                if shown && let Some(u) = net.users.get(&s) {
                    next.push_str(&u.nick);
                    next.push(' ');
                }
            }
            next.push_str(&format!("\u{2}[{access}] "));
            if next.len() + auth.len() > AUTH_FLUSH {
                lines.push(format!("Auth: {auth}"));
                auth.clear();
            }
            auth.push_str(&next);
        }
        lines.push(format!("Auth: {auth}"));
        lines
    }
}

impl Cservice {
    /// `doCoderStats` (cservice.cc 6712-6893) with S7's changes; nothing when a count fails, as GNUWorld.
    async fn coder_stats(&mut self, ctx: &Ctx, net: &State, req: &Request<'_>) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        let Ok([db_users, db_totp, db_ipr, db_totp_ipr, db_fp]) = reads::coder_counts(&pool).await
        else {
            return;
        };
        let (mut ipr, mut totp, mut ipr_totp) = (0usize, 0usize, 0usize);
        let authed: Vec<(i32, bool)> = self
            .cache
            .users()
            .filter(|u| !u.rt.sessions.is_empty())
            .map(|u| (u.record.id, u.record.has(user_flags::F_TOTP_ENABLED)))
            .collect();
        for (id, has_totp) in authed {
            if self.has_ipr(id) {
                ipr += 1;
                if has_totp {
                    totp += 1;
                    ipr_totp += 1;
                }
            } else if has_totp {
                totp += 1;
            }
        }
        let (mut plus_x, mut plus_w, mut plus_d, mut auth) = (0usize, 0usize, 0usize, 0usize);
        for u in net.users.values() {
            plus_x += usize::from(u.umodes.hidden_host);
            plus_w += usize::from(u.umodes.wallops);
            plus_d += usize::from(u.umodes.deaf);
            auth += usize::from(u.account.is_some());
        }
        let clients = net.users.len();
        let cached = self.cache.users().count();
        let joined = ctx
            .my_pseudo()
            .and_then(|me| net.users.get(&me))
            .map_or(0, |u| u.channels.len());
        let channels = net.channels.len();
        let secs = req.now_db - self.current_time(self.loaded_at);
        let rate = if secs > 0 {
            format!("{:.2}", self.total_commands as f32 / secs as f32)
        } else {
            "0.00".to_owned()
        };
        let fingerprints = self.cache.counts()[4];
        let n = |v: i64| usize::try_from(v).unwrap_or(0);
        let mut lines = vec![
            "CMaster Channel Services internal status:".to_owned(),
            format!("--- Total clients : {clients}"),
            format!(
                "--- Total users in DB: {db_users} (in cache: {cached} ({}% of total))",
                percent(cached, n(db_users))
            ),
            format!(
                "--- Total users in DB with TOTP: {db_totp} (in cache: {totp} ({}% of total))",
                percent(totp, cached)
            ),
            format!(
                "--- Total users in DB with IPR: {db_ipr} (in cache: {ipr} ({}% of total))",
                percent(ipr, cached)
            ),
            format!(
                "--- Total users in DB with TOTP&IPR: {db_totp_ipr} (in cache: {ipr_totp} ({}% of total))",
                percent(ipr_totp, cached)
            ),
            format!(
                "--- Total users in DB with TLS: {db_fp} (fingerprints in cache {fingerprints})"
            ),
            format!(
                "--- Total Auth'd  : {auth} ({}% of total)",
                percent(auth, clients)
            ),
            format!(
                "--- Total umode +x: {plus_x} ({}% of total)",
                percent(plus_x, clients)
            ),
            format!(
                "--- Total umode +w: {plus_w} ({}% of total)",
                percent(plus_w, clients)
            ),
            format!(
                "--- Total umode +d: {plus_d} ({}% of total)",
                percent(plus_d, clients)
            ),
            format!("--- Total TOTP: {totp} ({}% of total)", percent(totp, auth)),
            format!("--- Total IPR: {ipr} ({}% of total)", percent(ipr, auth)),
            format!(
                "--- Total TOTP&IPR: {ipr_totp} ({}% of total)",
                percent(ipr_totp, auth)
            ),
            format!(
                "I am in {joined} channels out of {channels} on the network. ({}%)",
                percent(joined, channels)
            ),
            format!(
                "I've received {} commands since I started ({rate} commands per second).",
                self.total_commands
            ),
            format!(
                "\u{2}Uptime:\u{2} {}",
                pretty_duration(self.loaded_at, req.now)
            ),
            "-------------------------".to_owned(),
            "Configuration Variables: ".to_owned(),
            "-------------------------".to_owned(),
        ];
        for (name, value) in self.texts().variables() {
            lines.push(format!("{name}: {value}"));
        }
        for line in lines {
            self.notice(ctx, req.from, &line);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
