//! Oper management: ADDUSER, REMUSER, MODUSER, ADDCOMMAND, REMCOMMAND, SUSPEND, UNSUSPEND and LISTUSERS, and the
//! expiry of suspensions.
//!
//! Every check that can refuse a command runs before its first write, so a refused command changes nothing; MODUSER
//! in particular validates all of its options and then applies them in one update (preceded, for `-ua`, by one
//! statement dropping the rights overrides, so a failure there leaves the oper untouched); an unknown MODUSER option is
//! answered and skipped, as in GNUWorld. Who may manage whom is decided by [`may_manage`] and the per-command rules in
//! [`access`](crate::access): below SMT only a lower level (and, except for SUSPEND and UNSUSPEND, only opers of the
//! actor's server), from SMT up anything but a higher level; a CODER may remove any oper and reset or set any oper's
//! rights and level. The replies are GNUWorld's, each command with its own wording, with "account" where GNUWorld
//! spoke of passwords and handles.
//!
//! # Rights overrides
//!
//! ADDCOMMAND and REMCOMMAND keep the per-oper overrides minimal: ADDCOMMAND drops a deny override when the oper's
//! level already holds the command and grants it otherwise; REMCOMMAND drops a grant override when the level does not
//! hold the command and denies it otherwise. MODUSER `-ua` drops every override, so the oper holds exactly the rights
//! of its level (GNUWorld's "update access from level").

use rustworld_core::BoxFuture;
use rustworld_util::irc::{ACCOUNT_MAX, valid_account};
use rustworld_util::mask::{PickError, pick_by_name};
use rustworld_util::time::{now_unix_ms, parse_duration};
use tracing::Level as LogLevel;

use crate::access::{
    ADDCOMMAND, CommandInfo, Level, MODUSER, REMCOMMAND, SUSPEND, UNSUSPEND, has_right,
    may_adduser, may_bulk, may_grant, may_manage, may_moduser, may_remuser, may_set_server,
    may_update_access, may_update_level, resolve, right_name, suspended, usage,
};
use crate::commands::{CommandCtx, Reply};
use crate::store::{NewOper, Oper, OperPatch, Store, StoreError, Suspension};

/// The one-line reply of a refused command.
type Refusal = String;

/// The level of `oper`. The table only holds levels 1 to 5; anything else would be read as the lowest.
fn level_of(oper: &Oper) -> Level {
    Level::from_i16(oper.level).unwrap_or(Level::Uhs)
}

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// The usage line of the running command.
fn syntax(cx: &CommandCtx<'_>) -> Refusal {
    usage(cx.command, cx.store.snapshot())
}

/// Logs a failed write of the running command to the module's log target.
fn log_failure(cx: &CommandCtx<'_>, what: &str, e: &StoreError) {
    let text = format!("{} {what}: {e}", cx.command.name);
    cx.ctx.log_event(LogLevel::WARN, None, &text);
}

/// The nick of the client running the command.
fn actor_nick<'c>(cx: &'c CommandCtx<'_>) -> &'c str {
    cx.net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str())
}

/// The server of `names` that `pattern` names ([`pick_by_name`]), or the refusal to reply; a mask matching several
/// servers is refused so a careless mask cannot tie an oper to a server nobody meant.
fn pick_server(pattern: &str, names: &[String]) -> Result<String, Refusal> {
    match pick_by_name(pattern, names.iter().map(String::as_str)) {
        Ok(name) => Ok(name.to_owned()),
        Err(PickError::NotFound) => Err(format!(
            "I can't find a server that matches '{pattern}' in the database (add it with ADDSERVER or LEARNNET)"
        )),
        Err(PickError::Ambiguous(several)) => Err(format!(
            "'{pattern}' matches several servers: {}",
            several.join(", ")
        )),
    }
}

/// The tracked server `pattern` names (see [`pick_server`]); the outer error is a failed read of the server table.
async fn find_server(store: &Store, pattern: &str) -> Result<Result<String, Refusal>, StoreError> {
    let names: Vec<String> = store.servers().await?.into_iter().map(|s| s.name).collect();
    Ok(pick_server(pattern, &names))
}

/// The reply of a command's work: its lines, or its refusal as the only line.
fn reply_of(result: Result<Reply, Refusal>) -> Reply {
    result.unwrap_or_else(|refusal| vec![refusal])
}

