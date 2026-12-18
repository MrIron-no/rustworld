//! The mod-cloner stage of the milestone (see the docs of `milestone.rs` and docs/testing.md): `alice` drives
//! `Cloner`, `bob` watches from another node. The stage is self-contained: [`cloner_setup`] decides whether it runs,
//! [`cloner_stage`] runs before the hot upgrade and [`cloner_after_upgrade`] after it.
//!
//! Every check that looks at the network's state polls until the expected state or a deadline, as the clones' QUITs,
//! JOINs and LUSERS counts reach `bob` on another node a moment after the command's reply.

use std::collections::BTreeSet;
use std::time::Duration;

use tokio::time::{Instant, sleep};

use super::{Irc, Mesh, Report, has, numeric, whois_lines};

/// The scopes mod.cloner needs for `LOADCLONES -irkx`: its pseudo-users, and accounts for its clones.
const CLONER_SCOPES: [&str; 2] = ["pseudo", "account.set"];
/// The user modes of `Cloner` (`idk`) and of its clones (`clonemode` `d`, `-k`, `-x`) in
/// tests/milestone/modules/cloner.toml; the grant must allow each.
const CLONER_UMODES: &str = "dikx";
/// The pseudo-users of the cloner instance: `Cloner` and `max_clones` (24) clones (tests/milestone/modules/cloner.toml).
const CLONER_PSEUDO_USERS: i64 = 25;
/// The nick of mod.cloner's pseudo-user (tests/milestone/modules/cloner.toml).
const CLONER_NICK: &str = "Cloner";
/// The clones' real name (`clonedescription` in tests/milestone/modules/cloner.toml). WHO finds them by it: with
/// `LOADCLONES -rx` their hosts are hidden behind their accounts, so a mask on their fake hosts would not match.
const CLONE_REALNAME: &str = "rw-milestone-clone";
/// The clones' accounts (`fakeaccount` in tests/milestone/modules/cloner.toml). With `-rx` a clone's displayed host is
/// `<account>.<hidden host suffix>`.
const CLONE_ACCOUNTS: [&str; 2] = ["rwclonea", "rwcloneb"];
/// The channel the clones join.
const CLONES_CHANNEL: &str = "#rw-clones";
/// How many clones the stage loads.
const CLONES: usize = 20;
/// The CYCLE the stage sets: every 5 s, half of the clones. mod.cloner cycles first `secs` (one tick a second) after
/// the CYCLE is set, so CYCLE OFF, sent once the first round's QUITs are seen, lands well before a second round.
const CYCLE: &str = "5:50";
/// How long the checks poll for the network to reach the state they expect.
const SETTLE: Duration = Duration::from_secs(30);

/// Why the mod-cloner stage is left out, or `None` when the grant has room for it: the scopes, any nick, the user
/// modes, and as many pseudo-users as `Cloner` with its clones and the other modules' pseudo-users (`rwdebug`, and
/// `UWorld` and `A` with mod.ccontrol, `cc_on`).
pub(super) fn cloner_setup(mesh: &Mesh, cc_on: bool) -> Option<String> {
    let name = mesh.name();
    let scopes = mesh.granted_scopes();
    let missing: Vec<&str> = CLONER_SCOPES
        .into_iter()
        .filter(|s| !scopes.iter().any(|g| g == s))
        .collect();
    let umodes = mesh.granted_umodes();
    let missing_umodes: String = CLONER_UMODES
        .chars()
        .filter(|m| !umodes.contains(*m))
        .collect();
    let others = if cc_on { 3 } else { 1 };
    let wanted = CLONER_PSEUDO_USERS + others;
    let max = mesh.granted_max_pseudo_users();
    let why = if !missing.is_empty() {
        format!(
            "the grant of {name} lacks the scopes {missing:?}; start irc-up with IRCU3_SERVICE_SCOPES naming them"
        )
    } else if !mesh.granted_nicks().iter().any(|n| n == "*") {
        format!(
            "the grant of {name} has no literal `*` among its nicks, which the clones' random nicks need (a narrower \
             glob is not enough); leave IRCU3_SERVICE_NICKS unset or include `*`"
        )
    } else if !missing_umodes.is_empty() {
        format!(
            "the grant of {name} does not allow the user modes {missing_umodes:?}; IRCU3_SERVICE_UMODES must include \
             {CLONER_UMODES:?}"
        )
    } else if max < wanted {
        format!(
            "the grant of {name} allows {max} pseudo-users; the stage needs {wanted} ({CLONER_PSEUDO_USERS} for \
             mod.cloner, {others} for the other modules): start irc-up with IRCU3_SERVICE_MAX_PSEUDO_USERS=32"
        )
    } else {
        return None;
    };
    Some(format!(
        "{why} (see docs/testing.md, \"Testing against a real ircu3 mesh\")"
    ))
}

