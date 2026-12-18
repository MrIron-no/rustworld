//! SAY, DO, ANNOUNCE, SHUTDOWN, LISTIGNORES and REMIGNORE.

use std::time::Duration;

use rustworld_core::{BoxFuture, Ctx, TempError, TempPseudo};
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, Source};
use rustworld_util::irc::casefold;
use rustworld_util::text::sanitize;
use rustworld_util::time::format_time;
use tracing::Level;

use crate::commands::{CommandCtx, Reply, send_lines};
use crate::flood::ignore_mask;

/// How long a command waits for the network to confirm a message.
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(3);

/// The quit reason of the temporary ANNOUNCE user.
const ANNOUNCE_QUIT: &str = "Announcement sent";

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(rustworld_util::time::now_unix_ms()).unwrap_or(i64::MAX)
}

/// Submits `action` and awaits its outcome: `None` once confirmed, else the line saying why `what` failed.
async fn submit(ctx: &Ctx, what: &str, action: Action) -> Option<String> {
    let why = match ctx.submit_wait(action, Some(SUBMIT_TIMEOUT)).await {
        Outcome::Confirmed => return None,
        Outcome::Refused(reason) => format!("the network refused it ({reason})"),
        Outcome::TimedOut => "the network did not answer in time".to_owned(),
    };
    Some(format!("{what} failed: {why}"))
}

/// SAY <-s|-b> <#channel|nick> <text>: a PRIVMSG from the server (`-s`) or the pseudo-user (`-b`).
pub(crate) fn say_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(say(cx, false))
}

/// DO <-s|-b> <#channel|nick> <text>: as SAY, sent as a CTCP ACTION.
pub(crate) fn do_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(say(cx, true))
}

/// The work of SAY, and of DO with `action`.
async fn say(cx: &mut CommandCtx<'_>, action: bool) -> Reply {
    let (Some(option), Some(target), Some(text)) = (cx.args.first(), cx.args.get(1), cx.rest(2))
    else {
        return vec![cx.usage()];
    };
    let source = match option.to_ascii_lowercase().as_str() {
        "-s" => Source::Server,
        "-b" => match cx.ctx.my_pseudo() {
            Some(me) => Source::Pseudo(me),
            None => return vec!["I am not on the network yet".to_owned()],
        },
        _ => return vec!["First argument must be -s for server, or -b for bot".to_owned()],
    };
    let target = if target.starts_with('#') {
        let Some(channel) = cx.net.channels.get(&casefold(target)) else {
            return vec![format!("Sorry, but i can't find channel {target}")];
        };
        MsgTarget::Channel(channel.name.clone())
    } else {
        let Some(session) = cx.net.nicks.get(&casefold(target)) else {
            return vec![format!("Sorry, but i can't find nick: {target}")];
        };
        MsgTarget::User(*session)
    };
    let text = sanitize(text);
    let text = if action {
        format!("\u{1}ACTION {text}\u{1}")
    } else {
        text
    };
    let message = Action::Message {
        source,
        target,
        kind: MsgKind::Privmsg,
        text,
    };
    submit(cx.ctx, cx.command.name, message)
        .await
        .into_iter()
        .collect()
}

/// ANNOUNCE <message>: a notice to every user from a temporary user named `announce_nick`, or from the pseudo-user
/// when the core will not start one.
pub(crate) fn announce_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(announce(cx))
}

