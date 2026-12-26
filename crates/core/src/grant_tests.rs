use super::*;

fn pseudo(nick: &str, umodes: &str) -> Presence {
    Presence::Pseudo {
        nick: nick.to_owned(),
        ident: nick.to_lowercase(),
        host: "h.example".to_owned(),
        realname: "r".to_owned(),
        umodes: umodes.to_owned(),
        channels: Vec::new(),
        join: Default::default(),
    }
}

fn manifest(presence: Presence, scopes: &[Scope], network: NetworkNeeds) -> Manifest {
    Manifest {
        presence,
        scopes: scopes.iter().copied().collect(),
        network,
        ..Manifest::default()
    }
}

fn grant(modules: &[(&str, &Manifest)]) -> Grant {
    grant_at(modules, ircu3_core::rules::SUPPORTED_MAX_RULES)
}

fn grant_at(modules: &[(&str, &Manifest)], rules_version: u16) -> Grant {
    let needs: Vec<ModuleNeeds<'_>> = modules
        .iter()
        .map(|(instance, m)| ModuleNeeds {
            instance,
            scopes: &m.scopes,
            manifest: m,
        })
        .collect();
    merge("svc.example", &needs, rules_version)
}

fn values(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.value.as_str()).collect()
}

#[test]
fn scopes_are_the_sorted_union_with_every_reason() {
    let a = manifest(
        Presence::None,
        &[Scope::ServerNotice, Scope::ChannelKick],
        NetworkNeeds {
            scope_notes: BTreeMap::from([(Scope::ChannelKick, "KICK by the server".to_owned())]),
            ..NetworkNeeds::default()
        },
    );
    let b = manifest(
        Presence::None,
        &[Scope::ServerNotice, Scope::Wallops],
        NetworkNeeds {
            scope_notes: BTreeMap::from([(Scope::ServerNotice, "replies".to_owned())]),
            ..NetworkNeeds::default()
        },
    );
    let g = grant(&[("a", &a), ("b", &b)]);
    assert_eq!(
        values(&g.scopes),
        ["channel.kick", "server.notice", "wallops"]
    );
    assert_eq!(g.scopes[0].why, ["a: KICK by the server"]);
    assert_eq!(g.scopes[1].why, ["a", "b: replies"]);
    assert_eq!(g.member, "svc.example");
    assert!(g.warnings.is_empty());
}

#[test]
fn only_the_scopes_a_module_holds_count() {
    let m = manifest(
        Presence::None,
        &[Scope::ServerNotice, Scope::Gline],
        NetworkNeeds::default(),
    );
    let held = BTreeSet::from([Scope::Gline]);
    let g = merge(
        "svc",
        &[ModuleNeeds {
            instance: "m",
            scopes: &held,
            manifest: &m,
        }],
        ircu3_core::rules::SUPPORTED_MAX_RULES,
    );
    assert_eq!(values(&g.scopes), ["gline"]);
}

#[test]
fn nicks_and_pseudo_users_add_up() {
    let cc = Manifest {
        temp_nicks: vec!["A".to_owned()],
        ..manifest(
            pseudo("UWorld", "+idk"),
            &[Scope::Pseudo],
            NetworkNeeds {
                temp_note: "ANNOUNCE".to_owned(),
                ..NetworkNeeds::default()
            },
        )
    };
    let dbg = manifest(
        pseudo("debug", "+i"),
        &[Scope::Pseudo],
        NetworkNeeds::default(),
    );
    let cloner = manifest(
        pseudo("Cloner", ""),
        &[Scope::Pseudo],
        NetworkNeeds {
            extra_pseudo_users: 100,
            extra_nicks: vec!["*".to_owned()],
            extra_umodes: "+iw".to_owned(),
            extra_note: "clones".to_owned(),
            ..NetworkNeeds::default()
        },
    );
    let g = grant(&[("ccontrol", &cc), ("debug", &dbg), ("cloner", &cloner)]);
    assert_eq!(values(&g.nicks), ["*", "A", "Cloner", "UWorld", "debug"]);
    assert_eq!(g.nicks[1].why, ["ccontrol: its temporary user (ANNOUNCE)"]);
    assert_eq!(g.nicks[3].why, ["ccontrol: its pseudo-user"]);
    assert_eq!(g.nicks[0].why, ["cloner: its clones"]);
    assert_eq!(g.max_pseudo_users, 1 + 1 + 1 + 1 + 100);
    assert_eq!(
        g.pseudo_users_why,
        [
            "ccontrol: 1 pseudo-user + 1 temporary user",
            "debug: 1 pseudo-user",
            "cloner: 1 pseudo-user + 100 clones",
        ]
    );
}

