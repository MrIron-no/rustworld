//! The exceptional channels, LIST, HELP, LASTCOM, STATUS and REHASH.

use rustworld_core::NetEvent;
use rustworld_core::audit::{AuditEntry, AuditError};

use super::super::info::{lastcom_lines, seconds_string, status_lines};
use super::super::{COMMANDS, help, list};
use super::Fixture;
use crate::RunState;

#[tokio::test]
async fn exceptional_channels_are_added_listed_and_removed() {
    let Some(mut f) = Fixture::new("exceptional_channels_are_added_listed_and_removed").await
    else {
        return;
    };
    assert_eq!(
        f.send(2, "LIST exceptionalchannels").await,
        ["There are currently no exceptional channels"]
    );
    assert_eq!(
        f.send(2, "ADDEXCEPTIONALCHANNEL").await,
        ["SYNTAX: ADDEXCEPTIONALCHANNEL <channel name>"]
    );
    assert_eq!(
        f.send(2, "ADDEXCEPTIONALCHANNEL chan").await,
        ["Channel name must start with #"]
    );
    assert_eq!(
        f.send(2, "ADDEXCEPTIONALCHANNEL #Big").await,
        ["Successfully added #Big to the exceptional channels list"]
    );
    assert_eq!(
        f.send(2, "ADDEXCEPTIONALCHANNEL #big").await,
        ["Channel #big is already an exceptional channel"]
    );
    assert_eq!(f.send(2, "ADDEXCEPTIONALCHANNEL #Other").await.len(), 1);
    assert_eq!(
        f.send(3, "LIST EXCEPTIONALCHANNELS").await,
        ["Exceptional channels:", "Channel: #Big", "Channel: #Other"]
    );
    assert_eq!(
        f.send(2, "REMEXCEPTIONALCHANNEL #none").await,
        ["Channel #none isn't an exceptionalChannel"]
    );
    assert_eq!(
        f.send(2, "REMEXCEPTIONALCHANNEL none").await,
        ["Channel name must start with #"]
    );
    assert_eq!(
        f.send(2, "REMEXCEPTIONALCHANNEL #BIG").await,
        ["Successfully removed #BIG from the exceptional channels list"]
    );
    assert!(!f.store().is_exceptional("#big"));
    // A read-level user cannot change them.
    assert!(f.send(3, "ADDEXCEPTIONALCHANNEL #x").await.is_empty());
    assert!(!f.store().is_exceptional("#x"));
}

#[tokio::test]
async fn list_users_and_the_syntax_for_anything_else() {
    let Some(mut f) = Fixture::new("list_users_and_the_syntax_for_anything_else").await else {
        return;
    };
    assert_eq!(
        f.send(3, "LIST users").await,
        [
            "Users:",
            "Username: alice      Access: 1000",
            "Username: bob        Access:  750",
            "Username: carol      Access:  300",
            "Username: dave       Access:  300",
        ]
    );
    let syntax = ["SYNTAX: LIST (active|joinflood|users|exceptionalchannels)"];
    assert_eq!(f.send(3, "LIST").await, syntax);
    assert_eq!(f.send(3, "LIST fakeclients").await, syntax);
}

#[test]
fn list_follows_its_subcommand_table() {
    assert_eq!(
        list::syntax(),
        "(active|joinflood|users|exceptionalchannels)"
    );
    assert_eq!(
        list::help_lines(),
        [
            "  LIST active       - Show channels currently flagged as active",
            "  LIST joinflood    - Show channels currently being join flooded",
            "  LIST users        - Show all users in the system",
            "  LIST exceptionalchannels - Show the channels exempt from join-flood G-lines",
        ]
    );
}

#[test]
fn help_lists_every_command() {
    let lines = help::help_lines(&[]);
    assert_eq!(lines[..2], ["Available commands:", " "]);
    assert_eq!(
        lines[2],
        "  ACCESS () (<user>)             - View access level of yourself or another user"
    );
    assert!(lines.contains(&"  LASTCOM (<count>) (<days>)".to_owned()));
    assert!(lines.contains(&"  REHASH".to_owned()));
    assert_eq!(lines.len(), COMMANDS.len() + 4);
    assert_eq!(
        lines.last().unwrap(),
        "Type HELP <command> for more details."
    );
}

#[test]
fn help_for_a_command() {
    let one = |w: &str| help::help_lines(&[w.to_owned()]);
    assert_eq!(
        one("moduser"),
        [
            "Command    : MODUSER",
            "Syntax     : MODUSER (ACCESS) <user> <level>",
            "Description: Modify a user attribute (e.g. access level)",
            " ",
            "Examples:",
            "  MODUSER ACCESS SomeUser 200",
        ]
    );
    assert_eq!(one("status")[1], "Syntax     : STATUS");
    assert_eq!(one("LIST")[3..5], [" ", "Subcommands:"]);
    assert_eq!(one("ACCESS").len(), 7);
    assert_eq!(
        one("rehash"),
        ["Command    : REHASH", "Syntax     : REHASH"]
    );
    assert_eq!(
        one("hello"),
        ["Unknown command 'HELLO'. Type HELP for a list."]
    );
    // More than one word: the list, as in GNUWorld.
    assert_eq!(
        help::help_lines(&["list".to_owned(), "users".to_owned()])[0],
        "Available commands:"
    );
}

/// HELP is for every user, whatever their level.
#[tokio::test]
async fn help_is_for_any_user() {
    let Some(mut f) = Fixture::new("help_is_for_any_user").await else {
        return;
    };
    assert_eq!(f.send(3, "HELP").await[0], "Available commands:");
}

