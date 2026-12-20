//! Milestone test against a real ircu3 mesh.
//!
//! It needs a running ircu3 test network started with ircu3's `just irc-up` (see "Testing against a real ircu3 mesh"
//! in docs/testing.md) and is ignored by default. Run it with `just milestone`, or:
//!
//! ```sh
//! RUSTWORLD_MILESTONE=1 IRCU3_IRCUP_DIR=/path/to/ircu3/tests-output/irc-up \
//!     cargo test -p rustworld --test milestone -- --ignored --nocapture
//! ```
//!
//! `IRCU3_IRCUP_DIR` is irc-up's output directory, as an absolute path. When it is unset,
//! `$IRCU3_REPO/tests-output/irc-up` is used if `IRCU3_REPO` is set. The test reads irc-up's `service.json` for the
//! member name, id, admin key, hub addresses, client ports and fault control, fills in
//! `tests/milestone/rustworld.toml`, starts the `rustworld` binary, and talks to it over IRC as plain clients would.
//! It needs the SASL accounts irc-up creates: `alice` (permitted by the modules), `bob` and `carol` (not permitted).
//!
//! The checks, grouped by area:
//!
//! - Stealth commands: stealth `debug@<member>` answers USERINFO, CHANINFO, SERVERS, SERVERINFO and NETCONFIG to a
//!   permitted account with server NOTICEs, ignores everyone else, and an unknown stealth name gets 401.
//! - Pseudo-user presence: the `debugp` pseudo-user is visible (WHOIS 311) and answers by NOTICE.
//! - Live module management: `ctl unload` makes `debug@<member>` 401, `ctl load` brings it back; `ctl log set` works.
//! - Netsplit and heal: a partition that cuts the member off makes the pseudo-user quit (or 401) on the far side;
//!   after healing it is back, answers, and the daemon is linked and ready with no failed module.
//! - Server-sourced actions: mod.s3test's server-sourced MODE, OPMODE, CLEARMODE and WALLOPS are confirmed and the
//!   channel modes are seen by channel members, from the server (the member's name, or the network's hidden server
//!   name); BROADCAST is refused by the network, whose grant lacks the `broadcast` scope.
//!
//! - mod-ccontrol (only when `RUSTWORLD_MILESTONE_PG` names a PostgreSQL database and the network's grant gives the
//!   member the scopes mod.ccontrol needs, else the stage is skipped with a message): the pseudo-user `UWorld` is
//!   visible; an IRC operator with an account gets HELP, a non-oper account is refused and a non-ccontrol account
//!   gets nothing; GLINE / REMGLINE are seen on the network; MODE and KICK by the server are seen by channel members
//!   and KICK of a `+k` service is refused; ANNOUNCE arrives as a notice from `A`; `LIMITS addisp` +
//!   `addnetblock` (a `nogline` group) refuse the next registration from the harness's address, or, when the
//!   network routes no registration checks to the member (`NETCONFIG checks`), let it in and report it without a
//!   G-line; LASTCOM lists the commands; the msgchan gets log lines. With `user.opmode` in the grant: `auto_op` makes
//!   a second client of alice's account an IRC operator of the CODER class on login, and switching it off deopers
//!   that client while alice's own `OPER` stays.
//!
//! - mod-cloner (`milestone/cloner.rs`; only when the network's grant has room for its clones: `pseudo`,
//!   `account.set`, a literal `*` among its nicks, the user modes `dikx` and 25 pseudo-users besides the other
//!   modules', else the stage is skipped with a message): `alice` drives `Cloner`, `bob` watches from another node.
//!   No clone of an earlier run may be left on the network. With `o` in the grant, a `LOADCLONES 1 -o` clone shows as
//!   an operator (WHOIS 313) and `QUIT 1` removes it. `LOADCLONES 20 -irkx`: WHO by the clones' real name lists 20
//!   unidented, deaf, hidden-host clones and LUSERS counts 20 more; JOIN `#rw-clones` brings all 20 (bob sees the
//!   JOINs), JOIN of an invite-only channel none; SAYALL reaches bob once from each; CYCLE `5:50` replaces half of
//!   them with new clones that rejoin `#rw-clones`, and CYCLE OFF, sent after the first round, stops it. The clones
//!   stay through the hot upgrade (bob is read through it): after it they are all still there and on `#rw-clones`,
//!   SAYALL still works, and QUITALL removes them. The checks on the network's state poll until it is reached or a
//!   deadline passes.
//!
//! - mod-dronescan (`milestone/dronescan.rs`; only when `RUSTWORLD_MILESTONE_PG` names a PostgreSQL database and the
//!   network's grant has `pseudo`, `channel.burst` and `gline`, a literal `*` among its nicks, the user modes `dik`
//!   and 3 pseudo-users besides the other modules', else the stage is skipped with a message; its schema is dropped
//!   before the daemon starts): `alice`, its first user, opers and joins the console channel. With the mod-cloner
//!   stage's clones on `#rw-clones`, RESET reports that channel as a drone channel. A spy client added by SPAM
//!   SPYCLIENT ADD joins a monitored channel the pseudo-user is not on, and a text there gives the console's `[S]`
//!   line naming the spy; a text matching a rule with a GLINE action G-lines its sender (a `GATEWAYIP *` exclusion
//!   makes the G-line `user@ip`, so the other test clients on the same address are spared). After the hot upgrade the
//!   spy is still there (bob, read through it, saw no QUIT), still reports, STATUS's uptime went on by the time
//!   between the readings, and the spy client, deleted, parts the channel and leaves the network (WHOIS 401).
//!
//! - Hot upgrade (after the stages above, before the shutdown): `ctl upgrade` succeeds, the daemon's pid changes (the
//!   old process exits 0), a channel member sees no QUIT from the pseudo-users, `rwdebug` answers (and `UWorld` with
//!   the mod-ccontrol stage), `ctl status` shows the member linked and ready with every module running, the metrics
//!   listener answers from the new process (`rustworld_upgrades_total{result="succeeded"} 1`, linked), and a second
//!   upgrade succeeds too. With mod-ccontrol, its state is intact across both: a G-line and a limit group set before
//!   are still listed after, and the oper still gets HELP.
//!
//! Every check is recorded with the client lines that decided it, and all of them are printed at the end, so one
//! failing check does not hide the others.
// `std::time::Instant` and `HashMap` are banned in the workspace; this file uses `tokio::time` only. Tests may unwrap.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, Command};
use tokio::time::{Instant, sleep, timeout};

// A crate root's modules are found next to it (`tests/`), where `tests/cloner/` is another test's.
#[path = "milestone/cloner.rs"]
mod cloner;
#[path = "milestone/dronescan.rs"]
mod dronescan;

use cloner::{cloner_after_upgrade, cloner_setup, cloner_stage};
use dronescan::{dronescan_after_upgrade, dronescan_reset, dronescan_setup, dronescan_stage};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");
const TOKEN: &str = "milestone-test-token";
/// The channel `debugp` joins (tests/milestone/modules/debugp.toml).
const PSEUDO_CHANNEL: &str = "#rw-milestone";
/// The nick of `debugp` (tests/milestone/modules/debugp.toml).
const PSEUDO_NICK: &str = "rwdebug";

// ---------------------------------------------------------------------------------------------------------------
// irc-up output
// ---------------------------------------------------------------------------------------------------------------

/// What the test needs from irc-up's output directory.
struct Mesh {
    dir: PathBuf,
    json: Value,
}

impl Mesh {
    fn load() -> Mesh {
        let dir = match std::env::var("IRCU3_IRCUP_DIR") {
            Ok(d) => PathBuf::from(d),
            Err(_) => match std::env::var("IRCU3_REPO") {
                Ok(r) => Path::new(&r).join("tests-output/irc-up"),
                Err(_) => {
                    panic!("set IRCU3_IRCUP_DIR to the output directory of ircu3's `just irc-up`")
                }
            },
        };
        let dir = dir
            .canonicalize()
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let text = std::fs::read_to_string(dir.join("service.json"))
            .unwrap_or_else(|e| panic!("{}/service.json: {e}", dir.display()));
        Mesh {
            dir,
            json: serde_json::from_str(&text).unwrap(),
        }
    }

    /// A path from service.json; relative paths are resolved against the irc-up directory.
    fn path(&self, key: &str) -> String {
        let p = Path::new(
            self.json[key]
                .as_str()
                .unwrap_or_else(|| panic!("service.json: no {key}")),
        );
        self.dir.join(p).to_str().unwrap().to_owned()
    }

    fn name(&self) -> &str {
        self.json["name"].as_str().unwrap()
    }

    /// The plaintext client address of node `node`.
    fn client(&self, node: &str) -> String {
        self.json["nodes"][node]["plain"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// The fault control base URL.
    fn faults(&self) -> String {
        self.json["faults"].as_str().unwrap().to_owned()
    }

    /// The scopes of the service member's `[[service]]` grant in the network config it starts with, which is what
    /// the network lets it use; empty when there is no grant.
    fn granted_scopes(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.path("network_toml")).unwrap_or_default();
        let Ok(toml) = text.parse::<toml::Table>() else {
            return Vec::new();
        };
        let member = self.name();
        toml.get("service")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|g| g.get("member").and_then(toml::Value::as_str) == Some(member))
            .filter_map(|g| g.get("scopes").and_then(toml::Value::as_array))
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    }

