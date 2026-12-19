//! ACCESS, ADDUSER, MODUSER and REMUSER.

use super::Fixture;

#[tokio::test]
async fn access_shows_the_caller_or_another_user() {
    let Some(mut f) = Fixture::new("access_shows_the_caller_or_another_user").await else {
        return;
    };
    let lines = f.send(3, "ACCESS").await;
    assert_eq!(lines[0], "Username : carol      Access:  300");
    // Seen by this very command.
    assert!(lines[1].starts_with("Last Seen: 20"), "{lines:?}");
    assert_eq!(lines[2], "Last Updated: 2023-11-14 22:13:20 (by test)");
    let lines = f.send(3, "ACCESS DAVE").await;
    assert_eq!(
        lines,
        [
            "Username : dave       Access:  300",
            // ACCESSCommand.cc 62: prettyTime of GNUWorld's 0 for never.
            "Last Seen: 1970-01-01 00:00:00",
            "Last Updated: 2023-11-14 22:13:20 (by test)",
        ]
    );
    assert_eq!(f.send(3, "ACCESS nobody").await, ["No such user nobody"]);
    // Two arguments: the caller, as GNUWorld's `st.size() == 2` test reads it.
    assert_eq!(
        f.send(3, "ACCESS dave x").await[0],
        "Username : carol      Access:  300"
    );
}

#[tokio::test]
async fn adduser_needs_the_account_online_with_an_id() {
    let Some(mut f) = Fixture::new("adduser_needs_the_account_online_with_an_id").await else {
        return;
    };
    assert_eq!(
        f.send(2, "ADDUSER hank").await,
        ["SYNTAX: ADDUSER <user> <access>"]
    );
    assert_eq!(
        f.send(2, "ADDUSER Carol 100").await,
        ["The user carol has already been added."]
    );
    for level in ["0", "-1", "x", "750", "900"] {
        assert_eq!(
            f.send(2, &format!("ADDUSER hank {level}")).await,
            ["Please choose a sensible access level."],
            "{level}"
        );
    }
    assert_eq!(
        f.send(2, "ADDUSER nobody 100").await,
        ["nobody must be logged in to an account with an ID to be added"]
    );
    // An account whose only client has ID 0 is not online with an ID either.
    assert_eq!(
        f.send(1, "ADDUSER erin 100").await,
        ["erin must be logged in to an account with an ID to be added"]
    );
    assert_eq!(
        f.send(2, "ADDUSER HANK 749").await,
        ["User HANK successfully added."]
    );
    let hank = f.store().snapshot().user("hank").unwrap().clone();
    assert_eq!((hank.account_id, hank.access), (8, 749));
    assert_eq!(hank.updated_by.as_deref(), Some("bob!b@b.example"));
    // hank is now a user: ID 8 matches.
    assert_eq!(
        f.send(8, "ACCESS").await[0],
        "Username : hank       Access:  749"
    );
    // A user need not be an IRC operator to be added.
    assert_eq!(
        f.send(1, "ADDUSER ivan 300").await,
        ["User ivan successfully added."]
    );
    assert_eq!(f.store().snapshot().user("ivan").unwrap().account_id, 10);
}

#[tokio::test]
async fn moduser_access_sets_a_level_below_the_callers() {
    let Some(mut f) = Fixture::new("moduser_access_sets_a_level_below_the_callers").await else {
        return;
    };
    assert_eq!(
        f.send(2, "MODUSER").await,
        ["SYNTAX: MODUSER (ACCESS) <user> <level>"]
    );
    assert_eq!(
        f.send(2, "MODUSER access carol").await,
        ["SYNTAX: MODUSER (ACCESS) <user> <level>"]
    );
    assert!(f.send(2, "MODUSER FLAGS carol 1").await.is_empty());
    assert_eq!(
        f.send(2, "MODUSER ACCESS nobody 5").await,
        ["No such user."]
    );
    for level in ["0", "750", "1000"] {
        assert_eq!(
            f.send(2, &format!("MODUSER ACCESS carol {level}")).await,
            ["You cannot grant a user equal or higher access than yourself."]
        );
    }
    // Not GNUWorld's: a user at or above the caller's level is not changed.
    assert_eq!(
        f.send(2, "MODUSER ACCESS alice 5").await,
        ["You cannot change someone with higher or equal access."]
    );
    assert_eq!(f.store().snapshot().user("alice").unwrap().access, 1000);
    assert_eq!(
        f.send(2, "MODUSER ACCESS Carol 500").await,
        ["Successfully changed carol's access to 500."]
    );
    let carol = f.store().snapshot().user("carol").unwrap().clone();
    assert_eq!(carol.access, 500);
    // MODUSERCommand.cc 80-81: the access alone; the last update and its author stay.
    assert_eq!(carol.updated_by.as_deref(), Some("test"));
    assert_eq!(carol.updated_at, 1_700_000_000_000);
    assert_eq!(
        f.send(3, "ACCESS").await[0],
        "Username : carol      Access:  500"
    );
}