/// ADDUSER <account> <level> [server]: adds an oper, on the actor's server unless an SMT+ names one.
pub(crate) fn adduser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(adduser(cx).await) })
}

async fn adduser(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let (Some(account), Some(level)) = (args.first(), args.get(1)) else {
        return Err(syntax(cx));
    };
    if !valid_account(account) {
        if account.len() > ACCOUNT_MAX {
            return Err(format!(
                "Oper name can't be more than {ACCOUNT_MAX} characters in length."
            ));
        }
        return Err(format!("'{account}' is not a valid account name"));
    }
    if let Some(o) = cx.store.oper_by_account(account) {
        return Err(format!(
            "Oper '{}' already exists in my database, please change the oper handle and try again.",
            o.account
        ));
    }
    let Some(level) = Level::parse(level) else {
        return Err("Illegal oper type; types are: uhs, oper, admin, smt and coder".to_owned());
    };
    if level == Level::Admin && args.get(2).is_none() {
        return Err("When adding a new admin, you must specify a server.".to_owned());
    }
    let actor = cx.oper;
    may_adduser(actor, level)?;
    let server = match args.get(2) {
        None => actor.server.clone(),
        Some(pattern) => {
            may_set_server(actor)?;
            match find_server(cx.store, pattern).await {
                Ok(found) => Some(found?),
                Err(e) => {
                    log_failure(cx, account, &e);
                    return Err("Error while adding the new oper.".to_owned());
                }
            }
        }
    };
    // The oper is the account with its ID (see `Snapshot::identify`): from a client logged in to it now, else looked
    // up (the policy backend, then the channel service).
    let online = cx
        .net
        .users
        .values()
        .filter(|u| {
            u.account
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(account))
        })
        .find_map(|u| i64::try_from(u.account_meta.id).ok().filter(|id| *id > 0));
    let account_id = match online {
        Some(id) => id,
        None => match cx.ctx.account_id(account).await {
            Ok(id) => i64::try_from(id).map_err(|_| {
                format!("{account} must be logged in to an account with an ID to be added (ID {id} out of range)")
            })?,
            Err(e) => {
                return Err(format!(
                    "{account} must be logged in to an account with an ID to be added ({e})"
                ));
            }
        },
    };
    let new = NewOper {
        account: account.clone(),
        account_id: Some(account_id),
        level: level.as_i16(),
        server,
        email: None,
        created_by: Some(actor.account.clone()),
        at: now_ms(),
    };
    match cx.store.add_oper(&new).await {
        Ok(_) => Ok(vec!["Oper successfully added.".to_owned()]),
        Err(e) => {
            log_failure(cx, account, &e);
            Err("Error while adding the new oper.".to_owned())
        }
    }
}

/// REMUSER <account>: removes an oper and its rights. Its clients lose access with the next message, as the gate
/// reads the cache the removal updates.
pub(crate) fn remuser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(remuser(cx).await) })
}

async fn remuser(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let Some(account) = cx.args.first() else {
        return Err(syntax(cx));
    };
    let Some(target) = cx.store.oper_by_account(account) else {
        return Err(format!(
            "Oper {account} does not exist in database, check your handle and try again"
        ));
    };
    may_remuser(cx.oper, level_of(target), target.server.as_deref())?;
    let key = target.account.clone();
    match cx.store.remove_oper(&key).await {
        Ok(()) => Ok(vec![format!("Successfully deleted oper: {account}")]),
        Err(e) => {
            log_failure(cx, &key, &e);
            Err(format!("Error while deleting oper: {account}"))
        }
    }
}

/// MODUSER <account> <options...>: changes an oper's server (`-s`), need-op (`-op`), auto-op (`-autoop`), log
/// (`-gl`) and message type (`-mt`) flags, e-mail (`-e`) and level (`-uf`), or resets its rights (`-ua`).
pub(crate) fn moduser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(moduser(cx).await) })
}

/// One `on`/`off` value, any case.
fn on_off(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("on") {
        Some(true)
    } else if value.eq_ignore_ascii_case("off") {
        Some(false)
    } else {
        None
    }
}

