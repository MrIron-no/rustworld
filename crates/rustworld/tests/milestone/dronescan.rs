//! The mod-dronescan stage of the milestone (see the docs of `milestone.rs` and docs/testing.md). `alice`, a
//! dronescan user (`bootstrap_user`) and an IRC operator, gives the commands and sits in the console channel; `bob`
//! watches the monitored channel and is read through the hot upgrade; a third client, logged in as carol, is the one
//! the spam rule G-lines.
//!
//! [`dronescan_setup`] decides whether the stage runs, [`dronescan_stage`] runs after the mod-cloner stage (its clones
//! make the drone channel) and before the hot upgrade, and [`dronescan_after_upgrade`] after it.
//!
//! - **Drone channel**: with the clones of the mod-cloner stage on `#rw-clones`, RESET checks every channel again and
//!   the console reports `#rw-clones` (the test config's `vote_cutoff = 10`: COMMONREAL alone, 20 clones sharing one
//!   real name, makes it a drone channel).
//! - **Spy**: a spy client added with SPAM SPYCLIENT ADD joins a monitored channel (SPAM CHAN ADD) that the
//!   pseudo-user is not on, within the minute's retry sweep, and a text there matching a report-only rule gives the
//!   console's `[S]` line naming the spy.
//! - **G-line**: a text matching a rule with a GLINE action G-lines the client that said it: the console's `[S]` line,
//!   and the client leaves the network. A `GATEWAYIP *` exclusion makes every spam G-line `user@ip`, so it hits that
//!   client alone and not the other test clients, which share its address; the G-line lasts 60 seconds.
//! - **Across the hot upgrade**: `bob` sees no QUIT of the spy, the spy is still on the network and still reports,
//!   and STATUS's uptime goes on by at least the time between the two readings. Then the spy client is deleted: it
//!   parts the channel (as GNUWorld's `detachSpyClient` does) and quits, so bob, who shares no channel with it any more,
//!   sees the PART and WHOIS stops finding it.

use std::time::Duration;

use tokio::time::{Instant, sleep};

use super::{Irc, Mesh, Report, has, numeric};

/// The scopes the stage needs: the pseudo-user and the spy, its console channel (burst-joined), and the G-line.
const DS_SCOPES: [&str; 3] = ["pseudo", "channel.burst", "gline"];
/// The user modes of the pseudo-user (`idk`) and the spy (`i`) in tests/milestone/modules/dronescan.toml.
const DS_UMODES: &str = "dik";
/// The pseudo-users of the dronescan instance: the pseudo-user, `max_spy_clients` (1) spy and one more for a spy
/// coming back while the network still counts the one it replaces (`rustworld grant`).
const DS_PSEUDO_USERS: i64 = 3;
/// The nick of mod.dronescan's pseudo-user and its console channel (tests/milestone/modules/dronescan.toml).
pub(super) const DS_NICK: &str = "rwscan";
const DS_CONSOLE: &str = "#rw-ds-console";
/// The start of a WARN line the core's log sink posts for the instance (`[LEVEL] module::<instance>: <text>`): the
/// drone channel reports, the `[S]` lines.
const DS_WARN: &str = "[WARN] module::dronescan: ";
/// The channel of mod.cloner's clones.
const CLONES_CHANNEL: &str = "#rw-clones";
/// How long the spy may take to join: the minute's sweep retries a channel without a spy at once.
const SPY_JOIN: Duration = Duration::from_secs(90);

/// The database URL for mod.dronescan, or why the stage is left out: `RUSTWORLD_MILESTONE_PG` unset, or a grant
/// without the scopes, any nick, the user modes or room for its pseudo-users besides the other modules' (`others`).
pub(super) fn dronescan_setup(mesh: &Mesh, others: i64) -> Result<String, String> {
    let Some(url) = std::env::var("RUSTWORLD_MILESTONE_PG")
        .ok()
        .filter(|u| !u.is_empty())
    else {
        return Err(
            "RUSTWORLD_MILESTONE_PG (a PostgreSQL URL for mod.dronescan) is not set".to_owned(),
        );
    };
    let name = mesh.name();
    let scopes = mesh.granted_scopes();
    let missing: Vec<&str> = DS_SCOPES
        .into_iter()
        .filter(|s| !scopes.iter().any(|g| g == s))
        .collect();
    let umodes = mesh.granted_umodes();
    let missing_umodes: String = DS_UMODES.chars().filter(|m| !umodes.contains(*m)).collect();
    let wanted = DS_PSEUDO_USERS + others;
    let max = mesh.granted_max_pseudo_users();
    let why = if !missing.is_empty() {
        format!(
            "the grant of {name} lacks the scopes {missing:?}; start irc-up with IRCU3_SERVICE_SCOPES naming them"
        )
    } else if !mesh.granted_nicks().iter().any(|n| n == "*") {
        format!(
            "the grant of {name} has no literal `*` among its nicks, which the spy client's nick needs"
        )
    } else if !missing_umodes.is_empty() {
        format!(
            "the grant of {name} does not allow the user modes {missing_umodes:?}; IRCU3_SERVICE_UMODES must include \
             {DS_UMODES:?}"
        )
    } else if max < wanted {
        format!(
            "the grant of {name} allows {max} pseudo-users; the stage needs {wanted} ({DS_PSEUDO_USERS} for \
             mod.dronescan, {others} for the other modules): start irc-up with IRCU3_SERVICE_MAX_PSEUDO_USERS=32"
        )
    } else {
        return Ok(url);
    };
    Err(format!(
        "{why} (see docs/testing.md, \"Testing against a real ircu3 mesh\")"
    ))
}

