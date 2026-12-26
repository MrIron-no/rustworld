//! What the network's grant must allow for a set of modules.
//!
//! RustWorld is one service member, and the signed network config gives that member one `[[service]]` grant (and, for
//! a module that answers registration checks, a `[[registration.check]]` entry naming the member). Each module states
//! what it needs: its [`Manifest`] gives its presence (a pseudo-user's nick and user modes), its scopes and its
//! temporary nicks, and [`Manifest::network`] ([`NetworkNeeds`]) adds why it needs each scope and what the rest of
//! the manifest cannot say: further pseudo-users and their nicks, operator classes and a registration check.
//!
//! [`merge`] combines the modules' needs into one [`Grant`]: the union of their scopes, nicks and user modes, the sum
//! of their pseudo-users, their operator classes (the first named the default) and one registration check per module
//! that answers them. Every value carries the reasons (`<instance>: <why>`) it is there for.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::regcheck::{
    CheckHold, CheckKind, DEFAULT_TIMEOUT_MS, MAX_CHECK_NAME, OnUnreachable,
};
use ircu3_core::rules::{self, OPMODE_WITHOUT_CLASS_RULES};
use ircu3_core::service::{GRANTABLE_UMODES, MAX_PSEUDO_USERS};
use rustworld_util::irc::casefold;

use crate::module::{Manifest, Presence};
use crate::scope::Scope;
use crate::temp_pseudo::TEMP_UMODES;

/// What a module needs in the network's grant beyond its presence, scopes and temporary nicks (which the rest of its
/// [`Manifest`] gives).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkNeeds {
    /// Why it needs each of its scopes, a few words each (`"KICK by the server"`). A scope without a note is listed
    /// without one.
    pub scope_notes: BTreeMap<Scope, String>,
    /// What its temporary user is for (`"ANNOUNCE speaks as it"`); used when it declares temporary nicks.
    pub temp_note: String,
    /// Pseudo-users it introduces besides its own pseudo-user and its temporary user (a cloner's clones).
    pub extra_pseudo_users: u16,
    /// Nick globs those extra pseudo-users take (`"*"`: any nick).
    pub extra_nicks: Vec<String>,
    /// User modes of those extra pseudo-users (`"+i"`; the `+` is optional).
    pub extra_umodes: String,
    /// What the extra pseudo-users are, in the plural (`"clones"`); empty: `"extra pseudo-users"`.
    pub extra_note: String,
    /// The operator classes its user `OPMODE +o` (scope `user.opmode`) gives, the one it wants as the grant's default
    /// first. Used only when it holds `user.opmode`.
    pub oper_classes: Vec<String>,
    /// Why it needs those classes.
    pub oper_classes_note: String,
    /// The registration check it answers, if any. Used only when it holds `query.answer`.
    pub registration_check: Option<RegistrationCheck>,
}

/// A registration check a module answers: the `[[registration.check]]` entry the network config needs for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationCheck {
    /// The query format.
    pub kind: CheckKind,
    /// How the check holds registration.
    pub hold: CheckHold,
    /// How long a soft hold waits for the answer, in ms.
    pub timeout_ms: u32,
    /// What an unreachable member means for the client.
    pub on_unreachable: OnUnreachable,
    /// What the module checks.
    pub note: String,
}

impl RegistrationCheck {
    /// A `dronecheck` with a soft hold, ircu3's default timeout, that accepts the client when the member cannot be
    /// asked.
    pub fn dronecheck(note: &str) -> RegistrationCheck {
        RegistrationCheck {
            kind: CheckKind::Dronecheck,
            hold: CheckHold::Soft,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            on_unreachable: OnUnreachable::Accept,
            note: note.to_owned(),
        }
    }
}

/// One enabled module, as [`merge`] takes it.
#[derive(Debug, Clone, Copy)]
pub struct ModuleNeeds<'a> {
    /// Its instance name.
    pub instance: &'a str,
    /// The scopes it holds (its manifest's, less any its config entry leaves out).
    pub scopes: &'a BTreeSet<Scope>,
    /// Its manifest.
    pub manifest: &'a Manifest,
}

/// A value of the grant and the reasons it is there, each `<instance>: <why>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The value.
    pub value: String,
    /// Why it is there.
    pub why: Vec<String>,
}

/// A `[[registration.check]]` entry of the grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantCheck {
    /// The check's name: `rustworld-<instance>`, or the instance alone where that is too long for ircu3.
    pub name: String,
    /// The member asked.
    pub server: String,
    /// The check.
    pub check: RegistrationCheck,
    /// `<instance>: <what it checks>`.
    pub why: String,
}