#[test]
fn nicks_differing_only_in_case_are_one_nick_with_the_first_spelling() {
    let a = manifest(pseudo("E2", ""), &[Scope::Pseudo], NetworkNeeds::default());
    let b = Manifest {
        temp_nicks: vec!["e2".to_owned(), "Tmp[1]".to_owned()],
        ..manifest(pseudo("e2", ""), &[Scope::Pseudo], NetworkNeeds::default())
    };
    // rfc1459: `{}|~` are the lower case of `[]\^`.
    let c = manifest(
        pseudo("tmp{1}", ""),
        &[Scope::Pseudo],
        NetworkNeeds::default(),
    );
    let g = grant(&[("a", &a), ("b", &b), ("c", &c)]);
    assert_eq!(values(&g.nicks), ["E2", "Tmp[1]"]);
    assert_eq!(
        g.nicks[0].why,
        [
            "a: its pseudo-user",
            "b: its pseudo-user; its temporary user"
        ]
    );
    assert_eq!(
        g.nicks[1].why,
        ["b: its temporary user", "c: its pseudo-user"]
    );
}

#[test]
fn every_module_with_temporary_nicks_counts_its_temporary_user() {
    let one = Manifest {
        temp_nicks: vec!["A".to_owned()],
        ..Manifest::default()
    };
    let two = Manifest {
        temp_nicks: vec!["B*".to_owned()],
        ..Manifest::default()
    };
    let g = grant(&[("one", &one), ("two", &two)]);
    assert_eq!(g.max_pseudo_users, 2);
    assert_eq!(values(&g.nicks), ["A", "B*"]);
    // A temporary user carries the core's modes.
    assert_eq!(g.umodes, "ik");
}

#[test]
fn no_pseudo_user_still_gives_the_lowest_count_ircu3_takes() {
    let m = manifest(
        Presence::Stealth {
            names: vec!["x".into()],
        },
        &[Scope::ServerNotice],
        NetworkNeeds::default(),
    );
    let g = grant(&[("x", &m)]);
    assert_eq!(g.max_pseudo_users, 1);
    assert!(g.nicks.is_empty());
    assert_eq!(g.umodes, "");
    assert_eq!(g.pseudo_users_why.len(), 1);
    assert!(g.umodes_why.is_empty());
}

#[test]
fn too_many_pseudo_users_are_capped_and_warned() {
    let m = manifest(
        Presence::None,
        &[Scope::Pseudo],
        NetworkNeeds {
            extra_pseudo_users: u16::MAX,
            extra_nicks: vec!["*".into()],
            ..NetworkNeeds::default()
        },
    );
    let g = grant(&[("cloner", &m)]);
    assert_eq!(g.max_pseudo_users, MAX_PSEUDO_USERS);
    assert_eq!(g.pseudo_users_why, ["cloner: 65535 extra pseudo-users"]);
    assert_eq!(g.warnings.len(), 1);
    assert!(
        g.warnings[0].contains("65535 pseudo-users"),
        "{}",
        g.warnings[0]
    );
}

#[test]
fn umodes_are_the_grantable_union_in_ircu3_order_and_others_are_warned() {
    let a = manifest(
        pseudo("a", "+kdi"),
        &[Scope::Pseudo],
        NetworkNeeds::default(),
    );
    let b = manifest(
        pseudo("b", "+iox"),
        &[Scope::Pseudo],
        NetworkNeeds::default(),
    );
    let c = manifest(
        Presence::None,
        &[Scope::Pseudo],
        NetworkNeeds {
            extra_pseudo_users: 1,
            extra_umodes: "+iz".to_owned(),
            ..NetworkNeeds::default()
        },
    );
    let g = grant(&[("a", &a), ("b", &b), ("c", &c)]);
    assert_eq!(g.umodes, "oidkx");
    assert_eq!(
        g.umodes_why,
        [
            "a: +kdi on its pseudo-user",
            "b: +iox on its pseudo-user",
            "c: +iz on its extra pseudo-users",
        ]
    );
    assert_eq!(g.warnings.len(), 1, "{:?}", g.warnings);
    assert!(
        g.warnings[0].starts_with("c: user mode +z of its extra pseudo-users cannot be granted"),
        "{}",
        g.warnings[0]
    );
}

/// ircu3 grants the shown operator mode `+o` of a pseudo-user: it is in the grant and warns nothing.
#[test]
fn a_pseudo_users_o_is_granted_without_a_warning() {
    let a = manifest(
        pseudo("a", "+io"),
        &[Scope::Pseudo],
        NetworkNeeds::default(),
    );
    let g = grant(&[("a", &a)]);
    assert_eq!(g.umodes, "oi");
    assert_eq!(g.warnings, Vec::<String>::new());
}

fn opmode(classes: &[&str]) -> Manifest {
    manifest(
        Presence::None,
        &[Scope::UserOpmode],
        NetworkNeeds {
            oper_classes: classes.iter().map(|c| (*c).to_owned()).collect(),
            oper_classes_note: "auto_op".to_owned(),
            ..NetworkNeeds::default()
        },
    )
}