/// Drops mod.dronescan's schema in the milestone database, so the run starts from an empty one (the module creates
/// it again on load): spy clients and rules of an earlier run would otherwise come back.
pub(super) async fn dronescan_reset(url: &str) {
    match sqlx::PgPool::connect(url).await {
        Ok(pool) => {
            if let Err(e) = sqlx::query("DROP SCHEMA IF EXISTS dronescan CASCADE")
                .execute(&pool)
                .await
            {
                eprintln!("milestone: could not drop the dronescan schema: {e}");
            }
            pool.close().await;
        }
        Err(e) => eprintln!("milestone: could not connect to RUSTWORLD_MILESTONE_PG: {e}"),
    }
}

/// What the checks after the hot upgrade need.
pub(super) struct DronescanAfter {
    spy: String,
    channel: String,
    see_rule: String,
    see_text: String,
    uptime: Option<u64>,
    /// When that uptime was read.
    uptime_at: Instant,
}

/// Sends `text` to the pseudo-user and returns its PRIVMSGs to `irc` until one contains `end` (or `within`).
async fn ask_ds(irc: &mut Irc, text: &str, end: &str, within: Duration) -> Vec<String> {
    irc.send(&format!("PRIVMSG {DS_NICK} :{text}")).await;
    let reply = format!(":{DS_NICK}!");
    let to_me = format!(" PRIVMSG {} :", irc.nick);
    irc.collect(within, |l| {
        l.starts_with(&reply) && l.contains(&to_me) && l.contains(end)
    })
    .await
    .into_iter()
    .filter(|l| l.starts_with(&reply) && l.contains(&to_me))
    .collect()
}

/// Reads the console lines (the pseudo-user's PRIVMSGs to the console channel: the module's log lines, posted by the
/// core's log sink) `irc` gets until one contains every word of `want`, for at most `within`.
async fn console_until(irc: &mut Irc, want: &[&str], within: Duration) -> Vec<String> {
    let from = format!(":{DS_NICK}!");
    let to = format!(" PRIVMSG {DS_CONSOLE} :");
    let console = |l: &str| l.starts_with(&from) && l.contains(&to);
    irc.collect(within, |l| console(l) && want.iter().all(|w| l.contains(w)))
        .await
        .into_iter()
        .filter(|l| console(l))
        .collect()
}

/// The uptime in STATUS's `Uptime: <seconds> (...)` line.
fn uptime(lines: &[String]) -> Option<u64> {
    let l = lines.iter().find(|l| l.contains(":Uptime: "))?;
    l.split_once(":Uptime: ")?.1.split(' ').next()?.parse().ok()
}

