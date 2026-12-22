//! SPAM `<object> <verb> ...`, ported from GNUWorld's `SPAMCommand.cc`: the spam engine's events, rules, actions,
//! exclusions, monitored channels and spy clients, one file per object (`SPAM CHAN`'s ENABLE, DISABLE, ADDSPY and
//! REMSPY in `chan_spy`). A change to the spy clients or the channels they watch reaches the spies at once: a spy
//! enabled is introduced, one disabled or deleted quits, a channel enabled gets a spy within five minutes, one
//! disabled or deleted is parted.
//!
//! - **Tokens** ([`tokenize`]): GNUWorld's `StringTokenizer(Message, ' ', true)`. A `"` at the start of a word opens a
//!   quoted run in which spaces are kept and `\"` is a literal `"`, up to the closing `"`; an empty word is dropped.
//! - **Access**: SPAM itself checks no level; each verb checks the user's, 300 to read (LIST, SHOW) and 750 to write
//!   (`levels.h` `spam_read`, `spam_write`), and answers "Access denied." below it. An unknown object or verb is
//!   answered whatever the level.
//! - **Writes** change the database, then the store's cache, then the engine's graph (`relink`), so the engine
//!   sees a change at once, as GNUWorld's engine reads the objects the command changed. Scores and repeat tracking
//!   are kept. A pattern that does not compile is refused (decision 1), where GNUWorld warns or says nothing and keeps
//!   it.
//! - The SPAM command line is audited with the rest by `dispatch`.

mod action;
mod chan;
mod chan_spy;
mod event;
mod exclusion;
pub(super) mod help;
mod rule;
mod rule_links;
mod spyclient;

use rustworld_core::BoxFuture;

use super::{CommandCtx, Reply};
use crate::spam::target;
use crate::spy::wire::SpyCx;
use crate::spy::{Spies, World};
use crate::store::spam::{SpamAction, SpamEvent, SpamRule};
use crate::store::{SpamTables, StoreError};

/// SPAM's syntax (`dronescan.cc` 289).
pub(super) const SYNTAX: &str = "<EVENT|RULE|ACTION|EXCLUSION|SPYCLIENT|CHAN> <verb> ...";

/// SPAM's description (`HELPCommand.cc` 69-70).
pub(super) const DESCRIPTION: &str = "Manage spam detection events, rules, actions, and exclusions";

/// The level that reads (`levels.h` `spam_read`).
pub(crate) const READ: i32 = 300;

/// The level that writes (`levels.h` `spam_write`).
pub(crate) const WRITE: i32 = 750;

