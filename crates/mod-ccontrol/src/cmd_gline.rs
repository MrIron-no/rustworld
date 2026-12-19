//! G-line commands: GLINE, FORCEGLINE, SGLINE, REMGLINE, REMSGLINE, SCANGLINE, GCHAN and REMGCHAN.
//!
//! Every G-line goes out from the member itself (server-sourced) and the oper is answered once the network has answered
//! (the module goes on meanwhile, see [`crate::gline_ops`]): a confirmed G-line is stored in `ccontrol.glines` with its
//! tracking id, a confirmed removal deletes the stored row, and a refusal is shown to the oper with its reason. The
//! safety rules live in [`crate::gline`]; the reply texts are GNUWorld's.
//!
//! When the network does not answer in time the G-line may well be set, so it is stored all the same (and the oper is
//! told so): a G-line the network holds without a row would be invisible to SCANGLINE and REMSGLINE `-fr`, as the
//! copy of network G-lines skips the ones this member set. A stored G-line the network never set does no harm and
//! goes when it expires or is removed. A removal is always sent to the network, and the row goes once it confirms.
//!
//! The mask rules of GLINE and REMGLINE and the sending and removing live in [`crate::gline`] ([`plan_mask`],
//! [`removal_refusal`], [`prepare_set`], [`gline::prepare_remove`]), shared with the HTTP API.

use std::time::Duration;

use rustworld_core::{BoxFuture, Ctx};
use rustworld_util::irc::casefold;
use rustworld_util::mask::{UserHostMask, glob_match};
use rustworld_util::time::{
    format_ago, format_duration, looks_like_duration, now_unix_ms, parse_duration,
};
use tracing::Level as LogLevel;

use crate::access::Level;
use crate::commands::{CommandCtx, Reply};
use crate::gline::{
    self, CHANNEL_MAX, GlineCheck, GlineOrder, Hits, MAX_REASON_LEN, MaskRefusal, OPER_IP_FORCED,
    OperIpStep, PERM_SECS, RemoveOutcome, SERVICE, SetOutcome, canonical_block, check_gline,
    default_duration, forcegline_refusal, gline_refusal, mask_hits, nick_mask, oper_ip_stop,
    plan_mask, prepare_set, realname_mask, reason_text, removal_refusal, sgline_refusal,
};
use crate::gline_ops::OpResult;
use crate::store::{GlineRecord, StoreError};

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// Argument `i` of the command, empty past the last one (the gate has already checked the minimum count).
fn arg<'a>(cx: &'a CommandCtx<'_>, i: usize) -> &'a str {
    cx.args.get(i).map_or("", String::as_str)
}

/// The usage line of the running command.
fn syntax(cx: &CommandCtx<'_>) -> Reply {
    vec![cx.usage()]
}

/// `nick!ident@host` of the client running the command, recorded as the setter of its G-lines.
fn actor(cx: &CommandCtx<'_>) -> String {
    cx.net.users.get(&cx.msg.from).map_or_else(
        || cx.msg.from_nick.clone(),
        |u| format!("{}!{}@{}", u.nick, u.ident, u.host),
    )
}

/// Logs a failed table access of the running command to the module's log target.
fn log_failure(cx: &CommandCtx<'_>, what: &str, e: &StoreError) {
    log_store_failure(cx.ctx, cx.command.name, what, e);
}

/// Logs a failed table access of `command` to the module's log target.
fn log_store_failure(ctx: &Ctx, command: &str, what: &str, e: &StoreError) {
    let text = format!("{command} {what}: {e}");
    ctx.log_event(LogLevel::WARN, None, &text);
}

/// The duration argument `arg` as a length in seconds: `Ok(None)` when it is no duration (or zero), in which case
/// the reason starts there and the default length applies, and the refusal when it has the shape of a duration but
/// does not parse (an over-long one, say), rather than silently making it the first word of the reason.
pub(crate) fn duration_arg(arg: Option<&str>) -> Result<Option<u64>, Reply> {
    let Some(word) = arg else {
        return Ok(None);
    };
    match parse_duration(word) {
        Ok(d) => Ok(Some(d.as_secs()).filter(|&secs| secs > 0)),
        Err(_) if looks_like_duration(word) => Err(vec![format!("Invalid duration: {word}")]),
        Err(_) => Ok(None),
    }
}

