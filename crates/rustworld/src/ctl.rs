//! `rustworld ctl`: control client for the HTTP API.
//!
//! Each command is one API call with the bearer token read from the environment. A 2xx answer is printed as pretty
//! JSON and gives exit code 0; anything else prints `error: <status> <error>` to stderr and gives 1. The daemon's
//! URL defaults to `http://127.0.0.1:8095` (`--url`) and the token variable to `RUSTWORLD_TOKEN` (`--token-env`).
//! The routes are served by `rustworld_api`; `rehash` is the same path as `SIGHUP`.
//!
//! `upgrade` is the exception: it starts a hot upgrade (`POST /api/core/upgrade`) and polls
//! `GET /api/core/upgrade/status` every 200 ms until the upgrade it started succeeded (the new process answers with its
//! id: exit 0, printing the pids and the freeze time) or failed (the old process answers, running on: exit 1 with the
//! phase and the reason). Requests that fail while the processes change hands are retried until `--timeout`.

use std::time::Duration;

use anyhow::Context;
use clap::{Args, Subcommand};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::time::Instant;

/// How long one API call may take (a shutdown waits for the modules to stop).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How often `ctl upgrade` polls the status.
const UPGRADE_POLL: Duration = Duration::from_millis(200);

/// Default `ctl upgrade --timeout`, in seconds.
const UPGRADE_TIMEOUT_SECS: u64 = 60;

/// Default reason of `ctl shutdown`.
const DEFAULT_SHUTDOWN_REASON: &str = "Shutdown requested";

/// `rustworld ctl` arguments.
#[derive(Debug, Args)]
pub struct CtlArgs {
    /// Base URL of the API.
    #[arg(long, default_value = "http://127.0.0.1:8095")]
    url: String,
    /// Name of the environment variable holding the bearer token.
    #[arg(long, default_value = "RUSTWORLD_TOKEN")]
    token_env: String,
    #[command(subcommand)]
    cmd: CtlCmd,
}

/// A `rustworld ctl` command.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum CtlCmd {
    /// Core status.
    Status,
    /// Module instances and their state.
    Modules,
    /// Load a module instance from the config.
    Load { instance: String },
    /// Unload a module instance.
    Unload { instance: String },
    /// Unload and load a module instance again.
    Reload { instance: String },
    /// Re-read a module instance's config file.
    ReloadConfig { instance: String },
    /// Re-read the core config, logging and every module config.
    Rehash,
    /// Log levels.
    Log {
        #[command(subcommand)]
        cmd: LogCmd,
    },
    /// Hot upgrade: start one and wait for its outcome.
    Upgrade {
        /// How long to wait for the outcome, in seconds.
        #[arg(long, default_value_t = UPGRADE_TIMEOUT_SECS)]
        timeout: u64,
    },
    /// Shut the daemon down.
    Shutdown { reason: Option<String> },
}

/// `rustworld ctl log` commands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum LogCmd {
    /// Current levels per target.
    Levels,
    /// Set the level of a target.
    Set { target: String, level: String },
}

/// An API call: method, path and optional JSON body.
#[derive(Debug, Clone, PartialEq)]
struct Call {
    method: Method,
    path: String,
    body: Option<Value>,
}

impl Call {
    fn new(method: Method, path: String) -> Call {
        Call {
            method,
            path,
            body: None,
        }
    }
}

/// The API call of `cmd`.
fn call(cmd: &CtlCmd) -> Call {
    let module = |instance: &str, op: &str| {
        Call::new(
            Method::POST,
            format!("/api/core/modules/{}/{op}", segment(instance)),
        )
    };
    match cmd {
        CtlCmd::Status => Call::new(Method::GET, "/api/core/status".into()),
        CtlCmd::Modules => Call::new(Method::GET, "/api/core/modules".into()),
        CtlCmd::Load { instance } => module(instance, "load"),
        CtlCmd::Unload { instance } => module(instance, "unload"),
        CtlCmd::Reload { instance } => module(instance, "reload"),
        CtlCmd::ReloadConfig { instance } => module(instance, "reload-config"),
        CtlCmd::Rehash => Call::new(Method::POST, "/api/core/rehash".into()),
        CtlCmd::Log {
            cmd: LogCmd::Levels,
        } => Call::new(Method::GET, "/api/core/log/levels".into()),
        CtlCmd::Log {
            cmd: LogCmd::Set { target, level },
        } => Call {
            body: Some(json!({ "level": level })),
            ..Call::new(
                Method::PUT,
                format!("/api/core/log/levels/{}", segment(target)),
            )
        },
        CtlCmd::Upgrade { .. } => Call::new(Method::POST, "/api/core/upgrade".into()),
        CtlCmd::Shutdown { reason } => Call {
            body: Some(json!({
                "reason": reason.as_deref().unwrap_or(DEFAULT_SHUTDOWN_REASON)
            })),
            ..Call::new(Method::POST, "/api/core/shutdown".into())
        },
    }
}