    /// The user mode letters the service member's `[[service]]` grant lets its pseudo-users carry; empty when there is
    /// no grant or it gives none.
    fn granted_umodes(&self) -> String {
        let text = std::fs::read_to_string(self.path("network_toml")).unwrap_or_default();
        let Ok(toml) = text.parse::<toml::Table>() else {
            return String::new();
        };
        let member = self.name();
        toml.get("service")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|g| g.get("member").and_then(toml::Value::as_str) == Some(member))
            .filter_map(|g| g.get("umodes").and_then(toml::Value::as_str))
            .collect()
    }

    /// The service member's `[[service]]` grant in the network config it starts with, or `None`.
    fn grant(&self) -> Option<toml::Value> {
        let text = std::fs::read_to_string(self.path("network_toml")).unwrap_or_default();
        let toml = text.parse::<toml::Table>().ok()?;
        let member = self.name();
        toml.get("service")?
            .as_array()?
            .iter()
            .find(|g| g.get("member").and_then(toml::Value::as_str) == Some(member))
            .cloned()
    }

    /// The nick globs of the service member's grant; empty when there is no grant or it allows none.
    fn granted_nicks(&self) -> Vec<String> {
        self.grant()
            .and_then(|g| g.get("nicks")?.as_array().cloned())
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_owned))
            .collect()
    }

    /// The `max_pseudo_users` of the service member's grant: ircu3's default (4) when the grant leaves it out, 0
    /// without a grant.
    fn granted_max_pseudo_users(&self) -> i64 {
        self.grant().map_or(0, |g| {
            g.get("max_pseudo_users")
                .and_then(toml::Value::as_integer)
                .unwrap_or(4)
        })
    }

    /// `tests/milestone/rustworld.toml` with its placeholders filled in. `ccontrol` is the URL of mod.ccontrol's
    /// database, or `None` to leave mod.ccontrol out (the lines between `#@ccontrol:begin` and `#@ccontrol:end`);
    /// `cloner` false leaves mod.cloner out (the lines between `#@cloner:begin` and `#@cloner:end`); `dronescan` is
    /// the URL of mod.dronescan's database, or `None` to leave it out (`#@dronescan:begin` to `#@dronescan:end`).
    fn render_config(
        &self,
        port: u16,
        token_hash: &str,
        ccontrol: Option<&str>,
        cloner: bool,
        dronescan: Option<&str>,
    ) -> String {
        let template = std::fs::read_to_string(milestone_dir().join("rustworld.toml")).unwrap();
        let mut kept = String::new();
        let mut dropping = false;
        for line in template.lines() {
            match line.trim() {
                "#@ccontrol:begin" => dropping = ccontrol.is_none(),
                "#@cloner:begin" => dropping = !cloner,
                "#@dronescan:begin" => dropping = dronescan.is_none(),
                "#@ccontrol:end" | "#@cloner:end" | "#@dronescan:end" => dropping = false,
                _ if dropping => {}
                _ => {
                    kept.push_str(line);
                    kept.push('\n');
                }
            }
        }
        let template = kept;
        let peers: String = self.json["hubs"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, addr)| {
                format!(
                    "[[member.peer]]\nname = \"{name}\"\naddress = \"{}\"\n",
                    addr.as_str().unwrap()
                )
            })
            .collect();
        [
            ("CERT", self.path("cert")),
            ("KEY", self.path("key")),
            ("NETWORK_TOML", self.path("network_toml")),
            ("MEMBER_NAME", self.name().to_owned()),
            ("MEMBER_ID", self.json["id"].to_string()),
            (
                "ADMIN_PUBKEY",
                self.json["admin_public_key"].as_str().unwrap().to_owned(),
            ),
            ("PEERS", peers),
            ("API_PORT", port.to_string()),
            ("TOKEN_HASH", token_hash.to_owned()),
            ("CCONTROL_PG", ccontrol.unwrap_or_default().to_owned()),
            ("DRONESCAN_PG", dronescan.unwrap_or_default().to_owned()),
        ]
        .iter()
        .fold(template, |t, (k, v)| t.replace(&format!("@{k}@"), v))
    }
}

fn milestone_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/milestone")
}

/// An argon2 PHC of `token` with cheap parameters (tests only).
fn fast_hash(token: &str) -> String {
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(token.as_bytes(), b"milestonesalt12")
        .unwrap()
        .to_string()
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

// ---------------------------------------------------------------------------------------------------------------
// The daemon
// ---------------------------------------------------------------------------------------------------------------

/// The running `rustworld` binary; killed on drop if still running. After a hot upgrade `child` is the first process
/// (which has exited) and the pidfile names the one that runs.
struct Daemon {
    child: Child,
    url: String,
    /// The metrics listener's scrape URL.
    metrics: String,
    log: PathBuf,
    pidfile: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        if let Some(pid) = self.pid() {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
    }
}

/// Whether process `pid` runs (`kill -0`).
fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

impl Daemon {
    /// Writes the config to a fresh temp dir and starts `rustworld run` on it, its output going to `rustworld.log`.
    fn start(mesh: &Mesh, ccontrol: Option<&str>, cloner: bool, dronescan: Option<&str>) -> Daemon {
        let dir = std::env::temp_dir().join(format!("rw-milestone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("modules")).unwrap();
        for entry in std::fs::read_dir(milestone_dir().join("modules")).unwrap() {
            let p = entry.unwrap().path();
            std::fs::copy(&p, dir.join("modules").join(p.file_name().unwrap())).unwrap();
        }
        let port = free_port();
        let metrics_port = free_port();
        let config = format!(
            "{}\n[metrics]\nbind = \"127.0.0.1:{metrics_port}\"\n",
            mesh.render_config(port, &fast_hash(TOKEN), ccontrol, cloner, dronescan)
        );
        std::fs::write(dir.join("rustworld.toml"), config).unwrap();
        let log = dir.join("rustworld.log");
        let out = std::fs::File::create(&log).unwrap();
        let child = Command::new(BIN)
            .args([
                "run",
                "--config",
                "rustworld.toml",
                "--pidfile",
                "rustworld.pid",
            ])
            .current_dir(&dir)
            .env_remove("RUSTWORLD_ALLOW_FAKE")
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Daemon {
            child,
            url: format!("http://127.0.0.1:{port}"),
            metrics: format!("http://127.0.0.1:{metrics_port}/metrics"),
            log,
            pidfile: dir.join("rustworld.pid"),
        }
    }

    /// The pid in the pidfile, if it names a running process.
    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(&self.pidfile)
            .ok()
            .and_then(|p| p.trim().parse().ok())
            .filter(|p| alive(*p))
    }

    /// Waits at most `within` until the pidfile names a running process other than `old`.
    async fn pid_after(&self, old: Option<u32>, within: Duration) -> Option<u32> {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if let Some(pid) = self.pid()
                && Some(pid) != old
            {
                return Some(pid);
            }
            sleep(Duration::from_millis(100)).await;
        }
        None
    }

    /// `GET /api/core/upgrade/status`, or `None`.
    async fn upgrade_status(&self) -> Option<Value> {
        reqwest::Client::new()
            .get(format!("{}/api/core/upgrade/status", self.url))
            .bearer_auth(TOKEN)
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()
    }

    /// `rustworld ctl <args>`: (success, stdout, stderr).
    async fn ctl(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(BIN)
            .args(["ctl", "--url", &self.url])
            .args(args)
            .env("RUSTWORLD_TOKEN", TOKEN)
            .output()
            .await
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// `ctl status` as JSON, or `None` if it failed.
    async fn status(&self) -> Option<Value> {
        let (ok, out, _) = self.ctl(&["status"]).await;
        ok.then(|| serde_json::from_str(&out).ok()).flatten()
    }

    /// Waits until `ctl status` says linked and ready.
    async fn wait_ready(&mut self, within: Duration) -> Option<Value> {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if !self.running() {
                panic!("rustworld is not running; see {}", self.log.display());
            }
            if let Some(s) = self.status().await
                && s["linked"] == true
                && s["ready"] == true
            {
                return Some(s);
            }
            sleep(Duration::from_millis(500)).await;
        }
        None
    }

    /// Whether the daemon runs: the first process, or the one the pidfile names after an upgrade.
    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None)) || self.pid().is_some()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// A minimal IRC client
// ---------------------------------------------------------------------------------------------------------------

/// One client connection. Answers PING by itself.
struct Irc {
    nick: String,
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Irc {
    /// Connects to `addr`, logs in with SASL PLAIN as `account` (authzid = authcid, as irc-up's policy requires), and
    /// waits for 001.
    async fn connect(addr: &str, nick: &str, account: &str, password: &str) -> Irc {
        let stream = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
        let (r, w) = stream.into_split();
        let mut irc = Irc {
            nick: nick.to_owned(),
            reader: BufReader::new(r),
            writer: w,
        };
        irc.send("CAP REQ :sasl").await;
        irc.send(&format!("NICK {nick}")).await;
        irc.send(&format!("USER {nick} 0 * :rustworld milestone"))
            .await;
        irc.expect(Duration::from_secs(10), |l| {
            l.contains("CAP") && l.contains("ACK")
        })
        .await
        .expect("no CAP ACK for sasl");
        irc.send("AUTHENTICATE PLAIN").await;
        irc.expect(Duration::from_secs(10), |l| l.starts_with("AUTHENTICATE +"))
            .await
            .expect("no AUTHENTICATE +");
        let blob = b64(format!("{account}\0{account}\0{password}").as_bytes());
        irc.send(&format!("AUTHENTICATE {blob}")).await;
        irc.expect(Duration::from_secs(10), |l| numeric(l) == Some("903"))
            .await
            .unwrap_or_else(|| panic!("SASL for {account} failed"));
        irc.send("CAP END").await;
        irc.expect(Duration::from_secs(10), |l| numeric(l) == Some("001"))
            .await
            .expect("no 001");
        irc
    }

    async fn send(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
    }

    /// The next line within `within`, PINGs answered and skipped.
    async fn line(&mut self, within: Duration) -> Option<String> {
        let end = Instant::now() + within;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let mut buf = String::new();
            match timeout(left, self.reader.read_line(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(_)) => {}
            }
            let line = buf.trim_end_matches(['\r', '\n']).to_owned();
            if let Some(rest) = line.strip_prefix("PING") {
                self.send(&format!("PONG{rest}")).await;
                continue;
            }
            return Some(line);
        }
    }