/// `on` or `off`.
fn on_off_word(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// What a MODUSER line will change, once every option has been checked.
#[derive(Default)]
struct ModPlan {
    patch: OperPatch,
    /// Drop every rights override (`-ua`).
    reset_rights: bool,
    /// The reply line of each option, in order.
    lines: Vec<String>,
}

async fn moduser(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let Some(account) = args.first() else {
        return Err(syntax(cx));
    };
    let Some(target) = cx.store.oper_by_account(account).cloned() else {
        return Err(format!("{account} isn't on my access list"));
    };
    if args.len() < 2 {
        return Err(syntax(cx));
    }
    let actor = cx.oper;
    let target_level = level_of(&target);
    let target_server = target.server.as_deref();
    may_moduser(actor, &target)?;
    let smt = actor.level >= Level::Smt.as_i16();
    let name = &target.account;
    let mut plan = ModPlan::default();
    let mut i = 1;
    while let Some(option) = args.get(i) {
        let value = args.get(i + 1).map(String::as_str);
        i += 2;
        match option.to_ascii_lowercase().as_str() {
            "-s" => {
                let pattern = value.ok_or("-s option must get a server")?;
                if !smt {
                    return Err("Sorry, only SMT+ users can change an admins' server".to_owned());
                }
                let server = match find_server(cx.store, pattern).await {
                    Ok(found) => found?,
                    Err(e) => {
                        log_failure(cx, name, &e);
                        return Err(format!("Error while associating {name} with {pattern}"));
                    }
                };
                if target_server.is_some_and(|s| s.eq_ignore_ascii_case(&server)) {
                    plan.lines
                        .push(format!("{name} already is associated with {server}"));
                } else {
                    plan.lines
                        .push(format!("{name} has been associated with {server}"));
                    plan.patch.server = Some(Some(server));
                }
            }
            "-op" => {
                // Without need-op an oper's commands work from a client that is not an IRC operator, so only SMT+
                // may turn it off; an ADMIN may turn it on for the opers it manages (not for itself).
                let admin = actor.level >= Level::Admin.as_i16();
                if !smt && !admin {
                    return Err("Sorry, the needop flag is required.".to_owned());
                }
                let value = value.ok_or("-op option must get on/off")?;
                let on = on_off(value)
                    .ok_or_else(|| format!("unknown option {value} for -op must be on/off"))?;
                let manages = may_manage(actor, target_level, target_server, &MODUSER).is_ok();
                if !smt && (!on || !manages) {
                    return Err("Sorry, the needop flag is required.".to_owned());
                }
                plan.patch.need_op = Some(on);
                plan.lines.push(format!(
                    "NeedOp has been turned {} for {name}",
                    on_off_word(on)
                ));
            }
            "-autoop" => {
                let value = value.ok_or("-autoop option must get on/off")?;
                let on = on_off(value)
                    .ok_or_else(|| format!("unknown option {value}. -autoop must be on/off"))?;
                if on && !smt {
                    return Err("-autoop can only be turned on by SMT+".to_owned());
                }
                plan.patch.auto_op = Some(on);
                plan.lines.push(format!(
                    "AutoOp has been turned {} for {name}",
                    on_off_word(on)
                ));
            }
            "-gl" => {
                let value = value.ok_or("-gl option must get on/off")?;
                let on = on_off(value)
                    .ok_or_else(|| format!("unknown option {value} for -gl must be on/off"))?;
                if on && target_level < Level::Admin && !smt {
                    return Err("-gl can only be set for ADMINS+".to_owned());
                }
                plan.patch.get_logs = Some(on);
                plan.lines.push(format!(
                    "getLogs have been turned {} for {name}",
                    on_off_word(on)
                ));
            }
            "-mt" => {
                let value = value.ok_or("-mt option must get message type")?;
                // `on` means NOTICEs; GNUWorld's n/notice and m/message are understood too.
                let notice = match value.to_ascii_lowercase().as_str() {
                    "on" | "n" | "notice" => true,
                    "off" | "m" | "message" => false,
                    _ => {
                        return Err(format!(
                            "unknown option {value} for -mt must be n/m/notice/message"
                        ));
                    }
                };
                plan.patch.use_notice = Some(notice);
                let kind = if notice { "NOTICES" } else { "MESSAGES" };
                plan.lines.push(format!("{name} will now get {kind}"));
            }
            "-e" => {
                let email = value.ok_or("-e option requires an e-mail address.")?;
                plan.patch.email = Some(Some(email.to_owned()));
                plan.lines
                    .push(format!("Successfully updated e-mail address for {name}."));
            }
            "-uf" => {
                let value = value.ok_or("-uf option must get an argument.")?;
                // GNUWorld offers no UHS here: an oper is not demoted to UHS.
                let new = Level::parse(value)
                    .filter(|l| *l != Level::Uhs)
                    .ok_or("Bad option for -uf, must be CODER, SMT, ADMIN or OPER".to_owned())?;
                may_update_level(actor, new)?;
                plan.patch.level = Some(new.as_i16());
                plan.lines
                    .push(format!("Successfully updated flags for {name}."));
            }
            "-ua" => {
                // A flag without a value.
                i -= 1;
                may_update_access(actor, target_level)?;
                plan.reset_rights = true;
                plan.lines
                    .push(format!("Successfully updated access level for {name}."));
            }
            _ => {
                // Skipped on its own, as GNUWorld does; the options around it still apply.
                i -= 1;
                plan.lines.push(format!("Unknown option {option}"));
            }
        }
    }
    if plan.patch == OperPatch::default() && !plan.reset_rights {
        // Only unknown options: nothing to write.
        return Ok(plan.lines);
    }
    let failed = format!("Error while updating {name}");
    // The rights go first, in one statement: if that fails, nothing else has changed.
    if plan.reset_rights
        && let Err(e) = cx.store.clear_rights(target.id).await
    {
        log_failure(cx, name, &e);
        return Err(failed);
    }
    if let Err(e) = cx
        .store
        .update_oper(name, &plan.patch, &actor.account, now_ms())
        .await
    {
        log_failure(cx, name, &e);
        return Err(failed);
    }
    Ok(plan.lines)
}

/// The level a bulk flag (`-allopers`, `-alladmins`, `-allsmts`, `-allcoders`, any case) names.
fn bulk_level(word: &str) -> Option<Level> {
    [
        ("-allopers", Level::Oper),
        ("-alladmins", Level::Admin),
        ("-allsmts", Level::Smt),
        ("-allcoders", Level::Coder),
    ]
    .into_iter()
    .find(|(flag, _)| flag.eq_ignore_ascii_case(word))
    .map(|(_, level)| level)
}

/// Whom an ADDCOMMAND or REMCOMMAND applies to.
enum Targets {
    /// One named oper.
    One(Oper),
    /// The opers a bulk flag selects.
    Bulk(Vec<Oper>),
}

/// The opers a bulk flag selects, ordered by account: for a grant (`add`) those at or above the flag's level, for a
/// removal those at or below it, as GNUWorld selects them. `-allopers` grants to every oper (UHS included) and
/// `-allcoders` removes from every oper. Only a CODER uses the bulk flags, and a CODER manages every level, its own
/// included, so no oper is left out.
fn bulk_targets(store: &Store, level: Level, add: bool) -> Vec<Oper> {
    store
        .opers()
        .filter(|o| {
            let l = level_of(o);
            match (add, level) {
                (true, Level::Oper) | (false, Level::Coder) => true,
                (true, _) => l >= level,
                (false, _) => l <= level,
            }
        })
        .cloned()
        .collect()
}

/// The oper `word` names, or the refusal.
fn named_oper(cx: &CommandCtx<'_>, word: &str) -> Result<Oper, Refusal> {
    cx.store
        .oper_by_account(word)
        .cloned()
        .ok_or_else(|| format!("I can't find oper {word}"))
}

/// The bulk flag `word` names, if it is one; refused unless the actor is a CODER.
fn bulk_flag(cx: &CommandCtx<'_>, word: &str) -> Result<Option<Level>, Refusal> {
    match bulk_level(word) {
        Some(level) => {
            may_bulk(cx.oper).map_err(|e| format!("{word}: {e}"))?;
            Ok(Some(level))
        }
        None => Ok(None),
    }
}

/// The name of the bulk flag of `level`.
fn bulk_name(level: Level) -> &'static str {
    match level {
        Level::Uhs | Level::Oper => "-allopers",
        Level::Admin => "-alladmins",
        Level::Smt => "-allsmts",
        Level::Coder => "-allcoders",
    }
}

