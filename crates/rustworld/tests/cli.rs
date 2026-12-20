//! End-to-end tests of the `rustworld` binary: check-config, hash-token, run and ctl.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

static UNIQUE: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty temp dir.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-cli-{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn rustworld(args: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.args(args).env_remove("RUSTWORLD_ALLOW_FAKE");
    cmd
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A loopback port that was free a moment ago.
fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// An argon2 PHC of `token` with cheap parameters (tests only).
fn fast_hash(token: &str) -> String {
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(token.as_bytes(), b"clitestsalt1234")
        .unwrap()
        .to_string()
}

/// Writes a core config (and `modules/debug.toml`) to a fresh dir; returns the core file's path.
fn write_config(backend: &str, port: u16, token_hash: &str) -> PathBuf {
    let dir = temp_dir("cfg");
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    std::fs::write(
        dir.join("modules/debug.toml"),
        "presence = \"stealth\"\nstealth_names = [\"debug\"]\npermit_user = []\n",
    )
    .unwrap();
    let text = format!(
        r#"[member]
name = "uworld.undernet.org"
id = 900
cert = "member.crt"
key = "member.key"
network_config = "network.toml"
backend = "{backend}"

[logging]
default = "info"
[[logging.sink]]
kind = "console"
format = "text"

[api]
bind = "127.0.0.1:{port}"
[[api.token]]
name = "ops"
hash = "{token_hash}"
modules = ["*", "core"]
access = "write"

[upgrade]
max_freeze_ms = 500

[[module]]
instance = "debug"
kind = "debug"
config = "modules/debug.toml"
"#
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// A copy of the example config and its module files; returns the copy's rustworld.toml. The example logs to
/// /var/lib/rustworld, which check-config probes, so the copy logs to its own directory instead.
fn example_copy() -> PathBuf {
    let example = temp_dir("example");
    let text = std::fs::read_to_string(examples().join("rustworld.toml")).unwrap();
    let filled = text
        .replace(
            "path = \"/var/lib/rustworld/rustworld.log\"",
            &format!("path = \"{}\"", example.join("rustworld.log").display()),
        )
        .replace(
            "network_cache = \"/var/lib/rustworld/network-cache.json\"",
            &format!(
                "network_cache = \"{}\"",
                example.join("network-cache.json").display()
            ),
        );
    assert_ne!(
        filled, text,
        "the example's state paths changed: update this test"
    );
    std::fs::write(example.join("rustworld.toml"), filled).unwrap();
    std::fs::create_dir_all(example.join("modules")).unwrap();
    for entry in std::fs::read_dir(examples().join("modules")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(
            entry.path(),
            example.join("modules").join(entry.file_name()),
        )
        .unwrap();
    }
    example.join("rustworld.toml")
}

/// `check-config` accepts the shipped example config.
#[test]
fn check_config_accepts_the_example() {
    let path = example_copy();
    let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("config ok"));
}

/// `check-config` accepts every shipped config (the examples, the container's and the milestone's, the placeholders
/// it checks filled in) without a warning.
#[test]
fn check_config_accepts_every_shipped_config_without_warnings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let milestone = temp_dir("milestone");
    let template = std::fs::read_to_string(root.join("tests/milestone/rustworld.toml")).unwrap();
    let filled = template
        .replace("@MEMBER_NAME@", "rw.test")
        .replace("@MEMBER_ID@", "900")
        .replace("@PEERS@", "")
        .replace("@API_PORT@", "1")
        .replace("@CCONTROL_PG@", "postgres://rw@localhost/cc")
        .replace("@DRONESCAN_PG@", "postgres://rw@localhost/ds")
        .replace("@TOKEN_HASH@", "x")
        .replace('@', "")
        .lines()
        .filter(|l| !l.starts_with("#@"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(milestone.join("rustworld.toml"), filled).unwrap();
    std::fs::create_dir_all(milestone.join("modules")).unwrap();
    for entry in std::fs::read_dir(root.join("tests/milestone/modules")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(
            entry.path(),
            milestone.join("modules").join(entry.file_name()),
        )
        .unwrap();
    }
    // The container's: its member name, admin key and seed address are checked for their form, and the network
    // cache's directory (the container's volume) must exist and be writable.
    let dev = temp_dir("dev");
    std::fs::create_dir_all(dev.join("state")).unwrap();
    let template = std::fs::read_to_string(root.join("deploy/dev/rustworld.toml")).unwrap();
    let filled = template
        .replace(
            "<service member name, e.g. uworld.example.net>",
            "uworld.example.net",
        )
        .replace(
            "<64 hex digits: the network admin public key>",
            &"07".repeat(32),
        )
        .replace(
            "<hub mesh address, e.g. hub1.example.net:7000>",
            "hub1.example.net:7000",
        )
        .replace(
            "/var/lib/rustworld/network-cache.json",
            dev.join("state/network-cache.json").to_str().unwrap(),
        );
    std::fs::write(dev.join("rustworld.toml"), filled).unwrap();
    std::fs::create_dir_all(dev.join("modules")).unwrap();
    for entry in std::fs::read_dir(root.join("deploy/dev/modules")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dev.join("modules").join(entry.file_name())).unwrap();
    }
    let example = example_copy();
    for path in [
        example,
        dev.join("rustworld.toml"),
        milestone.join("rustworld.toml"),
    ] {
        let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}: stderr: {}",
            path.display(),
            stderr(&out)
        );
        let err = stderr(&out);
        let warnings: Vec<&str> = err
            .lines()
            .filter(|l| l.starts_with("warning:"))
            // The milestone shares mod.ccontrol's pool with the audit log on purpose.
            .filter(|l| !l.contains("audit.database"))
            // A checkout's files are readable by others; that warning has its own tests.
            .filter(|l| !l.contains("readable by others"))
            .collect();
        assert!(warnings.is_empty(), "{}: {warnings:?}", path.display());
    }
}

/// `check-config` names each old `[[module]]` key with where it lives now.
#[test]
fn check_config_warns_about_old_module_keys() {
    let path = write_config("fake", 1, "x");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "config = \"modules/debug.toml\"\n",
            "config = \"modules/debug.toml\"\nscopes = [\"server.notice\"]\ncontrol = true\ninbox = 64\n",
        ),
    )
    .unwrap();
    let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("warning: module[0] (debug): `scopes` is no longer needed"),
        "{err}"
    );
    assert!(
        err.contains("warning: module[0] (debug): `control` is no longer needed"),
        "{err}"
    );
    assert!(
        err.contains("warning: module[0] (debug): `inbox` now belongs in the module's file"),
        "{err}"
    );
}

