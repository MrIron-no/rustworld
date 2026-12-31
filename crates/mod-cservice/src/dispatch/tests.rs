//! Dispatch against cservice.cc 761-909 (OnPrivateMessage), 181-264 (the registration) and 1248-1302 (OnCTCP).

use super::*;
use crate::testkit::{
    ALICE, BOB, CAROL, CAROL_HIDDEN, Sent, logged, module, module_with_db, notices_to, privmsg,
    send, sent, silences,
};
use rustworld_mesh::SilenceChange;

/// Every kept command's flood points as GNUWorld registers it (cservice.cc 181-264).
#[test]
fn each_kept_command_costs_gnuworlds_points() {
    let expected: &[(&str, u16)] = &[
        ("SHOWCOMMANDS", 3), // 181
        ("LOGIN", 30),       // 182
        ("ACCESS", 5),       // 183-185
        ("CHANINFO", 3),     // 186, 219
        ("ISREG", 4),        // 187
        ("VERIFY", 3),       // 188
        ("HELP", 4),         // 191
        ("SHOWIGNORE", 3),   // 193
        ("SUPPORT", 15),     // 194
        ("CERT", 10),        // 199
        ("OP", 3),           // 203
        ("DEOP", 3),         // 204
        ("VOICE", 3),        // 205
        ("DEVOICE", 3),      // 206
        ("ADDUSER", 8),      // 207
        ("REMUSER", 4),      // 208
        ("MODINFO", 6),      // 209-212
        ("SET", 6),          // 213-216
        ("INVITE", 2),       // 217
        ("TOPIC", 4),        // 218
        ("INFO", 3),         // 220
        ("BANLIST", 3),      // 221
        ("KICK", 4),         // 222
        ("STATUS", 4),       // 223
        ("SUSPEND", 5),      // 224-225
        ("UNSUSPEND", 5),    // 226
        ("BAN", 5),          // 227-228
        ("UNBAN", 5),        // 229
        ("LBANLIST", 5),     // 230
        ("NEWPASS", 8),      // 231
        ("JOIN", 8),         // 232
        ("PART", 8),         // 233
        ("CLEARMODE", 4),    // 236
        ("SUSPENDME", 15),   // 237
        ("MODE", 4),         // 238
        ("WHITELIST", 10),   // 240-241
        ("SCANHOST", 10),    // 242-244
        ("SCANUNAME", 10),   // 245
        ("SCANEMAIL", 10),   // 246
        ("REMIGNORE", 5),    // 247
        ("REGISTER", 8),     // 248
        ("REMOVEALL", 15),   // 249
        ("PURGE", 8),        // 250
        ("FORCE", 8),        // 251
        ("UNFORCE", 8),      // 252
        ("SERVNOTICE", 5),   // 253
        ("SAY", 5),          // 254
        ("DO", 5),           // 255
        ("REHASH", 5),       // 257-258
        ("STATS", 8),        // 259
        ("ADDCOMMENT", 10),  // 260
        ("SHUTDOWN", 10),    // 261
        ("HELLO", 10),       // 264 (ALLOW_HELLO)
    ];
    let table: Vec<(&str, u16)> = COMMANDS.iter().map(|c| (c.name, c.points)).collect();
    assert_eq!(table, expected);
}

/// What is not ported is not registered: SEARCH (189, commented out), MOTD (190), RANDOM (192), NOTE and NOTES
/// (195-198), W (200-202), OPERJOIN and OPERPART (234-235), QUOTE (256); HELLO (264) only with `allow_hello`; the
/// lookup is case-insensitive.
#[test]
fn unported_commands_are_not_registered() {
    for name in [
        "SEARCH", "RANDOM", "NOTE", "NOTES", "W", "OPERJOIN", "OPERPART", "QUOTE", "MOTD",
    ] {
        assert!(lookup(name, true).is_none(), "{name}");
    }
    assert!(lookup("hello", false).is_none());
    assert_eq!(lookup("hello", true).map(|c| c.points), Some(10));
    assert_eq!(
        lookup("sHoWiGnOrE", false).map(|c| c.name),
        Some("SHOWIGNORE")
    );
    assert_eq!(
        lookup("HELP", false).unwrap().usage(),
        "SYNTAX: HELP [command]"
    );
}