#[tokio::test]
async fn remuser_removes_only_lower_levels() {
    let Some(mut f) = Fixture::new("remuser_removes_only_lower_levels").await else {
        return;
    };
    assert_eq!(f.send(2, "REMUSER").await, ["SYNTAX: REMUSER <user>"]);
    assert_eq!(
        f.send(2, "REMUSER nobody").await,
        ["The user nobody does not exist."]
    );
    for target in ["alice", "bob"] {
        assert_eq!(
            f.send(2, &format!("REMUSER {target}")).await,
            ["You cannot remove someone with higher or equal access."]
        );
    }
    assert_eq!(
        f.send(2, "REMUSER CAROL").await,
        ["User carol successfully removed."]
    );
    assert!(f.store().snapshot().user("carol").is_none());
    // carol is no user any more.
    assert!(f.send(3, "ACCESS").await.is_empty());
}

/// A failed write answers in GNUWorld's words: ADDUSERCommand.cc 86, MODUSERCommand.cc 86, REMUSERCommand.cc 75,
/// ADDEXCEPTIONALCHANNELCommand.cc 59 and REMEXCEPTIONALCHANNELCommand.cc 59. The database is closed under the store.
#[tokio::test]
async fn failed_writes_answer_in_gnuworlds_words() {
    let Some(mut f) = Fixture::new("failed_writes_answer_in_gnuworlds_words").await else {
        return;
    };
    assert_eq!(
        f.send(1, "ADDEXCEPTIONALCHANNEL #kept").await,
        ["Successfully added #kept to the exceptional channels list"]
    );
    f.pool.close().await;
    for (text, reply) in [
        ("ADDUSER hank 100", "An error occured whilst adding hank."),
        (
            "MODUSER ACCESS carol 200",
            "There was a problem changing the access level.",
        ),
        ("REMUSER carol", "There was a problem removing the user."),
        (
            "ADDEXCEPTIONALCHANNEL #new",
            "Failed to add #new to the exceptional channels list",
        ),
        (
            "REMEXCEPTIONALCHANNEL #kept",
            "Failed to remove #kept from the exceptional channels list",
        ),
    ] {
        assert_eq!(f.send(1, text).await, [reply], "{text}");
    }
    // The cache is as it was.
    assert_eq!(f.store().snapshot().user("carol").unwrap().access, 300);
    assert!(f.store().snapshot().user("hank").is_none());
    assert!(f.store().is_exceptional("#kept") && !f.store().is_exceptional("#new"));
}

/// GNUWorld marks the user seen before it looks the word up or checks a level (dronescan.cc 624-627): an unknown word
/// and a command refused for its level update last_seen too.
#[tokio::test]
async fn an_unknown_word_and_a_denied_command_mark_the_user_seen() {
    let Some(mut f) = Fixture::new("an_unknown_word_and_a_denied_command_mark_the_user_seen").await
    else {
        return;
    };
    assert!(f.send(3, "NOSUCH").await.is_empty());
    let seen = f.store().snapshot().user("carol").unwrap().last_seen;
    assert!(seen.is_some());
    assert_eq!(f.store().snapshot().user("dave").unwrap().last_seen, None);
    assert!(
        f.send(3, "REMUSER dave").await.is_empty(),
        "denied silently"
    );
    let again = f.store().snapshot().user("carol").unwrap().last_seen;
    assert!(again.is_some() && again >= seen);
}