/// The stage before the hot upgrade (see the module docs); `clones` says whether the mod-cloner stage left its clones
/// on `#rw-clones`.
pub(super) async fn dronescan_stage(
    report: &mut Report,
    mesh: &Mesh,
    alice: &mut Irc,
    bob: &mut Irc,
    run: u32,
    clones: bool,
) -> DronescanAfter {
    let t = Duration::from_secs(10);
    // alice is a dronescan user by bootstrap_user; commands are answered for IRC operators only.
    alice.send("OPER admin admin-secret").await;
    let oper = alice
        .expect(t, |l| matches!(numeric(l), Some("381" | "491" | "464")))
        .await;
    report.note("dronescan: alice opers", oper);
    let status = ask_ds(alice, "STATUS", "Current State:", t).await;
    report.check(
        "dronescan: the pseudo-user answers its user's STATUS, RUNNING",
        has(&status, "Current State: RUNNING"),
        status.clone(),
    );
    let uptime_before = uptime(&status);
    let uptime_at = Instant::now();
    alice.send(&format!("JOIN {DS_CONSOLE}")).await;
    let joined = alice.expect(t, |l| numeric(l) == Some("366")).await;
    report.check(
        "dronescan: alice joins the console channel",
        joined.is_some(),
        joined,
    );
    alice.drain(Duration::from_millis(500)).await;

    // ---- Drone channel ------------------------------------------------------------------------------------
    if clones {
        alice.send(&format!("PRIVMSG {DS_NICK} :RESET")).await;
        let drone_line = format!("{DS_WARN}[");
        let lines = console_until(
            alice,
            &[&drone_line, CLONES_CHANNEL],
            Duration::from_secs(20),
        )
        .await;
        report.check(
            &format!(
                "dronescan: RESET reports {CLONES_CHANNEL}, the cloner's clones, as a drone channel"
            ),
            lines
                .iter()
                .any(|l| l.contains(&drone_line) && l.contains(CLONES_CHANNEL)),
            lines,
        );
    } else {
        report.note(
            "dronescan: the drone channel check is left out",
            ["the mod-cloner stage did not run, so there are no clones".to_owned()],
        );
    }

    // ---- Rules, the spy and the monitored channel ----------------------------------------------------------
    let channel = format!("#rwds{run}");
    let spy = format!("rwspy{run}");
    let (see_rule, see_text) = (format!("rwsee{run}"), format!("rwds-see-{run}"));
    let (gl_rule, gl_text) = (format!("rwgl{run}"), format!("rwds-gline-{run}"));
    bob.send(&format!("JOIN {channel}")).await;
    bob.expect(t, |l| numeric(l) == Some("366")).await;
    let victim_nick = format!("rwv{run}");
    let mut victim =
        Irc::connect(&mesh.client("leaf1"), &victim_nick, "carol", "carol-secret").await;
    victim.send(&format!("JOIN {channel}")).await;
    victim.expect(t, |l| numeric(l) == Some("366")).await;
    let mut setup = Vec::new();
    for line in [
        "SPAM EXCLUSION ADD GATEWAYIP *".to_owned(),
        format!("SPAM EVENT ADD {see_rule} TEXT chan {see_text} 1 60"),
        format!("SPAM RULE ADD {see_rule} 1"),
        format!("SPAM RULE ADDEVENT {see_rule} {see_rule}"),
        format!("SPAM EVENT ADD {gl_rule} TEXT chan {gl_text} 1 60"),
        format!("SPAM ACTION ADD {gl_rule} GLINE 60 \"milestone spam\" 0"),
        format!("SPAM RULE ADD {gl_rule} 1"),
        format!("SPAM RULE ADDEVENT {gl_rule} {gl_rule}"),
        format!("SPAM RULE ADDACTION {gl_rule} {gl_rule}"),
        format!("SPAM SPYCLIENT ADD {spy} rwspy spy.milestone.invalid 192.0.2.10 rw-milestone-spy"),
        format!("SPAM CHAN ADD {channel}"),
    ] {
        let reply = ask_ds(alice, &line, "", Duration::from_secs(3)).await;
        setup.push(format!("> {line}"));
        setup.extend(reply);
    }
    report.note(
        "dronescan: the spam rules, the spy client and the channel",
        setup,
    );

    let spy_src = format!(":{spy}!");
    let joined = bob
        .expect(SPY_JOIN, |l| {
            l.starts_with(&spy_src) && l.contains(" JOIN ")
        })
        .await;
    report.check(
        &format!("dronescan: the spy client joins {channel} (bob sees it)"),
        joined.is_some(),
        joined,
    );
    bob.send(&format!("NAMES {channel}")).await;
    let names = bob
        .collect(t, |l| numeric(l) == Some("366"))
        .await
        .into_iter()
        .filter(|l| numeric(l) == Some("353"))
        .collect::<Vec<_>>();
    report.check(
        &format!("dronescan: the pseudo-user is not on {channel}, the spy is"),
        has(&names, &spy)
            && !names.iter().any(|l| {
                l.split(' ')
                    .any(|w| w.trim_start_matches([':', '@', '+']) == DS_NICK)
            }),
        names,
    );

    // ---- The spy sees a channel message ------------------------------------------------------------------
    alice.drain(Duration::from_millis(300)).await;
    bob.send(&format!("PRIVMSG {channel} :{see_text}")).await;
    let lines = console_until(
        alice,
        &[&format!("{DS_WARN}[S] {see_rule}:"), &format!("by {spy}")],
        t,
    )
    .await;
    report.check(
        "dronescan: a spy sees a channel message where the pseudo-user is not (the [S] line names it)",
        lines
            .iter()
            .any(|l| l.contains(&format!("{DS_WARN}[S] {see_rule}:")) && l.contains(&format!("by {spy}"))),
        lines,
    );

    // ---- A spam rule G-lines the client ------------------------------------------------------------------
    victim.send(&format!("PRIVMSG {channel} :{gl_text}")).await;
    let lines = console_until(alice, &[&format!("{DS_WARN}[S] {gl_rule}:")], t).await;
    let vsrc = format!(":{victim_nick}!");
    let gone = bob
        .expect(Duration::from_secs(30), |l| {
            l.starts_with(&vsrc) && l.contains(" QUIT")
        })
        .await;
    let closed = victim
        .expect(Duration::from_secs(5), |l| l.starts_with("ERROR"))
        .await;
    report.check(
        "dronescan: a spam rule's GLINE removes the client that said it ([S] line, its QUIT)",
        has(&lines, &format!("{DS_WARN}[S] {gl_rule}:")) && gone.is_some(),
        lines.into_iter().chain(gone).chain(closed),
    );
    let uptime = uptime_before;
    DronescanAfter {
        spy,
        channel,
        see_rule,
        see_text,
        uptime,
        uptime_at,
    }
}