fn entry(ts: i64, account: Option<&str>, command: &str, args: &str) -> AuditEntry {
    AuditEntry {
        id: 0,
        ts_unix_ms: ts,
        actor_account: account.map(str::to_owned),
        actor: "alice!a@a.example".to_owned(),
        command: command.to_owned(),
        args: args.to_owned(),
        outcome: None,
    }
}

#[test]
fn lastcom_lines_are_gnuworlds() {
    let now = 1_700_000_000_000;
    let entries = vec![
        entry(
            1_700_000_000_000 - 90_000,
            Some("alice"),
            "ADDUSER",
            "bob 750",
        ),
        entry(1_700_000_000_000 - 3_600_000, None, "STATUS", ""),
    ];
    assert_eq!(
        lastcom_lines(Ok(entries), 20, 0, now),
        [
            "Listing last 20 commands.",
            "[ 1m30s ago - alice ] ADDUSER bob 750",
            "[ 1h ago - alice!a@a.example ] STATUS",
            "End of LASTCOM report.",
        ]
    );
    assert_eq!(
        lastcom_lines(Ok(Vec::new()), 5, 2, now),
        [
            "Listing last 5 commands from the last 2 day(s).",
            "End of LASTCOM report."
        ]
    );
    assert_eq!(
        lastcom_lines(Err(AuditError::NotConfigured), 5, 0, now),
        ["The audit log is not configured"]
    );
    assert_eq!(
        lastcom_lines(Err(AuditError::Disabled), 5, 0, now),
        ["The audit log is disabled"]
    );
}

#[tokio::test]
async fn lastcom_refuses_more_than_a_year() {
    let Some(mut f) = Fixture::new("lastcom_refuses_more_than_a_year").await else {
        return;
    };
    assert_eq!(
        f.send(3, "LASTCOM 5 366").await,
        ["You cannot see logs more than one year ago."]
    );
    assert_eq!(
        f.send(3, "LASTCOM 5 365").await,
        ["The audit log is not configured"]
    );
}

#[test]
fn seconds_are_shown_as_gnuworlds_convert() {
    for (secs, text) in [
        (0, "0s"),
        (59, "59s"),
        (60, "1m0s"),
        (3605, "1h0m5s"),
        (90_061, "1d1h1m1s"),
        (86_400, "1d0h0m0s"),
    ] {
        assert_eq!(seconds_string(secs), text, "{secs}");
    }
}

#[test]
fn status_lines_show_uptime_queue_and_state() {
    assert_eq!(
        status_lines(
            1_000_000,
            RunState::Burst,
            1_000_000 + 3_605_000,
            vec![" RANGE     : channelRange: 0.2".to_owned()],
            7,
        ),
        [
            "Uptime: 3605 (1h0m5s)",
            "Tests:",
            " RANGE     : channelRange: 0.2",
            "GLINEQUEUE : 7",
            "Current State: BURSTING",
        ]
    );
    assert_eq!(
        status_lines(0, RunState::Run, 0, Vec::new(), 0)[3],
        "Current State: RUNNING"
    );
}

#[tokio::test]
async fn status_runs_after_ready_and_takes_no_arguments() {
    let Some(mut f) = Fixture::new("status_runs_after_ready_and_takes_no_arguments").await else {
        return;
    };
    assert_eq!(
        f.send(3, "STATUS").await.last().unwrap(),
        "Current State: BURSTING"
    );
    f.deliver(NetEvent::Ready).await;
    assert_eq!(
        f.send(3, "STATUS").await.last().unwrap(),
        "Current State: RUNNING"
    );
    assert_eq!(f.send(3, "STATUS now").await, ["SYNTAX: STATUS"]);
}

/// REHASH reloads what was written behind the cache's back.
#[tokio::test]
async fn rehash_reloads_the_caches() {
    let Some(mut f) = Fixture::new("rehash_reloads_the_caches").await else {
        return;
    };
    sqlx::query("UPDATE dronescan.users SET access = 400 WHERE account = 'carol'")
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO dronescan.exceptional_channels (name, name_key) VALUES ('#X', '#x')")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.store().snapshot().user("carol").unwrap().access, 300);
    assert_eq!(
        f.send(2, "REHASH").await,
        ["Reloading all caches from the database...", "Done."]
    );
    assert_eq!(f.store().snapshot().user("carol").unwrap().access, 400);
    assert!(f.store().is_exceptional("#x"));
    // A failed reload keeps the caches.
    f.pool.close().await;
    assert_eq!(
        f.send(2, "REHASH").await,
        [
            "Reloading all caches from the database...",
            "Reloading failed; the caches are unchanged."
        ]
    );
    assert!(f.module_mut().store.as_ref().unwrap().is_exceptional("#x"));
}

/// INVITE, at no level as in GNUWorld: the sender is invited to the console channel by the pseudo-user, on the grant's
/// authority, with no reply.
#[tokio::test]
async fn invite_invites_the_sender_to_the_console() {
    let Some(mut f) = Fixture::new("invite_invites_the_sender_to_the_console").await else {
        return;
    };
    f.sent();
    assert!(f.send(3, "INVITE").await.is_empty());
    assert_eq!(
        f.sent(),
        [rustworld_mesh::Action::Invite {
            source: rustworld_mesh::Source::PseudoAct(super::ME),
            channel: "#ds.console".to_owned(),
            target: rustworld_mesh::SessionId(3),
        }]
    );
}