/// ADDCOMMAND [-fr] <account|-allopers|-alladmins|-allsmts|-allcoders> <command>: gives opers a command beyond
/// their level. `-fr` adds it below the command's minimum level (SMT+).
pub(crate) fn addcommand_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(addcommand(cx).await) })
}

/// The refusal of a grant below a command's minimum level; SMT+ also learn about `-fr`.
fn below_min_level(actor: &Oper, refusal: &str) -> String {
    if actor.level >= Level::Smt.as_i16() {
        format!("{refusal}, use \u{2}-fr\u{2} if you still want to add it")
    } else {
        refusal.to_owned()
    }
}

async fn addcommand(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let forced = args.first().is_some_and(|a| a.eq_ignore_ascii_case("-fr"));
    let mut at = usize::from(forced);
    // Several bulk flags may be given; the widest (lowest) one decides, as in GNUWorld.
    let mut flags: Vec<Level> = Vec::new();
    while let Some(word) = args.get(at) {
        let Some(level) = bulk_flag(cx, word)? else {
            break;
        };
        flags.push(level);
        at += 1;
    }
    let widest = flags.iter().min().copied();
    let named = match widest {
        Some(_) => None,
        None => {
            let Some(who) = args.get(at) else {
                return Err(syntax(cx));
            };
            at += 1;
            Some(named_oper(cx, who)?)
        }
    };
    let Some(word) = args.get(at) else {
        return Err(syntax(cx));
    };
    let Some(command) = resolve(word, cx.store.snapshot()) else {
        return Err(format!("Command '{word}' does not exist!"));
    };
    let actor = cx.oper;
    // A CODER may hand out any command, even one it was denied.
    if actor.level < Level::Coder.as_i16() && !has_right(actor, command.name, cx.store.snapshot()) {
        return Err("You must have access to a command in order to add it.".to_owned());
    }
    let mut lines = Vec::new();
    let (opers, bulk) = match (named, widest) {
        (Some(o), _) => {
            may_manage(actor, level_of(&o), o.server.as_deref(), &ADDCOMMAND)?;
            (vec![o], false)
        }
        (None, Some(widest)) => {
            flags.sort_unstable();
            flags.dedup();
            for &level in flags.iter().filter(|l| **l > widest) {
                lines.push(format!(
                    "No need to specify {} if you specified {}",
                    bulk_name(level),
                    bulk_name(widest)
                ));
            }
            (bulk_targets(cx.store, widest, true), true)
        }
        (None, None) => return Err(syntax(cx)),
    };
    let mut min_level_sent = false;
    let mut count = 0usize;
    for target in opers {
        let snapshot = cx.store.snapshot();
        if let Err(refusal) = may_grant(actor, command, level_of(&target), snapshot) {
            // The actor may hand out the command (checked above), so the refusal is the minimum level.
            if forced {
                if actor.level < Level::Smt.as_i16() {
                    return Err("Only SMT+ can force the addition of a command".to_owned());
                }
            } else {
                let refusal = below_min_level(actor, refusal);
                if !bulk {
                    return Err(refusal);
                }
                if !min_level_sent {
                    lines.push(refusal);
                    min_level_sent = true;
                }
                continue;
            }
        }
        if has_right(&target, command.name, snapshot) {
            if !bulk {
                return Err(format!(
                    "{} already has access to '{}'",
                    target.account, command.name
                ));
            }
            continue;
        }
        let written = if level_holds(&target, command) {
            cx.store.clear_right(target.id, right_name(command)).await
        } else {
            cx.store
                .set_right(target.id, right_name(command), true)
                .await
        };
        if let Err(e) = written {
            log_failure(cx, &target.account, &e);
            lines.push(format!("Error while adding command for {}", target.account));
            if !bulk {
                return Ok(lines);
            }
            continue;
        }
        lines.push(format!(
            "Successfully added the command for {}",
            target.account
        ));
        if forced {
            let text = format!(
                "{} is using -fr to add '{}' to {}",
                actor_nick(cx),
                command.name,
                target.account
            );
            cx.ctx.log_event(LogLevel::INFO, None, &text);
        }
        count += 1;
    }
    if bulk {
        lines.push(format!("Gave {} access to {count} users", command.name));
    }
    Ok(lines)
}

