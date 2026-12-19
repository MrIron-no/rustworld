//! Oper management: ADDUSER, REMUSER, MODUSER, ADDCOMMAND, REMCOMMAND, SUSPEND, UNSUSPEND and LISTUSERS, and the
//! expiry of suspensions.
//!
//! Every check that can refuse a command runs before its first write, so a refused command changes nothing, except
//! MODUSER, which applies its options one at a time as GNUWorld does (MODUSERCommand.cc:87-497): each option is
//! written and answered on its own, and a refusal that ends the line leaves the options before it applied. ADDUSER
//! cuts the new oper's access-mask rights to its adder's (ADDUSERCommand.cc:115). REMUSER names the clients that lose
//! access and tells them. Who may manage whom is decided by [`may_manage`] and the per-command rules in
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
use rustworld_util::mask::glob_match;
use rustworld_util::time::{now_unix_ms, parse_duration};
use tracing::Level as LogLevel;

use crate::access::{
    ADDCOMMAND, CommandInfo, Level, REMCOMMAND, SUSPEND, UNSUSPEND, has_right, may_adduser,
    may_bulk, may_grant, may_manage, may_moduser, may_remuser, may_set_server, may_update_access,
    may_update_level, resolve, right_name, suspended, usage,
};
use crate::commands::{CommandCtx, Reply, tell};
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

/// The server of `names` that `pattern` names, as GNUWorld's `expandDbServer` (ccontrol.cc:4391-4399): the first, in
/// name order, that the pattern matches as a mask; `None` if none does.
fn pick_server(pattern: &str, names: &[String]) -> Option<String> {
    let mut names: Vec<&String> = names.iter().collect();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names.into_iter().find(|n| glob_match(pattern, n)).cloned()
}

/// The tracked server `pattern` names (see [`pick_server`]); the error is a failed read of the server table.
async fn find_server(store: &Store, pattern: &str) -> Result<Option<String>, StoreError> {
    let names: Vec<String> = store.servers().await?.into_iter().map(|s| s.name).collect();
    Ok(pick_server(pattern, &names))
}

/// The reply of a command's work: its lines, or its refusal as the only line.
fn reply_of(result: Result<Reply, Refusal>) -> Reply {
    result.unwrap_or_else(|refusal| vec![refusal])
}

/// The longest oper name GNUWorld takes (`User::MaxName`, Constants.h:44).
pub(crate) const USER_MAX_NAME: usize = 32;

/// The longest server name GNUWorld takes (`server::MaxName`, Constants.h:36).
pub(crate) const SERVER_MAX_NAME: usize = 63;

/// The rights GNUWorld checks against an oper's `access` mask (every command registered without `secondAccess`,
/// ccontrol.cc:224-547), by right name ([`right_name`]): the ones ADDUSER cuts to the adder's.
const ACCESS_MASK_RIGHTS: &[&str] = &[
    "HELP",
    "INVITE",
    "JUPE",
    "MODE",
    "GLINE",
    "SCANGLINE",
    "REMGLINE",
    "CLEARCHAN",
    "TRANSLATE",
    "WHOIS",
    "KICK",
    "CHANINFO",
    "ADDUSER",
    "REMUSER",
    "ADDCOMMAND",
    "REMCOMMAND",
    "SUSPEND",
    "UNSUSPEND",
    "MODUSER",
    "MODERATE",
    "UNMODERATE",
    "OP",
    "DEOP",
    "ADDSERVER",
];

/// ADDUSER <account> <level> [server]: adds an oper, on the actor's server unless an SMT+ names one.
pub(crate) fn adduser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reply_of(adduser(cx).await) })
}