/// `check-config` rejects an unknown key and names it.
#[test]
fn check_config_rejects_an_unknown_key_and_names_it() {
    let path = write_config("fake", 1, "x");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("[member]\n", "[member]\nbogus_key = 1\n"),
    )
    .unwrap();
    let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("bogus_key"),
        "stderr: {}",
        stderr(&out)
    );
}

/// `check-config` rejects an invalid `[logging]` level.
#[test]
fn check_config_rejects_a_bad_logging_level() {
    let path = write_config("fake", 1, "x");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("default = \"info\"", "default = \"loud\""),
    )
    .unwrap();
    let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("loud"), "stderr: {}", stderr(&out));
}

/// `check-config` accepts an audit pool shared with a module but prints the warning.
#[test]
fn check_config_warns_about_an_audit_pool_shared_with_a_module() {
    let path = write_config("fake", 1, "x");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace(
        "[upgrade]\n",
        "[database.shared]\nurl = \"postgres://rw@localhost/rw\"\n\n[audit]\ndatabase = \"shared\"\n\n[upgrade]\n",
    );
    std::fs::write(&path, text).unwrap();
    // The module names the audit pool as its database.
    let module = path.parent().unwrap().join("modules/debug.toml");
    let mut module_text = std::fs::read_to_string(&module).unwrap();
    module_text.push_str("\n[core]\ndatabase = \"shared\"\n");
    std::fs::write(&module, module_text).unwrap();
    let out = rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("warning: audit.database \"shared\""),
        "stderr: {err}"
    );
    assert!(err.contains("debug"), "stderr: {err}");
}

