//! The metrics listener of a running daemon on the fake backend: what a scrape shows, that it moves, the token, and
//! that it serves nothing of the admin API.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn fast_hash(token: &str) -> String {
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(token.as_bytes(), b"metricstestsalt1")
        .unwrap()
        .to_string()
}

/// A core config with a pseudo-user `debug` module, the API on `api` and the metrics on `metrics`.
fn write_config(api: u16, metrics: u16, api_hash: &str, scrape_hash: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rw-metrics-{}-{api}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    std::fs::write(
        dir.join("modules/debug.toml"),
        "presence = \"pseudo\"\nnick = \"dbg\"\nchannels = [\"#rw\"]\npermit_user = []\n",
    )
    .unwrap();
    let text = format!(
        r#"[member]
name = "uworld.undernet.org"
id = 900
cert = "member.crt"
key = "member.key"
network_config = "network.toml"
backend = "fake"

[logging]
default = "info"
[[logging.sink]]
kind = "console"
format = "text"

[api]
bind = "127.0.0.1:{api}"
[[api.token]]
name = "ops"
hash = "{api_hash}"
modules = ["*", "core"]
access = "write"

[metrics]
bind = "127.0.0.1:{metrics}"
token_hash = "{scrape_hash}"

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

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(path: &Path) -> Daemon {
    Daemon(
        Command::new(BIN)
            .args(["run", "--config", path.to_str().unwrap()])
            .env("RUSTWORLD_ALLOW_FAKE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

async fn scrape(url: &str, token: Option<&str>) -> reqwest::Response {
    let mut req = reqwest::Client::new().get(url);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    req.send().await.unwrap()
}

/// The value of the sample `series` (name and labels exactly as printed) in `text`.
fn sample(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .find_map(|l| l.strip_prefix(series)?.strip_prefix(' ')?.parse().ok())
}

/// Scrapes until `ok` holds for the text, at most 10 s; returns that text.
async fn scrape_until(url: &str, token: &str, ok: impl Fn(&str) -> bool) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(r) = reqwest::Client::new()
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            && r.status().is_success()
        {
            let text = r.text().await.unwrap();
            if ok(&text) {
                return text;
            }
            assert!(tokio::time::Instant::now() < deadline, "{text}");
        } else {
            assert!(tokio::time::Instant::now() < deadline, "metrics not up");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const INTRODUCED: &str = r#"rustworld_action_outcomes_total{kind="introduce",outcome="confirmed"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_daemon_serves_metrics_that_move() {
    let (api, mport) = (free_port(), free_port());
    let path = write_config(
        api,
        mport,
        &fast_hash("ops-token"),
        &fast_hash("scrape-token"),
    );
    let _daemon = spawn(&path);
    let url = format!("http://127.0.0.1:{mport}/metrics");

    // Up, linked, the pseudo-user introduced and its module running.
    let text = scrape_until(&url, "scrape-token", |t| {
        sample(t, INTRODUCED).is_some_and(|v| v >= 1.0)
            && sample(
                t,
                r#"rustworld_module_state{instance="debug",kind="debug",state="running"}"#,
            ) == Some(1.0)
    })
    .await;
    for want in [
        "# TYPE rustworld_build info",
        "rustworld_build_info{version=\"",
        "rustworld_process_start_time_seconds ",
        "rustworld_mesh_linked 1",
        "rustworld_network_users ",
        "rustworld_network_channels ",
        r#"rustworld_actions_submitted_total{kind="introduce"}"#,
        r#"rustworld_module_loads_total{instance="debug",kind="debug"} 1"#,
        r#"rustworld_module_inbox_capacity{instance="debug",kind="debug"} 1024"#,
        "# TYPE rustworld_module_debug_commands counter",
        "rustworld_presence_introduced_total ",
        "# TYPE rustworld_log_lines_dropped counter",
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    assert!(text.ends_with("# EOF\n"), "{text}");
    let introduced = sample(&text, INTRODUCED).unwrap();

    // A reload quits and introduces the pseudo-user again: the action counters move, the module families stay one.
    let api_url = format!("http://127.0.0.1:{api}");
    let r = reqwest::Client::new()
        .post(format!("{api_url}/api/core/modules/debug/reload"))
        .bearer_auth("ops-token")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    let text = scrape_until(&url, "scrape-token", |t| {
        sample(t, INTRODUCED).is_some_and(|v| v > introduced)
    })
    .await;
    assert!(
        text.contains(r#"rustworld_module_reloads_total{instance="debug",kind="debug"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_actions_submitted_total{kind="quit"}"#),
        "{text}"
    );
    assert_eq!(
        text.matches("# TYPE rustworld_module_debug_commands counter")
            .count(),
        1,
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_api_requests_total{route="/api/core/modules/{instance}/reload",status="2xx"} 1"#
        ),
        "{text}"
    );

    // The token is needed, and nothing but /metrics is served.
    assert_eq!(scrape(&url, None).await.status(), 401);
    assert_eq!(scrape(&url, Some("ops-token")).await.status(), 401);
    let base = format!("http://127.0.0.1:{mport}");
    for path in ["/api/core/status", "/healthz", "/readyz", "/"] {
        let r = scrape(&format!("{base}{path}"), Some("scrape-token")).await;
        assert_eq!(r.status(), 404, "{path}");
        let r = scrape(&format!("{base}{path}"), Some("ops-token")).await;
        assert_eq!(r.status(), 404, "{path}");
    }
    let r = scrape(&url, Some("scrape-token")).await;
    assert_eq!(
        r.headers()["content-type"],
        "application/openmetrics-text; version=1.0.0; charset=utf-8"
    );
}