/// The checks after the hot upgrade (see the module docs). `during` is what `bob` saw through it.
pub(super) async fn dronescan_after_upgrade(
    report: &mut Report,
    alice: &mut Irc,
    bob: &mut Irc,
    during: &[String],
    after: DronescanAfter,
) {
    let t = Duration::from_secs(10);
    let spy_src = format!(":{}!", after.spy);
    let mut seen: Vec<String> = during.to_vec();
    seen.extend(bob.collect(Duration::from_secs(2), |_| false).await);
    let quits: Vec<String> = seen
        .iter()
        .filter(|l| l.starts_with(&spy_src) && l.contains(" QUIT"))
        .cloned()
        .collect();
    let whois = bob.whois(&after.spy).await;
    report.check(
        "dronescan: the spy client stays through the hot upgrades (no QUIT seen, WHOIS)",
        quits.is_empty() && whois.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        quits.into_iter().chain(whois),
    );
    // The new process reports through the carried spy once it is running.
    let end = Instant::now() + Duration::from_secs(30);
    let want = [
        format!("{DS_WARN}[S] {}:", after.see_rule),
        format!("by {}", after.spy),
    ];
    let mut lines = Vec::new();
    while Instant::now() < end {
        alice.drain(Duration::from_millis(300)).await;
        bob.send(&format!("PRIVMSG {} :{}", after.channel, after.see_text))
            .await;
        lines = console_until(alice, &[&want[0], &want[1]], Duration::from_secs(5)).await;
        if lines
            .iter()
            .any(|l| l.contains(&want[0]) && l.contains(&want[1]))
        {
            break;
        }
        sleep(Duration::from_secs(2)).await;
    }
    report.check(
        "dronescan: after the upgrades the spy still reports what it sees",
        lines
            .iter()
            .any(|l| l.contains(&want[0]) && l.contains(&want[1])),
        lines,
    );
    let status = ask_ds(alice, "STATUS", "Current State:", t).await;
    let now = uptime(&status);
    // Whole seconds on both readings: a second of slack.
    let elapsed = after.uptime_at.elapsed().as_secs();
    report.check(
        "dronescan: STATUS's uptime goes on across the upgrades",
        matches!((after.uptime, now), (Some(a), Some(b)) if b + 1 >= a + elapsed),
        status.into_iter().chain([format!(
            "uptime before {:?}, after {now:?}, {elapsed} s between the readings",
            after.uptime
        )]),
    );
    let del = ask_ds(
        alice,
        &format!("SPAM SPYCLIENT DEL {}", after.spy),
        "",
        Duration::from_secs(3),
    )
    .await;
    // The spy parts before it quits, so bob sees its PART (or a QUIT, should the part not reach him first).
    let left = bob
        .expect(t, |l| {
            l.starts_with(&spy_src) && (l.contains(" PART ") || l.contains(" QUIT"))
        })
        .await;
    let mut whois = None;
    let end = Instant::now() + t;
    while Instant::now() < end {
        whois = bob.whois(&after.spy).await;
        if whois.as_deref().is_some_and(|l| numeric(l) == Some("401")) {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    report.check(
        "dronescan: the spy client deleted parts its channel and leaves the network (WHOIS 401)",
        left.is_some() && whois.as_deref().is_some_and(|l| numeric(l) == Some("401")),
        del.into_iter().chain(left).chain(whois),
    );
}