/// Percent-encodes `s` for one URL path segment (keeps unreserved characters and `:` of log targets).
fn segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The error text of a failed call: the body's `error` field, else the body itself.
fn error_text(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| body.trim().to_owned())
}

/// Runs `rustworld ctl`; returns the process exit code.
pub async fn run(args: CtlArgs) -> anyhow::Result<i32> {
    let token = std::env::var(&args.token_env)
        .map_err(|_| anyhow::anyhow!("token env {} not set", args.token_env))?;
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("cannot build the HTTP client")?;
    let api = Api {
        client,
        base: args.url.trim_end_matches('/').to_owned(),
        token: token.trim().to_owned(),
    };
    if let CtlCmd::Upgrade { timeout } = args.cmd {
        return upgrade(&api, Duration::from_secs(timeout)).await;
    }
    let call = call(&args.cmd);
    let (status, body) = api.call(&call).await?;
    if status.is_success() {
        match serde_json::from_str::<Value>(&body) {
            Ok(v) => println!("{}", serde_json::to_string_pretty(&v)?),
            Err(_) => println!("{}", body.trim_end()),
        }
        Ok(0)
    } else {
        eprintln!("error: {} {}", status.as_u16(), error_text(&body));
        Ok(1)
    }
}

/// The daemon's API.
struct Api {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl Api {
    /// One call: its status and body.
    async fn call(&self, call: &Call) -> anyhow::Result<(reqwest::StatusCode, String)> {
        let url = format!("{}{}", self.base, call.path);
        let mut req = self
            .client
            .request(call.method.clone(), &url)
            .bearer_auth(&self.token)
            // A fresh connection per call: during an upgrade a kept-alive one may lead to the process that leaves.
            .header(reqwest::header::CONNECTION, "close");
        if let Some(body) = &call.body {
            req = req.json(body);
        }
        let resp = req.send().await.with_context(|| url.clone())?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .with_context(|| format!("{url}: reading the response"))?;
        Ok((status, body))
    }

