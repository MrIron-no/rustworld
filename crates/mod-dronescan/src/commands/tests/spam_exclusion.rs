//! SPAM EXCLUSION: LIST, ADD, DEL and every field of SET, with GNUWorld's texts (`SC` = SPAMCommand.cc).

use super::spam::{run, spam_fixture};

/// SC 1583-1666: ADD, LIST word for word, and DEL by id.
#[tokio::test]
async fn exclusion_add_list_and_del() {
    let Some(mut f) = spam_fixture("exclusion_add_list_and_del").await else {
        return;
    };
    for (line, reply) in [
        (
            "SPAM EXCLUSION ADD NICK",
            "Usage: SPAM EXCLUSION ADD <CHAN|NICK|IP|OPER|GATEWAYIP> <value>",
        ),
        (
            "SPAM EXCLUSION ADD HOST x",
            "Invalid exclusion type. Use: CHAN, NICK, IP, OPER, GATEWAYIP",
        ),
        (
            "SPAM EXCLUSION ADD gatewayip 5.254.36.56/29",
            "Exclusion added: GATEWAYIP 5.254.36.56/29 (id: 1).",
        ),
        ("SPAM EX A nick x*", "Exclusion added: NICK x* (id: 2)."),
        ("SPAM EX A NICK x*", "Failed to add exclusion (duplicate?)."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert_eq!(
        f.send(3, "SPAM EXCLUSION LIST").await,
        [
            "=== Spam Exclusions (2) ===",
            "ID   Type      Value",
            "1    GATEWAYIP 5.254.36.56/29",
            "2    NICK      x*",
            "--- 2 exclusion(s) ---",
        ]
    );
    assert!(f.module_mut().spam.gateway("5.254.36.57"));
    for (line, reply) in [
        ("SPAM EXCLUSION DEL", "Usage: SPAM EXCLUSION DEL <id>"),
        ("SPAM EXCLUSION DEL 9", "Exclusion 9 not found."),
        // atoi: a word that is no number is 0 (SC 1645).
        ("SPAM EXCLUSION DEL one", "Exclusion 0 not found."),
        ("SPAM EXCLUSION DEL 1x", "Exclusion 1 deleted."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert!(!f.module_mut().spam.gateway("5.254.36.57"));
    assert_eq!(
        f.send(1, "SPAM EXCLUSION bogus").await,
        ["Unknown verb 'bogus'. Use ADD(A), DEL(D), LIST(L), SET(S)."]
    );
}

/// SC 1668-1717: both fields of SET and the refusals.
#[tokio::test]
async fn exclusion_set_changes_both_fields() {
    let Some(mut f) = spam_fixture("exclusion_set_changes_both_fields").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EXCLUSION ADD NICK x*",
            "SPAM EXCLUSION ADD IP 10.0.0.0/8",
        ],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM EXCLUSION SET 1 value",
            "Exclusion 1: value set to ''.",
        ),
        (
            "SPAM EXCLUSION SET 1",
            "Usage: SPAM EXCLUSION SET <id> <field> <value>",
        ),
        ("SPAM EXCLUSION SET 7 value y", "Exclusion 7 not found."),
        (
            "SPAM EXCLUSION SET 1 Bogus y",
            "Unknown field 'bogus'. Valid: exclusion_type, value",
        ),
        (
            "SPAM EXCLUSION SET 1 exclusion_type HOST",
            "Invalid exclusion type. Use: CHAN, NICK, IP, OPER, GATEWAYIP",
        ),
        (
            "SPAM EXCLUSION SET 1 VALUE 10.0.0.0/8",
            "Exclusion 1: value set to '10.0.0.0/8'.",
        ),
        (
            "SPAM EXCLUSION SET 1 exclusion_type ip",
            "Failed to update exclusion 1.",
        ),
        (
            "SPAM EX S 1 exclusion_type oper",
            "Exclusion 1: exclusion_type set to 'oper'.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let ex = f.store().spam().exclusions[0].clone();
    assert_eq!(
        (ex.exclusion_type.as_str(), ex.value.as_str()),
        ("OPER", "10.0.0.0/8")
    );
    assert_eq!(
        f.module_mut().spam.graph.exclusions[0].exclusion_type,
        "OPER"
    );
}