    /// Reads until a line matches `pred`; that line, or `None` after `within`.
    async fn expect(&mut self, within: Duration, pred: impl Fn(&str) -> bool) -> Option<String> {
        let end = Instant::now() + within;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let line = self.line(left).await?;
            if pred(&line) {
                return Some(line);
            }
        }
    }

    /// Every line read within `within`, or up to and including the first that matches `stop`.
    async fn collect(&mut self, within: Duration, stop: impl Fn(&str) -> bool) -> Vec<String> {
        let end = Instant::now() + within;
        let mut out = Vec::new();
        while let Some(line) = self
            .line(end.saturating_duration_since(Instant::now()))
            .await
        {
            let done = stop(&line);
            out.push(line);
            if done {
                break;
            }
        }
        out
    }

    /// Reads and discards whatever arrives within `within`.
    async fn drain(&mut self, within: Duration) {
        while self.line(within).await.is_some() {}
    }

    /// Sends a PRIVMSG and returns the NOTICEs to us whose source starts with `from` (`:x.testnet` for the server,
    /// `:nick!` for a user), up to one containing `end`, or what arrived within `within`. Error numerics (4xx) are
    /// kept too.
    async fn ask(
        &mut self,
        to: &str,
        text: &str,
        from: &str,
        end: &str,
        within: Duration,
    ) -> Vec<String> {
        self.send(&format!("PRIVMSG {to} :{text}")).await;
        let nick = self.nick.clone();
        let notice = move |l: &str| {
            let mut w = l.splitn(4, ' ');
            matches!(
                (w.next(), w.next(), w.next()),
                (Some(src), Some("NOTICE"), Some(n)) if (src == from || src.starts_with(from)) && n == nick
            )
        };
        self.collect(within, |l| notice(l) && l.contains(end))
            .await
            .into_iter()
            .filter(|l| notice(l) || numeric(l).is_some_and(|n| n.starts_with('4')))
            .collect()
    }

    /// WHOIS `nick`: the 311 line, or the 401 line, or `None`.
    async fn whois(&mut self, nick: &str) -> Option<String> {
        self.send(&format!("WHOIS {nick}")).await;
        let found = self
            .expect(Duration::from_secs(10), |l| {
                matches!(numeric(l), Some("311" | "401"))
            })
            .await;
        self.expect(Duration::from_secs(5), |l| numeric(l) == Some("318"))
            .await;
        found
    }
}