/// The grant a set of modules needs, with the reasons for each value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The member's name.
    pub member: String,
    /// Scopes by ircu3 name, sorted.
    pub scopes: Vec<Item>,
    /// Nick globs, sorted; nicks that differ only in case (rfc1459) are one, spelled as first seen.
    pub nicks: Vec<Item>,
    /// The most pseudo-users at once: the sum of every module's, at least 1 (ircu3's lowest) and at most ircu3's
    /// highest.
    pub max_pseudo_users: u16,
    /// What the pseudo-users are, by module.
    pub pseudo_users_why: Vec<String>,
    /// User mode letters ircu3 can grant, in [`GRANTABLE_UMODES`] order.
    pub umodes: String,
    /// Which pseudo-user carries which modes, by module.
    pub umodes_why: Vec<String>,
    /// Operator classes, the default first; empty when no module needs `user.opmode`.
    pub oper_classes: Vec<Item>,
    /// Registration checks.
    pub registration_checks: Vec<GrantCheck>,
    /// What the grant cannot give as the modules want it.
    pub warnings: Vec<String>,
}

impl Grant {
    /// Adds scope `scope` with reason `why` (not a module's: the core's, such as an IRC log sink's server notices),
    /// keeping the scopes sorted.
    pub fn add_scope(&mut self, scope: &str, why: String) {
        match self
            .scopes
            .binary_search_by(|i| i.value.as_str().cmp(scope))
        {
            Ok(at) => {
                if !self.scopes[at].why.contains(&why) {
                    self.scopes[at].why.push(why);
                }
            }
            Err(at) => self.scopes.insert(
                at,
                Item {
                    value: scope.to_owned(),
                    why: vec![why],
                },
            ),
        }
    }
}

/// The letters of a user mode string, without `+`.
fn letters(umodes: &str) -> impl Iterator<Item = char> + '_ {
    umodes.chars().filter(|c| *c != '+')
}

/// Adds `why` to the item `value` of `items`, creating it. A second reason of the same instance (`<inst>: <note>`) joins
/// that instance's first one (`<inst>: <first>; <note>`), so the instance is named once.
fn add(items: &mut BTreeMap<String, Vec<String>>, value: &str, why: String) {
    let reasons = items.entry(value.to_owned()).or_default();
    if reasons.contains(&why) {
        return;
    }
    if let Some((inst, note)) = why.split_once(": ")
        && let Some(first) = reasons
            .iter_mut()
            .find(|r| r.split_once(": ").is_some_and(|(i, _)| i == inst))
    {
        first.push_str("; ");
        first.push_str(note);
        return;
    }
    reasons.push(why);
}

/// Adds `why` to the nick `nick` of `nicks`, IRC nicks being case-insensitive (rfc1459): a nick that differs from
/// one already there only in case is that one, under the spelling seen first. `spellings` maps each folded nick to it.
fn add_nick(
    nicks: &mut BTreeMap<String, Vec<String>>,
    spellings: &mut BTreeMap<String, String>,
    nick: &str,
    why: String,
) {
    let spelling = spellings
        .entry(casefold(nick))
        .or_insert_with(|| nick.to_owned())
        .clone();
    add(nicks, &spelling, why);
}

fn items(map: BTreeMap<String, Vec<String>>) -> Vec<Item> {
    map.into_iter()
        .map(|(value, why)| Item { value, why })
        .collect()
}

/// The name of the registration check of `instance`.
fn check_name(instance: &str) -> String {
    let name = format!("rustworld-{instance}");
    if name.len() <= MAX_CHECK_NAME {
        name
    } else {
        instance.chars().take(MAX_CHECK_NAME).collect()
    }
}