/// The length and the index of the first reason word, for a command whose duration may be argument `at`.
fn length_and_reason_at(cx: &CommandCtx<'_>, at: usize) -> Result<(u64, usize), Reply> {
    Ok(match duration_arg(cx.args.get(at).map(String::as_str))? {
        Some(secs) => (secs, at + 1),
        None => (default_duration(cx.config).as_secs(), at),
    })
}

/// The `|`-cut reason from argument `at` on; `None` when there is none.
fn reason_from<'a>(cx: &'a CommandCtx<'_>, at: usize) -> Option<&'a str> {
    cx.rest(at).map(reason_text).filter(|r| !r.is_empty())
}

/// The checks of a G-line on `mask` for `secs` seconds by GLINE or FORCEGLINE, with who it reaches: the users it
/// hits and the `nick!ident@host` of the IRC operator last seen opering from the host's address (GLINECommand.cc:208-221:
/// a current IRC operator is reached by the same two steps). A mask hitting a network service is refused outright.
fn checked(
    cx: &CommandCtx<'_>,
    mask: &UserHostMask,
    secs: u64,
) -> Result<(GlineCheck, usize, String), Reply> {
    let hits = mask_hits(&cx.ctx.net(), mask);
    if hits.service {
        return Err(vec![SERVICE.to_owned()]);
    }
    let nuh = cx.oper_ips.nuh_for_host(&mask.host, now_ms());
    let mut check = check_gline(mask, secs, hits.count);
    check.oper_ip = nuh.is_some();
    Ok((check, hits.count, nuh.unwrap_or_default().to_owned()))
}

/// What GLINE and FORCEGLINE do about a G-line on `mask` covering an address the IRC operator `nuh` opered from: send
/// it when the same oper sent it within the last five minutes, else stop and remember it.
fn oper_ip_step(cx: &mut CommandCtx<'_>, mask: &str, nuh: &str) -> OperIpStep {
    if cx.changline_exceptions.check_and_record(mask, now_ms()) {
        OperIpStep::Forced(OPER_IP_FORCED.to_owned())
    } else {
        OperIpStep::Stop(oper_ip_stop(nuh))
    }
}

/// A G-line about to be sent.
struct Planned {
    /// The mask: `user@host`, `$R<realname>` or `#channel`.
    mask: String,
    /// The length, in seconds.
    secs: u64,
    /// Whether it is a permanent channel G-line (sent for [`PERM_SECS`], stored without expiry).
    permanent: bool,
    /// The reason, without the user count.
    reason: String,
    /// How many users it hits now.
    affected: usize,
    /// Whether the reason starts with the user count (`[<n>] `); a channel G-line's does not.
    count_in_reason: bool,
}

/// Sends `p` from the member without waiting: once the network answers, the G-line is stored unless it was refused
/// (see the module documentation for an unanswered one) and the oper gets `pre` followed by the result. Returns the
/// lines to send now: the refusal of an over-long reason, else none.
fn send_gline(cx: &mut CommandCtx<'_>, pre: Reply, p: Planned) -> Reply {
    let order = GlineOrder {
        mask: p.mask.clone(),
        secs: p.secs,
        permanent: p.permanent,
        reason: p.reason,
        user_count: p.count_in_reason.then_some(p.affected),
        set_by: actor(cx),
    };
    let op = match prepare_set(order) {
        Ok(op) => op,
        Err(_) => {
            let mut lines = pre;
            lines.push(format!(
                "Gline reason can't be more than {MAX_REASON_LEN} characters"
            ));
            return lines;
        }
    };
    let command = cx.command.name;
    cx.defer(vec![op], move |ctx, results| {
        let mut lines = pre;
        for result in results {
            if let OpResult::Set(outcome) = result {
                lines.extend(set_lines(
                    ctx,
                    command,
                    &p.mask,
                    p.permanent,
                    p.secs,
                    p.affected,
                    outcome,
                ));
            }
        }
        lines
    })
}