/// GNUWorld's `StringTokenizer(text, ' ', true)` (`libgnuworld/StringTokenizer.cc` 71-170): words split at spaces,
/// a `"` at the start of a word opening a run that keeps spaces, `\"` in it a literal `"`, up to the closing `"`
/// (not kept; the word goes on after it). Empty words are dropped, a quoted empty one too.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !quoted && word.is_empty() && c == '"' {
            quoted = true;
            continue;
        }
        if quoted {
            if c == '\\' && chars.peek() == Some(&'"') {
                chars.next();
                word.push('"');
            } else if c == '"' {
                quoted = false;
            } else {
                word.push(c);
            }
            continue;
        }
        if c == ' ' {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// GNUWorld's `string_upper` and `string_lower`: ASCII case only.
pub(super) fn upper(s: &str) -> String {
    s.to_ascii_uppercase()
}

/// See [`upper`].
pub(super) fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// The yes of a SET value: `1`, `yes` or `true`, exactly (`SPAMCommand.cc` 715 and the like).
pub(super) fn truthy(value: &str) -> bool {
    matches!(value, "1" | "yes" | "true")
}

/// `yes` or `no`.
pub(super) fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// SET `name` with no value (or only spaces) is refused, a deviation (ledger P57, agreed with the user 2026-12-20):
/// GNUWorld wrote the empty name, which no later word can reach (the tokenizer drops `""`).
pub(super) fn empty_name(field: &str, value: &str) -> Option<Reply> {
    (field == "name" && value.trim().is_empty()).then(|| vec!["Name cannot be empty.".to_owned()])
}

/// GNUWorld's `checkAccess` (`SPAMCommand.cc` 111-118): "Access denied." when the user's level is below `level`.
pub(super) fn denied(cx: &CommandCtx<'_>, level: i32) -> Option<Reply> {
    (cx.user.access < level).then(|| vec!["Access denied.".to_owned()])
}

/// What a write touched, for the warnings it logs (the full sweep is left to the load and REHASH).
#[derive(Debug, Clone, Copy)]
pub(super) enum Touched {
    /// Nothing that warns.
    Nothing,
    /// The event with this id: a pattern of it that does not compile.
    Event(i32),
    /// The rule with this id: a threshold of 0 or less.
    Rule(i32),
}

/// After a write: the engine's graph rebuilt from the store's cache, keeping its scores and repeats.
pub(super) fn relink(cx: &mut CommandCtx<'_>) {
    relink_touching(cx, Touched::Nothing);
}

/// [`relink`], logging the warnings for what the write touched only.
pub(super) fn relink_touching(cx: &mut CommandCtx<'_>, touched: Touched) {
    let bad = cx.spam.relink(cx.store.spam());
    match touched {
        Touched::Nothing => {}
        Touched::Event(id) => {
            if let Some(node) = cx.spam.graph.events.get(&id) {
                for b in bad.iter().filter(|b| b.event == node.event.name) {
                    crate::spam::wire::warn_bad_pattern(cx.ctx, b);
                }
            }
        }
        Touched::Rule(id) => {
            if let Some(node) = cx.spam.graph.rules.get(&id)
                && node.rule.threshold <= 0
            {
                crate::spam::wire::warn_threshold(cx.ctx, &node.rule.name, node.rule.threshold);
            }
        }
    }
}

/// Runs `f` on the spy clients' bookkeeping and applies what it left to do (see `crate::spy::wire`).
pub(super) fn spies(cx: &mut CommandCtx<'_>, f: impl FnOnce(&mut Spies, &World<'_>)) {
    SpyCx {
        ctx: cx.ctx,
        config: cx.config,
        tables: cx.store.spam(),
        monitored: &cx.spam.graph.monitored,
        spies: cx.spies,
        clock: cx.clock,
    }
    .run(cx.net, f);
}

/// Logs a failed store write of `what`.
pub(super) fn log_failure(cx: &CommandCtx<'_>, what: &str, e: &StoreError) {
    let text = format!("SPAM {what}: {e}");
    crate::console::log_only(cx.ctx, tracing::Level::WARN, &text);
}

/// Whether a value is a pattern the engine compiles (decision 1), as the refusal reply.
pub(super) fn pattern_error(source: &str, caseless: bool, what: &str) -> Option<Reply> {
    crate::spam::pattern::Pattern::compile(source, caseless)
        .err()
        .map(|e| {
            let e = e.split_whitespace().collect::<Vec<_>>().join(" ");
            vec![format!("{what} compile failed: {e}")]
        })
}

/// GNUWorld's `findEventByName` (`SPAMCommand.cc` 152-160): the first event, by id, whose name is `name` in any
/// ASCII case.
pub(super) fn find_event(tables: &SpamTables, name: &str) -> Option<SpamEvent> {
    let name = lower(name);
    tables
        .events
        .iter()
        .find(|e| lower(&e.name) == name)
        .cloned()
}

/// GNUWorld's `findRuleByName` (`SPAMCommand.cc` 142-150).
pub(super) fn find_rule(tables: &SpamTables, name: &str) -> Option<SpamRule> {
    let name = lower(name);
    tables
        .rules
        .iter()
        .find(|r| lower(&r.name) == name)
        .cloned()
}

/// GNUWorld's `findActionByName` (`SPAMCommand.cc` 162-170).
pub(super) fn find_action(tables: &SpamTables, name: &str) -> Option<SpamAction> {
    let name = lower(name);
    tables
        .actions
        .iter()
        .find(|a| lower(&a.name) == name)
        .cloned()
}

