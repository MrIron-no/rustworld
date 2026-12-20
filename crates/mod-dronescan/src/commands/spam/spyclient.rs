//! SPAM SPYCLIENT (S): LIST (L), SHOW, ADD (A), DEL, ENABLE (E), DISABLE and SET (`SPAMCommand.cc` 1725-1950,
//! GNUWorld's `handleSpyClient`). Reads need 300, writes 750, checked before the words are counted.
//!
//! A change reaches the network at once, as in GNUWorld: a spy added or enabled is introduced, one disabled or deleted
//! parts its channels and quits (`Spy client disabled`). Other fields (the nick among them) take effect when the spy
//! is next introduced.

use super::chan_spy::find_spy_by_nick;
use super::{READ, WRITE, denied, log_failure, lower, spies, truthy, upper, yes_no};
use crate::cnum::atoi_i32;
use crate::commands::{CommandCtx, Reply};
use crate::store::spies::SpyClient;

/// SPAM SPYCLIENT `<verb> ...`.
pub(super) async fn handle(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 3 {
        return vec![
            "Usage: SPAM SPYCLIENT <ADD(A)|DEL|LIST(L)|SHOW|SET|ENABLE(E)|DISABLE> ...".to_owned(),
        ];
    }
    let verb = upper(&st[2]);
    match verb.as_str() {
        "LIST" | "L" => denied(cx, READ).unwrap_or_else(|| list(cx)),
        "SHOW" => denied(cx, READ).unwrap_or_else(|| show(cx, st)),
        "ADD" | "A" => match denied(cx, WRITE) {
            Some(r) => r,
            None => add(cx, st).await,
        },
        "DEL" => match denied(cx, WRITE) {
            Some(r) => r,
            None => del(cx, st).await,
        },
        "ENABLE" | "E" | "DISABLE" => match denied(cx, WRITE) {
            Some(r) => r,
            None => enable(cx, st, &verb).await,
        },
        "SET" => match denied(cx, WRITE) {
            Some(r) => r,
            None => set(cx, st).await,
        },
        _ => vec![format!(
            "Unknown verb '{}'. Use ADD(A), DEL, LIST(L), SHOW, SET, ENABLE(E), DISABLE.",
            st[2]
        )],
    }
}

/// GNUWorld's `findSpyClientByIdOrNick` (`SPAMCommand.cc` 185-197): all digits is an id, anything else a nick.
fn find(cx: &CommandCtx<'_>, word: &str) -> Option<SpyClient> {
    if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) {
        let id = atoi_i32(word);
        return cx
            .store
            .spam()
            .spy_clients
            .iter()
            .find(|s| s.id == id)
            .cloned();
    }
    find_spy_by_nick(cx, word)
}

/// `(none)` for an empty value.
fn or_none(value: &str) -> &str {
    if value.is_empty() { "(none)" } else { value }
}

/// LIST (`SPAMCommand.cc` 1736-1759), by id.
fn list(cx: &CommandCtx<'_>) -> Reply {
    let spies = &cx.store.spam().spy_clients;
    if spies.is_empty() {
        return vec!["No spy clients defined.".to_owned()];
    }
    let mut out = vec![format!("=== Spy Clients ({}) ===", spies.len())];
    for s in spies {
        out.push(format!(
            "[{}] {:<12}  User: {:<10}  Host: {:<24}  IP: {:<16}  Enabled: {}",
            s.id,
            s.nick,
            s.ident,
            s.host,
            or_none(&s.ip),
            yes_no(s.enabled)
        ));
        out.push(format!(
            "     Realname: {:<24}  Account: {:<16}  Modes: {}",
            or_none(&s.realname),
            or_none(s.account().unwrap_or_default()),
            or_none(&s.modes)
        ));
    }
    out.push(format!("--- {} spy client(s) ---", spies.len()));
    out
}

/// SHOW `<id|nick>` (`SPAMCommand.cc` 1762-1787).
fn show(cx: &CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(word) = st.get(3) else {
        return vec!["Usage: SPAM SPYCLIENT SHOW <id|nick>".to_owned()];
    };
    let Some(s) = find(cx, word) else {
        return vec![format!("Spy client '{word}' not found.")];
    };
    vec![
        format!("ID       : {}", s.id),
        format!("Nick     : {}", s.nick),
        format!("User     : {}", s.ident),
        format!("Host     : {}", s.host),
        format!("IP       : {}", s.ip),
        format!("Realname : {}", s.realname),
        format!("Account  : {}", or_none(s.account().unwrap_or_default())),
        format!("Modes    : {}", or_none(&s.modes)),
        format!("Enabled  : {}", yes_no(s.enabled)),
    ]
}