/// The work of ANNOUNCE.
async fn announce(cx: &mut CommandCtx<'_>) -> Reply {
    let Some(text) = cx.rest(0) else {
        return vec![cx.usage()];
    };
    let text = sanitize(text);
    let config = cx.config;
    let nick = &config.announce_nick;
    let spec = TempPseudo {
        nick: nick.clone(),
        ident: config.ident.clone(),
        host: config.host.clone(),
        realname: config.realname.clone(),
    };
    let lines = vec![(MsgTarget::Broadcast, MsgKind::Notice, text.clone())];
    let why = match cx.ctx.send_as_temp(spec, lines, ANNOUNCE_QUIT.to_owned()) {
        Ok(_) => return Vec::new(),
        Err(TempError::NickInUse) => "it is in use".to_owned(),
        Err(TempError::NotAllowed(reason)) => reason,
        Err(TempError::RateLimited { .. }) => {
            "another announcement was sent moments ago".to_owned()
        }
        Err(TempError::Busy) => "another announcement is still being sent".to_owned(),
        Err(e) => return vec![format!("ANNOUNCE failed: {e}")],
    };
    let why = format!(
        "Nick {nick} is not available for ANNOUNCE ({why}); sending it as {}",
        config.nick
    );
    cx.ctx.log_event(Level::INFO, None, &why);
    let Some(me) = cx.ctx.my_pseudo() else {
        return vec![
            why,
            "ANNOUNCE failed: I am not on the network yet".to_owned(),
        ];
    };
    let notice = Action::Message {
        source: Source::Pseudo(me),
        target: MsgTarget::Broadcast,
        kind: MsgKind::Notice,
        text,
    };
    let mut reply = vec![why];
    reply.extend(submit(cx.ctx, "ANNOUNCE", notice).await);
    reply
}

/// Logs a temporary ANNOUNCE user that did not finish (the oper was answered when it started).
pub(crate) fn temp_done(ctx: &Ctx, ok: bool, reason: &Option<String>) {
    if ok {
        return;
    }
    let reason = reason.as_deref().unwrap_or("no reason given");
    let line = format!("ANNOUNCE: the announcement user failed: {reason}");
    ctx.log_event(Level::WARN, None, &line);
}

/// SHUTDOWN <reason>: shuts the daemon down, if the instance is granted core control.
pub(crate) fn shutdown_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let reply = shutdown(cx);
    Box::pin(async move { reply })
}

/// The work of SHUTDOWN.
fn shutdown(cx: &CommandCtx<'_>) -> Reply {
    let Some(reason) = cx.rest(0) else {
        return vec![cx.usage()];
    };
    let Some(control) = cx.ctx.control() else {
        return vec!["This instance may not shut the daemon down".to_owned()];
    };
    let reason = sanitize(reason);
    // The reply is sent before the shutdown starts, so the oper sees it while the module is still connected.
    send_lines(
        cx.ctx,
        cx.msg,
        cx.oper.use_notice,
        vec![format!("Shutting down: {reason}")],
    );
    match control.shutdown(&reason) {
        Ok(()) => Vec::new(),
        Err(e) => vec![format!("SHUTDOWN failed: {e}")],
    }
}

/// LISTIGNORES: the masks ignored for flooding.
pub(crate) fn listignores_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let mut lines = vec!["-= Listing Ignore List =-".to_owned()];
    for ignore in cx.flood.list(now_ms()) {
        let expires = u64::try_from(ignore.expires_ms).unwrap_or_default();
        lines.push(format!(
            "Host: {} Expires: {} [{}]",
            ignore.mask,
            format_time(expires),
            expires / 1000
        ));
    }
    lines.push("-= End Of Ignore List =-".to_owned());
    Box::pin(async move { lines })
}

/// REMIGNORE <nick|host>: lifts the ignore of a user's mask, or of a mask (anything with an `@`).
pub(crate) fn remignore_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let reply = remignore(cx);
    Box::pin(async move { reply })
}