/// cservice.cc 783-787: LOGIN, NEWPASS and SUSPENDME on a plain path, in any case, before the lookup and free.
#[tokio::test]
async fn secure_only_commands_are_refused_on_a_plain_path() {
    let (mut m, ctx, log, net) = module("");
    for word in ["LOGIN", "newpass", "SuspendMe"] {
        send(&mut m, &ctx, &net, ALICE, &format!("{word} a b"), 100).await;
        let upper = word.to_ascii_uppercase();
        assert_eq!(
            notices_to(&log, ALICE).await,
            [format!("To use {upper}, you must /msg X@test.member")]
        );
    }
    assert_eq!(m.flood().client(ALICE).points, 0);
    // On the secure path LOGIN is looked up and run (phase 3): no such user, its 30 points.
    m.on_message(&ctx, &net, &privmsg(ALICE, "LOGIN a b", true), 100, 100)
        .await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["AUTHENTICATION FAILED as a"]
    );
    assert_eq!(m.flood().client(ALICE).points, 30);
}

/// 772-775: an empty line is answered and costs nothing.
#[tokio::test]
async fn an_empty_line_is_an_incomplete_command() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "   ", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, ["Incomplete command"]);
    assert_eq!(m.flood().client(ALICE).points, 0);
}

/// 811-827: an unknown command gets no answer and costs 3 points, to the client and to its IP; so does a kept
/// command whose phase has not landed.
#[tokio::test]
async fn an_unknown_command_is_silent_and_costs_three() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "FROBNICATE now", 100).await;
    send(&mut m, &ctx, &net, ALICE, "unban #chan nick", 101).await;
    assert!(sent(&log).await.is_empty());
    assert_eq!(m.flood().client(ALICE).points, 6);
    assert_eq!(m.flood().ip_points("192.0.2.1"), 6);
}

/// A client over `input_flood` is ignored with GNUWorld's notice and nothing more is read from it; the expiry timer
/// lifts the ignore an hour later and it is let through again.
#[tokio::test]
async fn a_flooding_client_is_ignored_then_let_through() {
    let (mut m, ctx, log, net) = module("");
    // 11 unknown commands: 33 points, above 30.
    for _ in 0..11 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    assert!(sent(&log).await.is_empty());
    send(&mut m, &ctx, &net, ALICE, "FOO", 101).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["Flood me will you? I'm not going to listen to you anymore."]
    );
    send(&mut m, &ctx, &net, ALICE, "", 102).await;
    assert!(sent(&log).await.is_empty());
    m.flood.expire(101 + 3600);
    send(&mut m, &ctx, &net, ALICE, "", 3702).await;
    assert!(sent(&log).await.is_empty());
    m.flood.expire(101 + 3601);
    send(&mut m, &ctx, &net, ALICE, "", 3703).await;
    assert_eq!(notices_to(&log, ALICE).await, ["Incomplete command"]);
}

/// The relay channel hears of a flood when the `variables` row FLOOD_MESSAGES is 1 (cservice.config.sql), as GNUWorld's
/// `logAdminMessage` (3164-3184): a server notice `[X] …`.
#[tokio::test]
async fn a_flood_is_relayed_when_flood_messages_is_one() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("dispatch_relay", "").await else {
        return;
    };
    for _ in 0..11 {
        send(&mut m, &ctx, &net, ALICE, "FOO bar baz", 100).await;
    }
    send(&mut m, &ctx, &net, ALICE, "FOO bar baz", 101).await;
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(
                ALICE,
                "Flood me will you? I'm not going to listen to you anymore.".into()
            ),
            Sent::ToChannel(
                "#coder-com".into(),
                "[X] MSG-FLOOD from alice!~al@host.example (PRIVMSG)".into()
            ),
        ]
    );
}

/// Per-IP flood: points of the IP (here charged as from alice) above five times `input_flood` ignore bob, a client
/// of the same IP below his own limit, with the other notice (640-649).
#[tokio::test]
async fn per_ip_flood_through_dispatch() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, BOB, "FOO", 100).await;
    m.flood.charge(ALICE, Some("192.0.2.1"), 147, 100);
    send(&mut m, &ctx, &net, BOB, "FOO", 101).await;
    assert!(sent(&log).await.is_empty());
    send(&mut m, &ctx, &net, BOB, "FOO", 102).await;
    assert_eq!(
        notices_to(&log, BOB).await,
        ["Flood me will you? I'm not going to listen to you or your friends anymore."]
    );
    assert!(m.flood().client(BOB).ignored);
}