/// Whether `oper`'s level holds `command` without an override.
fn level_holds(oper: &Oper, command: &CommandInfo) -> bool {
    oper.level >= command.level.as_i16()
}

/// REMCOMMAND's refusal to take ADDCOMMAND from a CODER.
const ADDCOMMAND_GUARD: &str = "You can't remove the ADDCOMMAND command from a coder.";

/// REMCOMMAND <account|-allopers|-alladmins|-allsmts|-allcoders> <command>: takes a command away from opers.
pub(crate) fn remcommand_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(remcommand(cx).await) })
}

async fn remcommand(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let (Some(who), Some(word)) = (args.first(), args.get(1)) else {
        return Err(syntax(cx));
    };
    let targets = match bulk_flag(cx, who)? {
        Some(level) => Targets::Bulk(bulk_targets(cx.store, level, false)),
        None => Targets::One(named_oper(cx, who)?),
    };
    let Some(command) = resolve(word, cx.store.snapshot()) else {
        return Err(format!("Command {word} does not exist!"));
    };
    let actor = cx.oper;
    let (opers, bulk) = match targets {
        Targets::One(o) => {
            if o.id == actor.id {
                return Err("You can't remove your own command access!".to_owned());
            }
            may_manage(actor, level_of(&o), o.server.as_deref(), &REMCOMMAND)?;
            (vec![o], false)
        }
        Targets::Bulk(opers) => (opers, true),
    };
    let mut lines = Vec::new();
    let mut count = 0usize;
    let mut guard_sent = false;
    for target in opers {
        // A CODER keeps ADDCOMMAND, so the rights can always be handed out again.
        if command.name == "ADDCOMMAND" && level_of(&target) == Level::Coder {
            if !bulk {
                return Err(ADDCOMMAND_GUARD.to_owned());
            }
            if !guard_sent {
                lines.push(ADDCOMMAND_GUARD.to_owned());
                guard_sent = true;
            }
            continue;
        }
        if !has_right(&target, command.name, cx.store.snapshot()) {
            if !bulk {
                return Err(format!(
                    "{} doesn't have access to {}",
                    target.account, command.name
                ));
            }
            continue;
        }
        let written = if level_holds(&target, command) {
            cx.store
                .set_right(target.id, right_name(command), false)
                .await
        } else {
            cx.store.clear_right(target.id, right_name(command)).await
        };
        if let Err(e) = written {
            log_failure(cx, &target.account, &e);
            lines.push(format!(
                "Error while removing command from {}",
                target.account
            ));
            if !bulk {
                return Ok(lines);
            }
            continue;
        }
        lines.push(format!(
            "Successfully removed the command from {}",
            target.account
        ));
        count += 1;
    }
    if bulk {
        lines.push(format!(
            "Removed {} access from {count} users",
            command.name
        ));
    }
    Ok(lines)
}