/// The reply to the G-line on `mask` (`permanent`, or for `secs` seconds, hitting `affected` users) set by `command`.
fn set_lines(
    ctx: &Ctx,
    command: &str,
    mask: &str,
    permanent: bool,
    secs: u64,
    affected: usize,
    outcome: SetOutcome,
) -> Reply {
    match outcome {
        SetOutcome::ReasonTooLong => vec![format!(
            "Gline reason can't be more than {MAX_REASON_LEN} characters"
        )],
        SetOutcome::Refused(why) => {
            vec![format!("The network refused the G-line on {mask}: {why}")]
        }
        SetOutcome::StoreFailed { confirmed, error } => {
            log_store_failure(ctx, command, mask, &error);
            vec![if confirmed {
                format!("The G-line on {mask} is set, but storing it failed")
            } else {
                format!(
                    "No answer from the network about the G-line on {mask}, and storing it failed"
                )
            }]
        }
        SetOutcome::Set {
            confirmed: false,
            row,
        } => vec![format!(
            "No answer from the network about the G-line on {mask}; it may be set, so it is recorded (ID: {})",
            row.tracking_id
        )],
        SetOutcome::Set {
            confirmed: true,
            row,
        } => {
            let length = if permanent {
                "permanently".to_owned()
            } else {
                format!("for {}", format_duration(Duration::from_secs(secs)))
            };
            vec![format!(
                "G-line on {mask} set {length}, {affected} users affected (ID: {})",
                row.tracking_id
            )]
        }
    }
}

/// Deactivates the G-lines on `masks` from the member without waiting and, once the network has answered them all,
/// replies to the oper with what `reply` makes of the results: per mask, in order, `Ok` on confirmation (its stored
/// row is deleted then; a failure to delete it is only logged), else the line saying why not.
fn remove_glines(
    cx: &mut CommandCtx<'_>,
    masks: Vec<String>,
    reply: impl FnOnce(Vec<Result<(), String>>) -> Reply + Send + 'static,
) -> Reply {
    let command = cx.command.name;
    let ops = masks.iter().map(|m| gline::prepare_remove(m)).collect();
    cx.defer(ops, move |ctx, results| {
        let results = masks
            .iter()
            .zip(results)
            .map(|(mask, result)| match result {
                OpResult::Remove(outcome) => removal_result(ctx, command, mask, outcome),
                OpResult::Set(_) | OpResult::Plain(_) => Ok(()),
            })
            .collect();
        reply(results)
    })
}

/// What a removal of the G-line on `mask` by `command` came to: `Ok` on confirmation, else the line saying why not.
fn removal_result(
    ctx: &Ctx,
    command: &str,
    mask: &str,
    outcome: RemoveOutcome,
) -> Result<(), String> {
    match outcome {
        RemoveOutcome::Removed => Ok(()),
        RemoveOutcome::StoreFailed(e) => {
            log_store_failure(ctx, command, mask, &e);
            Ok(())
        }
        RemoveOutcome::Refused(why) => Err(format!(
            "The network refused to remove the G-line on {mask}: {why}"
        )),
        RemoveOutcome::TimedOut => Err(format!(
            "No answer from the network about removing the G-line on {mask}"
        )),
    }
}

/// Parses a `user@host` mask, or answers that the host is illegal.
fn parse_mask(mask: &str) -> Result<UserHostMask, Reply> {
    UserHostMask::parse(mask).map_err(|_| vec![crate::gline::BAD_HOST.to_owned()])
}

/// GCHAN's refusal of a channel name with a wildcard (`*` or `?`), which GNUWorld takes. REMGCHAN still takes one, so
/// an imported wildcard GCHAN can be removed.
const GCHAN_WILDCARD: &str = "GCHAN: Wildcards are not allowed in channel names";

/// Whether `name` is a channel GCHAN and REMGCHAN take, as GCHANCommand.cc:63 and REMGCHANCommand.cc:47 check it:
/// a name starting with `#`, at most [`CHANNEL_MAX`] long.
fn valid_channel(name: &str) -> bool {
    name.starts_with('#') && name.len() <= CHANNEL_MAX
}

/// GLINE <user@host|nick> [duration] <reason>.
pub fn gline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { gline(cx).await.unwrap_or_else(|r| r) })
}