    /// `GET /api/core/upgrade/status`.
    async fn upgrade_status(&self) -> anyhow::Result<Value> {
        let (status, body) = self
            .call(&Call::new(Method::GET, "/api/core/upgrade/status".into()))
            .await?;
        anyhow::ensure!(
            status.is_success(),
            "{} {}",
            status.as_u16(),
            error_text(&body)
        );
        serde_json::from_str(&body).context("GET /api/core/upgrade/status: unexpected answer")
    }
}

/// `ctl upgrade`: starts an upgrade and waits for its outcome (see the module docs); the exit code.
async fn upgrade(api: &Api, timeout: Duration) -> anyhow::Result<i32> {
    let before = api.upgrade_status().await.ok();
    let (status, body) = api
        .call(&Call::new(Method::POST, "/api/core/upgrade".into()))
        .await?;
    if !status.is_success() {
        eprintln!("error: {} {}", status.as_u16(), error_text(&body));
        return Ok(1);
    }
    let answer: Value = serde_json::from_str(&body).unwrap_or_default();
    let Some(id) = answer["id"].as_str().map(str::to_owned) else {
        anyhow::bail!("POST /api/core/upgrade: no id in {answer}");
    };
    let old_pid = before.as_ref().and_then(|s| s["pid"].as_u64());
    let deadline = Instant::now() + timeout;
    loop {
        tokio::time::sleep(UPGRADE_POLL).await;
        // While the processes change hands a request may fail: retry.
        if let Ok(s) = api.upgrade_status().await
            && s["id"].as_str() == Some(id.as_str())
        {
            match outcome(&s, &id, old_pid) {
                Some(Ok(line)) => {
                    println!("{line}");
                    return Ok(0);
                }
                Some(Err(line)) => {
                    eprintln!("error: {line}");
                    return Ok(1);
                }
                None => {}
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "error: upgrade {id}: no outcome within {} s",
                timeout.as_secs()
            );
            return Ok(1);
        }
    }
}

/// The outcome line of upgrade `id` from its status `s`: `Ok` once it succeeded, `Err` once it failed, `None` while
/// it runs. `old_pid` is the pid that answered before the upgrade.
fn outcome(s: &Value, id: &str, old_pid: Option<u64>) -> Option<Result<String, String>> {
    let pid = s["pid"]
        .as_u64()
        .map_or_else(|| "?".into(), |p| p.to_string());
    match s["state"].as_str() {
        Some("succeeded") => {
            let from = s["from_pid"]
                .as_u64()
                .or(old_pid)
                .map_or_else(|| "?".into(), |p| p.to_string());
            let freeze = s["freeze_ms"]
                .as_u64()
                .map_or_else(|| "?".into(), |f| f.to_string());
            let build = s["build"].as_str().unwrap_or("?");
            Some(Ok(format!(
                "upgrade {id} succeeded: pid {from} -> {pid} ({build}), frozen {freeze} ms"
            )))
        }
        Some("failed") => Some(Err(format!(
            "upgrade {id} failed ({}): {}; pid {pid} runs on",
            s["phase"].as_str().unwrap_or("?"),
            s["error"].as_str().unwrap_or("?")
        ))),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_owned()
    }

    #[test]
    fn commands_map_to_api_calls() {
        let cases = [
            (CtlCmd::Status, Method::GET, "/api/core/status"),
            (CtlCmd::Modules, Method::GET, "/api/core/modules"),
            (
                CtlCmd::Load {
                    instance: s("debug"),
                },
                Method::POST,
                "/api/core/modules/debug/load",
            ),
            (
                CtlCmd::Unload {
                    instance: s("debug"),
                },
                Method::POST,
                "/api/core/modules/debug/unload",
            ),
            (
                CtlCmd::Reload {
                    instance: s("debug"),
                },
                Method::POST,
                "/api/core/modules/debug/reload",
            ),
            (
                CtlCmd::ReloadConfig {
                    instance: s("debug"),
                },
                Method::POST,
                "/api/core/modules/debug/reload-config",
            ),
            (CtlCmd::Rehash, Method::POST, "/api/core/rehash"),
            (
                CtlCmd::Log {
                    cmd: LogCmd::Levels,
                },
                Method::GET,
                "/api/core/log/levels",
            ),
            (
                CtlCmd::Upgrade {
                    timeout: UPGRADE_TIMEOUT_SECS,
                },
                Method::POST,
                "/api/core/upgrade",
            ),
        ];
        for (cmd, method, path) in cases {
            let c = call(&cmd);
            assert_eq!((c.method, c.path.as_str(), c.body), (method, path, None));
        }
    }

    #[test]
    fn log_set_puts_the_level() {
        let c = call(&CtlCmd::Log {
            cmd: LogCmd::Set {
                target: s("rustworld::mesh"),
                level: s("debug"),
            },
        });
        assert_eq!(c.method, Method::PUT);
        assert_eq!(c.path, "/api/core/log/levels/rustworld::mesh");
        assert_eq!(c.body, Some(json!({"level": "debug"})));
    }

    #[test]
    fn shutdown_posts_the_reason_or_a_default() {
        let c = call(&CtlCmd::Shutdown {
            reason: Some(s("bye")),
        });
        assert_eq!(
            (c.method, c.path.as_str()),
            (Method::POST, "/api/core/shutdown")
        );
        assert_eq!(c.body, Some(json!({"reason": "bye"})));
        let c = call(&CtlCmd::Shutdown { reason: None });
        assert_eq!(c.body, Some(json!({"reason": DEFAULT_SHUTDOWN_REASON})));
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(segment("a b/c%"), "a%20b%2Fc%25");
        assert_eq!(segment("module::debug"), "module::debug");
    }

    #[test]
    fn upgrade_outcomes_name_the_pids_or_the_reason() {
        let ok = json!({"state": "succeeded", "id": "u1", "pid": 20, "from_pid": 10, "freeze_ms": 140,
            "build": "rustworld 0.1.0"});
        assert_eq!(
            outcome(&ok, "u1", Some(10)),
            Some(Ok(
                "upgrade u1 succeeded: pid 10 -> 20 (rustworld 0.1.0), frozen 140 ms".into()
            ))
        );
        let failed = json!({"state": "failed", "id": "u1", "pid": 10, "phase": "compat",
            "error": "the new process declined: bad config"});
        assert_eq!(
            outcome(&failed, "u1", Some(10)),
            Some(Err(
                "upgrade u1 failed (compat): the new process declined: bad config; pid 10 runs on"
                    .into()
            ))
        );
        assert_eq!(outcome(&json!({"state": "running"}), "u1", None), None);
    }

    #[test]
    fn error_text_prefers_the_error_field() {
        assert_eq!(error_text(r#"{"error":"nope"}"#), "nope");
        assert_eq!(error_text("plain text\n"), "plain text");
        assert_eq!(error_text(r#"{"other":1}"#), r#"{"other":1}"#);
    }
}
