//! The `rustworld` binary with a `[member]` that joins from a seed: `check-config` validates it without contacting a
//! seed, and `run` waits for a seed until it is stopped.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-seed-{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

/// Writes `rustworld.toml` in `dir` for a member joining from the seed at `seed`; returns its path.
fn write_config(dir: &Path, seed: &str) -> PathBuf {
    let text = format!(
        r#"[member]
name = "uworld.undernet.org"
id = 900
cert = "member.crt"
key = "member.key"
network_admin_key = "0707070707070707070707070707070707070707070707070707070707070707"
network_cache = "state/network-cache.json"

[[member.seed]]
address = "{seed}"

[logging]
default = "info"
[[logging.sink]]
kind = "console"
format = "text"

[api]
bind = "127.0.0.1:{port}"
"#,
        port = free_port()
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, text).unwrap();
    std::fs::create_dir_all(dir.join("state")).unwrap();
    path
}

fn check_config(path: &Path) -> Output {
    rustworld(&["check-config", "--config", path.to_str().unwrap()])
        .output()
        .unwrap()
}

#[test]
fn check_config_accepts_a_seed_member_and_says_the_cache_is_fetched_at_start() {
    let dir = temp_dir("check");
    let path = write_config(&dir, "hub1.undernet.org:7000");
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("config ok"));
    let err = stderr(&out);
    assert!(
        err.contains("note: the network cache")
            && err.contains(&dir.join("state/network-cache.json").display().to_string()),
        "stderr: {err}"
    );
    assert!(!err.contains("warning:"), "stderr: {err}");
    // Nothing is left behind, and no cache was written.
    let left: Vec<_> = std::fs::read_dir(dir.join("state")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");

    // With a cache, there is nothing to say (and it is not read here: the daemon verifies it at start).
    std::fs::write(dir.join("state/network-cache.json"), "{}").unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(!stderr(&out).contains("note:"), "stderr: {}", stderr(&out));
}

#[test]
fn check_config_refuses_a_bad_seed_address() {
    let dir = temp_dir("bad-seed");
    let path = write_config(&dir, "hub1.undernet.org");
    let out = check_config(&path);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("seed.address"), "stderr: {err}");
    assert!(err.contains("[member]"), "stderr: {err}");
}

#[test]
fn check_config_refuses_seed_keys_next_to_network_config() {
    let dir = temp_dir("mixed");
    let path = write_config(&dir, "hub1.undernet.org:7000");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "id = 900\n",
            "id = 900\nnetwork_config = \"network.toml\"\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("member.seed: only without member.network_config"),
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

#[tokio::test]
async fn run_waits_for_a_seed_and_stops_on_sigterm() {
    let dir = temp_dir("run");
    let cert = rcgen::generate_simple_self_signed(vec!["uworld.undernet.org".into()]).unwrap();
    std::fs::write(dir.join("member.crt"), cert.cert.pem()).unwrap();
    std::fs::write(dir.join("member.key"), cert.signing_key.serialize_pem()).unwrap();
    // Nothing listens at the seed's address.
    let path = write_config(&dir, &format!("127.0.0.1:{}", free_port()));
    let pidfile = dir.join("rustworld.pid");
    // The console log sink writes to stdout.
    let log = dir.join("stdout.log");
    let mut daemon = Daemon(
        rustworld(&[
            "run",
            "--config",
            path.to_str().unwrap(),
            "--pidfile",
            pidfile.to_str().unwrap(),
        ])
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap(),
    );
    // It waits for the seed, saying so.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("fetching the signed network config from a seed") {
            break;
        }
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "the daemon exited: {text}"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "no bootstrap logged: {text}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(daemon.0.try_wait().unwrap().is_none(), "the daemon exited");

    // SIGTERM stops it cleanly while it waits.
    let ok = Command::new("kill")
        .args(["-TERM", &daemon.0.id().to_string()])
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let code = loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            break status.code();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the daemon did not stop"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(code, Some(0));
    assert_eq!(
        std::fs::read_to_string(dir.join("rustworld.pid.status")).unwrap(),
        "0\n"
    );
    assert!(!dir.join("state/network-cache.json").exists());
    let left: Vec<_> = std::fs::read_dir(dir.join("state")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn run_without_a_usable_identity_fails_naming_it() {
    let dir = temp_dir("no-identity");
    let path = write_config(&dir, &format!("127.0.0.1:{}", free_port()));
    let out = rustworld(&["run", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("bootstrap from a seed"), "stderr: {err}");
    assert!(err.contains("member.crt"), "stderr: {err}");
}

#[test]
fn a_missing_cache_directory_is_refused_by_check_config_and_at_start() {
    let dir = temp_dir("no-cache-dir");
    let cert = rcgen::generate_simple_self_signed(vec!["uworld.undernet.org".into()]).unwrap();
    std::fs::write(dir.join("member.crt"), cert.cert.pem()).unwrap();
    std::fs::write(dir.join("member.key"), cert.signing_key.serialize_pem()).unwrap();
    let path = write_config(&dir, &format!("127.0.0.1:{}", free_port()));
    std::fs::remove_dir(dir.join("state")).unwrap();
    let out = check_config(&path);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("member.network_cache"), "stderr: {err}");
    assert!(
        err.contains(&dir.join("state").display().to_string()),
        "stderr: {err}"
    );
    // The daemon stops at once instead of waiting for a seed it could not keep the answer of.
    let out = rustworld(&["run", "--config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("member.network_cache"), "stderr: {err}");
    assert!(!dir.join("state").exists());
}