async fn gline(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    let target = arg(cx, 0);
    // An illegal host is reported only once the reason is known to be there (a missing reason is the usage line).
    let (mask, parsed) = match plan_mask(target) {
        Ok((mask, parsed)) => (mask, Ok(parsed)),
        Err(MaskRefusal::BadHost) => (String::new(), Err(MaskRefusal::BadHost)),
        Err(MaskRefusal::NotUserHost) => {
            let Some(mask) = nick_mask(cx.ctx.net().state(), target) else {
                return Err(vec![format!(
                    "I can't find '{target}' online, please specify a host instead"
                )]);
            };
            // GLINECommand.cc:101-102.
            cx.chan_log(&format!("GLINE mask for {target} is {mask}"));
            let parsed = UserHostMask::parse(&mask).map_err(|_| MaskRefusal::BadHost);
            (mask, parsed)
        }
        Err(refusal) => return Err(vec![refusal.reason().to_owned()]),
    };
    let (secs, at) = length_and_reason_at(cx, 1)?;
    let Some(reason) = reason_from(cx, at).map(str::to_owned) else {
        return Err(syntax(cx));
    };
    let parsed = parsed.map_err(|r| vec![r.reason().to_owned()])?;
    let (check, affected, nuh) = checked(cx, &parsed, secs)?;
    let notes = gline_refusal(&check, || oper_ip_step(cx, &mask, &nuh))?;
    // GLINECommand.cc:285, once set: `GLINE <mask> <the words after the target>`.
    cx.chan_log(&format!("GLINE {mask} {}", cx.args[1..].join(" ")));
    Ok(send_gline(
        cx,
        notes,
        Planned {
            mask,
            secs,
            permanent: false,
            reason,
            affected,
            count_in_reason: true,
        },
    ))
}

/// FORCEGLINE [-fu] <user@host> [duration] <reason>.
pub fn forcegline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { forcegline(cx).await.unwrap_or_else(|r| r) })
}

async fn forcegline(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    let fu = arg(cx, 0).eq_ignore_ascii_case("-fu");
    let at = usize::from(fu);
    if cx.args.len() < at + 2 {
        return Err(syntax(cx));
    }
    // FORCEGLINE's `checkGline` rewrites an IPv4 host as GLINE's does.
    let target = crate::gline::fix_ipv4_mask(arg(cx, at));
    // Not `plan_mask`: FORCEGLINE has GNUWorld's own refusal wording (any `#` alike) and takes no nick or bare `@host`.
    if target.contains('#') {
        return Err(vec![
            "I don't think glining that host is such a good idea, lose the #".to_owned(),
        ]);
    }
    if target.starts_with('$') {
        return Err(vec!["Please use SGLINE to set that gline".to_owned()]);
    }
    if !target.contains('@') {
        return Err(vec![
            "GLINE: Please specify gline mask in the format: user@host".to_owned(),
        ]);
    }
    let smt = Level::from_i16(cx.oper.level).is_some_and(|l| l >= Level::Smt);
    if fu && !smt {
        return Err(vec!["Only SMT+ can use the -fu option".to_owned()]);
    }
    let (secs, reason_at) = length_and_reason_at(cx, at + 1)?;
    let Some(reason) = reason_from(cx, reason_at).map(str::to_owned) else {
        return Err(syntax(cx));
    };
    let parsed = parse_mask(&target)?;
    let (check, affected, nuh) = checked(cx, &parsed, secs)?;
    let notes = forcegline_refusal(&check, fu, smt, || oper_ip_step(cx, &target, &nuh))?;
    // FORCEGLINECommand.cc:119, 283: `FORCEGLINE [-fu ]<mask> <the words after the mask>`, once set.
    let flag = if fu { "-fu " } else { "" };
    cx.chan_log(&format!(
        "FORCEGLINE {flag}{target} {}",
        cx.args[at + 1..].join(" ")
    ));
    Ok(send_gline(
        cx,
        notes,
        Planned {
            mask: target,
            secs,
            permanent: false,
            reason,
            affected,
            count_in_reason: true,
        },
    ))
}

/// SGLINE [-rn] <user@host|realname> [duration] <reason>: a G-line past the usual limits; `-rn` G-lines a realname
/// (`$R` mask).
pub fn sgline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { sgline(cx).await.unwrap_or_else(|r| r) })
}