/// Output flood by bytes: what X sends counts; above `output_flood` in the window the client is ignored.
#[tokio::test]
async fn output_flood_by_bytes_through_dispatch() {
    let (mut m, ctx, log, net) = module("output_flood = 30");
    send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    send(&mut m, &ctx, &net, ALICE, "", 100).await;
    send(&mut m, &ctx, &net, ALICE, "", 100).await;
    assert_eq!(m.flood().client(ALICE).output, 36);
    send(&mut m, &ctx, &net, ALICE, "FOO", 101).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "Incomplete command",
            "Incomplete command",
            "I think I've sent you a little too much data, I'm going to ignore you for a while."
        ]
    );
    assert!(m.flood().client(ALICE).ignored);
}

/// OnCTCP (1248-1300): 5 points, GNUWorld's answers, sent without counting as output.
#[tokio::test]
async fn ctcps_get_gnuworlds_answers() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "\u{1}PING 12345\u{1}", 100).await;
    send(&mut m, &ctx, &net, ALICE, "\u{1}TIME\u{1}", 100).await;
    send(&mut m, &ctx, &net, ALICE, "\u{1}FLOOD\u{1}", 100).await;
    send(&mut m, &ctx, &net, ALICE, "\u{1}WHAT ever\u{1}", 100).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "\u{1}PING 12345\u{1}",
            "\u{1}TIME Time you got a watch?\u{1}",
            "\u{1}ERRMSG WHAT ever\u{1}"
        ]
    );
    assert_eq!(m.flood().client(ALICE).points, 20);
    assert_eq!(m.flood().client(ALICE).output, 0);
}

#[test]
fn ctcp_replies() {
    assert_eq!(
        ctcp_reply("\u{1}DCC CHAT x\u{1}").unwrap(),
        "\u{1}DCC CHAT x REJECT\u{1}"
    );
    assert_eq!(
        ctcp_reply("\u{1}gender\u{1}").unwrap(),
        "\u{1}gender Tried to be a man again - there was a slip - now I'm an IT\u{1}"
    );
    assert_eq!(
        ctcp_reply("\u{1}VERSION\u{1}").unwrap(),
        format!("\u{1}VERSION {}\u{1}", version())
    );
    assert!(version().starts_with("Undernet P10 Channel Services II [RustWorld "));
    assert_eq!(ctcp_reply("\u{1}\u{1}"), None);
}

/// src/server.cc 2296-2318: one notice per line, empty lines dropped, a long line broken at a space.
#[test]
fn texts_are_cut_as_send_text() {
    assert_eq!(notice_lines("a\nb\r\n\nc", 495), ["a", "b", "c"]);
    assert_eq!(notice_lines("aaaa bbbb cc", 10), ["aaaa bbbb", "cc"]);
    // No space in the second half: cut at the room.
    assert_eq!(notice_lines("a bbbbbbbbbbbb", 10), ["a bbbbbbbb", "bbbb"]);
    assert!(notice_lines("", 10).is_empty());
}

/// Messages to a channel or of another kind are not commands.
#[tokio::test]
async fn only_privmsgs_to_x_are_read() {
    let (mut m, ctx, log, net) = module("");
    let mut notice = privmsg(ALICE, "", false);
    notice.kind = MsgKind::Notice;
    m.on_message(&ctx, &net, &notice, 100, 100).await;
    let mut chan = privmsg(ALICE, "", false);
    chan.target = InboundTarget::Channel("#c".into());
    m.on_message(&ctx, &net, &chan, 100, 100).await;
    assert!(sent(&log).await.is_empty());
}