#[test]
fn oper_classes_are_distinct_with_the_default_first() {
    let a = opmode(&["oper", "admin"]);
    let b = opmode(&["oper", "net-admin", "admin"]);
    let g = grant(&[("a", &a), ("b", &b)]);
    assert_eq!(values(&g.oper_classes), ["oper", "admin", "net-admin"]);
    assert_eq!(g.oper_classes[0].why, ["a: auto_op", "b: auto_op"]);
    assert!(g.warnings.is_empty());
}

#[test]
fn a_different_default_class_is_warned() {
    let a = opmode(&["oper"]);
    let b = opmode(&["admin"]);
    let g = grant(&[("a", &a), ("b", &b)]);
    assert_eq!(values(&g.oper_classes), ["oper", "admin"]);
    assert_eq!(g.warnings.len(), 1);
    assert!(
        g.warnings[0].starts_with("b: wants \"admin\""),
        "{}",
        g.warnings[0]
    );
}

#[test]
fn oper_classes_only_with_user_opmode() {
    let mut m = opmode(&["oper"]);
    m.scopes.clear();
    assert!(grant(&[("a", &m)]).oper_classes.is_empty());
    let none = opmode(&[]);
    let g = grant_at(&[("a", &none)], ircu3_core::rules::INITIAL_RULES);
    assert!(g.oper_classes.is_empty());
    assert!(
        g.warnings[0].contains("names no operator class"),
        "{:?}",
        g.warnings
    );
}

/// From rules version 2 ircu3 accepts a `user.opmode` grant without operator classes (`+x` and `-o` only), so a
/// module naming none is no longer warned about; below it the grant is refused, and the warning says so.
#[test]
fn user_opmode_without_classes_depends_on_the_rules_version() {
    use ircu3_core::rules::{INITIAL_RULES, OPMODE_WITHOUT_CLASS_RULES};
    let none = opmode(&[]);
    let old = grant_at(&[("a", &none)], INITIAL_RULES);
    assert_eq!(old.warnings.len(), 1, "{:?}", old.warnings);
    assert!(
        old.warnings[0].contains(&format!("rules version {OPMODE_WITHOUT_CLASS_RULES}")),
        "{:?}",
        old.warnings
    );
    let new = grant_at(&[("a", &none)], OPMODE_WITHOUT_CLASS_RULES);
    assert!(new.oper_classes.is_empty());
    assert!(new.warnings.is_empty(), "{:?}", new.warnings);
    assert!(new.scopes.iter().any(|i| i.value == "user.opmode"));
}

#[test]
fn a_registration_check_needs_query_answer() {
    let needs = NetworkNeeds {
        registration_check: Some(RegistrationCheck::dronecheck("connection limits")),
        ..NetworkNeeds::default()
    };
    let with = manifest(Presence::None, &[Scope::QueryAnswer], needs.clone());
    let without = manifest(Presence::None, &[Scope::ServerNotice], needs);
    let plain = manifest(
        Presence::None,
        &[Scope::QueryAnswer],
        NetworkNeeds::default(),
    );
    let g = grant(&[("cc", &with), ("other", &without), ("plain", &plain)]);
    assert_eq!(
        g.registration_checks,
        [GrantCheck {
            name: "rustworld-cc".to_owned(),
            server: "svc.example".to_owned(),
            check: RegistrationCheck {
                kind: CheckKind::Dronecheck,
                hold: CheckHold::Soft,
                timeout_ms: 5000,
                on_unreachable: OnUnreachable::Accept,
                note: "connection limits".to_owned(),
            },
            why: "cc: connection limits".to_owned(),
        }]
    );
}

#[test]
fn a_long_instance_names_its_check_alone() {
    assert_eq!(check_name("ccontrol"), "rustworld-ccontrol");
    let long = "a".repeat(32);
    assert_eq!(check_name(&long), long);
}

/// A module's note on `channel.burst` joins its presence's reason, after it, naming the instance once.
#[test]
fn a_second_reason_of_one_instance_joins_its_first() {
    let mut presence = pseudo("E", "+i");
    if let Presence::Pseudo { channels, .. } = &mut presence {
        channels.push("#c".to_owned());
    }
    let m = manifest(
        presence,
        &[Scope::ChannelBurst],
        NetworkNeeds {
            scope_notes: BTreeMap::from([(Scope::ChannelBurst, "also #d".to_owned())]),
            ..NetworkNeeds::default()
        },
    );
    let other = manifest(
        Presence::None,
        &[Scope::ChannelBurst],
        NetworkNeeds::default(),
    );
    let g = grant(&[("ds", &m), ("x", &other)]);
    assert_eq!(
        g.scopes[0].why,
        [
            "ds: its pseudo-user burst-joins its channels opped; also #d",
            "x"
        ]
    );
}