async fn sgline(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    let rn = arg(cx, 0).eq_ignore_ascii_case("-rn");
    let at = usize::from(rn);
    if cx.args.len() < at + 3 {
        return Err(syntax(cx));
    }
    let target = arg(cx, at).to_owned();
    let (mask, affected) = if rn {
        let mask = realname_mask(&target).map_err(|e| vec![e])?;
        let glob = mask.get(2..).unwrap_or_default();
        let net = cx.ctx.net();
        let hits = Hits::of(&net, &net.users_by_realname(glob));
        if hits.service {
            return Err(vec![SERVICE.to_owned()]);
        }
        (mask, hits.count)
    } else {
        if target.contains('#') {
            return Err(vec![
                "I don't think glining that host is such a good idea".to_owned(),
            ]);
        }
        if !target.contains('@') {
            return Err(vec![
                "GLINE: Please specify gline mask in the format of user@host".to_owned(),
            ]);
        }
        // checkSGline4 rewrites an IPv4 host as GLINE's does (ccontrol.cc:3111-3125).
        let target = crate::gline::fix_ipv4_mask(&target);
        let parsed = parse_mask(&target)?;
        let refusal = sgline_refusal(&parsed);
        if !refusal.is_empty() {
            return Err(refusal);
        }
        let hits = mask_hits(&cx.ctx.net(), &parsed);
        if hits.service {
            return Err(vec![SERVICE.to_owned()]);
        }
        (target, hits.count)
    };
    let (secs, reason_at) = length_and_reason_at(cx, at + 1)?;
    let Some(reason) = reason_from(cx, reason_at).map(str::to_owned) else {
        return Err(syntax(cx));
    };
    // SGLINECommand.cc:246-250: `SGLINE [-rn ]<mask> <the words after the mask>`.
    let flag = if rn { "-rn " } else { "" };
    cx.chan_log(&format!(
        "SGLINE {flag}{mask} {}",
        cx.args[at + 1..].join(" ")
    ));
    Ok(send_gline(
        cx,
        Vec::new(),
        Planned {
            mask,
            secs,
            permanent: false,
            reason,
            affected,
            count_in_reason: true,
        },
    ))
}

/// REMGLINE <user@host>.
pub fn remgline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { remgline(cx).await.unwrap_or_else(|r| r) })
}

async fn remgline(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    // GLINE sets address blocks written canonically only, so the one to remove is found under that form.
    let mask = canonical_block(arg(cx, 0));
    if let Some(refusal) = removal_refusal(&mask) {
        return Err(vec![refusal.reason().to_owned()]);
    }
    // REMGLINECommand.cc:78: `REMGLINE <mask> <the words after it>`.
    cx.chan_log(&format!(
        "REMGLINE {} {}",
        arg(cx, 0),
        cx.args.get(1..).unwrap_or_default().join(" ")
    ));
    Ok(remove_glines(
        cx,
        vec![mask.clone()],
        move |results| match results.into_iter().next() {
            Some(Err(e)) => vec![e],
            _ => vec![format!("Removal of gline succeeded: {mask}")],
        },
    ))
}

/// REMSGLINE [-fr] <mask>: removes the G-line on exactly `mask`, or with `-fr` every stored G-line `mask` matches.
pub fn remsgline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { remsgline(cx).await.unwrap_or_else(|r| r) })
}

async fn remsgline(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    let fr = arg(cx, 0).eq_ignore_ascii_case("-fr");
    let Some(target) = cx.args.get(usize::from(fr)).cloned() else {
        return Err(syntax(cx));
    };
    if target.starts_with('#') {
        return Err(vec![
            "Please use REMGCHAN to remove a BADCHAN gline".to_owned(),
        ]);
    }
    let mask = canonical_block(&target);
    // REMSGLINECommand.cc:76.
    let flag = if fr { "-fr " } else { "" };
    cx.chan_log(&format!("REMSGLINE {flag}{mask}"));
    let masks = if fr {
        match cx.store.glines().await {
            Ok(rows) => rows
                .into_iter()
                .map(|g| g.mask)
                .filter(|m| glob_match(&mask, m))
                .collect(),
            Err(e) => {
                log_failure(cx, &mask, &e);
                return Err(vec!["Error while reading the G-lines".to_owned()]);
            }
        }
    } else {
        vec![mask.clone()]
    };
    Ok(remove_glines(cx, masks, move |results| {
        let failed: Vec<String> = results.into_iter().filter_map(Result::err).collect();
        if !failed.is_empty() {
            return failed;
        }
        vec![format!("Removal of gline ({mask}) succeeded")]
    }))
}

/// SCANGLINE <mask> | ID <tracking id>: the stored G-lines in force that `mask` matches, or the one with that id.
pub fn scangline_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { scangline(cx).await })
}

/// One G-line of a SCANGLINE listing at `now` (unix ms).
fn scan_line(g: &GlineRecord, now: i64) -> String {
    let expires = match g.expires_at {
        Some(at) => format!(
            "[{}] {}",
            at / 1000,
            format_duration(Duration::from_millis(
                u64::try_from(at.saturating_sub(now)).unwrap_or(0)
            ))
        ),
        None => "never".to_owned(),
    };
    let ago = format_ago(
        u64::try_from(g.set_at).unwrap_or(0),
        u64::try_from(now).unwrap_or(0),
    );
    format!(
        "Host: {}, Expires: {expires}, Added by {} at [{}] {ago} ago",
        g.mask,
        g.set_by,
        g.set_at / 1000
    )
}