/// GNUWorld's `getNickUserHost()` (iClient.h 186-188, 221): a `+x` client with an account is ignored, relayed and
/// listed under its hidden host, never its real one.
#[tokio::test]
async fn a_hidden_client_is_known_by_its_hidden_host() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("dispatch_hidden", "").await else {
        return;
    };
    for _ in 0..11 {
        send(&mut m, &ctx, &net, CAROL, "FOO", 100).await;
    }
    send(&mut m, &ctx, &net, CAROL, "FOO", 101).await;
    let mask = format!("*!ca@{CAROL_HIDDEN}");
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(
                CAROL,
                "Flood me will you? I'm not going to listen to you anymore.".into()
            ),
            Sent::ToChannel(
                "#coder-com".into(),
                format!("[X] MSG-FLOOD from carol!ca@{CAROL_HIDDEN} (PRIVMSG)")
            ),
        ]
    );
    assert!(m.flood().ignores().contains_key(&mask));
    assert_eq!(m.flood().ignores().len(), 1);
    send(&mut m, &ctx, &net, BOB, "SHOWIGNORE", 101).await;
    let lines = notices_to(&log, BOB).await;
    assert_eq!(lines[1], format!("{mask} for 0 minutes"));
    assert!(lines.iter().all(|l| !l.contains("real.example")));
}

/// The command log record (cservice.cc 883-904, P7): `<COMMAND> [<arguments>] by <nick!ident@host>`, then
/// ` (user <account>, ID <id>)` for a client with an account, under `module::cservice::commands` for a command run,
/// with the hidden host; nothing for an unknown command, nothing with `log_commands = false`.
#[tokio::test]
async fn log_commands_records_each_command_run() {
    let (mut m, ctx, log, net) = module("");
    let _ = logged();
    send(&mut m, &ctx, &net, ALICE, "help  me", 100).await;
    send(&mut m, &ctx, &net, CAROL, "SHOWIGNORE", 100).await;
    send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    let _ = sent(&log).await;
    assert_eq!(
        logged(),
        [
            (
                "module::cservice::commands".to_owned(),
                "HELP me by alice!~al@host.example".to_owned()
            ),
            (
                "module::cservice::commands".to_owned(),
                format!("SHOWIGNORE by carol!ca@{CAROL_HIDDEN} (user carolacct, ID 33)")
            ),
        ]
    );
    let (mut m, ctx, _log, net) = module("log_commands = false");
    send(&mut m, &ctx, &net, ALICE, "HELP", 100).await;
    assert!(logged().is_empty());
}

/// The record's text (cservice.cc 883-904): the arguments joined by one space (`assemble(1)`), left out for LOGIN,
/// NEWPASS and SUSPENDME, so a password is never logged; the account's name and id when the client has one.
#[test]
fn the_command_log_text() {
    let mask = "nick!id@host";
    assert_eq!(
        command_log_text("HELP", &["help", "set", "lang"], mask, None),
        "HELP set lang by nick!id@host"
    );
    assert_eq!(
        command_log_text("STATUS", &["status"], mask, Some(("acct", 7))),
        "STATUS by nick!id@host (user acct, ID 7)"
    );
    for (name, line) in [
        ("LOGIN", ["login", "user", "secret"]),
        ("NEWPASS", ["newpass", "secret", "secret"]),
        ("SUSPENDME", ["suspendme", "secret", "x"]),
    ] {
        let text = command_log_text(name, &line, mask, Some(("acct", 0)));
        assert_eq!(text, format!("{name} by nick!id@host (user acct, ID 0)"));
        assert!(!text.contains("secret"));
    }
}

/// SET TOTP CONFIRM's token (any case of TOTP and CONFIRM) is `***` in the arguments; the other words and other
/// commands, SET's included, are as typed.
#[test]
fn the_redacted_arguments() {
    assert_eq!(
        redacted_args("SET", &["set", "totp", "Confirm", "123456", "-force"]),
        ["totp", "Confirm", "***", "-force"]
    );
    assert_eq!(
        redacted_args("SET", &["SET", "TOTP", "CONFIRM", "123456"]),
        ["TOTP", "CONFIRM", "***"]
    );
    assert_eq!(
        redacted_args("SET", &["SET", "TOTP", "CONFIRM"]),
        ["TOTP", "CONFIRM"]
    );
    assert_eq!(redacted_args("SET", &["SET", "TOTP", "ON"]), ["TOTP", "ON"]);
    assert_eq!(
        redacted_args("SET", &["SET", "#chan", "TOTP", "CONFIRM"]),
        ["#chan", "TOTP", "CONFIRM"]
    );
    assert_eq!(
        redacted_args("HELP", &["HELP", "TOTP", "CONFIRM", "123456"]),
        ["TOTP", "CONFIRM", "123456"]
    );
    assert_eq!(redacted_args("STATUS", &["status"]), Vec::<&str>::new());
    assert_eq!(
        command_log_text("SET", &["set", "totp", "confirm", "123456"], "n!i@h", None),
        "SET totp confirm *** by n!i@h"
    );
}