/// The name of the event `id`, `?` when there is none (`SPAMCommand.cc` 798).
pub(super) fn event_name(tables: &SpamTables, id: i32) -> String {
    tables
        .events
        .iter()
        .find(|e| e.id == id)
        .map_or_else(|| "?".to_owned(), |e| e.name.clone())
}

/// The name of the action `id`, `?` when there is none (`SPAMCommand.cc` 818).
pub(super) fn action_name(tables: &SpamTables, id: i32) -> String {
    tables
        .actions
        .iter()
        .find(|a| a.id == id)
        .map_or_else(|| "?".to_owned(), |a| a.name.clone())
}

/// The target names and their bits (`SPAMCommand.cc` 309-344).
const TARGETS: [(&str, i32); 11] = [
    ("chan_priv", target::CHAN_PRIV),
    ("chan_not", target::CHAN_NOT),
    ("chan", target::CHAN_PRIV | target::CHAN_NOT),
    ("privmsg", target::PRIVMSG),
    ("notice", target::NOTICE),
    ("part", target::PART),
    ("quit", target::QUIT),
    ("ctcp_priv", target::CTCP_PRIV),
    ("ctcp_chan", target::CTCP_CHAN),
    ("ctcp", target::CTCP_PRIV | target::CTCP_CHAN),
    ("all", 255),
];

/// GNUWorld's `parseTargetBitmask` (`SPAMCommand.cc` 309-344): comma-separated names in any case, empty ones
/// skipped; `None` for an unknown name or no bit.
pub fn parse_target(s: &str) -> Option<i32> {
    let mut mask = 0;
    for word in s.split(',').filter(|w| !w.is_empty()) {
        let word = lower(word);
        mask |= TARGETS.iter().find(|(n, _)| *n == word)?.1;
    }
    (mask > 0).then_some(mask)
}

/// The invalid-target reply (`SPAMCommand.cc` 509-512, 682-686).
pub(super) fn invalid_target(value: &str) -> Reply {
    vec![format!(
        "Invalid target '{value}'. Use comma-separated: chan,privmsg,notice,part,quit,ctcp_priv,ctcp_chan,all"
    )]
}

/// GNUWorld's `targetBitmaskToString` (`SPAMCommand.cc` 347-392): `all` when every bit is set, else the names in
/// GNUWorld's order, `(none)` for no bit.
pub fn target_string(mask: i32) -> String {
    if mask & 255 == 255 {
        return "all".to_owned();
    }
    let names: Vec<&str> = [
        ("chan_priv", target::CHAN_PRIV),
        ("chan_not", target::CHAN_NOT),
        ("privmsg", target::PRIVMSG),
        ("notice", target::NOTICE),
        ("part", target::PART),
        ("quit", target::QUIT),
        ("ctcp_priv", target::CTCP_PRIV),
        ("ctcp_chan", target::CTCP_CHAN),
    ]
    .into_iter()
    .filter(|(_, bit)| mask & bit != 0)
    .map(|(n, _)| n)
    .collect();
    if names.is_empty() {
        "(none)".to_owned()
    } else {
        names.join(",")
    }
}

/// SPAM `<object> <verb> ...` (`SPAMCommand.cc` 2351-2394).
pub(super) fn spam_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let st = tokenize(&cx.msg.text);
        if st.len() < 2 {
            return cx.usage();
        }
        match upper(&st[1]).as_str() {
            "EVENT" | "E" => event::handle(cx, &st).await,
            "RULE" | "R" => rule::handle(cx, &st).await,
            "ACTION" | "A" => action::handle(cx, &st).await,
            "EXCLUSION" | "EX" => exclusion::handle(cx, &st).await,
            "CHAN" | "C" => chan::handle(cx, &st).await,
            "SPYCLIENT" | "S" => spyclient::handle(cx, &st).await,
            _ => vec![
                "Usage: SPAM <EVENT(E)|RULE(R)|ACTION(A)|EXCLUSION(EX)|SPYCLIENT(S)|CHAN(C)> <verb> ..."
                    .to_owned(),
            ],
        }
    })
}

#[cfg(test)]
mod tests;