/// The grant `member` needs for `modules`, in instance order (see the module documentation), on a network at rules
/// version `rules_version`: below [`OPMODE_WITHOUT_CLASS_RULES`] ircu3 refuses a `user.opmode` grant without
/// operator classes, so a module naming none is warned about.
pub fn merge(member: &str, modules: &[ModuleNeeds<'_>], rules_version: u16) -> Grant {
    let mut scopes = BTreeMap::new();
    let mut nicks = BTreeMap::new();
    let mut nick_spellings = BTreeMap::new();
    let mut pseudo_users: u32 = 0;
    let mut pseudo_users_why = Vec::new();
    let mut umode_letters = BTreeSet::new();
    let mut umodes_why = Vec::new();
    let mut oper_classes: Vec<Item> = Vec::new();
    let mut registration_checks = Vec::new();
    let mut warnings = Vec::new();

    for m in modules {
        let inst = m.instance;
        let needs = &m.manifest.network;

        // Its pseudo-users: count, what they are, what for, their nicks and user modes.
        struct Users<'n> {
            n: u32,
            what: &'n str,
            note: &'n str,
            nicks: &'n [String],
            umodes: &'n str,
        }
        let mut users = Vec::new();
        if let Presence::Pseudo { channels, join, .. } = &m.manifest.presence
            && !channels.is_empty()
        {
            let how = match (join.op, join.modes.is_empty()) {
                (true, true) => "opped".to_owned(),
                (true, false) => format!("opped, with {}", join.modes),
                (false, true) => "as a burst member".to_owned(),
                (false, false) => format!("with {}", join.modes),
            };
            add(
                &mut scopes,
                "channel.burst",
                format!("{inst}: its pseudo-user burst-joins its channels {how}"),
            );
            if join.modes.contains('R') {
                add(
                    &mut scopes,
                    "channel.register",
                    format!("{inst}: +R in the modes its pseudo-user burst-joins with"),
                );
            }
        }
        // After the presence's own burst join, so a module's note on `channel.burst` reads as more of it.
        for scope in m.scopes {
            let why = match needs.scope_notes.get(scope) {
                Some(note) => format!("{inst}: {note}"),
                None => inst.to_owned(),
            };
            add(&mut scopes, scope.as_str(), why);
        }
        if let Presence::Pseudo { nick, umodes, .. } = &m.manifest.presence {
            users.push(Users {
                n: 1,
                what: "pseudo-user",
                note: "",
                nicks: std::slice::from_ref(nick),
                umodes,
            });
        }
        if !m.manifest.temp_nicks.is_empty() {
            users.push(Users {
                n: 1,
                what: "temporary user",
                note: &needs.temp_note,
                nicks: &m.manifest.temp_nicks,
                umodes: TEMP_UMODES,
            });
        }
        if needs.extra_pseudo_users > 0 {
            users.push(Users {
                n: u32::from(needs.extra_pseudo_users),
                what: match needs.extra_note.as_str() {
                    "" => "extra pseudo-users",
                    note => note,
                },
                note: "",
                nicks: &needs.extra_nicks,
                umodes: &needs.extra_umodes,
            });
        }

        let mut counted = Vec::new();
        let mut moded = Vec::new();
        for u in &users {
            pseudo_users += u.n;
            counted.push(format!("{} {}", u.n, u.what));
            let label = format!("its {}", u.what);
            let why = match u.note {
                "" => format!("{inst}: {label}"),
                note => format!("{inst}: {label} ({note})"),
            };
            for nick in u.nicks {
                add_nick(&mut nicks, &mut nick_spellings, nick, why.clone());
            }
            if letters(u.umodes).next().is_some() {
                moded.push(format!(
                    "+{} on {label}",
                    letters(u.umodes).collect::<String>()
                ));
            }
            for letter in letters(u.umodes) {
                if GRANTABLE_UMODES.contains(letter) {
                    umode_letters.insert(letter);
                } else {
                    warnings.push(format!(
                        "{inst}: user mode +{letter} of {label} cannot be granted (ircu3 grants only \
                         {GRANTABLE_UMODES}): the network refuses to introduce it with that mode"
                    ));
                }
            }
        }
        if !counted.is_empty() {
            pseudo_users_why.push(format!("{inst}: {}", counted.join(" + ")));
        }
        if !moded.is_empty() {
            umodes_why.push(format!("{inst}: {}", moded.join(", ")));
        }

        if m.scopes.contains(&Scope::UserOpmode) {
            if needs.oper_classes.is_empty() {
                if !rules::opmode_without_class(rules_version) {
                    warnings.push(format!(
                        "{inst}: needs user.opmode but names no operator class; below rules version \
                         {OPMODE_WITHOUT_CLASS_RULES} ircu3 requires at least one in oper_classes"
                    ));
                }
            } else if let Some(first) = oper_classes.first()
                && first.value != needs.oper_classes[0]
            {
                warnings.push(format!(
                    "{inst}: wants {:?} as the default operator class, but the grant's default is {:?}",
                    needs.oper_classes[0], first.value
                ));
            }
            let why = match needs.oper_classes_note.as_str() {
                "" => inst.to_owned(),
                note => format!("{inst}: {note}"),
            };
            for class in &needs.oper_classes {
                match oper_classes.iter_mut().find(|i| &i.value == class) {
                    Some(item) if !item.why.contains(&why) => item.why.push(why.clone()),
                    Some(_) => {}
                    None => oper_classes.push(Item {
                        value: class.clone(),
                        why: vec![why.clone()],
                    }),
                }
            }
        }

        if m.scopes.contains(&Scope::QueryAnswer)
            && let Some(check) = &needs.registration_check
        {
            registration_checks.push(GrantCheck {
                name: check_name(inst),
                server: member.to_owned(),
                check: check.clone(),
                why: format!("{inst}: {}", check.note),
            });
        }
    }

    let max = u32::from(MAX_PSEUDO_USERS);
    if pseudo_users > max {
        warnings.push(format!(
            "the modules need {pseudo_users} pseudo-users, more than the {max} ircu3 allows one member"
        ));
    }
    let max_pseudo_users = u16::try_from(pseudo_users.clamp(1, max)).unwrap_or(MAX_PSEUDO_USERS);
    if pseudo_users == 0 {
        pseudo_users_why
            .push("no module has a pseudo-user; 1 is the lowest ircu3 takes".to_owned());
    }

    Grant {
        member: member.to_owned(),
        scopes: items(scopes),
        nicks: items(nicks),
        max_pseudo_users,
        pseudo_users_why,
        umodes: GRANTABLE_UMODES
            .chars()
            .filter(|c| umode_letters.contains(c))
            .collect(),
        umodes_why,
        oper_classes,
        registration_checks,
        warnings,
    }
}

#[cfg(test)]
#[path = "grant_tests.rs"]
mod tests;