/// The work of REMIGNORE.
fn remignore(cx: &mut CommandCtx<'_>) -> Reply {
    let Some(arg) = cx.args.first() else {
        return vec![cx.usage()];
    };
    let (mask, what) = if arg.contains('@') {
        (arg.clone(), "host")
    } else {
        let user = cx
            .net
            .nicks
            .get(&casefold(arg))
            .and_then(|s| cx.net.users.get(s));
        let Some(user) = user else {
            return vec![format!("There is no such user as {arg}")];
        };
        (ignore_mask(user), "user")
    };
    if !cx.flood.remove(&mask) {
        return vec![format!("Can't find ignore for {what} {arg}")];
    }
    let by = cx
        .net
        .users
        .get(&cx.msg.from)
        .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
    let line = format!("Removed ignore for {arg} by request of {by}");
    cx.ctx.log_event(Level::INFO, None, &line);
    vec![format!("Successfully removed ignore for {what} {arg}")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::ctx::TempCall;
    use rustworld_core::{NetEvent, TempId};
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{SessionId, State};

    use super::*;
    use crate::commands::tests::Fixture;
    use crate::flood::IGNORE_TIME_MS;
    use crate::store::{NewGline, OperPatch, Suspension};

    /// The fixture's users (1 `alice` a CODER and IRC operator, 2 `bob` an OPER, 3 `carol` no account, 4 `dave` an
    /// IRC operator and no oper of the service), the channel `#chan`, and `extra` users with nick `nick` as session 9.
    fn net(extra: Option<&str>) -> State {
        let mut b = StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .user(3, "carol", "c", "c.example", "10.0.0.3")
            .user(4, "dave", "d", "d.example", "10.0.0.4")
            .account(4, "dave", 4, 0)
            .oper(4, "opers")
            .channel("#Chan")
            .member("#Chan", 3, false, false);
        if let Some(nick) = extra {
            b = b.user(9, nick, "x", "x.example", "10.0.0.9");
        }
        b.build()
    }

    async fn fixture(test: &str) -> Option<Fixture> {
        Some(Fixture::new(test).await?.with_net(net(None)))
    }

    fn message(source: Source, target: MsgTarget, kind: MsgKind, text: &str) -> Action {
        Action::Message {
            source,
            target,
            kind,
            text: text.to_owned(),
        }
    }

    fn me(f: &Fixture) -> Source {
        Source::Pseudo(f.ctx().my_pseudo().unwrap())
    }

    #[tokio::test]
    async fn say_from_the_server_or_the_pseudo_user() {
        let Some(mut f) = fixture("say_from_the_server_or_the_pseudo_user").await else {
            return;
        };
        assert!(f.notices(1, "SAY -s #chan hello  world").await.is_empty());
        assert!(f.notices(1, "say -B BOB hi\u{7}there").await.is_empty());
        assert!(f.notices(1, "SAY -b #CHAN from me").await.is_empty());
        assert!(f.notices(1, "SAY -s carol psst").await.is_empty());
        let me = me(&f);
        assert_eq!(
            f.sent().0,
            [
                message(
                    Source::Server,
                    MsgTarget::Channel("#Chan".to_owned()),
                    MsgKind::Privmsg,
                    "hello  world"
                ),
                message(
                    me.clone(),
                    MsgTarget::User(SessionId(2)),
                    MsgKind::Privmsg,
                    "hi there"
                ),
                message(
                    me,
                    MsgTarget::Channel("#Chan".to_owned()),
                    MsgKind::Privmsg,
                    "from me"
                ),
                message(
                    Source::Server,
                    MsgTarget::User(SessionId(3)),
                    MsgKind::Privmsg,
                    "psst"
                ),
            ]
        );
    }

    #[tokio::test]
    async fn do_sends_a_ctcp_action() {
        let Some(mut f) = fixture("do_sends_a_ctcp_action").await else {
            return;
        };
        assert!(f.notices(1, "DO -s #chan waves at all").await.is_empty());
        assert_eq!(
            f.sent().0,
            [message(
                Source::Server,
                MsgTarget::Channel("#Chan".to_owned()),
                MsgKind::Privmsg,
                "\u{1}ACTION waves at all\u{1}"
            )]
        );
    }

    #[tokio::test]
    async fn say_refusals() {
        let Some(f) = fixture("say_refusals").await else {
            return;
        };
        let mut f = f.with_policy(|_| Outcome::Refused("nope".to_owned()));
        assert_eq!(
            f.notices(1, "SAY -x #chan hi").await,
            ["First argument must be -s for server, or -b for bot"]
        );
        assert_eq!(
            f.notices(1, "SAY -s #none hi").await,
            ["Sorry, but i can't find channel #none"]
        );
        assert_eq!(
            f.notices(1, "DO -b nobody hi").await,
            ["Sorry, but i can't find nick: nobody"]
        );
        assert!(f.sent().0.is_empty());
        assert_eq!(
            f.notices(1, "SAY -s bob hi").await,
            ["SAY failed: the network refused it (nope)"]
        );
    }

    /// The temporary user ANNOUNCE asks for.
    fn announce_call(text: &str) -> TempCall {
        TempCall {
            spec: TempPseudo {
                nick: "A".to_owned(),
                ident: "uworld".to_owned(),
                host: "uworld.example.net".to_owned(),
                realname: "Oper services".to_owned(),
            },
            lines: vec![(MsgTarget::Broadcast, MsgKind::Notice, text.to_owned())],
            quit: "Announcement sent".to_owned(),
        }
    }

    #[tokio::test]
    async fn announce_uses_a_temporary_user_and_falls_back() {
        let Some(f) = fixture("announce_uses_a_temporary_user_and_falls_back").await else {
            return;
        };
        let mut f = f.with_parts(|parts| parts.temp_nicks = vec!["A".to_owned()]);
        // bob (an OPER, not an IRC operator) may announce once his own need-op flag is off.
        f.notices(1, "MODUSER bob -op off").await;
        assert!(f.send(2, "ANNOUNCE hello\u{7} all").await.is_empty());
        assert!(f.sent().0.is_empty());

        // While it is active, the module's own pseudo-user sends the next one.
        let busy = f.notices(1, "ANNOUNCE two").await;
        assert_eq!(
            busy,
            [
                "Nick A is not available for ANNOUNCE (another announcement is still being sent); sending it as uworld"
            ]
        );
        let me = me(&f);
        assert_eq!(
            f.sent().0,
            [message(
                me.clone(),
                MsgTarget::Broadcast,
                MsgKind::Notice,
                "two"
            )]
        );
        assert_eq!(f.host().take_temps().await, [announce_call("hello  all")]);
        // Right after one, the instance is rate-limited.
        assert_eq!(
            f.notices(1, "ANNOUNCE three").await,
            [
                "Nick A is not available for ANNOUNCE (another announcement was sent moments ago); sending it as uworld"
            ]
        );
        assert_eq!(
            f.sent().0,
            [message(me, MsgTarget::Broadcast, MsgKind::Notice, "three")]
        );
        let (_, log) = f.take_logs();
        let busy = "Nick A is not available for ANNOUNCE (another announcement is still being sent); \
                    sending it as uworld";
        assert!(log.contains(&busy.to_owned()));
    }

    #[tokio::test]
    async fn announce_falls_back_when_the_nick_is_not_allowed_or_in_use() {
        let Some(mut f) =
            fixture("announce_falls_back_when_the_nick_is_not_allowed_or_in_use").await
        else {
            return;
        };
        // No temp_nicks: the core refuses the nick.
        let reply = f.notices(1, "ANNOUNCE hi").await;
        assert_eq!(reply.len(), 1);
        assert!(
            reply[0].starts_with("Nick A is not available for ANNOUNCE (")
                && reply[0].ends_with("); sending it as uworld"),
            "{reply:?}"
        );
        let me = me(&f);
        assert_eq!(
            f.sent().0,
            [message(
                me.clone(),
                MsgTarget::Broadcast,
                MsgKind::Notice,
                "hi"
            )]
        );
        // Allowed, but someone has the nick.
        let mut f = f
            .with_net(net(Some("a")))
            .with_parts(|parts| parts.temp_nicks = vec!["A".to_owned()]);
        assert_eq!(
            f.notices(1, "ANNOUNCE hi").await,
            ["Nick A is not available for ANNOUNCE (it is in use); sending it as uworld"]
        );
        assert_eq!(
            f.sent().0,
            [message(me, MsgTarget::Broadcast, MsgKind::Notice, "hi")]
        );
        assert!(f.host().take_temps().await.is_empty());
        // A refused fallback is reported.
        let mut f = f.with_policy(|_| Outcome::Refused("nope".to_owned()));
        assert_eq!(
            f.notices(1, "ANNOUNCE hi").await,
            [
                "Nick A is not available for ANNOUNCE (it is in use); sending it as uworld",
                "ANNOUNCE failed: the network refused it (nope)"
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_temporary_user_is_logged() {
        let Some(mut f) = fixture("a_failed_temporary_user_is_logged").await else {
            return;
        };
        f.deliver(NetEvent::TempDone {
            id: TempId(1),
            ok: true,
            reason: None,
        })
        .await;
        assert!(f.take_logs().1.is_empty());
        f.deliver(NetEvent::TempDone {
            id: TempId(1),
            ok: false,
            reason: Some("timed out".to_owned()),
        })
        .await;
        assert_eq!(
            f.take_logs().1,
            ["ANNOUNCE: the announcement user failed: timed out"]
        );
    }

    #[tokio::test]
    async fn shutdown_needs_core_control() {
        let Some(mut f) = fixture("shutdown_needs_core_control").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "SHUTDOWN bye now").await,
            ["This instance may not shut the daemon down"]
        );
        assert!(f.host().take_shutdowns().await.is_empty());
        let mut f = f.with_parts(|parts| parts.control = true);
        assert_eq!(
            f.notices(1, "SHUTDOWN bye  now").await,
            ["Shutting down: bye  now"]
        );
        assert_eq!(f.host().take_shutdowns().await, ["bye  now"]);
    }

    #[tokio::test]
    async fn a_flooding_sender_is_ignored_silently() {
        let Some(f) = fixture("a_flooding_sender_is_ignored_silently").await else {
            return;
        };
        let mut f = f.with_net(net(Some("mal")));
        // carol is no oper of the service and no IRC operator: 4 points a message, ignored above 20.
        for _ in 0..5 {
            assert!(f.send(3, "HELP").await.is_empty());
        }
        assert!(f.take_logs().1.is_empty());
        assert!(f.send(3, "HELP").await.is_empty());
        assert_eq!(
            f.take_logs().1,
            [
                "Added carol!c@c.example to my ignore list",
                "[FLOOD MESSAGE: carol has been ignored]"
            ]
        );
        assert!(f.sent().0.is_empty());
        let lines = f.notices(1, "LISTIGNORES").await;
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0], "-= Listing Ignore List =-");
        assert!(
            lines[1].starts_with("Host: *!*c@c.example Expires: "),
            "{lines:?}"
        );
        assert_eq!(lines[2], "-= End Of Ignore List =-");
        // CTCPs count 5 points: mal is ignored on his fifth.
        for _ in 0..4 {
            f.send(9, "\u{1}PING 1\u{1}").await;
        }
        assert_eq!(f.take_logs().1, ["alice (alice) LISTIGNORES"]);
        f.send(9, "\u{1}PING 1\u{1}").await;
        assert_eq!(
            f.take_logs().1,
            [
                "Added mal!x@x.example to my ignore list",
                "[FLOOD MESSAGE: mal has been ignored]"
            ]
        );
    }

    /// The fixture's network with session 9 `mal`, no account, sharing bob's ident and host.
    fn net_with_bobs_twin() -> State {
        let mut net = net(None);
        let twin = StateBuilder::new()
            .user(9, "mal", "b", "b.example", "10.0.0.9")
            .build();
        net.users.extend(twin.users);
        net
    }

    #[tokio::test]
    async fn an_ignored_sender_is_dropped_before_the_gate() {
        let Some(f) = fixture("an_ignored_sender_is_dropped_before_the_gate").await else {
            return;
        };
        let mut f = f.with_net(net_with_bobs_twin());
        let later = now_ms() + IGNORE_TIME_MS;
        f.module_mut().flood.insert("*!*b@b.example", later);
        // mal is no oper and ignored: dropped before the gate, so not even charged (no new ignore is logged).
        for _ in 0..6 {
            assert!(f.send(9, "HELP").await.is_empty());
        }
        assert_eq!(f.take_logs(), (vec![], vec![]));
        assert!(f.sent().0.is_empty());
        // bob shares the ignored ident@host but is an oper of the service: his command still runs.
        assert!(!f.send(2, "HELP").await.is_empty());
        // Once it has expired, mal is charged again.
        f.module_mut().flood.insert("*!*b@b.example", 0);
        for _ in 0..6 {
            f.send(9, "HELP").await;
        }
        assert!(
            f.take_logs()
                .1
                .contains(&"[FLOOD MESSAGE: mal has been ignored]".to_owned())
        );
    }

    #[tokio::test]
    async fn an_ignore_matching_a_logged_in_oper_is_warned_about() {
        let Some(f) = fixture("an_ignore_matching_a_logged_in_oper_is_warned_about").await else {
            return;
        };
        let mut f = f.with_net(net_with_bobs_twin());
        for _ in 0..6 {
            f.send(9, "HELP").await;
        }
        assert_eq!(
            f.take_logs().1,
            [
                "Added mal!b@b.example to my ignore list",
                "[FLOOD MESSAGE: mal has been ignored]",
                "WARNING: ignore *!*b@b.example matches oper bob (bob), who is exempt from it"
            ]
        );
        // bob is still heard.
        assert!(!f.send(2, "HELP").await.is_empty());
        // An ignore that matches no oper gets no warning.
        for _ in 0..6 {
            f.send(3, "HELP").await;
        }
        assert_eq!(
            f.take_logs().1,
            [
                "Added carol!c@c.example to my ignore list",
                "[FLOOD MESSAGE: carol has been ignored]"
            ]
        );
    }

    #[tokio::test]
    async fn remignore_by_nick_or_mask() {
        let Some(mut f) = fixture("remignore_by_nick_or_mask").await else {
            return;
        };
        let later = now_ms() + IGNORE_TIME_MS;
        f.module_mut().flood.insert("*!*d@d.example", later);
        f.module_mut().flood.insert("*!*c@c.example", later);
        assert_eq!(
            f.notices(1, "REMIGNORE nobody").await,
            ["There is no such user as nobody"]
        );
        assert_eq!(
            f.notices(1, "REMIGNORE Dave").await,
            ["Successfully removed ignore for user Dave"]
        );
        assert_eq!(
            f.notices(1, "REMIGNORE dave").await,
            ["Can't find ignore for user dave"]
        );
        assert_eq!(
            f.notices(1, "REMIGNORE *!*C@c.example").await,
            ["Successfully removed ignore for host *!*C@c.example"]
        );
        assert_eq!(
            f.notices(1, "REMIGNORE *!*c@c.example").await,
            ["Can't find ignore for host *!*c@c.example"]
        );
        let (_, log) = f.take_logs();
        assert!(log.contains(&"Removed ignore for Dave by request of alice".to_owned()));
        assert!(log.contains(&"Removed ignore for *!*C@c.example by request of alice".to_owned()));
        assert_eq!(
            f.notices(1, "LISTIGNORES").await,
            ["-= Listing Ignore List =-", "-= End Of Ignore List =-"]
        );
    }

    #[tokio::test]
    async fn maintenance_expires_suspensions_glines_and_ignores_and_rearms() {
        let Some(mut f) =
            fixture("maintenance_expires_suspensions_glines_and_ignores_and_rearms").await
        else {
            return;
        };
        let now = now_ms();
        let patch = OperPatch {
            suspension: Some(Some(Suspension {
                until: now - 1,
                level: None,
                by: "alice".to_owned(),
                reason: "r".to_owned(),
            })),
            ..OperPatch::default()
        };
        f.store_mut()
            .update_oper("bob", &patch, "alice", 0)
            .await
            .unwrap();
        for (mask, expires_at) in [
            ("*@old.example", now - 1),
            ("*@new.example", now + 3_600_000),
        ] {
            f.store()
                .upsert_gline(&NewGline {
                    mask: mask.to_owned(),
                    reason: "r".to_owned(),
                    set_by: "s".to_owned(),
                    set_at: 0,
                    expires_at: Some(expires_at),
                    tracking_id: "U0-0".to_owned(),
                    updated_at: 0,
                })
                .await
                .unwrap();
        }
        f.module_mut().flood.insert("*!*d@d.example", now - 1);
        let ctx = f.ctx().clone();
        f.module_mut().arm_maintenance(&ctx);
        let armed = f.module_mut().maintenance_timer.unwrap();

        // Another timer does nothing.
        f.deliver(NetEvent::Timer { id: armed + 100 }).await;
        assert!(f.take_logs().1.is_empty());
        assert_eq!(f.module_mut().maintenance_timer, Some(armed));

        f.deliver(NetEvent::Timer { id: armed }).await;
        assert_eq!(
            f.take_logs().1,
            [
                "[Refresh Suspend] - 1 expired",
                "[Refresh Ignores] - 1 expired",
            ]
        );
        assert_eq!(
            f.store().oper_by_account("bob").unwrap().suspended_until,
            None
        );
        assert!(f.store().gline("*@old.example").await.unwrap().is_none());
        assert!(f.store().gline("*@new.example").await.unwrap().is_some());
        let rearmed = f.module_mut().maintenance_timer.unwrap();
        assert_ne!(rearmed, armed);

        // Nothing to do: nothing logged.
        f.deliver(NetEvent::Timer { id: rearmed }).await;
        assert!(f.take_logs().1.is_empty());
    }
}