/// StringTokenizer splits on spaces only (libgnuworld/StringTokenizer.cc 71-170): a line of a tab or a CR is a word,
/// an unknown command (silent, 3 points), not `Incomplete command`.
#[tokio::test]
async fn words_are_split_on_spaces_only() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "\t", 100).await;
    send(&mut m, &ctx, &net, ALICE, "\r", 100).await;
    assert!(sent(&log).await.is_empty());
    assert_eq!(m.flood().client(ALICE).points, 6);
    assert_eq!(words("  HELP   set\tlang "), ["HELP", "set\tlang"]);
}

/// A registered command whose phase has not landed is flood-checked with the whole line (cservice.cc 832), so its
/// relay comment is its first two words.
#[tokio::test]
async fn an_unlanded_commands_relay_comment_is_its_first_two_words() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("dispatch_unlanded", "").await else {
        return;
    };
    for _ in 0..12 {
        send(&mut m, &ctx, &net, ALICE, "access #chan bob -min 100", 100).await;
    }
    let relay: Vec<Sent> = sent(&log)
        .await
        .into_iter()
        .filter(|s| matches!(s, Sent::ToChannel(..)))
        .collect();
    assert_eq!(
        relay,
        [Sent::ToChannel(
            "#coder-com".into(),
            "[X] MSG-FLOOD from alice!~al@host.example (access #chan)".into()
        )]
    );
}

/// A sender the state lacks has no IP: its points count for no IP bucket.
#[tokio::test]
async fn a_sender_missing_from_the_state_has_no_ip_points() {
    let (mut m, ctx, _log, net) = module("");
    send(
        &mut m,
        &ctx,
        &net,
        rustworld_mesh::SessionId(77),
        "FOO",
        100,
    )
    .await;
    assert_eq!(m.flood().client(rustworld_mesh::SessionId(77)).points, 3);
    assert_eq!(m.flood().ip_points(""), 0);
}

/// `logPrivAdminMessage` without `priv_relay_channel` on the network (cservice.cc 3197-3201) sends nothing and warns,
/// "privileged" spelt right where GNUWorld writes "prileved" (R28, the user's decision of 2026-12-23).
#[tokio::test]
async fn the_privileged_relay_warning_is_spelt_right() {
    let (m, ctx, log, net) = module("priv_relay_channel = \"#nowhere\"");
    let _ = logged();
    m.log_priv_admin_message(&ctx, &net, "hello");
    assert_eq!(sent(&log).await, []);
    let warned: Vec<String> = logged().into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        warned,
        ["Unable to locate privileged relay channel #nowhere on network!"]
    );
}

/// The sender's oper test is GNUWorld's `isOper()`, any `+o` client (S17): an operator grant, or a pseudo-user shown
/// as an operator (`pseudo_oper`); a client with neither is not one.
#[test]
fn sender_oper_is_any_plus_o_client() {
    use rustworld_mesh::testkit::{StateBuilder, sid};
    let net = StateBuilder::new()
        .user(1, "alice", "al", "a.example", "192.0.2.1")
        .user(2, "bob", "bob", "b.example", "192.0.2.2")
        .oper(2, "admin")
        .user(3, "bot", "bot", "c.example", "192.0.2.3")
        .umodes(3, "+o")
        .build();
    let oper_of = |n: u128| sender_of(&net, &privmsg(sid(n), "x", false)).2;
    assert!(!oper_of(1), "no +o");
    assert!(oper_of(2), "an operator grant");
    assert!(oper_of(3), "a pseudo-user shown as an operator");
}

