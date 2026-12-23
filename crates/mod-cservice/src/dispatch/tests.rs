//! Dispatch against cservice.cc 761-909 (OnPrivateMessage), 181-262 (the registration) and 1248-1300 (OnCTCP).

use super::*;
use crate::testkit::{ALICE, BOB, Sent, module, module_with_db, notices_to, privmsg, send, sent};

/// Every kept command's flood points as GNUWorld registers it (cservice.cc 181-262).
#[test]
fn each_kept_command_costs_gnuworlds_points() {
    let expected: &[(&str, u16)] = &[
        ("SHOWCOMMANDS", 3), // 181
        ("LOGIN", 30),       // 182
        ("ACCESS", 5),       // 183-185
        ("CHANINFO", 3),     // 186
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

/// What is not ported is not registered: SEARCH (189, commented out), RANDOM, NOTE, NOTES, W, OPERJOIN, OPERPART,
/// QUOTE and MOTD; HELLO only with `allow_hello`; the lookup is case-insensitive.
#[test]
fn unported_commands_are_not_registered() {
    for name in [
        "SEARCH", "RANDOM", "NOTE", "NOTES", "W", "OPERJOIN", "OPERPART", "QUOTE", "MOTD",
    ] {
        assert_eq!(lookup(name, true), None, "{name}");
    }
    assert_eq!(lookup("hello", false), None);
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
        send(&mut m, &ctx, &net, ALICE, &format!("{word} a b"), 100);
        let upper = word.to_ascii_uppercase();
        assert_eq!(
            notices_to(&log, ALICE).await,
            [format!("To use {upper}, you must /msg X@test.member")]
        );
    }
    assert_eq!(m.flood().client(ALICE).points, 0);
    // On the secure path LOGIN is looked up (its phase has not landed: an unknown command, no answer).
    m.on_message(&ctx, &net, &privmsg(ALICE, "LOGIN a b", true), 100, 100);
    assert!(sent(&log).await.is_empty());
    assert_eq!(m.flood().client(ALICE).points, 3);
}

/// 772-775: an empty line is answered and costs nothing.
#[tokio::test]
async fn an_empty_line_is_an_incomplete_command() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "   ", 100);
    assert_eq!(notices_to(&log, ALICE).await, ["Incomplete command"]);
    assert_eq!(m.flood().client(ALICE).points, 0);
}

/// 811-827: an unknown command gets no answer and costs 3 points, to the client and to its IP; so does a kept
/// command whose phase has not landed.
#[tokio::test]
async fn an_unknown_command_is_silent_and_costs_three() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "FROBNICATE now", 100);
    send(&mut m, &ctx, &net, ALICE, "access #chan", 101);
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
        send(&mut m, &ctx, &net, ALICE, "FOO", 100);
    }
    assert!(sent(&log).await.is_empty());
    send(&mut m, &ctx, &net, ALICE, "FOO", 101);
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["Flood me will you? I'm not going to listen to you anymore."]
    );
    send(&mut m, &ctx, &net, ALICE, "", 102);
    assert!(sent(&log).await.is_empty());
    m.flood.expire(101 + 3600);
    send(&mut m, &ctx, &net, ALICE, "", 3702);
    assert!(sent(&log).await.is_empty());
    m.flood.expire(101 + 3601);
    send(&mut m, &ctx, &net, ALICE, "", 3703);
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
        send(&mut m, &ctx, &net, ALICE, "FOO bar baz", 100);
    }
    send(&mut m, &ctx, &net, ALICE, "FOO bar baz", 101);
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
    send(&mut m, &ctx, &net, BOB, "FOO", 100);
    m.flood.charge(ALICE, "192.0.2.1", 147);
    send(&mut m, &ctx, &net, BOB, "FOO", 101);
    assert!(sent(&log).await.is_empty());
    send(&mut m, &ctx, &net, BOB, "FOO", 102);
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
    send(&mut m, &ctx, &net, ALICE, "FOO", 100);
    send(&mut m, &ctx, &net, ALICE, "", 100);
    send(&mut m, &ctx, &net, ALICE, "", 100);
    assert_eq!(m.flood().client(ALICE).output, 36);
    send(&mut m, &ctx, &net, ALICE, "FOO", 101);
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
    send(&mut m, &ctx, &net, ALICE, "\u{1}PING 12345\u{1}", 100);
    send(&mut m, &ctx, &net, ALICE, "\u{1}TIME\u{1}", 100);
    send(&mut m, &ctx, &net, ALICE, "\u{1}FLOOD\u{1}", 100);
    send(&mut m, &ctx, &net, ALICE, "\u{1}WHAT ever\u{1}", 100);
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
    m.on_message(&ctx, &net, &notice, 100, 100);
    let mut chan = privmsg(ALICE, "", false);
    chan.target = InboundTarget::Channel("#c".into());
    m.on_message(&ctx, &net, &chan, 100, 100);
    assert!(sent(&log).await.is_empty());
}