/// SUSPEND <account> <duration> [-l level] <reason>: suspends an oper; with `-l` only an oper of that level or above
/// may lift it early.
pub(crate) fn suspend_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(suspend(cx).await) })
}

async fn suspend(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let (Some(account), Some(duration), Some(third)) = (args.first(), args.get(1), args.get(2))
    else {
        return Err(syntax(cx));
    };
    let Some(target) = cx.store.oper_by_account(account).cloned() else {
        return Err(format!("{account} isn't on my access list"));
    };
    let actor = cx.oper;
    may_manage(actor, level_of(&target), target.server.as_deref(), &SUSPEND)?;
    let now = now_ms();
    if suspended(&target, now) {
        return Err(format!("{account} is already suspended"));
    }
    let length = match parse_duration(duration) {
        Ok(d) if !d.is_zero() => d,
        _ => return Err("Invalid duration!".to_owned()),
    };
    let (level, reason_at) = if third.eq_ignore_ascii_case("-l") {
        let Some(word) = args.get(3) else {
            return Err(syntax(cx));
        };
        // GNUWorld offers no UHS suspend level.
        let Some(level) = Level::parse(word).filter(|l| *l != Level::Uhs) else {
            return Err("Invalid suspend level must be OPER, ADMIN, SMT or CODER".to_owned());
        };
        if level.as_i16() > actor.level {
            return Err("You can't suspend at a level higher than your own!".to_owned());
        }
        (Some(level.as_i16()), 4)
    } else {
        (None, 2)
    };
    let Some(reason) = cx.rest(reason_at) else {
        return Err(syntax(cx));
    };
    let length_ms = i64::try_from(length.as_millis()).unwrap_or(i64::MAX);
    let patch = OperPatch {
        suspension: Some(Some(Suspension {
            until: now.saturating_add(length_ms),
            level,
            by: actor.account.clone(),
            reason: reason.to_owned(),
        })),
        ..OperPatch::default()
    };
    match cx
        .store
        .update_oper(&target.account, &patch, &actor.account, now)
        .await
    {
        Ok(_) => Ok(vec![format!("{account} has been suspended")]),
        Err(e) => {
            log_failure(cx, &target.account, &e);
            Err(format!("Error while suspending {account}"))
        }
    }
}