/// ADD `<nick> <user> <host> <ip> <realname> [account] [modes]` (`SPAMCommand.cc` 1790-1827): enabled, modes `+i`
/// unless given; introduced at once.
async fn add(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 8 {
        return vec![
            "Usage: SPAM SPYCLIENT ADD <nick> <user> <host> <ip> <realname> [account] [modes]"
                .to_owned(),
        ];
    }
    let new = SpyClient {
        id: 0,
        nick: st[3].clone(),
        ident: st[4].clone(),
        host: st[5].clone(),
        ip: st[6].clone(),
        realname: st[7].clone(),
        account: st.get(8).cloned(),
        account_id: 0,
        modes: st.get(9).cloned().unwrap_or_else(|| "+i".to_owned()),
        enabled: true,
    };
    let by = cx.user.account.clone();
    let spy = match cx.store.insert_spy(&new, &by).await {
        Ok(spy) => spy,
        Err(e) => {
            log_failure(cx, "SPYCLIENT ADD", &e);
            return vec!["Failed to add spy client.".to_owned()];
        }
    };
    let added = spy.clone();
    spies(cx, |s, w| s.introduce(w, &added, false, 0));
    vec![format!(
        "Spy client '{}' added with ID {}.",
        spy.nick, spy.id
    )]
}

/// DEL `<id|nick>` (`SPAMCommand.cc` 1830-1855): detached from the network first, as GNUWorld does, then deleted.
async fn del(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    let Some(word) = st.get(3) else {
        return vec!["Usage: SPAM SPYCLIENT DEL <id|nick>".to_owned()];
    };
    let Some(spy) = find(cx, word) else {
        return vec![format!("Spy client '{word}' not found.")];
    };
    spies(cx, |s, w| s.detach(w, spy.id));
    if let Err(e) = cx.store.delete_spy(spy.id).await {
        log_failure(cx, "SPYCLIENT DEL", &e);
        return vec![format!("Failed to delete spy client '{}'.", spy.nick)];
    }
    vec![format!("Spy client '{}' deleted.", spy.nick)]
}

/// ENABLE (E) or DISABLE `<id|nick>` (`SPAMCommand.cc` 1858-1886): introduced or detached at once.
async fn enable(cx: &mut CommandCtx<'_>, st: &[String], verb: &str) -> Reply {
    let enabling = verb != "DISABLE";
    let Some(word) = st.get(3) else {
        return vec![format!("Usage: SPAM SPYCLIENT {verb} <id|nick>")];
    };
    let Some(mut spy) = find(cx, word) else {
        return vec![format!("Spy client '{word}' not found.")];
    };
    spy.enabled = enabling;
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_spy(&spy, &by).await {
        log_failure(cx, &format!("SPYCLIENT {verb}"), &e);
        return vec![format!("Failed to update spy client '{}'.", spy.nick)];
    }
    let changed = spy.clone();
    spies(cx, |s, w| {
        if enabling {
            s.introduce(w, &changed, false, 0);
        } else {
            s.detach(w, changed.id);
        }
    });
    let done = if enabling { "enabled" } else { "disabled" };
    vec![format!("Spy client '{}' {done}.", spy.nick)]
}

/// SET `<id|nick> <field> <value>` (`SPAMCommand.cc` 1889-1945): nick, user, host, ip, realname, account (empty: none),
/// modes, enabled (`1`, `yes` or `true`); a change of enabled introduces or detaches the spy.
async fn set(cx: &mut CommandCtx<'_>, st: &[String]) -> Reply {
    if st.len() < 5 {
        return vec!["Usage: SPAM SPYCLIENT SET <id|nick> <field> <value>".to_owned()];
    }
    let Some(mut spy) = find(cx, &st[3]) else {
        return vec![format!("Spy client '{}' not found.", st[3])];
    };
    let field = lower(&st[4]);
    let value = st.get(5).cloned().unwrap_or_default();
    let was_enabled = spy.enabled;
    match field.as_str() {
        "nick" => spy.nick.clone_from(&value),
        "user" => spy.ident.clone_from(&value),
        "host" => spy.host.clone_from(&value),
        "ip" => spy.ip.clone_from(&value),
        "realname" => spy.realname.clone_from(&value),
        "account" => spy.account = Some(value.clone()),
        "modes" => spy.modes.clone_from(&value),
        "enabled" => spy.enabled = truthy(&value),
        _ => {
            return vec![format!(
                "Unknown field '{field}'. Valid: nick, user, host, ip, realname, account, modes, enabled"
            )];
        }
    }
    let by = cx.user.account.clone();
    if let Err(e) = cx.store.update_spy(&spy, &by).await {
        log_failure(cx, "SPYCLIENT SET", &e);
        return vec![format!("Failed to update spy client {}.", spy.id)];
    }
    if field == "enabled" && was_enabled != spy.enabled {
        let changed = spy.clone();
        spies(cx, |s, w| {
            if changed.enabled {
                s.introduce(w, &changed, false, 0);
            } else {
                s.detach(w, changed.id);
            }
        });
    }
    vec![format!("Spy client {}: {field} set to '{value}'.", spy.id)]
}