async fn scangline(cx: &mut CommandCtx<'_>) -> Reply {
    // SCANGLINECommand.cc:41.
    cx.chan_log_command();
    let now = now_ms();
    let rows = match cx.store.glines().await {
        Ok(rows) => rows,
        Err(e) => {
            log_failure(cx, "", &e);
            return vec!["Error while reading the G-lines".to_owned()];
        }
    };
    // ccontrol.cc:4143, 4176: only G-lines whose expiry is ahead; a permanent channel G-line (GNUWorld's 0) is not.
    let live = rows
        .into_iter()
        .filter(|g| g.expires_at.is_some_and(|at| at > now));
    if arg(cx, 0).eq_ignore_ascii_case("ID")
        && let Some(id) = cx.args.get(1)
    {
        let mut lines = vec![format!("-= Gline Search By ID: {id} =-")];
        lines.extend(
            live.filter(|g| g.tracking_id == *id)
                .map(|g| format!("{}, Reason: {}", scan_line(&g, now), g.reason)),
        );
        lines.push("-= End Of Gline Search =-".to_owned());
        return lines;
    }
    let pattern = arg(cx, 0);
    let (realname, hosts): (Vec<GlineRecord>, Vec<GlineRecord>) = live
        .filter(|g| glob_match(pattern, &g.mask))
        .partition(|g| g.mask.starts_with("$R"));
    let mut lines = vec!["-= Gline List =-".to_owned()];
    lines.extend(hosts.iter().map(|g| scan_line(g, now)));
    lines.push("-= RealName Gline List =-".to_owned());
    lines.extend(realname.iter().map(|g| format!("{}.", scan_line(g, now))));
    lines.push("-= End Of Gline List =-".to_owned());
    lines
}

/// GCHAN <#channel> <duration|-per> <reason>: G-lines a channel name, for a while or for good.
pub fn gchan_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { gchan(cx).await.unwrap_or_else(|r| r) })
}

async fn gchan(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    // GCHANCommand.cc:58.
    cx.chan_log_command();
    let channel = arg(cx, 0).to_owned();
    if !valid_channel(&channel) {
        return Err(vec![format!(
            "GCHAN: Please specify a legal channel name (must start with # and no longer than {CHANNEL_MAX} \
             characters)"
        )]);
    }
    // Not in GNUWorld: a wildcard would ban every matching channel on the network (`#*`: all of them).
    if channel.contains(['*', '?']) {
        return Err(vec![GCHAN_WILDCARD.to_owned()]);
    }
    let mut lines = Vec::new();
    let (secs, permanent, reason_at) = if arg(cx, 1).eq_ignore_ascii_case("-per") {
        (PERM_SECS, true, 2)
    } else {
        let (secs, at) = length_and_reason_at(cx, 1)?;
        if at == 1 {
            lines.push(format!(
                "No duration was set, using {secs} seconds by default"
            ));
        }
        (secs, false, at)
    };
    let Some(reason) = cx
        .rest(reason_at)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
    else {
        return Err(syntax(cx));
    };
    let affected = cx
        .ctx
        .net()
        .state()
        .channels
        .get(&casefold(&channel))
        .map_or(0, |c| c.members.len());
    Ok(send_gline(
        cx,
        lines,
        Planned {
            mask: channel,
            secs,
            permanent,
            reason,
            affected,
            count_in_reason: false,
        },
    ))
}

/// REMGCHAN <#channel>.
pub fn remgchan_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { remgchan(cx).await.unwrap_or_else(|r| r) })
}

async fn remgchan(cx: &mut CommandCtx<'_>) -> Result<Reply, Reply> {
    let channel = arg(cx, 0).to_owned();
    if !valid_channel(&channel) {
        return Err(vec![format!(
            "Invalid channel name. It must begin with # and can't be more than {CHANNEL_MAX} characters in length."
        )]);
    }
    // REMGCHANCommand.cc:54.
    cx.chan_log_command();
    Ok(remove_glines(
        cx,
        vec![channel.clone()],
        move |results| match results.into_iter().next() {
            Some(Err(e)) => vec![e],
            _ => vec![format!("Removal of gline succeeded: {channel}")],
        },
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