async fn adduser(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let (Some(account), Some(level)) = (args.first(), args.get(1)) else {
        return Err(syntax(cx));
    };
    // ADDUSERCommand.cc:49-55, User::MaxName (Constants.h:44).
    if account.len() > USER_MAX_NAME {
        return Err(format!(
            "Oper name can't be more than {USER_MAX_NAME} characters in length."
        ));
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
    // ADDUSERCommand.cc:112, before the permission checks.
    cx.chan_log(&format!("ADDUSER {account} {}", args[1]));
    let actor = cx.oper;
    may_adduser(actor, level)?;
    let server = match args.get(2) {
        None => actor.server.clone(),
        Some(pattern) => {
            may_set_server(actor)?;
            match find_server(cx.store, pattern).await {
                Ok(Some(found)) => Some(found),
                Ok(None) => {
                    return Err(format!(
                        "I can't find a server that matches '{pattern}' in the database"
                    ));
                }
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
    let added = match cx.store.add_oper(&new).await {
        Ok(added) => added,
        Err(e) => {
            log_failure(cx, account, &e);
            return Err("Error while adding the new oper.".to_owned());
        }
    };
    // ADDUSERCommand.cc:115, `NewAccess &= tOper->getAccess()`: of the rights GNUWorld keeps in the access mask, the
    // new oper holds none its adder lacks; each is denied by an override.
    let snapshot = cx.store.snapshot();
    let cut: Vec<&'static str> = ACCESS_MASK_RIGHTS
        .iter()
        .copied()
        .filter(|right| has_right(&added, right, snapshot) && !has_right(actor, right, snapshot))
        .collect();
    for right in cut {
        if let Err(e) = cx.store.set_right(added.id, right, false).await {
            log_failure(cx, account, &e);
            // Not left with rights its adder lacks.
            if let Err(e) = cx.store.remove_oper(&added.account).await {
                log_failure(cx, account, &e);
            }
            return Err("Error while adding the new oper.".to_owned());
        }
    }
    Ok(vec!["Oper successfully added.".to_owned()])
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
    // REMUSERCommand.cc:70.
    cx.chan_log(&format!("REMUSER {}", cx.args.join(" ")));
    let key = target.account.clone();
    let target_id = target.id;
    let notice = target.use_notice;
    // The clients identified as the oper, which lose access with the removal.
    let snapshot = cx.store.snapshot();
    let clients: Vec<(rustworld_mesh::SessionId, String)> = cx
        .net
        .users
        .iter()
        .filter(|(_, u)| snapshot.oper_of(u).is_some_and(|o| o.id == target_id))
        .map(|(s, u)| (*s, format!("{}!{}@{}", u.nick, u.ident, u.host)))
        .collect();
    match cx.store.remove_oper(&key).await {
        Ok(()) => {
            // REMUSERCommand.cc:72-87.
            let mut lines = vec![format!("Successfully deleted oper: {account}")];
            if !clients.is_empty() {
                lines.push("Deauthenticated the following online clients:".to_owned());
                for (session, mask) in clients {
                    lines.push(format!("    {mask}"));
                    tell(
                        cx.ctx,
                        session,
                        notice,
                        "You have been removed from my access list, and have been deauthenticated.",
                    );
                }
            }
            Ok(lines)
        }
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

/// One write of a MODUSER option to `account`; `false` when it failed (logged).
async fn mod_write(cx: &mut CommandCtx<'_>, account: &str, patch: &OperPatch) -> bool {
    let by = cx.oper.account.clone();
    match cx.store.update_oper(account, patch, &by, now_ms()).await {
        Ok(_) => true,
        Err(e) => {
            log_failure(cx, account, &e);
            false
        }
    }
}

/// MODUSER as GNUWorld runs it (MODUSERCommand.cc:40-497): the options are applied one at a time, each with its own
/// write and reply, so the options before a failing one stay applied. Replies name the oper as typed (`st[1]`).
async fn moduser(cx: &mut CommandCtx<'_>) -> Result<Reply, Refusal> {
    let args = cx.args;
    let Some(typed) = args.first() else {
        return Err(syntax(cx));
    };
    // MODUSERCommand.cc:49-52.
    if typed.len() > 64 {
        return Err("Oper name can't be more than 64 characters".to_owned());
    }
    let Some(target) = cx.store.oper_by_account(typed).cloned() else {
        return Err(format!("{typed} isn't on my access list"));
    };
    // MODUSERCommand.cc:64.
    cx.chan_log(&format!("MODUSER {typed}"));
    let actor = cx.oper;
    let target_level = level_of(&target);
    may_moduser(actor, &target)?;
    let smt = actor.level >= Level::Smt.as_i16();
    let key = target.account.clone();
    let mut lines = Vec::new();
    // An abort keeps the lines so far, as GNUWorld has sent them.
    macro_rules! abort {
        ($text:expr) => {{
            lines.push(String::from($text));
            return Ok(lines);
        }};
    }
    let mut i = 1;
    while let Some(option) = args.get(i) {
        let value = args.get(i + 1).map(String::as_str);
        match option.to_ascii_lowercase().as_str() {
            // MODUSERCommand.cc:169-195.
            "-gl" => {
                let Some(value) = value else {
                    abort!("-gl option must get on/off")
                };
                let Some(on) = on_off(value) else {
                    abort!(format!("unknown option {value} for -gl must be on/off"))
                };
                if on && target_level < Level::Admin && !smt {
                    abort!("-gl can only be set for ADMINS+")
                }
                let patch = OperPatch {
                    get_logs: Some(on),
                    ..OperPatch::default()
                };
                mod_write(cx, &key, &patch).await;
                lines.push(format!(
                    "getLogs have been turned {} for {typed}",
                    on_off_word(on)
                ));
                i += 2;
            }
            // MODUSERCommand.cc:257-280: a bad value is answered and the line goes on.
            "-autoop" => {
                let Some(value) = value else {
                    abort!("-autoop option must get on/off")
                };
                match on_off(value) {
                    Some(true) if !smt => abort!("-autoop can only be turned on by SMT+"),
                    Some(on) => {
                        let patch = OperPatch {
                            auto_op: Some(on),
                            ..OperPatch::default()
                        };
                        mod_write(cx, &key, &patch).await;
                        lines.push(format!(
                            "AutoOp has been turned {} for {typed}",
                            on_off_word(on)
                        ));
                    }
                    None => lines.push(format!("unknown option {value}. -autoop must be on/off")),
                }
                i += 2;
            }
            // MODUSERCommand.cc:281-302.
            "-mt" => {
                let Some(value) = value else {
                    abort!("-mt option must get message type")
                };
                // GNUWorld's n/notice and m/message; `on` and `off` are understood too.
                let notice = match value.to_ascii_lowercase().as_str() {
                    "on" | "n" | "notice" => true,
                    "off" | "m" | "message" => false,
                    _ => abort!(format!(
                        "unknown option {value} for -mt must be n/m/notice/message"
                    )),
                };
                let patch = OperPatch {
                    use_notice: Some(notice),
                    ..OperPatch::default()
                };
                mod_write(cx, &key, &patch).await;
                let kind = if notice { "NOTICES" } else { "MESSAGES" };
                lines.push(format!("{typed} will now get {kind}"));
                i += 2;
            }
            // MODUSERCommand.cc:325-361.
            "-s" => {
                let Some(pattern) = value else {
                    abort!("-s option must get a server")
                };
                if !smt {
                    abort!("Sorry, only SMT+ users can change an admins' server")
                }
                if pattern.len() > SERVER_MAX_NAME {
                    abort!("Server name can't be more than 128 characters")
                }
                let server = match find_server(cx.store, pattern).await {
                    Ok(Some(server)) => server,
                    Ok(None) => abort!(format!(
                        "I can't see a server in the database that matches {pattern}"
                    )),
                    Err(e) => {
                        log_failure(cx, &key, &e);
                        abort!(format!(
                            "I can't see a server in the database that matches {pattern}"
                        ))
                    }
                };
                let current = cx
                    .store
                    .oper_by_account(&key)
                    .and_then(|o| o.server.clone());
                if current.is_some_and(|s| s.eq_ignore_ascii_case(&server)) {
                    // GNUWorld prints the server twice.
                    lines.push(format!("{server} already is associated with {server}"));
                } else {
                    let patch = OperPatch {
                        server: Some(Some(server.clone())),
                        ..OperPatch::default()
                    };
                    if !mod_write(cx, &key, &patch).await {
                        abort!(format!("Error while associating {typed} with {server}"))
                    }
                    lines.push(format!("{typed} has been associated with {server}"));
                }
                i += 2;
            }
            // MODUSERCommand.cc:362-385: below SMT the option is refused and skipped with its value; a bad value is
            // answered and the line goes on.
            "-op" => {
                if !smt {
                    lines.push("Sorry, the needop flag is required.".to_owned());
                    i += 2;
                    continue;
                }
                let Some(value) = value else {
                    abort!("-op option must get on/off")
                };
                match on_off(value) {
                    Some(on) => {
                        let patch = OperPatch {
                            need_op: Some(on),
                            ..OperPatch::default()
                        };
                        mod_write(cx, &key, &patch).await;
                        lines.push(format!(
                            "NeedOp has been turned {} for {typed}",
                            on_off_word(on)
                        ));
                    }
                    None => lines.push(format!("unknown option {value} for -no must be on/off")),
                }
                i += 2;
            }
            // MODUSERCommand.cc:386-402: a flag without a value; a refusal is answered and the line goes on.
            "-ua" => {
                match may_update_access(actor, target_level) {
                    Err(refusal) => lines.push(refusal.to_owned()),
                    Ok(()) => {
                        let reset = match cx.store.clear_rights(target.id).await {
                            Ok(_) => true,
                            Err(e) => {
                                log_failure(cx, &key, &e);
                                false
                            }
                        };
                        lines.push(if reset {
                            format!("Successfully updated access level for {typed}.")
                        } else {
                            format!("Error while updating access level for {typed}.")
                        });
                    }
                }
                i += 1;
            }
            // MODUSERCommand.cc:403-437: a bad or refused level is answered and the line goes on.
            "-uf" => {
                let Some(value) = value else {
                    abort!("-uf option must get an argument.")
                };
                // GNUWorld offers no UHS here: an oper is not demoted to UHS.
                match Level::parse(value).filter(|l| *l != Level::Uhs) {
                    None => lines
                        .push("Bad option for -uf, must be CODER, SMT, ADMIN or OPER".to_owned()),
                    Some(new) => match may_update_level(actor, new) {
                        Err(refusal) => lines.push(refusal.to_owned()),
                        Ok(()) => {
                            let patch = OperPatch {
                                level: Some(new.as_i16()),
                                ..OperPatch::default()
                            };
                            lines.push(if mod_write(cx, &key, &patch).await {
                                format!("Successfully updated flags for {typed}.")
                            } else {
                                format!("Error while updating flags for {typed}.")
                            });
                        }
                    },
                }
                i += 2;
            }
            // MODUSERCommand.cc:475-491.
            "-e" => {
                let Some(email) = value else {
                    abort!("-e option requires an e-mail address.")
                };
                let patch = OperPatch {
                    email: Some(Some(email.to_owned())),
                    ..OperPatch::default()
                };
                lines.push(if mod_write(cx, &key, &patch).await {
                    format!("Successfully updated e-mail address for {typed}.")
                } else {
                    format!("Error while updating e-mail address for {typed}.")
                });
                i += 2;
            }
            // MODUSERCommand.cc:492-495.
            _ => {
                lines.push(format!("Unknown option {option}"));
                i += 1;
            }
        }
    }
    Ok(lines)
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
            // ADDCOMMANDCommand.cc:120-123.
            if who.len() > 64 {
                return Err("Oper name can't be more than 64 characters in length.".to_owned());
            }
            Some(named_oper(cx, who)?)
        }
    };
    let Some(word) = args.get(at) else {
        return Err(syntax(cx));
    };
    // ADDCOMMANDCommand.cc:134-137.
    if word.len() > 128 {
        return Err("Command name can't be more than 128 characters in length.".to_owned());
    }
    let Some(command) = resolve(word, cx.store.snapshot()) else {
        return Err(format!("Command '{word}' does not exist!"));
    };
    // ADDCOMMANDCommand.cc:145.
    cx.chan_log_command();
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
            cx.chan_log(&text);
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
    // REMCOMMANDCommand.cc:54-57, 102-105.
    if who.len() > 64 {
        return Err("Oper name can't be more than 64 characters".to_owned());
    }
    let targets = match bulk_flag(cx, who)? {
        Some(level) => Targets::Bulk(bulk_targets(cx.store, level, false)),
        None => Targets::One(named_oper(cx, who)?),
    };
    if word.len() > 128 {
        return Err("Command name can't be more than 128 characters".to_owned());
    }
    let Some(command) = resolve(word, cx.store.snapshot()) else {
        return Err(format!("Command {word} does not exist!"));
    };
    // REMCOMMANDCommand.cc:115.
    cx.chan_log_command();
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
    // SUSPENDCommand.cc:53.
    cx.chan_log_command();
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
        // SUSPENDCommand.cc:100: OPER unless `-l` says otherwise.
        (Some(Level::Oper.as_i16()), 2)
    };
    // SUSPENDCommand.cc:126: the words from the reason on, joined by single spaces.
    if cx.args.len() <= reason_at {
        return Err(syntax(cx));
    }
    let reason = cx.args[reason_at..].join(" ");
    let length_ms = i64::try_from(length.as_millis()).unwrap_or(i64::MAX);
    let patch = OperPatch {
        suspension: Some(Some(Suspension {
            until: now.saturating_add(length_ms),
            level,
            by: actor.account.clone(),
            reason,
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
    // UNSUSPENDCommand.cc:56.
    cx.chan_log_command();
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
    // LISTUSERSCommand.cc:46-64, word for word: `-l` in lower case only; after a level the next word is skipped too;
    // a bad level is answered with the word after it (empty when there is none).
    let args = cx.args;
    let mut wanted: Vec<Level> = Vec::new();
    let mut pos = 0;
    while pos < args.len() {
        if args[pos] == "-l" {
            pos += 1;
            let Some(value) = args.get(pos) else {
                return Err("-l option must get the level of the oper to show".to_owned());
            };
            pos += 1;
            let Some(level) = Level::parse(value) else {
                let next = args.get(pos).map_or("", String::as_str);
                return Err(format!(
                    "invalid oper level {next}, valid options are: coder/smt/admin/oper/uhs"
                ));
            };
            wanted.push(level);
        }
        pos += 1;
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