/// `hash-token` prints an argon2 hash that verifies against the token read from stdin.
#[test]
fn hash_token_output_verifies_with_argon2() {
    let mut child = rustworld(&["hash-token"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"secret\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let phc = stdout(&out);
    let parsed = PasswordHash::new(phc.trim()).unwrap();
    Argon2::default()
        .verify_password(b"secret", &parsed)
        .unwrap();
    assert!(
        Argon2::default()
            .verify_password(b"secret\n", &parsed)
            .is_err()
    );
}

/// `run` with the fake backend refuses to start unless `RUSTWORLD_ALLOW_FAKE=1` is set.
#[test]
fn run_with_the_fake_backend_needs_the_env_var() {
    let path = write_config("fake", free_port(), "x");
    let out = rustworld(&["run", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains(r#"backend "fake" requires RUSTWORLD_ALLOW_FAKE=1"#),
        "stderr: {}",
        stderr(&out)
    );
}

/// `run` with the ircu3 backend reports a bad config naming the path.
#[test]
fn run_with_the_ircu3_backend_reports_a_config_error_by_path() {
    let path = write_config("ircu3", free_port(), "x");
    let out = rustworld(&["run", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    // The temp config names a network config that does not exist; the error names its path.
    let network = path.parent().unwrap().join("network.toml");
    assert!(
        stderr(&out).contains(&network.display().to_string()),
        "stderr: {}",
        stderr(&out)
    );
}

/// `ctl` fails with a clear error when the token environment variable is unset.
#[test]
fn ctl_without_the_token_env_fails() {
    let out = rustworld(&["ctl", "--token-env", "RW_CLI_TEST_NO_SUCH_TOKEN", "status"])
        .env_remove("RW_CLI_TEST_NO_SUCH_TOKEN")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("token env RW_CLI_TEST_NO_SUCH_TOKEN not set"),
        "stderr: {}",
        stderr(&out)
    );
}

/// Kills the daemon if the test fails before it exits.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ctl(url: &str, token: &str, args: &[&str]) -> Output {
    let mut full = vec!["ctl", "--url", url];
    full.extend_from_slice(args);
    rustworld(&full)
        .env("RUSTWORLD_TOKEN", token)
        .output()
        .unwrap()
}

/// Spawns `run` on `path` with the fake backend allowed.
fn spawn_daemon(path: &Path) -> Daemon {
    Daemon(
        rustworld(&["run", "--config", path.to_str().unwrap()])
            .env("RUSTWORLD_ALLOW_FAKE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// Polls `/healthz` until it answers, at most 10 s.
async fn wait_up(daemon: &mut Daemon, url: &str) {
    let client = reqwest::Client::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(r) = client.get(format!("{url}/healthz")).send().await
            && r.status().is_success()
        {
            return;
        }
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon exited early"
        );
        assert!(tokio::time::Instant::now() < deadline, "API not up in 10 s");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits at most `secs` for the daemon to exit; returns its exit code.
async fn wait_exit(daemon: &mut Daemon, secs: u64) -> Option<i32> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            return status.code();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "daemon did not exit within {secs} s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn kill(daemon: &Daemon, signal: &str) {
    let ok = Command::new("kill")
        .args([signal, &daemon.0.id().to_string()])
        .status()
        .unwrap()
        .success();
    assert!(ok, "kill {signal} failed");
}

/// The daemon serves `ctl status` and exits with 0 after `ctl shutdown`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_serves_ctl_status_and_exits_on_ctl_shutdown() {
    let token = "cli-test-token";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let mut daemon = spawn_daemon(&path);
    let url = format!("http://127.0.0.1:{port}");
    wait_up(&mut daemon, &url).await;

    let out = ctl(&url, token, &["status"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let status: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(status["member"], "uworld.undernet.org");

    // A bad token is refused with exit 1 and the API error.
    let out = ctl(&url, "wrong", &["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).starts_with("error: 401"),
        "stderr: {}",
        stderr(&out)
    );

    // An unknown instance is a 404.
    let out = ctl(&url, token, &["load", "nope"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).starts_with("error: 404"),
        "stderr: {}",
        stderr(&out)
    );

    let out = ctl(&url, token, &["shutdown", "cli test"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(wait_exit(&mut daemon, 5).await, Some(0));
}

/// SIGHUP rehashes the config and SIGTERM stops the daemon with exit code 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sighup_rehashes_and_sigterm_exits_0() {
    let port = free_port();
    let path = write_config("fake", port, &fast_hash("t"));
    let mut daemon = spawn_daemon(&path);
    let url = format!("http://127.0.0.1:{port}");
    wait_up(&mut daemon, &url).await;

    kill(&daemon, "-HUP");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "SIGHUP stopped the daemon"
    );
    wait_up(&mut daemon, &url).await;

    kill(&daemon, "-TERM");
    assert_eq!(wait_exit(&mut daemon, 5).await, Some(0));
}

/// The status code of `GET /api/core/status` with `token`.
async fn status_code(url: &str, token: &str) -> u16 {
    reqwest::Client::new()
        .get(format!("{url}/api/core/status"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// Starts the daemon with token A, rewrites the config to token B, calls `rehash` (given the daemon, the API URL and
/// token A) and checks that B is accepted and A refused within 5 s; then SIGTERM, exit 0.
async fn token_rotation(what: &str, rehash: impl FnOnce(&Daemon, &str, &str)) {
    let (a, b) = ("token-a", "token-b");
    let (hash_a, hash_b) = (fast_hash(a), fast_hash(b));
    let port = free_port();
    let path = write_config("fake", port, &hash_a);
    let mut daemon = spawn_daemon(&path);
    let url = format!("http://127.0.0.1:{port}");
    wait_up(&mut daemon, &url).await;
    assert_eq!(status_code(&url, a).await, 200);
    assert_eq!(status_code(&url, b).await, 401);

    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace(&hash_a, &hash_b)).unwrap();
    rehash(&daemon, &url, a);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if status_code(&url, b).await == 200 && status_code(&url, a).await == 401 {
            break;
        }
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "{what} stopped the daemon"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "token B not accepted (or A not refused) within 5 s of {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    kill(&daemon, "-TERM");
    assert_eq!(wait_exit(&mut daemon, 5).await, Some(0));
}

/// SIGHUP replaces the API token list with the one in the re-read config.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sighup_reloads_the_api_tokens() {
    token_rotation("SIGHUP", |daemon, _, _| kill(daemon, "-HUP")).await;
}

/// `ctl rehash` replaces the API token list with the one in the re-read config.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctl_rehash_reloads_the_api_tokens() {
    token_rotation("ctl rehash", |_, url, token| {
        let out = ctl(url, token, &["rehash"]);
        assert!(out.status.success(), "stderr: {}", stderr(&out));
    })
    .await;
}

/// The daemon, started with a pidfile, its output in a log file (shown when a check fails).
struct Upgradable {
    first: Daemon,
    url: String,
    token: String,
    pidfile: PathBuf,
    log: PathBuf,
}

impl Upgradable {
    fn start(path: &Path, port: u16, token: &str) -> Upgradable {
        let dir = path.parent().unwrap();
        let pidfile = dir.join("rustworld.pid");
        let log = dir.join("rustworld.log");
        let out = std::fs::File::create(&log).unwrap();
        let first = Daemon(
            rustworld(&[
                "run",
                "--config",
                path.to_str().unwrap(),
                "--pidfile",
                pidfile.to_str().unwrap(),
            ])
            .env("RUSTWORLD_ALLOW_FAKE", "1")
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap(),
        );
        Upgradable {
            first,
            url: format!("http://127.0.0.1:{port}"),
            token: token.to_owned(),
            pidfile,
            log,
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The pid in the pidfile, once it names a running process.
    async fn pid(&self) -> u32 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = std::fs::read_to_string(&self.pidfile)
                .ok()
                .and_then(|p| p.trim().parse::<u32>().ok())
                && alive(pid)
            {
                return pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no running pid in the pidfile; log:\n{}",
                self.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits until the pidfile names a running process other than `old`.
    async fn pid_after(&self, old: u32) -> u32 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let pid = self.pid().await;
            if pid != old {
                return pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the pidfile still names {old}; log:\n{}",
                self.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn ctl(&self, args: &[&str]) -> Output {
        ctl(&self.url, &self.token, args)
    }

    async fn upgrade_status(&self) -> serde_json::Value {
        reqwest::Client::new()
            .get(format!("{}/api/core/upgrade/status", self.url))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// Stops the process the pidfile names with SIGTERM and waits until it is gone.
    async fn stop(&self) {
        let pid = self.pid().await;
        signal(pid, "-TERM");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while alive(pid) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "pid {pid} did not stop; log:\n{}",
                self.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Adds a `[metrics]` listener on a free loopback port to the config at `path`; returns its scrape URL.
fn with_metrics(path: &Path) -> String {
    let port = free_port();
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "\n[metrics]\nbind = \"127.0.0.1:{port}\"").unwrap();
    format!("http://127.0.0.1:{port}/metrics")
}

/// Scrapes `url` until the text contains `want`, at most 10 s; returns the text.
async fn scrape_until(url: &str, want: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let text = match reqwest::get(url).await {
            Ok(r) if r.status().is_success() => r.text().await.unwrap(),
            _ => String::new(),
        };
        if text.contains(want) {
            return text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no {want} at {url}:\n{text}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The process start time a scrape reports.
fn start_time(text: &str) -> f64 {
    text.lines()
        .find_map(|l| l.strip_prefix("rustworld_process_start_time_seconds "))
        .unwrap()
        .parse()
        .unwrap()
}

/// Whether process `pid` runs (`kill -0`).
fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn signal(pid: u32, sig: &str) {
    let ok = Command::new("kill")
        .args([sig, &pid.to_string()])
        .status()
        .unwrap()
        .success();
    assert!(ok, "kill {sig} {pid} failed");
}

/// `ctl upgrade` replaces the daemon with a new process (the pid changes, the old one exits 0) that serves the same
/// API with the modules running; a second upgrade, by SIGUSR2 to the new process, works the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctl_upgrade_and_sigusr2_hand_the_daemon_over() {
    let token = "upgrade-token";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let metrics = with_metrics(&path);
    let mut d = Upgradable::start(&path, port, token);
    wait_up(&mut d.first, &d.url).await;
    let first = d.pid().await;
    assert_eq!(first, d.first.0.id());
    assert_eq!(d.upgrade_status().await["state"], "idle");
    let before = scrape_until(&metrics, "rustworld_mesh_linked 1").await;

    let out = d.ctl(&["upgrade"]);
    assert!(
        out.status.success(),
        "stderr: {}; log:\n{}",
        stderr(&out),
        d.log()
    );
    let line = stdout(&out);
    assert!(
        line.contains("succeeded: pid ") && line.contains(&format!("pid {first} -> ")),
        "{line}"
    );
    // The old process hands over and exits 0 without a shutdown.
    assert_eq!(
        wait_exit(&mut d.first, 10).await,
        Some(0),
        "log:\n{}",
        d.log()
    );
    let second = d.pid_after(first).await;
    let s = d.upgrade_status().await;
    assert_eq!(s["state"], "succeeded", "{s}");
    assert_eq!(s["pid"], second);
    assert_eq!(s["from_pid"], first);
    assert!(s["freeze_ms"].as_u64().is_some(), "{s}");
    let out = d.ctl(&["modules"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let modules: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(modules[0]["instance"], "debug");
    assert_eq!(modules[0]["state"], "running");
    let log = d.log();
    assert!(
        !log.contains("Terminated"),
        "the old process shut down:\n{log}"
    );
    // The metrics listener survived the upgrade: the new process serves it, its counters started afresh.
    let after = scrape_until(
        &metrics,
        r#"rustworld_upgrades_total{result="succeeded"} 1"#,
    )
    .await;
    assert!(start_time(&after) >= start_time(&before), "{after}");
    assert!(
        after.contains("rustworld_upgrade_last_freeze_seconds "),
        "{after}"
    );

    // Again, by SIGUSR2 to the process that took over.
    signal(second, "-USR2");
    let third = d.pid_after(second).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let s = d.upgrade_status().await;
        if s["state"] == "succeeded" && s["from_pid"] == second {
            assert_eq!(s["pid"], third);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{s}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while alive(second) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{second} still runs"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let out = d.ctl(&["status"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    scrape_until(
        &metrics,
        r#"rustworld_upgrades_total{result="succeeded"} 1"#,
    )
    .await;
    // A process upgraded away leaves no exit status; the one that stops does.
    let status = d.pidfile.with_extension("pid.status");
    assert!(
        !status.exists(),
        "an upgraded-away process wrote {}",
        status.display()
    );
    d.stop().await;
    assert_eq!(std::fs::read_to_string(&status).unwrap(), "0\n");
}

/// An upgrade that fails rolls back: a binary that dies at once, then a new process that declines (its config names
/// another member). The daemon runs on with the same pid each time and serves; once the config is right again an
/// upgrade succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_upgrade_rolls_back_and_the_daemon_runs_on() {
    use std::os::unix::fs::PermissionsExt;
    let token = "rollback-token";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let metrics = with_metrics(&path);
    let dir = path.parent().unwrap().to_path_buf();
    let dead = dir.join("dies-at-once");
    std::fs::write(&dead, "#!/bin/sh\nexit 3\n").unwrap();
    std::fs::set_permissions(&dead, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        original.replace(
            "[upgrade]\n",
            &format!("[upgrade]\nbinary = \"{}\"\n", dead.display()),
        ),
    )
    .unwrap();
    let mut d = Upgradable::start(&path, port, token);
    wait_up(&mut d.first, &d.url).await;
    let pid = d.pid().await;

    let out = d.ctl(&["upgrade"]);
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    let err = stderr(&out);
    assert!(err.contains("failed (hello)"), "{err}");
    assert!(err.contains(&format!("pid {pid} runs on")), "{err}");
    assert!(
        d.first.0.try_wait().unwrap().is_none(),
        "the daemon stopped"
    );
    let out = d.ctl(&["status"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    // The real binary, with a config that names another member: it declines.
    std::fs::write(&path, original.replace("id = 900", "id = 901")).unwrap();
    let out = d.ctl(&["upgrade"]);
    assert_eq!(out.status.code(), Some(1), "log:\n{}", d.log());
    let err = stderr(&out);
    assert!(err.contains("failed (compat)"), "{err}");
    assert!(err.contains("declined"), "{err}");
    assert!(err.contains("id 901"), "{err}");
    assert!(
        d.first.0.try_wait().unwrap().is_none(),
        "the daemon stopped"
    );
    assert_eq!(d.pid().await, pid);
    let s = d.upgrade_status().await;
    assert_eq!(s["state"], "failed", "{s}");
    let out = d.ctl(&["modules"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("\"running\""), "{}", stdout(&out));
    // The process that ran on counted both failures.
    scrape_until(&metrics, r#"rustworld_upgrades_total{result="failed"} 2"#).await;

    // Fixed: it goes through.
    std::fs::write(&path, &original).unwrap();
    let out = d.ctl(&["upgrade"]);
    assert!(
        out.status.success(),
        "stderr: {}; log:\n{}",
        stderr(&out),
        d.log()
    );
    assert_eq!(wait_exit(&mut d.first, 10).await, Some(0));
    d.pid_after(pid).await;
    d.stop().await;
}

/// A stop during an upgrade, before its commit: a shutdown through the API is refused (409) while the upgrade runs;
/// SIGTERM calls the upgrade off (the new process is killed), rolls back and stops the daemon with exit code 0, which
/// it leaves in `<pidfile>.status`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_during_an_upgrade_rolls_back_and_stops() {
    use std::os::unix::fs::PermissionsExt;
    let token = "stop-during-upgrade";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let dir = path.parent().unwrap().to_path_buf();
    // A new binary that never says Hello: the upgrade waits in its first phase (for 10 s).
    let silent = dir.join("says-nothing");
    let child_pid = dir.join("says-nothing.pid");
    std::fs::write(
        &silent,
        format!(
            "#!/bin/sh\necho $$ > {}\nexec sleep 60\n",
            child_pid.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        original.replace(
            "[upgrade]\n",
            &format!("[upgrade]\nbinary = \"{}\"\n", silent.display()),
        ),
    )
    .unwrap();
    let mut d = Upgradable::start(&path, port, token);
    wait_up(&mut d.first, &d.url).await;
    let pid = d.pid().await;

    let client = reqwest::Client::new();
    let r = client
        .post(format!("{}/api/core/upgrade", d.url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 202);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let successor = loop {
        let s = d.upgrade_status().await;
        if s["phase"] == "hello"
            && let Some(p) = std::fs::read_to_string(&child_pid)
                .ok()
                .and_then(|p| p.trim().parse::<u32>().ok())
        {
            break p;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{s}; log:\n{}",
            d.log()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(alive(successor));

    // A shutdown is refused while the upgrade runs, and so is a second upgrade.
    let r = client
        .post(format!("{}/api/core/shutdown", d.url))
        .bearer_auth(token)
        .json(&serde_json::json!({"reason": "now"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(
        body["error"].as_str().unwrap().contains("is running"),
        "{body}"
    );
    let out = d.ctl(&["upgrade"]);
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    assert!(
        d.first.0.try_wait().unwrap().is_none(),
        "the daemon stopped"
    );

    // SIGTERM: the upgrade is called off and the daemon stops.
    signal(pid, "-TERM");
    assert_eq!(
        wait_exit(&mut d.first, 10).await,
        Some(0),
        "log:\n{}",
        d.log()
    );
    let log = d.log();
    assert!(log.contains("called off: SIGTERM"), "{log}");
    assert!(!alive(successor), "the new process still runs");
    let status = d.pidfile.with_extension("pid.status");
    assert_eq!(std::fs::read_to_string(&status).unwrap(), "0\n");
}

/// `GET /api/core/audit?instance=<i>` with `token`: the status code and the JSON body.
async fn audit_get(url: &str, token: &str, query: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::Client::new()
        .get(format!("{url}/api/core/audit?{query}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

/// Without `[audit]` the audit route answers 503.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audit_route_is_503_without_an_audit_database() {
    let token = "audit-off-token";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let mut daemon = spawn_daemon(&path);
    let url = format!("http://127.0.0.1:{port}");
    wait_up(&mut daemon, &url).await;
    let (status, body) = audit_get(&url, token, "instance=debug").await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        serde_json::json!({"error": "audit log not configured"})
    );
    kill(&daemon, "-TERM");
    assert_eq!(wait_exit(&mut daemon, 10).await, Some(0));
}

/// With `[audit]` the daemon creates the audit table from the migrations compiled into the binary (its working
/// directory holds no migration files) and serves an instance's records, newest first. Needs `RUSTWORLD_TEST_PG`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audit_route_serves_records_from_the_audit_database() {
    let Ok(pg) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!(
            "skipping audit_route_serves_records_from_the_audit_database: RUSTWORLD_TEST_PG is not set"
        );
        return;
    };
    let token = "audit-on-token";
    let port = free_port();
    let path = write_config("fake", port, &fast_hash(token));
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!(
        "\n[database.audit]\nurl = \"{pg}\"\nmin_connections = 0\n\n[audit]\ndatabase = \"audit\"\n"
    ));
    std::fs::write(&path, text).unwrap();
    let mut daemon = spawn_daemon(&path);
    let url = format!("http://127.0.0.1:{port}");
    wait_up(&mut daemon, &url).await;

    // Records of an instance unique to this run, written through the core's own audit log.
    let instance = format!(
        "cli_{}_{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    );
    let mut configs = std::collections::BTreeMap::new();
    configs.insert(
        "audit".to_string(),
        rustworld_db::DbConfig {
            url: pg.clone(),
            max_connections: 2,
            min_connections: 0,
            connect_timeout_secs: 2,
        },
    );
    let reg = rustworld_db::DbRegistry::connect(&configs);
    let pool = reg.get("audit").unwrap();
    // The daemon migrates on its own; wait until the table answers.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (status, body) = audit_get(&url, token, &format!("instance={instance}")).await;
        if status == 200 {
            assert_eq!(body, serde_json::json!([]));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "audit route: {status} {body}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let log = rustworld_core::AuditLog::new(pool);
    let writer = log.spawn_writer();
    for command in ["FIRST", "SECOND", "THIRD"] {
        log.record(
            &instance,
            rustworld_core::AuditRecord {
                actor_account: Some("admin".to_string()),
                actor: "Admin!a@host".to_string(),
                command: command.to_string(),
                args: "x".to_string(),
                outcome: Some("ok".to_string()),
            },
        );
    }
    assert!(writer.shutdown(Duration::from_secs(5)).await);

    let (status, body) = audit_get(&url, token, &format!("instance={instance}&limit=2")).await;
    assert_eq!(status, 200, "{body}");
    let entries = body.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["command"], "THIRD");
    assert_eq!(entries[1]["command"], "SECOND");
    assert_eq!(entries[0]["actor"], "Admin!a@host");
    assert_eq!(entries[0]["actor_account"], "admin");
    assert_eq!(entries[0]["outcome"], "ok");
    assert!(entries[0]["id"].as_i64().unwrap() > entries[1]["id"].as_i64().unwrap());
    assert!(entries[0]["ts_unix_ms"].as_i64().unwrap() > 0);

    kill(&daemon, "-TERM");
    assert_eq!(wait_exit(&mut daemon, 10).await, Some(0));
}

/// INSTALL.md's systemd unit is the one `just install` installs (`deploy/systemd/rustworld.service`).
#[test]
fn install_md_shows_the_shipped_unit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let unit = std::fs::read_to_string(root.join("deploy/systemd/rustworld.service")).unwrap();
    let doc = std::fs::read_to_string(root.join("INSTALL.md")).unwrap();
    let start = doc.find("```ini\n[Unit]").expect("INSTALL.md has the unit") + "```ini\n".len();
    let end = start + doc[start..].find("```").unwrap();
    assert_eq!(
        &doc[start..end],
        unit,
        "INSTALL.md and deploy/systemd/rustworld.service differ"
    );
}