/// UNSUSPEND <account>: lifts a suspension, if the actor is at or above its level.
pub(crate) fn unsuspend_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(unsuspend(cx).await) })
}

async fn unsuspend(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let Some(account) = cx.args.first() else {
        return Err(syntax(cx));
    };
    let Some(target) = cx.store.oper_by_account(account).cloned() else {
        return Err(format!("{account} isn't on my access list"));
    };
    let actor = cx.oper;
    may_manage(
        actor,
        level_of(&target),
        target.server.as_deref(),
        &UNSUSPEND,
    )?;
    if target.suspend_level.is_some_and(|l| l > actor.level) {
        return Err("The suspend level is set to a higher level than yours".to_owned());
    }
    let now = now_ms();
    if !suspended(&target, now) {
        return Err(format!("{account} is not suspended"));
    }
    let patch = OperPatch {
        suspension: Some(None),
        ..OperPatch::default()
    };
    match cx
        .store
        .update_oper(&target.account, &patch, &actor.account, now)
        .await
    {
        Ok(_) => Ok(vec![format!("{account} has been unsuspended")]),
        Err(e) => {
            log_failure(cx, &target.account, &e);
            Err(format!("Error while unsuspending {account}"))
        }
    }
}

/// Who [`expire_suspensions`] records as the last updater.
const EXPIRY: &str = "suspension expiry";

/// Lifts every suspension that has ended by `now` (unix ms), in the database and the cache. Returns the log lines: one
/// per failure, then GNUWorld's count of the lifted suspensions if there were any.
///
/// Its caller is the module's maintenance timer, which runs every `maintenance_interval`.
pub(crate) async fn expire_suspensions(store: &mut Store, now: i64) -> Vec<String> {
    let expired: Vec<String> = store
        .opers()
        .filter(|o| o.suspended_until.is_some_and(|until| until <= now))
        .map(|o| o.account.clone())
        .collect();
    let patch = OperPatch {
        suspension: Some(None),
        ..OperPatch::default()
    };
    let mut lines = Vec::new();
    let mut lifted = 0;
    for account in expired {
        match store.update_oper(&account, &patch, EXPIRY, now).await {
            Ok(_) => lifted += 1,
            Err(e) => lines.push(format!(
                "[Refresh Suspend] - error lifting the suspension of {account}: {e}"
            )),
        }
    }
    if lifted > 0 {
        lines.push(format!("[Refresh Suspend] - {lifted} expired"));
    }
    lines
}

/// Opers per LISTUSERS line.
const LISTUSERS_PER_LINE: usize = 2;

/// LISTUSERS [-l level]...: lists the opers with their level, two per line; `-l` (repeatable) keeps those levels.
pub(crate) fn listusers_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(listusers(cx)) })
}

fn listusers(cx: &CommandCtx<'_>) -> Result<Reply, Refusal> {
    let mut wanted: Vec<Level> = Vec::new();
    let mut words = cx.args.iter();
    while let Some(word) = words.next() {
        // Other words are skipped, as GNUWorld does.
        if word.eq_ignore_ascii_case("-l") {
            let value = words
                .next()
                .ok_or("-l option must get the level of the oper to show")?;
            let level = Level::parse(value).ok_or_else(|| {
                format!("invalid oper level {value}, valid options are: coder/smt/admin/oper/uhs")
            })?;
            wanted.push(level);
        }
    }
    let entries: Vec<String> = cx
        .store
        .opers()
        .filter(|o| wanted.is_empty() || wanted.contains(&level_of(o)))
        .map(|o| format!("User: {} Level: {}", o.account, level_of(o)))
        .collect();
    let mut lines: Reply = entries
        .chunks(LISTUSERS_PER_LINE)
        .map(|pair| pair.join(","))
        .collect();
    lines.push(format!("Finished listing {} users", entries.len()));
    Ok(lines)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