/// The numeric of a server line `:server NNN ...`.
fn numeric(line: &str) -> Option<&str> {
    let mut w = line.split(' ');
    let first = w.next()?;
    if !first.starts_with(':') {
        return None;
    }
    w.next()
        .filter(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Base64 (standard alphabet, padded), for SASL PLAIN.
fn b64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------------------------------------------

/// Outcome of every check, with the lines that decided it.
#[derive(Default)]
struct Report {
    checks: Vec<(String, bool, Vec<String>)>,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, evidence: impl IntoIterator<Item = String>) {
        let evidence: Vec<String> = evidence.into_iter().collect();
        eprintln!(
            "[{}] {name} (at {})",
            if ok { "PASS" } else { "FAIL" },
            now()
        );
        for l in &evidence {
            eprintln!("    {l}");
        }
        self.checks.push((name.to_owned(), ok, evidence));
        if !ok {
            hold_on_failure(name);
        }
    }

    /// A finding that is recorded but does not fail the run (behaviour that depends on ircu3 settings).
    fn note(&mut self, name: &str, evidence: impl IntoIterator<Item = String>) {
        eprintln!("[NOTE] {name} (at {})", now());
        for l in evidence {
            eprintln!("    {l}");
        }
    }

    fn finish(&self, log: &Path) {
        let failed: Vec<&str> = self
            .checks
            .iter()
            .filter(|(_, ok, _)| !ok)
            .map(|(n, _, _)| n.as_str())
            .collect();
        eprintln!(
            "\nmilestone: {} checks, {} failed; rustworld log: {}",
            self.checks.len(),
            failed.len(),
            log.display()
        );
        assert!(failed.is_empty(), "failed checks: {failed:?}");
    }
}

fn has(lines: &[String], needle: &str) -> bool {
    lines.iter().any(|l| l.contains(needle))
}

// ---------------------------------------------------------------------------------------------------------------
// The mod-ccontrol stage
// ---------------------------------------------------------------------------------------------------------------

/// The scopes mod.ccontrol asks for (its manifest); the network's grant must give the member all.
const CCONTROL_SCOPES: [&str; 12] = [
    "pseudo",
    "server.notice",
    "channel.mode",
    "channel.opmode",
    "channel.clearmode",
    "channel.kick",
    "channel.topic",
    "channel.invite",
    "gline",
    "jupe",
    "broadcast",
    "query.answer",
];
/// The user modes mod.ccontrol's pseudo-user asks for (tests/milestone/modules/ccontrol.toml); the grant must allow
/// each.
const CCONTROL_UMODES: &str = "iodkw";
/// The nick of mod.ccontrol's pseudo-user and the channels it logs to (tests/milestone/modules/ccontrol.toml).
const CC_NICK: &str = "UWorld";
const CC_MSGCHAN: &str = "#rw-cc-opers";
const CC_LIMITSCHAN: &str = "#rw-cc-limits";
/// The mask the stage G-lines. It matches no one.
const CC_GLINE_MASK: &str = "*@milestone.invalid";

/// The database URL for mod.ccontrol, or why the stage is left out: `RUSTWORLD_MILESTONE_PG` unset, or a grant that
/// lacks scopes or user modes.
fn ccontrol_setup(mesh: &Mesh) -> (Option<String>, Option<String>) {
    let Some(url) = std::env::var("RUSTWORLD_MILESTONE_PG")
        .ok()
        .filter(|u| !u.is_empty())
    else {
        return (
            None,
            Some(
                "RUSTWORLD_MILESTONE_PG (a PostgreSQL URL for mod.ccontrol) is not set".to_owned(),
            ),
        );
    };
    let granted = mesh.granted_scopes();
    let missing: Vec<&str> = CCONTROL_SCOPES
        .into_iter()
        .filter(|s| !granted.iter().any(|g| g == s))
        .collect();
    let umodes = mesh.granted_umodes();
    let missing_umodes: String = CCONTROL_UMODES
        .chars()
        .filter(|m| !umodes.contains(*m))
        .collect();
    if missing.is_empty() && missing_umodes.is_empty() {
        (Some(url), None)
    } else if missing.is_empty() {
        (
            None,
            Some(format!(
                "the grant of {} does not allow the user modes {missing_umodes:?} that {CC_NICK} asks for; the grant's \
                 `umodes` must include {CCONTROL_UMODES:?} (see docs/testing.md, \"Testing against a real ircu3 mesh\")",
                mesh.name(),
            )),
        )
    } else {
        (
            None,
            Some(format!(
                "the grant of {} lacks the scopes {missing:?}; start irc-up with IRCU3_SERVICE_SCOPES={} (see \
                 docs/testing.md, \"Testing against a real ircu3 mesh\")",
                mesh.name(),
                CCONTROL_SCOPES.join(",")
            )),
        )
    }
}

/// Registers a new client with SASL and returns every line it got until 001, the connection closing or 20 s; after
/// 001 it stays connected for `hold` more and adds what arrives meanwhile.
async fn register_lines(
    addr: &str,
    nick: &str,
    account: &str,
    password: &str,
    hold: Duration,
) -> Vec<String> {
    let stream = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let (r, w) = stream.into_split();
    let mut irc = Irc {
        nick: nick.to_owned(),
        reader: BufReader::new(r),
        writer: w,
    };
    irc.send("CAP REQ :sasl").await;
    irc.send(&format!("NICK {nick}")).await;
    irc.send(&format!("USER {nick} 0 * :rustworld milestone"))
        .await;
    let blob = b64(format!("{account}\0{account}\0{password}").as_bytes());
    let mut seen = Vec::new();
    while let Some(l) = irc.line(Duration::from_secs(20)).await {
        let done = numeric(&l) == Some("001");
        if l.contains("CAP") && l.contains("ACK") {
            irc.send("AUTHENTICATE PLAIN").await;
        } else if l.starts_with("AUTHENTICATE +") {
            irc.send(&format!("AUTHENTICATE {blob}")).await;
        } else if numeric(&l) == Some("903") {
            irc.send("CAP END").await;
        }
        seen.push(l);
        if done {
            seen.extend(irc.collect(hold, |_| false).await);
            break;
        }
    }
    seen
}

/// The address in a ccontrol WHOIS reply: `nick is user@host [address]`.
fn whois_address(lines: &[String], nick: &str) -> Option<String> {
    let l = lines.iter().find(|l| l.contains(&format!("{nick} is ")))?;
    let (_, rest) = l.rsplit_once('[')?;
    Some(rest.split_once(']')?.0.to_owned())
}

/// Every line of a WHOIS of `nick` asked by `irc`, up to 318.
async fn whois_lines(irc: &mut Irc, nick: &str) -> Vec<String> {
    irc.send(&format!("WHOIS {nick}")).await;
    irc.collect(Duration::from_secs(10), |l| numeric(l) == Some("318"))
        .await
        .into_iter()
        .filter(|l| numeric(l).is_some())
        .collect()
}

/// auto_op (remote oper): alice, a CODER and an IRC operator by `OPER`, switches her `auto_op` on; a second client
/// logged in as alice becomes an IRC operator of the CODER class (`admin`); switching it off deopers that client and
/// leaves alice's own status alone. `carol` watches the msgchan.
async fn auto_op_checks(
    report: &mut Report,
    mesh: &Mesh,
    alice: &mut Irc,
    carol: &mut Irc,
    run: u32,
) {
    let t = Duration::from_secs(10);
    let cc = CC_NICK;
    let src = format!(":{cc}!");
    let na = alice.nick.clone();
    carol.drain(Duration::from_millis(300)).await;
    let reply = alice
        .ask(
            cc,
            "MODUSER alice -autoop on",
            &src,
            "AutoOp has been turned",
            t,
        )
        .await;
    report.note("ccontrol: setup: MODUSER alice -autoop on", reply);

    let nick = format!("rwo{run}");
    let mut second = Irc::connect(&mesh.client("leaf2"), &nick, "alice", "alice-secret").await;
    let got = second
        .collect(Duration::from_secs(15), |l| numeric(l) == Some("381"))
        .await;
    let opered = got.iter().any(|l| numeric(l) == Some("381"));
    let whois = whois_lines(alice, &nick).await;
    // The class shows in the msgchan's REMOTE OPER line (UWorld's WHOIS, in GNUWorld's text, names none).
    let logged: Vec<String> = carol
        .collect(Duration::from_secs(5), |l| l.contains("REMOTE OPER"))
        .await
        .into_iter()
        .filter(|l| l.starts_with(&src) && l.contains("REMOTE OPER"))
        .collect();
    report.check(
        "ccontrol: auto_op makes a client of alice's account an IRC operator of the CODER class on login (381, WHOIS \
         313, REMOTE OPER (+o admin))",
        opered
            && whois.iter().any(|l| numeric(l) == Some("313"))
            && logged
                .iter()
                .any(|l| l.contains(&format!("(alice) - {nick}!")) && l.contains("REMOTE OPER (+o admin)")),
        got.into_iter()
            .map(|l| format!("{nick} got: {l}"))
            .chain(whois)
            .chain(logged.into_iter().map(|l| format!("carol saw: {l}"))),
    );

    let reply = alice
        .ask(
            cc,
            "MODUSER alice -autoop off",
            &src,
            "AutoOp has been turned",
            t,
        )
        .await;
    let mode = second
        .expect(Duration::from_secs(15), |l| {
            l.contains(&format!(" MODE {nick} ")) && l.contains("-o")
        })
        .await;
    let whois = whois_lines(alice, &nick).await;
    let own = whois_lines(alice, &na).await;
    let logged: Vec<String> = carol
        .collect(Duration::from_secs(5), |l| l.contains("REMOTE DEOPER"))
        .await
        .into_iter()
        .filter(|l| l.starts_with(&src) && l.contains("REMOTE DEOPER"))
        .collect();
    report.check(
        "ccontrol: auto_op off deopers the client it opered (MODE -o, no WHOIS 313) and leaves alice's OPER alone",
        mode.is_some()
            && !whois.iter().any(|l| numeric(l) == Some("313"))
            && own.iter().any(|l| numeric(l) == Some("313"))
            && logged.iter().any(|l| l.contains("REMOTE DEOPER (-o): auto_op off")),
        reply
            .into_iter()
            .chain(mode.map(|l| format!("{nick} got: {l}")))
            .chain(whois)
            .chain(own)
            .chain(logged.into_iter().map(|l| format!("carol saw: {l}"))),
    );
    second.send("QUIT :done").await;
    second.drain(Duration::from_millis(500)).await;
    alice.drain(Duration::from_millis(300)).await;
}

/// The mod-ccontrol checks. `alice` (account `alice`, made CODER by `bootstrap_coder`) becomes an IRC operator in
/// the course of it; `bob` has an account that is not a ccontrol oper; `carol` watches the log channels.
async fn ccontrol_stage(
    report: &mut Report,
    mesh: &Mesh,
    alice: &mut Irc,
    bob: &mut Irc,
    carol: &mut Irc,
    nicks: &[String; 3],
    run: u32,
) {
    let [na, nb, nc] = nicks;
    let t = Duration::from_secs(10);
    let cc = CC_NICK;
    let src = format!(":{cc}!");
    let server = format!(":{}", mesh.name());
    let chan = format!("#rwcc{run}");
    // As for s3test: from the member's name, or from the network's hidden server name.
    let server_source = |l: &str| {
        let s = l.split(' ').next().unwrap_or("");
        s == server || (s.starts_with(":*.") && !s.contains('!'))
    };

    // Pseudo-user presence. An earlier run's UWorld may need a moment to leave the network.
    let mut whois = None;
    for _ in 0..30 {
        whois = alice.whois(cc).await;
        if whois.as_deref().is_some_and(|l| numeric(l) == Some("311")) {
            break;
        }
        sleep(Duration::from_secs(2)).await;
    }
    report.check(
        "ccontrol: the pseudo-user UWorld is visible (WHOIS 311)",
        whois.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        whois,
    );

    // The log channels, watched by carol (an IRC operator since the server-sourced actions).
    // ccontrol ops her there as GNUWorld's bot does: from the pseudo-user, on the grant's authority (pseudo_act).
    for c in [CC_MSGCHAN, CC_LIMITSCHAN] {
        carol.send(&format!("JOIN {c}")).await;
        let op = format!(" MODE {c} +o {nc}");
        let lines = carol.collect(t, |l| l.contains(&op)).await;
        let opped = lines.iter().find(|l| l.contains(&op)).cloned();
        report.check(
            &format!(
                "ccontrol: an IRC operator joining {c} is opped by the pseudo-user (pseudo_act)"
            ),
            lines.iter().any(|l| numeric(l) == Some("366"))
                && opped.as_deref().is_some_and(|l| l.starts_with(&src)),
            opped,
        );
    }
    carol.drain(Duration::from_millis(500)).await;
    alice.send(&format!("JOIN {chan}")).await;
    alice.expect(t, |l| numeric(l) == Some("366")).await;
    bob.send(&format!("JOIN {chan}")).await;
    bob.expect(t, |l| numeric(l) == Some("366")).await;
    alice.drain(Duration::from_millis(500)).await;
    bob.drain(Duration::from_millis(500)).await;

    // An account that is a ccontrol oper but not an IRC operator is told so (HELP itself needs no IRC operator, so
    // the oper's own need-op flag answers).
    let lines = alice.ask(cc, "HELP", &src, "", t).await;
    report.check(
        "ccontrol: an oper account without IRC operator status is refused",
        has(&lines, "You must be oper'd to use this command"),
        lines,
    );
    // An account that is no ccontrol oper gets nothing at all.
    bob.send(&format!("PRIVMSG {cc} :HELP")).await;
    let lines = bob.collect(Duration::from_secs(5), |_| false).await;
    let from_cc: Vec<String> = lines
        .iter()
        .filter(|l| l.starts_with(&src))
        .cloned()
        .collect();
    report.check(
        "ccontrol: a non-oper gets no reply",
        from_cc.is_empty(),
        if from_cc.is_empty() {
            vec!["(nothing from UWorld within 5 s)".to_owned()]
        } else {
            from_cc
        },
    );

    // alice becomes an IRC operator, as carol did.
    alice.send("OPER admin admin-secret").await;
    let oper = alice
        .expect(t, |l| matches!(numeric(l), Some("381" | "491" | "464")))
        .await;
    report.note("ccontrol: setup: alice OPER", oper);
    alice.drain(Duration::from_millis(500)).await;

    let mut lines = Vec::new();
    for _ in 0..6 {
        lines = alice
            .ask(
                cc,
                "HELP",
                &src,
                "End of command list",
                Duration::from_secs(5),
            )
            .await;
        if has(&lines, "End of command list") {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    report.check(
        "ccontrol: an oper (account and IRC operator) gets HELP",
        has(&lines, "Help Menu for") && has(&lines, "GLINE") && has(&lines, "End of command list"),
        lines,
    );

    if mesh.granted_scopes().iter().any(|s| s == "user.opmode") {
        auto_op_checks(report, mesh, alice, carol, run).await;
    } else {
        report.note(
            "ccontrol: the grant lacks user.opmode; the auto_op checks are left out",
            mesh.granted_scopes(),
        );
    }

    // GLINE / REMGLINE, seen on the network.
    let gline = format!("GLINE {CC_GLINE_MASK} 5m milestone test");
    let reply = alice
        .ask(cc, &gline, &src, "", Duration::from_secs(15))
        .await;
    let mut seen = Vec::new();
    for _ in 0..8 {
        alice.send("STATS g").await;
        let stats = alice
            .collect(Duration::from_secs(5), |l| numeric(l) == Some("219"))
            .await;
        let list = alice
            .ask(cc, "LIST glines", &src, "End Of Gline List", t)
            .await;
        seen = stats
            .into_iter()
            .filter(|l| l.contains("milestone.invalid"))
            .map(|l| format!("STATS g: {l}"))
            .chain(
                list.into_iter()
                    .filter(|l| l.contains("milestone.invalid"))
                    .map(|l| format!("LIST glines: {l}")),
            )
            .collect();
        if !seen.is_empty() {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    report.check(
        "ccontrol: GLINE is set and visible on the network (STATS g, LIST glines)",
        has(&reply, &format!("G-line on {CC_GLINE_MASK} set for")) && !seen.is_empty(),
        reply.into_iter().chain(seen),
    );

    let reply = alice
        .ask(
            cc,
            &format!("REMGLINE {CC_GLINE_MASK}"),
            &src,
            "",
            Duration::from_secs(15),
        )
        .await;
    let mut still = Vec::new();
    for _ in 0..8 {
        let list = alice
            .ask(cc, "LIST glines", &src, "End Of Gline List", t)
            .await;
        still = list
            .into_iter()
            .filter(|l| l.contains("milestone.invalid"))
            .collect();
        if still.is_empty() {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    alice.send("STATS g").await;
    let stats = alice
        .collect(Duration::from_secs(5), |l| numeric(l) == Some("219"))
        .await;
    report.note(
        "ccontrol: STATS g after REMGLINE (a deactivated G-line may still be listed, marked inactive)",
        stats.into_iter().filter(|l| l.contains("milestone.invalid")),
    );
    report.check(
        "ccontrol: REMGLINE removes (deactivates) the G-line",
        has(&reply, "Removal of gline succeeded") && still.is_empty(),
        reply.into_iter().chain(still),
    );

    // MODE by the server, seen by a channel member.
    bob.drain(Duration::from_millis(300)).await;
    let change = format!("MODE {chan} +m");
    let reply = alice.ask(cc, &format!("MODE {chan} +m"), &src, "", t).await;
    let seen = bob
        .expect(t, |l| {
            server_source(l) && l.split_once(' ').is_some_and(|(_, r)| r == change)
        })
        .await;
    report.check(
        "ccontrol: MODE +m is set by the server and a channel member sees it",
        has(&reply, "Set mode +m on") && seen.is_some(),
        reply
            .into_iter()
            .chain(seen.map(|l| format!("{nb} saw: {l}"))),
    );
    alice.ask(cc, &format!("MODE {chan} -m"), &src, "", t).await;

    // KICK of a normal user works; KICK of a +k service is refused by ccontrol.
    bob.drain(Duration::from_millis(300)).await;
    let reply = alice
        .ask(cc, &format!("KICK {chan} {nb} milestone kick"), &src, "", t)
        .await;
    let seen = bob
        .expect(t, |l| {
            server_source(l) && l.contains(&format!(" KICK {chan} {nb}"))
        })
        .await;
    report.check(
        "ccontrol: KICK of a normal user works",
        has(&reply, "Kicking") && seen.is_some(),
        reply
            .into_iter()
            .chain(seen.map(|l| format!("{nb} saw: {l}"))),
    );
    let reply = alice
        .ask(cc, &format!("KICK {CC_MSGCHAN} {cc} no"), &src, "", t)
        .await;
    let after = alice.whois(cc).await;
    report.check(
        "ccontrol: KICK of a +k service is refused",
        has(&reply, "Are you trying to get me in trouble with")
            && after.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        reply.into_iter().chain(after),
    );

    // INVITE comes from the pseudo-user (IRC has no server INVITE): bob, kicked above, is invited back.
    bob.drain(Duration::from_millis(300)).await;
    let reply = alice
        .ask(cc, &format!("INVITE {chan} {nb}"), &src, "", t)
        .await;
    let seen = bob
        .expect(t, |l| l.contains(&format!(" INVITE {nb} ")))
        .await;
    report.check(
        "ccontrol: INVITE comes from the pseudo-user (pseudo_act) and reaches the invitee",
        has(&reply, "Invited") && seen.as_deref().is_some_and(|l| l.starts_with(&src)),
        reply
            .into_iter()
            .chain(seen.map(|l| format!("{nb} saw: {l}"))),
    );

    // ANNOUNCE: a notice to everyone from the temporary user A, or from UWorld when A is not granted.
    bob.drain(Duration::from_millis(300)).await;
    let text = format!("milestone announce {run}");
    let reply = alice
        .ask(
            cc,
            &format!("ANNOUNCE {text}"),
            &src,
            "",
            Duration::from_secs(4),
        )
        .await;
    let got = bob
        .expect(Duration::from_secs(15), |l| {
            l.contains(" NOTICE ") && l.contains(&text)
        })
        .await;
    let from_a = got.as_deref().is_some_and(|l| l.starts_with(":A!"));
    let fallback = got.as_deref().is_some_and(|l| l.starts_with(&src))
        && has(&reply, "is not available for ANNOUNCE");
    if fallback {
        report.note(
            "ccontrol: ANNOUNCE came from UWorld; the grant does not allow the nick A (or it is in use)",
            reply.clone(),
        );
    }
    report.check(
        "ccontrol: ANNOUNCE arrives as a notice from A (or from UWorld with the fallback reply)",
        from_a || fallback,
        reply
            .into_iter()
            .chain(got.map(|l| format!("{nb} saw: {l}"))),
    );

    // Connection limits: the harness's clients all come from one address. A group of 1 connection holding that
    // address refuses the next registration (the existing connections are not touched). The group is `nogline`: it
    // still refuses at registration, and should the network not route registration checks to the member, the client
    // that gets in over the limit is reported instead of G-lining the harness's own address (which would disconnect
    // every client of the test, and keep later runs out for the G-line's lifetime).
    let member = mesh.name();
    let checks = alice
        .ask(
            &format!("debug@{member}"),
            "NETCONFIG checks",
            &server,
            "End of NETCONFIG",
            t,
        )
        .await;
    let named = format!("server={member}");
    let routed = checks.iter().any(|l| l.split(' ').any(|w| w == named));
    if !routed {
        report.note(
            &format!(
                "ccontrol: the network routes no registration checks to {member}; the over-limit client is expected \
                 to connect and be reported, not refused"
            ),
            checks.clone(),
        );
    }
    let whois_lines = alice
        .ask(cc, &format!("WHOIS {na}"), &src, "Realname:", t)
        .await;
    let ip = whois_address(&whois_lines, na);
    let mut evidence = checks;
    evidence.extend(whois_lines);
    let mut limited = false;
    // The msgchan lines read here, kept for the msgchan check below.
    let mut msgchan_seen = Vec::new();
    if let Some(ip) = &ip {
        let bits = if ip.contains(':') { 128 } else { 32 };
        alice
            .ask(cc, "LIMITS delisp test", &src, "", Duration::from_secs(3))
            .await;
        evidence.extend(alice.ask(cc, "LIMITS addisp test 1 32", &src, "", t).await);
        evidence.extend(alice.ask(cc, "LIMITS nogline test on", &src, "", t).await);
        evidence.extend(
            alice
                .ask(
                    cc,
                    &format!("LIMITS addnetblock test {ip}/{bits}"),
                    &src,
                    "Successfully added",
                    Duration::from_secs(5),
                )
                .await,
        );
        sleep(Duration::from_secs(1)).await;
        let nick = format!("rwd{run}");
        let hold = if routed {
            Duration::ZERO
        } else {
            Duration::from_secs(3)
        };
        let got = register_lines(&mesh.client("leaf1"), &nick, "bob", "bob-secret", hold).await;
        let welcomed = got.iter().any(|l| numeric(l) == Some("001"));
        limited = if routed {
            has(&got, "Connection limit exceeded") && !welcomed
        } else {
            msgchan_seen = carol
                .collect(Duration::from_secs(5), |l| l.contains("will _NOT_ GLINE"))
                .await
                .into_iter()
                .filter(|l| l.starts_with(&src) && l.contains(&format!(" {CC_MSGCHAN} :")))
                .collect();
            let reported = msgchan_seen
                .iter()
                .find(|l| l.contains("Excessive connections") && l.contains("will _NOT_ GLINE"));
            evidence.extend(reported.map(|l| format!("carol saw: {l}")));
            welcomed && reported.is_some() && !has(&got, "G-lined")
        };
        evidence.extend(got);
        evidence.extend(
            alice
                .ask(cc, "LIMITS delisp test", &src, "", Duration::from_secs(5))
                .await,
        );
    }
    let name = if routed {
        "ccontrol: the second client from a limited address is refused at registration (Connection limit exceeded)"
    } else {
        "ccontrol: without registration checks, the client over a nogline limit connects and is reported, not G-lined"
    };
    report.check(name, limited, evidence);

    // LASTCOM lists the commands run so far (the audit record is written asynchronously).
    let mut lines = Vec::new();
    for _ in 0..6 {
        lines = alice
            .ask(cc, "LASTCOM 50", &src, "End of debug log", t)
            .await;
        if has(&lines, "End of debug log") && has(&lines, "REMGLINE") {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    report.check(
        "ccontrol: LASTCOM lists the commands",
        [
            "GLINE",
            "REMGLINE",
            "KICK",
            "ANNOUNCE",
            "LIMITS",
            "End of debug log",
        ]
        .iter()
        .all(|w| has(&lines, w)),
        lines,
    );

    // The msgchan: the command log in GNUWorld's per-command lines (`GLINE <mask> <duration> <reason>`, which name no
    // oper), posted by UWorld through the irc log sink.
    let logged = msgchan_seen
        .into_iter()
        .chain(carol.collect(Duration::from_secs(10), |_| false).await)
        .filter(|l| l.starts_with(&src) && l.contains(&format!(" {CC_MSGCHAN} :")))
        .collect::<Vec<_>>();
    report.check(
        "ccontrol: the msgchan receives log lines",
        has(&logged, &format!(": GLINE {CC_GLINE_MASK} "))
            && has(&logged, &format!(": REMGLINE {CC_GLINE_MASK}")),
        logged,
    );
}

// ---------------------------------------------------------------------------------------------------------------
// The hot-upgrade stage
// ---------------------------------------------------------------------------------------------------------------

/// The mask the hot-upgrade stage G-lines before the upgrades and checks after. It matches no one.
const UPGRADE_GLINE_MASK: &str = "*@milestone-upgrade.invalid";
/// The limit group the hot-upgrade stage adds before the upgrades and checks after.
const UPGRADE_LIMIT_GROUP: &str = "rwup";

/// One `ctl upgrade`, checked: it succeeds, the pid changes (the process before it exits) and the daemon is linked and
/// ready again with every module running. Returns the new pid.
async fn one_upgrade(
    report: &mut Report,
    daemon: &mut Daemon,
    which: &str,
    modules: usize,
) -> Option<u32> {
    let before = daemon.pid();
    let (ok, out, err) = daemon.ctl(&["upgrade"]).await;
    report.check(
        &format!("upgrade: {which}: ctl upgrade succeeds"),
        ok && out.contains("succeeded"),
        [out.trim().to_owned(), err.trim().to_owned()],
    );
    let after = daemon.pid_after(before, Duration::from_secs(30)).await;
    let mut evidence = vec![format!("pid before {before:?}, after {after:?}")];
    if let Some(old) = before {
        let end = Instant::now() + Duration::from_secs(15);
        // The first process is this test's child: reaped here, or it would linger as a zombie.
        while Instant::now() < end {
            let first_exited = matches!(daemon.child.try_wait(), Ok(Some(_)));
            if !alive(old) {
                break;
            }
            evidence.push(format!("first process exited: {first_exited}"));
            sleep(Duration::from_millis(100)).await;
        }
        evidence.dedup();
        evidence.push(format!("pid {old} still running: {}", alive(old)));
    }
    report.check(
        &format!("upgrade: {which}: the daemon's pid changes and the old process is gone"),
        after.is_some() && before.is_some_and(|b| !alive(b)),
        evidence,
    );
    let s = daemon.upgrade_status().await;
    report.note(
        &format!("upgrade: {which}: GET /api/core/upgrade/status"),
        s.iter().map(|s| {
            format!(
                "state {} pid {} from_pid {} freeze_ms {} build {}",
                s["state"], s["pid"], s["from_pid"], s["freeze_ms"], s["build"]
            )
        }),
    );
    let status = daemon.wait_ready(Duration::from_secs(60)).await;
    let mods: Vec<Value> = status
        .as_ref()
        .and_then(|s| s["modules"].as_array().cloned())
        .unwrap_or_default();
    report.check(
        &format!("upgrade: {which}: ctl status linked and ready, every module running"),
        status.is_some() && mods.len() == modules && mods.iter().all(|m| m["state"] == "running"),
        mods.iter()
            .map(|m| format!("{} {}", m["instance"], m["state"])),
    );
    // The metrics listener was handed over: the new process answers the scrape and counts its own upgrade.
    let scrape = match reqwest::get(&daemon.metrics).await {
        Ok(r) if r.status().is_success() => r.text().await.unwrap_or_default(),
        Ok(r) => format!("status {}", r.status()),
        Err(e) => format!("error {e}"),
    };
    let wanted = [
        r#"rustworld_upgrades_total{result="succeeded"} 1"#,
        "rustworld_mesh_linked 1",
    ];
    report.check(
        &format!("upgrade: {which}: GET /metrics on the handed-over listener"),
        wanted.iter().all(|w| scrape.contains(w)),
        scrape
            .lines()
            .filter(|l| {
                l.starts_with("rustworld_upgrade") || l.starts_with("rustworld_mesh_linked")
            })
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    );
    after
}

/// The hot-upgrade checks (see the module docs). `carol` shares a channel with `rwdebug` (and the msgchan with
/// `UWorld`), so she would see their QUITs. `bob` is read wherever alice and carol are, so that he answers the
/// server's PINGs through the upgrades; what he saw is returned (the mod-cloner checks after the upgrade look in it for
/// clone QUITs).
async fn upgrade_stage(
    report: &mut Report,
    daemon: &mut Daemon,
    clients: (&mut Irc, &mut Irc, &mut Irc),
    cc_on: bool,
    modules: usize,
) -> Vec<String> {
    let (alice, bob, carol) = clients;
    let t = Duration::from_secs(10);
    let pseudo_src = format!(":{PSEUDO_NICK}!");
    let cc_src = format!(":{CC_NICK}!");
    carol.drain(Duration::from_millis(500)).await;
    alice.drain(Duration::from_millis(500)).await;
    let mut bob_saw = bob.collect(Duration::from_millis(500), |_| false).await;

    // mod-ccontrol state to find again afterwards.
    if cc_on {
        let set = alice
            .ask(
                CC_NICK,
                &format!("GLINE {UPGRADE_GLINE_MASK} 30m milestone upgrade"),
                &cc_src,
                "",
                Duration::from_secs(15),
            )
            .await;
        let added = alice
            .ask(
                CC_NICK,
                &format!("LIMITS addisp {UPGRADE_LIMIT_GROUP} 3 32"),
                &cc_src,
                "",
                t,
            )
            .await;
        report.note(
            "upgrade: setup: a G-line and a limit group before the upgrade",
            set.into_iter().chain(added),
        );
    }

    let mut pids = Vec::new();
    for which in ["first", "second"] {
        pids.push(one_upgrade(report, daemon, which, modules).await);
        bob_saw.extend(bob.collect(Duration::from_millis(500), |_| false).await);

        // The pseudo-user answers through the new process (once its member has relinked).
        let mut lines = Vec::new();
        for _ in 0..10 {
            lines = alice
                .ask(
                    PSEUDO_NICK,
                    "SERVERS",
                    &pseudo_src,
                    "Total:",
                    Duration::from_secs(5),
                )
                .await;
            if has(&lines, "Total:") {
                break;
            }
            sleep(Duration::from_secs(1)).await;
        }
        report.check(
            &format!("upgrade: {which}: rwdebug answers"),
            has(&lines, "Total:"),
            lines,
        );
        if cc_on {
            let mut lines = Vec::new();
            for _ in 0..6 {
                lines = alice
                    .ask(
                        CC_NICK,
                        "HELP",
                        &cc_src,
                        "End of command list",
                        Duration::from_secs(5),
                    )
                    .await;
                if has(&lines, "End of command list") {
                    break;
                }
                sleep(Duration::from_secs(1)).await;
            }
            report.check(
                &format!("upgrade: {which}: UWorld answers its oper (HELP)"),
                has(&lines, "End of command list"),
                lines,
            );
        }
    }
    report.note(
        "upgrade: pids",
        vec![format!(
            "after the first {:?}, after the second {:?}",
            pids[0], pids[1]
        )],
    );

    // Nobody saw the pseudo-users leave.
    let seen = carol.collect(Duration::from_secs(3), |_| false).await;
    bob_saw.extend(bob.collect(Duration::from_millis(500), |_| false).await);
    let quits: Vec<String> = seen
        .iter()
        .filter(|l| (l.starts_with(&pseudo_src) || l.starts_with(&cc_src)) && l.contains(" QUIT"))
        .cloned()
        .collect();
    let whois = carol.whois(PSEUDO_NICK).await;
    report.check(
        "upgrade: a channel member saw no QUIT from the pseudo-users, and rwdebug is still there",
        quits.is_empty() && whois.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        quits.into_iter().chain(whois),
    );

    if cc_on {
        let glines = alice
            .ask(CC_NICK, "LIST glines", &cc_src, "End Of Gline List", t)
            .await;
        // `LIST limits` shows only groups with netblocks; `LIMITS info` finds the group by name.
        let limits = alice
            .ask(
                CC_NICK,
                &format!("LIMITS info {UPGRADE_LIMIT_GROUP}"),
                &cc_src,
                "End of isp info",
                t,
            )
            .await;
        report.check(
            "upgrade: mod-ccontrol's state is intact (the G-line and the limit group are listed)",
            has(&glines, "milestone-upgrade.invalid")
                && has(&limits, &format!("ISP info for: {UPGRADE_LIMIT_GROUP}")),
            glines.into_iter().chain(limits),
        );
        let removed = alice
            .ask(
                CC_NICK,
                &format!("REMGLINE {UPGRADE_GLINE_MASK}"),
                &cc_src,
                "",
                Duration::from_secs(15),
            )
            .await;
        let deleted = alice
            .ask(
                CC_NICK,
                &format!("LIMITS delisp {UPGRADE_LIMIT_GROUP}"),
                &cc_src,
                "",
                t,
            )
            .await;
        report.note("upgrade: cleanup", removed.into_iter().chain(deleted));
    }
    bob_saw
}

// ---------------------------------------------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs a running ircu3 mesh from ircu3's `just irc-up`; run with `just milestone`"]
async fn milestone_against_a_real_ircu3_mesh() {
    if std::env::var("RUSTWORLD_MILESTONE").as_deref() != Ok("1") {
        eprintln!("milestone: skipped, set RUSTWORLD_MILESTONE=1 to run it");
        return;
    }
    let mesh = Mesh::load();
    let member = mesh.name().to_owned();
    let debug = format!("debug@{member}");
    let s3test = format!("s3test@{member}");
    let server = format!(":{member}");
    let mut report = Report::default();

    // Nicks unique per run, within NICKLEN 12.
    let run = std::process::id() % 10000;
    let (na, nb, nc) = (
        format!("rwa{run}"),
        format!("rwb{run}"),
        format!("rwc{run}"),
    );
    let chan = format!("#rwm{run}");
    let mut alice = Irc::connect(&mesh.client("leaf1"), &na, "alice", "alice-secret").await;
    let mut bob = Irc::connect(&mesh.client("leaf2"), &nb, "bob", "bob-secret").await;
    let mut carol = Irc::connect(&mesh.client("leaf2"), &nc, "carol", "carol-secret").await;
    // A pseudo-user of an earlier run can still be on the network for a few seconds after that daemon stopped; its
    // nick would make this run's pseudo-user collide (and come up as `rwdebug_`). Wait for it to leave first.
    let mut stale = Vec::new();
    for _ in 0..30 {
        match bob.whois(PSEUDO_NICK).await {
            Some(l) if numeric(&l) == Some("311") => {
                stale = vec![format!("still there: {l}")];
                sleep(Duration::from_secs(2)).await;
            }
            _ => break,
        }
    }
    if !stale.is_empty() {
        report.note(
            "start: a pseudo-user from an earlier run was present",
            stale,
        );
    }

    let (ccontrol_pg, why_not) = ccontrol_setup(&mesh);
    let cc_on = ccontrol_pg.is_some();
    if let Some(why) = &why_not {
        eprintln!("milestone: the mod-ccontrol stage is skipped: {why}");
    }
    let cloner_why = cloner_setup(&mesh, cc_on);
    let cloner_on = cloner_why.is_none();
    if let Some(why) = &cloner_why {
        eprintln!("milestone: the mod-cloner stage is skipped: {why}");
    }
    // mod.dronescan's pseudo-users come on top of rwdebug's, mod.ccontrol's (UWorld, A) and mod.cloner's (25).
    let ds_others = 1 + if cc_on { 2 } else { 0 } + if cloner_on { 25 } else { 0 };
    let dronescan_pg = match dronescan_setup(&mesh, ds_others) {
        Ok(url) => Some(url),
        Err(why) => {
            eprintln!("milestone: the mod-dronescan stage is skipped: {why}");
            None
        }
    };
    let ds_on = dronescan_pg.is_some();
    if let Some(url) = &dronescan_pg {
        dronescan_reset(url).await;
    }
    let mut daemon = Daemon::start(
        &mesh,
        ccontrol_pg.as_deref(),
        cloner_on,
        dronescan_pg.as_deref(),
    );
    let status = daemon.wait_ready(Duration::from_secs(60)).await;
    report.check(
        "start: ctl status linked and ready",
        status.is_some(),
        status.iter().map(|s| {
            format!(
                "member {} linked {} ready {}",
                s["member"], s["linked"], s["ready"]
            )
        }),
    );
    if status.is_none() {
        report.finish(&daemon.log);
    }

    let t = Duration::from_secs(10);

    // ---- Stealth commands --------------------------------------------------------------------------------
    alice.send(&format!("JOIN {chan}")).await;
    alice.expect(t, |l| numeric(l) == Some("366")).await;
    carol.send(&format!("JOIN {chan}")).await;
    carol.expect(t, |l| numeric(l) == Some("366")).await;
    alice.drain(Duration::from_millis(500)).await;

    // mod.debug reads the core's live state, which may lag a new connection or join by a moment (the adapter batches
    // updates): retry until it shows.
    let mut lines = Vec::new();
    for _ in 0..10 {
        lines = alice
            .ask(
                &debug,
                &format!("USERINFO {nb}"),
                &server,
                "End of USERINFO",
                Duration::from_secs(3),
            )
            .await;
        if has(&lines, "End of USERINFO") {
            break;
        }
    }
    report.check(
        "stealth: USERINFO by stealth, server NOTICEs with Hydra line",
        has(&lines, &format!("USERINFO {nb}!"))
            && has(&lines, "Hydra:")
            && has(&lines, "End of USERINFO"),
        lines,
    );

    // Retry until both members show.
    let mut lines = Vec::new();
    for _ in 0..10 {
        lines = alice
            .ask(
                &debug,
                &format!("CHANINFO {chan}"),
                &server,
                "End of CHANINFO",
                t,
            )
            .await;
        if has(&lines, &na) && has(&lines, &nc) {
            break;
        }
        sleep(Duration::from_secs(1)).await;
    }
    report.check(
        "stealth: CHANINFO for a joined channel",
        has(&lines, "End of CHANINFO") && has(&lines, &format!("@ {na}!")) && has(&lines, &nc),
        lines,
    );

    let lines = alice.ask(&debug, "SERVERS", &server, "Total:", t).await;
    report.check(
        "stealth: SERVERS",
        has(&lines, "hub1 id 1 role hub")
            && has(&lines, &format!("{member} id"))
            && has(&lines, "Total:"),
        lines,
    );

    let lines = alice
        .ask(&debug, "SERVERINFO hub*", &server, "hub3 id", t)
        .await;
    report.check(
        "stealth: SERVERINFO hub*",
        has(&lines, "hub1 id 1 role hub votes 1 address") && has(&lines, "hub3 id 3"),
        lines,
    );

    let lines = alice
        .ask(&debug, "NETCONFIG", &server, "End of NETCONFIG", t)
        .await;
    report.check(
        "stealth: NETCONFIG summary",
        has(&lines, "Rules: active") && has(&lines, "End of NETCONFIG"),
        lines,
    );

    let lines = alice
        .ask(&debug, "NETCONFIG scopes", &server, "End of NETCONFIG", t)
        .await;
    report.check(
        "stealth: NETCONFIG scopes",
        has(&lines, &format!("{member} scopes"))
            && has(&lines, "pseudo")
            && has(&lines, "End of NETCONFIG"),
        lines,
    );

    // bob is logged in, but not to a permitted account: no reply at all (and no 401, the name exists).
    bob.drain(Duration::from_millis(300)).await;
    bob.send(&format!("PRIVMSG {debug} :USERINFO {na}")).await;
    let lines = bob.collect(Duration::from_secs(5), |_| false).await;
    report.check(
        "stealth: non-permitted account gets no reply",
        !lines
            .iter()
            .any(|l| l.starts_with(&server) || numeric(l).is_some()),
        if lines.is_empty() {
            vec!["(nothing within 5 s)".to_owned()]
        } else {
            lines
        },
    );

    let lines = alice
        .ask(
            &format!("nosuch@{member}"),
            "hi",
            &server,
            "\u{0}",
            Duration::from_secs(5),
        )
        .await;
    report.check(
        "stealth: unknown stealth name gets 401",
        lines
            .iter()
            .any(|l| numeric(l) == Some("401") && l.contains("nosuch@")),
        lines,
    );

    // ---- Pseudo-user presence ---------------------------------------------------------------------------
    let whois = alice.whois(PSEUDO_NICK).await;
    report.check(
        "pseudo-user: WHOIS of the pseudo-user gives 311",
        whois.as_deref().is_some_and(|l| numeric(l) == Some("311")),
        whois.clone(),
    );
    let pseudo_src = format!(":{PSEUDO_NICK}!");
    let lines = alice
        .ask(
            PSEUDO_NICK,
            &format!("USERINFO {na}"),
            &pseudo_src,
            "End of USERINFO",
            t,
        )
        .await;
    report.check(
        "pseudo-user: pseudo-user answers USERINFO by PRIVMSG",
        has(&lines, "Hydra:") && has(&lines, "Account: alice") && has(&lines, "End of USERINFO"),
        lines,
    );

    // ---- Server-sourced actions ---------------------------------------------------------------------------
    // carol becomes an oper with +w, so WALLOPS has someone to reach.
    carol.send("OPER admin admin-secret").await;
    let oper = carol
        .expect(t, |l| matches!(numeric(l), Some("381" | "491" | "464")))
        .await;
    carol.send(&format!("MODE {nc} +w")).await;
    carol.drain(Duration::from_secs(1)).await;
    report.note("server actions: setup: carol OPER", oper);

    // A server-sourced channel mode comes from the member's server name, or from the network's hidden server name
    // (`*.testnet`) where ircu3 hides server names from users, as IRCu's HIS_SERVERNAME does. Both are accepted;
    // the lines show which.
    let server_source = |l: &str| {
        let src = l.split(' ').next().unwrap_or("");
        src == server || (src.starts_with(":*.") && !src.contains('!'))
    };
    for (cmd, change) in [
        (format!("MODE {chan} +m"), format!("MODE {chan} +m")),
        (
            format!("OPMODE {chan} +o {nc}"),
            format!("MODE {chan} +o {nc}"),
        ),
        (format!("CLEARMODE {chan} m"), format!("MODE {chan} -m")),
    ] {
        let word = cmd.split(' ').next().unwrap().to_owned();
        let confirmed = format!("{word} -> ");
        let is_change =
            |l: &str| server_source(l) && l.split_once(' ').is_some_and(|(_, rest)| rest == change);
        alice.send(&format!("PRIVMSG {s3test} :{cmd}")).await;
        // Read alice's lines until she has both the reply and the channel change, in either order.
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(15);
        while !(got.iter().any(|l: &String| l.contains(&confirmed))
            && got.iter().any(|l| is_change(l)))
        {
            match alice
                .line(end.saturating_duration_since(Instant::now()))
                .await
            {
                Some(l) => got.push(l),
                None => break,
            }
        }
        let seen_by_carol = carol.expect(t, is_change).await;
        let ok = has(&got, &format!("{word} -> Confirmed"))
            && got.iter().any(|l| is_change(l))
            && seen_by_carol.is_some();
        let mut lines: Vec<String> = got
            .into_iter()
            .filter(|l| l.contains(&confirmed) || is_change(l))
            .map(|l| format!("{na} (alice) saw: {l}"))
            .collect();
        lines.extend(seen_by_carol.map(|l| format!("{nc} (carol, oper) saw: {l}")));
        report.check(
            &format!(
                "server actions: {word}: confirmed, and channel members see it from the server"
            ),
            ok,
            lines,
        );
    }

    let reply = alice
        .ask(
            &s3test,
            "WALLOPS milestone wallops",
            &server,
            "WALLOPS ->",
            Duration::from_secs(15),
        )
        .await;
    // The milestone stages for mod.ccontrol and mod.cloner start irc-up with a scope list of their own, which may grant
    // broadcast and leave out wallops: each is expected as the grant has it.
    let granted = mesh.granted_scopes();
    let has_scope = |s: &str| granted.iter().any(|g| g == s);
    let (label, want) = if has_scope("wallops") {
        ("server actions: WALLOPS: confirmed", "WALLOPS -> Confirmed")
    } else {
        (
            "server actions: WALLOPS refused (the network's grant lacks wallops)",
            "WALLOPS -> Refused",
        )
    };
    report.check(label, has(&reply, want), reply);
    let w = carol
        .expect(Duration::from_secs(5), |l| {
            l.contains("WALLOPS") && l.contains("milestone wallops")
        })
        .await;
    report.note(
        "server actions: WALLOPS as seen by an oper with +w (depends on the network's wallops settings)",
        vec![w.unwrap_or_else(|| "(not seen within 5 s)".to_owned())],
    );

    let reply = alice
        .ask(&s3test, "BROADCAST hello", &server, "BROADCAST ->", t)
        .await;
    let (label, want) = if has_scope("broadcast") {
        (
            "server actions: BROADCAST: confirmed",
            "BROADCAST -> Confirmed",
        )
    } else {
        (
            "server actions: BROADCAST refused (the network's grant lacks broadcast)",
            "BROADCAST -> Refused",
        )
    };
    report.check(label, has(&reply, want), reply);

    // ---- Live module management --------------------------------------------------------------------------
    let (ok, out, err) = daemon.ctl(&["unload", "debug"]).await;
    report.check(
        "modules: ctl unload debug",
        ok,
        [out.trim().to_owned(), err.trim().to_owned()],
    );
    let mut lines = Vec::new();
    for _ in 0..10 {
        lines = alice
            .ask(&debug, "SERVERS", &server, "Total:", Duration::from_secs(3))
            .await;
        if lines.iter().any(|l| numeric(l) == Some("401")) {
            break;
        }
    }
    report.check(
        "modules: unloaded: debug@ gets 401",
        lines
            .iter()
            .any(|l| numeric(l) == Some("401") && l.contains(&debug)),
        lines,
    );
    let (ok, out, err) = daemon.ctl(&["load", "debug"]).await;
    report.check(
        "modules: ctl load debug",
        ok,
        [out.trim().to_owned(), err.trim().to_owned()],
    );
    let mut lines = Vec::new();
    for _ in 0..10 {
        lines = alice
            .ask(&debug, "SERVERS", &server, "Total:", Duration::from_secs(3))
            .await;
        if has(&lines, "Total:") {
            break;
        }
    }
    report.check(
        "modules: loaded again: debug@ answers",
        has(&lines, "Total:"),
        lines,
    );

    let (ok, out, err) = daemon.ctl(&["log", "set", "module::debug", "debug"]).await;
    let (_, levels, _) = daemon.ctl(&["log", "levels"]).await;
    report.check(
        "modules: ctl log set module::debug debug",
        ok && levels.contains("\"module::debug\": \"debug\""),
        [
            out.trim().to_owned(),
            err.trim().to_owned(),
            levels.replace('\n', " "),
        ],
    );

    // ---- Netsplit and heal -------------------------------------------------------------------------------
    carol.send(&format!("JOIN {PSEUDO_CHANNEL}")).await;
    let names = carol.expect(t, |l| numeric(l) == Some("353")).await;
    carol.expect(t, |l| numeric(l) == Some("366")).await;
    report.check(
        "netsplit: setup: the pseudo-user is in its channel",
        names.as_deref().is_some_and(|l| l.contains(PSEUDO_NICK)),
        names,
    );
    let http = reqwest::Client::new();
    let r = http
        .post(format!("{}/partition", mesh.faults()))
        .json(&serde_json::json!({
            "groups": [["hub1", member.as_str()], ["hub2", "hub3", "leaf1", "leaf2"]]
        }))
        .send()
        .await
        .unwrap();
    report.note(
        "netsplit: partition hub1,member | hub2,hub3,leaf1,leaf2",
        vec![format!("fault control: {}", r.status())],
    );

    // On leaf2 (the majority side) the pseudo-user must leave: a QUIT in the shared channel, or 401 on WHOIS.
    let mut evidence = Vec::new();
    let end = Instant::now() + Duration::from_secs(60);
    let mut gone = false;
    while Instant::now() < end && !gone {
        if let Some(l) = carol
            .expect(Duration::from_secs(3), |l| {
                l.starts_with(&pseudo_src) && l.contains(" QUIT")
            })
            .await
        {
            evidence.push(format!("{nc} saw: {l}"));
            gone = true;
        } else if let Some(l) = carol.whois(PSEUDO_NICK).await
            && numeric(&l) == Some("401")
        {
            evidence.push(format!("{nc} WHOIS: {l}"));
            gone = true;
        }
    }
    report.check(
        "netsplit: split: the pseudo-user leaves the far side",
        gone,
        evidence,
    );

    let during = daemon.status().await;
    report.check(
        "netsplit: split: rustworld keeps running and answers ctl status",
        daemon.running() && during.is_some(),
        during.iter().map(|s| {
            format!(
                "linked {} ready {} seq {} final_frontier {}",
                s["linked"], s["ready"], s["seq"], s["final_frontier"]
            )
        }),
    );

    let r = http
        .post(format!("{}/heal", mesh.faults()))
        .send()
        .await
        .unwrap();
    report.note(
        "netsplit: heal",
        vec![format!("fault control: {}", r.status())],
    );

    let mut evidence = Vec::new();
    // ircu3 damps heals: each cut-off of the same server within 15 minutes of the last doubles the hold (15, 30, 60,
    // then 90 s, ping_freq). Runs close together cut the same hub off again and again, so allow the full hold plus the
    // merge (about 6 s) and some slack.
    let end = Instant::now() + Duration::from_secs(120);
    let mut back = false;
    while Instant::now() < end && !back {
        if let Some(l) = carol.whois(PSEUDO_NICK).await
            && numeric(&l) == Some("311")
        {
            evidence.push(format!("{nc} WHOIS: {l}"));
            back = true;
        } else {
            sleep(Duration::from_secs(2)).await;
        }
    }
    report.check(
        "netsplit: heal: the pseudo-user is back on the far side",
        back,
        evidence,
    );

    let mut lines = Vec::new();
    for _ in 0..10 {
        lines = alice
            .ask(
                PSEUDO_NICK,
                "SERVERS",
                &pseudo_src,
                "Total:",
                Duration::from_secs(5),
            )
            .await;
        if has(&lines, "Total:") {
            break;
        }
    }
    report.check(
        "netsplit: heal: the pseudo-user answers",
        has(&lines, "Total:"),
        lines,
    );

    let after = daemon.wait_ready(Duration::from_secs(60)).await;
    let modules: Vec<Value> = after
        .as_ref()
        .and_then(|s| s["modules"].as_array().cloned())
        .unwrap_or_default();
    let sane = modules.iter().all(|m| {
        m["state"] == "running"
            && m["dropped"] == 0
            && m["resyncs"].as_u64().is_some_and(|r| r <= 3)
    });
    report.check(
        "netsplit: heal: linked and ready, every module running, no drops, few resyncs",
        daemon.running()
            && after.is_some()
            && modules.len()
                == 3 + usize::from(cc_on) + usize::from(cloner_on) + usize::from(ds_on)
            && sane,
        modules.iter().map(|m| {
            format!(
                "{} {} dropped {} resyncs {} skipped {}",
                m["instance"], m["state"], m["dropped"], m["resyncs"], m["skipped"]
            )
        }),
    );

    if cc_on {
        ccontrol_stage(
            &mut report,
            &mesh,
            &mut alice,
            &mut bob,
            &mut carol,
            &[na, nb, nc],
            run,
        )
        .await;
    }

    // ---- mod-cloner -----------------------------------------------------------------------------------------
    let clones = if cloner_on {
        Some(cloner_stage(&mut report, &mesh, &mut alice, &mut bob, run).await)
    } else {
        None
    };

    // ---- mod-dronescan --------------------------------------------------------------------------------------
    let dronescan = if ds_on {
        Some(
            dronescan_stage(
                &mut report,
                &mesh,
                &mut alice,
                &mut bob,
                run,
                clones.is_some(),
            )
            .await,
        )
    } else {
        None
    };

    // ---- Hot upgrade --------------------------------------------------------------------------------------
    let bob_saw = upgrade_stage(
        &mut report,
        &mut daemon,
        (&mut alice, &mut bob, &mut carol),
        cc_on,
        3 + usize::from(cc_on) + usize::from(cloner_on) + usize::from(ds_on),
    )
    .await;
    if let Some(nicks) = &clones {
        cloner_after_upgrade(
            &mut report,
            &mut alice,
            &mut bob,
            nicks,
            bob_saw.clone(),
            run,
        )
        .await;
    }
    if let Some(after) = dronescan {
        dronescan_after_upgrade(&mut report, &mut alice, &mut bob, &bob_saw, after).await;
    }

    let log = std::fs::read_to_string(&daemon.log).unwrap_or_default();
    let bad: Vec<String> = log
        .lines()
        .filter(|l| l.contains("ERROR") || l.contains("module failed") || l.contains("panicked"))
        .map(str::to_owned)
        .collect();
    report.check("log: no errors, no module failures", bad.is_empty(), bad);

    // ---- shutdown ----------------------------------------------------------------------------------------
    // After the upgrades the process that runs is not this test's child: wait for the pid in the pidfile to go.
    let pid = daemon.pid();
    let (ok, _, err) = daemon.ctl(&["shutdown", "milestone done"]).await;
    let end = Instant::now() + Duration::from_secs(15);
    while pid.is_some_and(alive) && Instant::now() < end {
        sleep(Duration::from_millis(100)).await;
    }
    report.check(
        "shutdown: ctl shutdown, the daemon exits",
        ok && pid.is_some_and(|p| !alive(p)),
        [err.trim().to_owned(), format!("pid {pid:?}")],
    );
    // A graceful shutdown quits the pseudo-user; carol shares its channel.
    let quit = carol
        .expect(Duration::from_secs(15), |l| {
            l.starts_with(&pseudo_src) && l.contains(" QUIT")
        })
        .await;
    let after = carol.whois(PSEUDO_NICK).await;
    report.check(
        "shutdown: the pseudo-user quits",
        quit.is_some() || after.as_deref().is_some_and(|l| numeric(l) == Some("401")),
        quit.into_iter().chain(after),
    );
    report.finish(&daemon.log);
}

/// Now, as a UTC time for the report lines, so they can be matched with the network's logs.
fn now() -> String {
    rustworld_util::time::format_time(rustworld_util::time::now_unix_ms())
}

/// With `RUSTWORLD_MILESTONE_HOLD_ON_FAIL` set to a file path, the first failed check stops the run where it is: the
/// daemon and the clients stay as they are, so the network can be inspected in the state that failed. The run goes on
/// once that file exists.
fn hold_on_failure(name: &str) {
    let Some(release) = std::env::var_os("RUSTWORLD_MILESTONE_HOLD_ON_FAIL") else {
        return;
    };
    let release = PathBuf::from(release);
    eprintln!(
        "[HOLD] {name} failed at {}; holding until {} exists",
        now(),
        release.display()
    );
    while !release.exists() {
        std::thread::sleep(Duration::from_secs(1));
    }
    eprintln!("[HOLD] released at {}", now());
}