/// P3 withdrawn: a trip SILENCEs the client's ban mask from X (`Silence(theClient, silenceMask)`, 616-618), and the
/// expiry UnSilences it (2243-2244). X also keeps dropping the client itself.
#[tokio::test]
async fn a_flooding_client_is_silenced_until_the_expiry() {
    let (mut m, ctx, log, net) = module("");
    for _ in 0..12 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    assert_eq!(
        silences(&log).await,
        [vec![SilenceChange::add("*!~*@host.example")]]
    );
    assert!(m.flood.is_ignored(ALICE, "alice!~al@host.example"));
    m.on_expire(&ctx, 100 + 3600);
    assert!(silences(&log).await.is_empty());
    m.on_expire(&ctx, 100 + 3601);
    assert_eq!(
        silences(&log).await,
        [vec![SilenceChange::remove("*!~*@host.example")]]
    );
}

/// The output flood and the CTCP flood SILENCE too (740-742; `OnCTCP` through `hasFlooded`).
#[tokio::test]
async fn output_and_ctcp_floods_are_silenced() {
    let (mut m, ctx, log, net) = module("output_flood = 30");
    send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    send(&mut m, &ctx, &net, ALICE, "", 100).await;
    send(&mut m, &ctx, &net, ALICE, "", 100).await;
    send(&mut m, &ctx, &net, ALICE, "FOO", 101).await;
    assert!(m.flood().client(ALICE).ignored);
    assert_eq!(
        silences(&log).await,
        [vec![SilenceChange::add("*!~*@host.example")]]
    );
    let (mut m, ctx, log, net) = module("");
    for _ in 0..8 {
        send(&mut m, &ctx, &net, BOB, "\u{1}PING 1\u{1}", 100).await;
    }
    assert_eq!(
        silences(&log).await,
        [vec![SilenceChange::add("*!bob@oper.example")]]
    );
}

/// A SILENCE the network refuses (here the list's cap) is logged once, at WARN, and changes nothing else: the
/// client is still ignored, and X still drops it.
#[tokio::test]
async fn a_refused_silence_is_logged_once() {
    let (mut m, ctx, _log, net) =
        crate::testkit::module_on("", crate::testkit::network(), |a: &Action| match a {
            Action::Silence { .. } => Outcome::Refused(
                "silence list full (25 entries, 1000 bytes): *!~*@host.example".into(),
            ),
            _ => Outcome::Confirmed,
        });
    let _ = logged();
    for _ in 0..14 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let warned: Vec<String> = logged()
        .into_iter()
        .map(|(_, t)| t)
        .filter(|t| t.contains("SILENCE"))
        .collect();
    assert_eq!(
        warned,
        [
            "SILENCE +*!~*@host.example refused: silence list full (25 entries, 1000 bytes): *!~*@host.example"
        ]
    );
    assert!(m.flood.is_ignored(ALICE, "alice!~al@host.example"));
}

/// After a restart or a `Resync`, X's SILENCE list on the network is reconciled with its ignores: an entry no ignore
/// has is removed, an ignore's mask missing is added; in step, nothing is sent.
#[tokio::test]
async fn the_silence_list_is_reconciled_with_the_ignores() {
    let stale = std::sync::Arc::new(
        rustworld_mesh::testkit::StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .silence(1000, &["*!*@stale.example".to_owned()])
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .build(),
    );
    let (mut m, ctx, log, net) =
        crate::testkit::module_on("", stale, |_: &Action| Outcome::Confirmed);
    m.reconcile_silences(&ctx, &net);
    assert_eq!(
        silences(&log).await,
        [vec![SilenceChange::remove("*!*@stale.example")]]
    );
    for _ in 0..12 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    let _ = silences(&log).await;
    m.reconcile_silences(&ctx, &net);
    assert_eq!(
        silences(&log).await,
        [
            vec![SilenceChange::remove("*!*@stale.example")],
            vec![SilenceChange::add("*!~*@host.example")]
        ]
    );
    let in_step = rustworld_mesh::testkit::StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .silence(1000, &["*!~*@host.example".to_owned()])
        .build();
    m.reconcile_silences(&ctx, &in_step);
    assert!(silences(&log).await.is_empty());
    // X off the network: nothing to reconcile.
    m.reconcile_silences(&ctx, &State::default());
    assert!(silences(&log).await.is_empty());
}