/// The fields of a `352` WHO reply (`:server 352 me channel user host server nick flags :hops realname`).
struct Who<'a> {
    user: &'a str,
    host: &'a str,
    nick: &'a str,
    flags: &'a str,
}

/// The fields of the `352` WHO reply `line`.
fn who_fields(line: &str) -> Option<Who<'_>> {
    let w: Vec<&str> = line.split(' ').collect();
    (numeric(line) == Some("352") && w.len() > 8).then(|| Who {
        user: w[4],
        host: w[5],
        nick: w[7],
        flags: w[8],
    })
}

/// The nicks of the `352` lines `lines`.
fn who_nicks(lines: &[String]) -> BTreeSet<String> {
    lines
        .iter()
        .filter_map(|l| who_fields(l).map(|w| w.nick.to_owned()))
        .collect()
}

/// `WHO <target> <selectors>` asked by `irc` (no selectors when empty): the `352` lines of the clones, up to `315`.
async fn clone_who(irc: &mut Irc, target: &str, selectors: &str) -> Vec<String> {
    let query = format!("WHO {target} {selectors}");
    irc.send(query.trim_end()).await;
    let realname = format!(" {CLONE_REALNAME}");
    irc.collect(Duration::from_secs(10), |l| numeric(l) == Some("315"))
        .await
        .into_iter()
        .filter(|l| numeric(l) == Some("352") && l.ends_with(&realname))
        .collect()
}

/// Asks WHO by the clones' real name until it lists `n` clones, for at most `within`; the last `352` lines.
async fn wait_clones(irc: &mut Irc, n: usize, within: Duration) -> Vec<String> {
    let end = Instant::now() + within;
    loop {
        let lines = clone_who(irc, CLONE_REALNAME, "r").await;
        if who_nicks(&lines).len() == n || Instant::now() >= end {
            return lines;
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// Asks WHO by the clones' real name and WHO `#rw-clones` until `done(clones, members)` holds (the nicks of the clones
/// on the network and of those on the channel), for at most `within`; the last WHO lines of the clones and the
/// members.
async fn poll_clones(
    irc: &mut Irc,
    within: Duration,
    done: impl Fn(&BTreeSet<String>, &BTreeSet<String>) -> bool,
) -> (Vec<String>, BTreeSet<String>) {
    let end = Instant::now() + within;
    loop {
        let found = clone_who(irc, CLONE_REALNAME, "r").await;
        let members = who_nicks(&clone_who(irc, CLONES_CHANNEL, "").await);
        if done(&who_nicks(&found), &members) || Instant::now() >= end {
            return (found, members);
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// LUSERS asked by `irc`: the users it counts (`251`: visible and invisible), and the reply lines.
async fn lusers(irc: &mut Irc) -> (Option<u64>, Vec<String>) {
    irc.send("LUSERS").await;
    let lines: Vec<String> = irc
        .collect(Duration::from_secs(10), |l| numeric(l) == Some("255"))
        .await
        .into_iter()
        .filter(|l| numeric(l) == Some("251"))
        .collect();
    let total = lines.first().and_then(|l| {
        let text = l.split_once(" :")?.1;
        let n: Vec<u64> = text.split(' ').filter_map(|w| w.parse().ok()).collect();
        Some(n.first()? + n.get(1)?)
    });
    (total, lines)
}

/// Asks LUSERS until the users it counts satisfy `done`, for at most `within`: the last count, and every reply line
/// (`251`) with the count before, `before`, for the report.
async fn lusers_until(
    irc: &mut Irc,
    within: Duration,
    before: Option<u64>,
    done: impl Fn(u64) -> bool,
) -> (Option<u64>, Vec<String>) {
    let end = Instant::now() + within;
    let mut lines = Vec::new();
    loop {
        let (users, got) = lusers(irc).await;
        lines.extend(got);
        if users.is_some_and(&done) || Instant::now() >= end {
            lines.push(format!("users {before:?} -> {users:?}"));
            return (users, lines);
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// Reads `irc`, adding to `got`, until `done(got)` or `within` has passed; everything read.
async fn read_until(
    irc: &mut Irc,
    within: Duration,
    mut got: Vec<String>,
    done: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let end = Instant::now() + within;
    while !done(&got) {
        match irc
            .line(end.saturating_duration_since(Instant::now()))
            .await
        {
            Some(l) => got.push(l),
            None => break,
        }
    }
    got
}

/// The source nick of a user's line (`:nick!user@host ...`) and its command.
fn user_line(line: &str) -> Option<(&str, &str)> {
    let mut w = line.split(' ');
    let nick = w.next()?.strip_prefix(':')?.split_once('!')?.0;
    Some((nick, w.next()?))
}

/// The nicks of `of` that QUIT in `lines`.
fn quitters(lines: &[String], of: &BTreeSet<String>) -> BTreeSet<String> {
    lines
        .iter()
        .filter_map(|l| user_line(l))
        .filter(|(nick, cmd)| *cmd == "QUIT" && of.contains(*nick))
        .map(|(nick, _)| nick.to_owned())
        .collect()
}

/// The nicks that JOIN `channel` in `lines`.
fn joiners(lines: &[String], channel: &str) -> BTreeSet<String> {
    lines
        .iter()
        .filter(|l| {
            l.split(' ')
                .nth(2)
                .is_some_and(|c| c.trim_start_matches(':').eq_ignore_ascii_case(channel))
        })
        .filter_map(|l| user_line(l))
        .filter(|(_, cmd)| *cmd == "JOIN")
        .map(|(nick, _)| nick.to_owned())
        .collect()
}

/// The senders of the PRIVMSGs `text` to `channel` in `lines`, one entry per message.
fn senders(lines: &[String], channel: &str, text: &str) -> Vec<String> {
    let tail = format!(" PRIVMSG {channel} :{text}");
    lines
        .iter()
        .filter(|l| l.ends_with(&tail))
        .filter_map(|l| user_line(l).map(|(nick, _)| nick.to_owned()))
        .collect()
}

/// The lines another client saw, labelled for the report.
fn saw(who: &str, lines: impl IntoIterator<Item = String>) -> impl Iterator<Item = String> {
    let who = who.to_owned();
    lines.into_iter().map(move |l| format!("{who} saw: {l}"))
}

/// SAYALL to `#rw-clones`, given by `alice`: `bob`, a member, gets the text once from each of the clones `nicks`.
async fn sayall_check(
    report: &mut Report,
    which: &str,
    alice: &mut Irc,
    bob: &mut Irc,
    nicks: &BTreeSet<String>,
    text: &str,
) {
    bob.drain(Duration::from_millis(300)).await;
    alice
        .send(&format!(
            "PRIVMSG {CLONER_NICK} :SAYALL {CLONES_CHANNEL} {text}"
        ))
        .await;
    let n = nicks.len();
    let seen = read_until(bob, Duration::from_secs(15), Vec::new(), |ls| {
        senders(ls, CLONES_CHANNEL, text).len() >= n
    })
    .await;
    // A moment more, so that a message sent twice shows.
    let seen = read_until(bob, Duration::from_secs(1), seen, |_| false).await;
    let from = senders(&seen, CLONES_CHANNEL, text);
    let tail = format!(" PRIVMSG {CLONES_CHANNEL} :{text}");
    report.check(
        &format!(
            "cloner: {which}: SAYALL {CLONES_CHANNEL}: a member gets the message once from each of the {n} clones"
        ),
        from.len() == n && from.iter().cloned().collect::<BTreeSet<_>>() == *nicks,
        saw(
            &bob.nick,
            seen.into_iter().filter(|l| l.ends_with(&tail)),
        ),
    );
}

/// The mod-cloner checks before the hot upgrade. `alice` (the permitted account, on leaf1) gives the commands; `bob`,
/// on leaf2, watches from another node: he is on `#rw-clones` and on an invite-only channel of his own. Returns the
/// clones' nicks; they stay through the upgrade and [`cloner_after_upgrade`] removes them.
pub(super) async fn cloner_stage(
    report: &mut Report,
    mesh: &Mesh,
    alice: &mut Irc,
    bob: &mut Irc,
    run: u32,
) -> BTreeSet<String> {
    let t = Duration::from_secs(10);
    let src = format!(":{CLONER_NICK}!");
    let nb = bob.nick.clone();
    let invite = format!("#rwci{run}");

    // Pseudo-user presence. An earlier run's Cloner may need a moment to leave the network.
    let mut whois = None;
    for _ in 0..30 {
        whois = alice.whois(CLONER_NICK).await;
        if whois.as_deref().is_some_and(|l| numeric(l) == Some("311")) {
            break;
        }
        sleep(Duration::from_secs(2)).await;
    }
    report.check(
        "cloner: the pseudo-user Cloner is visible (WHOIS 311)",
        whois.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        whois,
    );
    // Clones of an earlier run leave with its daemon (its link closes). Any still listed would make every count
    // below wrong, and this run's Cloner cannot remove them (QUITALL quits only its own clones): fail clearly.
    let stale = wait_clones(bob, 0, Duration::from_secs(60)).await;
    report.check(
        "cloner: setup: no clones of an earlier run are on the network (WHO by real name finds none)",
        stale.is_empty(),
        stale,
    );

    // bob's channels: one the clones join, one they may not (+i).
    for c in [CLONES_CHANNEL, invite.as_str()] {
        bob.send(&format!("JOIN {c}")).await;
        bob.expect(t, |l| numeric(l) == Some("366")).await;
    }
    bob.send(&format!("MODE {invite} +i")).await;
    let mode = bob
        .expect(t, |l| l.contains(&format!(" MODE {invite} +i")))
        .await;
    report.note(
        &format!("cloner: setup: {nb} joins {CLONES_CHANNEL} and the invite-only {invite}"),
        mode,
    );
    bob.drain(Duration::from_millis(500)).await;

    // A clone shown as an IRC operator, when the grant allows `o`.
    if mesh.granted_umodes().contains('o') {
        let reply = alice.ask(CLONER_NICK, "LOADCLONES 1 -o", &src, "", t).await;
        let found = wait_clones(bob, 1, Duration::from_secs(20)).await;
        let nick = who_nicks(&found).into_iter().next();
        let whois = match &nick {
            Some(n) => whois_lines(bob, n).await,
            None => Vec::new(),
        };
        report.check(
            "cloner: LOADCLONES 1 -o: the clone is shown as an IRC operator on another node (WHOIS 313)",
            has(&reply, "Queuing 1 Clones")
                && found.len() == 1
                && whois.iter().any(|l| numeric(l) == Some("313")),
            reply.into_iter().chain(found).chain(whois),
        );
        let reply = alice.ask(CLONER_NICK, "QUIT 1", &src, "", t).await;
        let left = wait_clones(bob, 0, Duration::from_secs(20)).await;
        report.check(
            "cloner: QUIT 1 removes the operator clone",
            has(&reply, "Done. 1 clones have been killed.") && left.is_empty(),
            reply.into_iter().chain(left),
        );
    } else {
        report.note(
            "cloner: the grant lacks the user mode o; the LOADCLONES -o check is left out",
            vec![format!("granted umodes {:?}", mesh.granted_umodes())],
        );
    }

    // LOADCLONES: a client on another node sees them (WHO), and LUSERS counts them.
    let (users_before, _) = lusers(bob).await;
    let reply = alice
        .ask(
            CLONER_NICK,
            &format!("LOADCLONES {CLONES} -irkx"),
            &src,
            "",
            t,
        )
        .await;
    let found = wait_clones(bob, CLONES, SETTLE).await;
    let nicks = who_nicks(&found);
    // WHO shows a non-operator the `d` (deaf) and `x` (hidden host: +x with an account) flags of any user, as IRCu's
    // do_who; `~` marks the unidented, and the displayed host of a hidden one is `<account>.<suffix>`.
    let shaped = found.iter().all(|l| {
        who_fields(l).is_some_and(|w| {
            w.user.starts_with('~')
                && w.flags.contains('d')
                && w.flags.contains('x')
                && CLONE_ACCOUNTS
                    .iter()
                    .any(|a| w.host.starts_with(&format!("{a}.")))
        })
    });
    report.check(
        &format!(
            "cloner: LOADCLONES {CLONES} -irkx: a client on another node sees {CLONES} clones (WHO by real name), \
             unidented, deaf and with hosts hidden behind their accounts"
        ),
        has(&reply, &format!("Queuing {CLONES} Clones")) && nicks.len() == CLONES && shaped,
        reply.into_iter().chain(found),
    );
    let wanted = users_before.map(|b| b + CLONES as u64);
    let (users_after, lusers_lines) =
        lusers_until(bob, Duration::from_secs(10), users_before, |a| {
            Some(a) == wanted
        })
        .await;
    report.check(
        &format!("cloner: LUSERS counts {CLONES} more users"),
        wanted.is_some() && users_after == wanted,
        lusers_lines,
    );

    // JOIN: every clone joins an open channel, none an invite-only one. The core may not have seen bob's channels
    // yet: until it does, the reply is "Unable to locate that channel."
    let mut reply = Vec::new();
    for _ in 0..10 {
        reply = alice
            .ask(CLONER_NICK, &format!("JOIN {CLONES_CHANNEL}"), &src, "", t)
            .await;
        if has(&reply, "Done.") {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    let seen = read_until(bob, Duration::from_secs(15), Vec::new(), |ls| {
        joiners(ls, CLONES_CHANNEL).len() >= CLONES
    })
    .await;
    let joined = joiners(&seen, CLONES_CHANNEL);
    report.check(
        &format!("cloner: JOIN {CLONES_CHANNEL}: every clone joins and a member sees the JOINs"),
        has(&reply, &format!("Done. {CLONES} clones joined.")) && joined == nicks,
        reply
            .into_iter()
            .chain(saw(&nb, seen.into_iter().filter(|l| l.contains(" JOIN ")))),
    );

    let reply = alice
        .ask(CLONER_NICK, &format!("JOIN {invite}"), &src, "", t)
        .await;
    let seen = bob.collect(Duration::from_secs(3), |_| false).await;
    let joined = joiners(&seen, &invite);
    report.check(
        "cloner: JOIN of an invite-only channel: no clone joins",
        has(&reply, "Done. 0 clones joined.") && joined.is_empty(),
        reply
            .into_iter()
            .chain(saw(&nb, seen.into_iter().filter(|l| l.contains(" JOIN ")))),
    );

    sayall_check(
        report,
        "loaded",
        alice,
        bob,
        &nicks,
        &format!("milestone sayall {run}"),
    )
    .await;

    // CYCLE for one round: half of the clones quit and as many new ones come and rejoin #rw-clones. CYCLE OFF goes out
    // as soon as the first round's QUITs are seen, well within the cycle's period; the end state is then polled.
    bob.drain(Duration::from_millis(300)).await;
    let half = CLONES / 2;
    let set = alice
        .ask(CLONER_NICK, &format!("CYCLE {CYCLE}"), &src, "", t)
        .await;
    let seen = read_until(bob, Duration::from_secs(20), Vec::new(), |ls| {
        quitters(ls, &nicks).len() >= half
    })
    .await;
    let off = alice.ask(CLONER_NICK, "CYCLE OFF", &src, "", t).await;
    let quit = quitters(&seen, &nicks);
    // The end state: 20 clones, every one on #rw-clones, and as many new ones (the cycled clones' replacements, which
    // rejoin the channel) as originals gone.
    let settled = |now: &BTreeSet<String>, members: &BTreeSet<String>| {
        let new = now.difference(&nicks).count();
        now.len() == CLONES && members == now && new >= half && nicks.difference(now).count() == new
    };
    let (found, members) = poll_clones(bob, SETTLE, settled).await;
    let now = who_nicks(&found);
    let new: BTreeSet<String> = now.difference(&nicks).cloned().collect();
    report.check(
        &format!(
            "cloner: CYCLE {CYCLE}: {half} clones quit, as many new ones come and are on {CLONES_CHANNEL}, CYCLE \
             OFF stops it"
        ),
        has(&set, &format!("Cycle set to {CYCLE}.000000"))
            && has(&off, "Cycle stopped.")
            && quit.len() >= half
            && settled(&now, &members),
        set.into_iter()
            .chain(off)
            .chain(saw(
                &nb,
                seen.into_iter().filter(|l| l.contains(" QUIT")),
            ))
            .chain([
                format!("quit {}: {quit:?}", quit.len()),
                format!("now {}, new {}: {new:?}", now.len(), new.len()),
                format!("on {CLONES_CHANNEL}: {}", members.len()),
            ]),
    );
    // Longer than the cycle's period: a round that still ran would show.
    let later = bob.collect(Duration::from_secs(7), |_| false).await;
    let quits = quitters(&later, &now);
    report.check(
        "cloner: after CYCLE OFF no clone quits",
        quits.is_empty(),
        saw(&nb, later.into_iter().filter(|l| l.contains(" QUIT"))),
    );
    now
}

/// The mod-cloner checks after the hot upgrade: the clones `nicks`, loaded before it, are still on the network and
/// on `#rw-clones` (`bob` saw none quit: `during` is what he read through the upgrades) and still speak (SAYALL);
/// QUITALL then removes them all.
pub(super) async fn cloner_after_upgrade(
    report: &mut Report,
    alice: &mut Irc,
    bob: &mut Irc,
    nicks: &BTreeSet<String>,
    during: Vec<String>,
    run: u32,
) {
    let t = Duration::from_secs(10);
    let src = format!(":{CLONER_NICK}!");
    let nb = bob.nick.clone();

    let mut seen = during;
    seen.extend(bob.collect(Duration::from_secs(2), |_| false).await);
    let quits = quitters(&seen, nicks);
    let (found, members) =
        poll_clones(bob, SETTLE, |now, members| now == nicks && members == nicks).await;
    report.check(
        &format!(
            "cloner: after the upgrades the {} clones are still on the network and on {CLONES_CHANNEL} (no QUIT \
             seen, WHO)",
            nicks.len()
        ),
        quits.is_empty() && who_nicks(&found) == *nicks && members == *nicks,
        saw(&nb, seen.into_iter().filter(|l| l.contains(" QUIT")))
            .chain(found)
            .chain([format!("on {CLONES_CHANNEL}: {}", members.len())]),
    );

    sayall_check(
        report,
        "after the upgrades",
        alice,
        bob,
        nicks,
        &format!("milestone sayall {run} upgraded"),
    )
    .await;

    let (users_before, _) = lusers(bob).await;
    bob.drain(Duration::from_millis(300)).await;
    let reply = alice.ask(CLONER_NICK, "QUITALL", &src, "", t).await;
    let seen = read_until(bob, Duration::from_secs(15), Vec::new(), |ls| {
        quitters(ls, nicks).len() >= nicks.len()
    })
    .await;
    let quit = quitters(&seen, nicks);
    let left = wait_clones(bob, 0, Duration::from_secs(20)).await;
    let n = nicks.len() as u64;
    let wanted = users_before.and_then(|b| b.checked_sub(n));
    let (users_after, lusers_lines) =
        lusers_until(bob, Duration::from_secs(10), users_before, |a| {
            Some(a) == wanted
        })
        .await;
    report.check(
        "cloner: QUITALL: every clone quits (a member sees the QUITs, WHO finds none, LUSERS counts them gone)",
        has(&reply, &format!("Done. {n} clones have been killed."))
            && quit == *nicks
            && left.is_empty()
            && wanted.is_some()
            && users_after == wanted,
        reply
            .into_iter()
            .chain(saw(
                &nb,
                seen.into_iter().filter(|l| l.contains(" QUIT")),
            ))
            .chain(left)
            .chain(lusers_lines),
    );
}
