//! `deploy/entrypoint.sh` (the container's PID 1) against a fake daemon: a shell script that registers itself in a fake
//! process table (`RUSTWORLD_PROC`), writes the pidfile, and serves, hands over to a successor or stops as told.
//! Each scenario runs under `/bin/sh` and, where it exists, `dash` (the image's `/bin/sh`).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static UNIQUE: AtomicUsize = AtomicUsize::new(0);

/// The fake daemon. `$FAKE_DIR/mode` says what the first process does: `serve` (until SIGTERM, then writes 0 to the
/// status file), `upgrade` (starts a successor that serves, then exits without a status), `upgrade-crash` (the
/// successor exits 3 after a moment) or `wrong-pidfile` (serves, but writes another process's pid to the pidfile).
const FAKE: &str = r#"#!/bin/sh
me=$$
entry="$RUSTWORLD_PROC/$me"
mkdir -p "$entry"
printf '%s (rustworld) S 1\n' "$me" > "$entry/stat"
echo rustworld > "$entry/comm"
printf 'rustworld\000' > "$entry/cmdline"
for a in "$@"; do printf '%s\000' "$a" >> "$entry/cmdline"; done
echo "$*" >> "$FAKE_DIR/args"
pidfile=
prev=
for a in "$@"; do
    [ "$prev" = --pidfile ] && pidfile=$a
    prev=$a
done
mode=$(cat "$FAKE_DIR/mode")
[ -n "${FAKE_SUCCESSOR:-}" ] && mode=successor-${mode#upgrade}
pid=$me
[ "$mode" = wrong-pidfile ] && pid=$(cat "$FAKE_DIR/other.pid")
echo "$pid" > "$pidfile.tmp" && mv "$pidfile.tmp" "$pidfile"
stop() {
    echo "$me" >> "$FAKE_DIR/terminated"
    echo 0 > "$pidfile.status"
    rm -rf "$entry"
    exit 0
}
trap stop TERM
trap 'echo "HUP $me" >> "$FAKE_DIR/signals"' HUP
trap 'echo "USR2 $me" >> "$FAKE_DIR/signals"' USR2
case "$mode" in
    upgrade | upgrade-crash)
        FAKE_SUCCESSOR=1 "$0" "$@" &
        echo $! > "$FAKE_DIR/successor.pid"
        sleep 1
        rm -rf "$entry"
        exit 0
        ;;
    successor--crash)
        sleep 1
        rm -rf "$entry"
        exit 3
        ;;
esac
while :; do
    sleep 1 &
    wait $!
done
"#;

struct Setup {
    dir: PathBuf,
    shell: String,
}

impl Setup {
    fn new(shell: &str, mode: &str) -> Setup {
        let dir = std::env::temp_dir().join(format!(
            "rw-entrypoint-{}-{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("proc")).unwrap();
        let fake = dir.join("rustworld");
        std::fs::write(&fake, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("rustworld.toml"), "").unwrap();
        std::fs::write(dir.join("mode"), mode).unwrap();
        Setup {
            dir,
            shell: shell.to_owned(),
        }
    }

    fn pidfile(&self) -> PathBuf {
        self.dir.join("rustworld.pid")
    }

    fn start(&self, args: &[&str]) -> Child {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/entrypoint.sh");
        Command::new(&self.shell)
            .arg(script)
            .args(args)
            .env("RUSTWORLD_BINARY", self.dir.join("rustworld"))
            .env("RUSTWORLD_CONFIG", self.dir.join("rustworld.toml"))
            .env("RUSTWORLD_PIDFILE", self.pidfile())
            .env("RUSTWORLD_PROC", self.dir.join("proc"))
            .env("FAKE_DIR", &self.dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// Waits until `name` holds something.
    fn wait_for(&self, name: &str) -> String {
        until(&format!("{name} written"), || {
            Some(self.read(name)).filter(|s| !s.is_empty())
        })
    }

    /// Waits until the pidfile names `pid`.
    fn wait_pidfile(&self, pid: &str) {
        until(&format!("pidfile names {pid}"), || {
            (std::fs::read_to_string(self.pidfile())
                .unwrap_or_default()
                .trim()
                == pid)
                .then_some(())
        });
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        // Whatever fake daemon is left.
        for name in ["successor.pid", "other.pid"] {
            if let Ok(pid) = std::fs::read_to_string(self.dir.join(name)) {
                kill(pid.trim(), "-KILL");
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..300 {
        if let Some(v) = f() {
            return v;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what}: not within 15 s");
}

fn kill(pid: &str, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, pid])
        .stderr(Stdio::null())
        .status();
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// The entry point's exit code, waiting at most 20 s (it polls once a second).
fn exit_code(child: &mut Child) -> Option<i32> {
    until("the entry point exited", || child.try_wait().unwrap()).code()
}

fn shells() -> Vec<String> {
    ["/bin/sh", "/bin/dash", "/usr/bin/dash"]
        .into_iter()
        .filter(|s| Path::new(s).exists())
        .map(str::to_owned)
        .collect()
}

/// A daemon that stops on SIGTERM leaves 0: the entry point exits 0. The daemon gets one `run` with the default
/// `--config` and `--pidfile`; a `rustworld ctl ...` process does not keep the container up.
#[test]
fn a_clean_stop_exits_0_and_ctl_processes_are_not_daemons() {
    for shell in shells() {
        let s = Setup::new(&shell, "serve");
        let mut entry = s.start(&[]);
        let daemon = until("daemon started", || {
            let pid = std::fs::read_to_string(s.pidfile()).ok()?;
            Some(pid.trim().to_owned()).filter(|p| !p.is_empty())
        });
        assert_eq!(
            s.read("args").trim(),
            format!(
                "run --config {} --pidfile {}",
                s.dir.join("rustworld.toml").display(),
                s.pidfile().display()
            ),
            "{shell}"
        );
        // A `rustworld ctl status` running meanwhile.
        let mut ctl = Command::new("sleep").arg("30").spawn().unwrap();
        let ctl_entry = s.dir.join("proc").join(ctl.id().to_string());
        std::fs::create_dir_all(&ctl_entry).unwrap();
        std::fs::write(
            ctl_entry.join("stat"),
            format!("{} (rustworld) S 1\n", ctl.id()),
        )
        .unwrap();
        std::fs::write(ctl_entry.join("comm"), "rustworld\n").unwrap();
        std::fs::write(ctl_entry.join("cmdline"), "rustworld\0ctl\0status\0").unwrap();

        kill(&entry.id().to_string(), "-TERM");
        assert_eq!(exit_code(&mut entry), Some(0), "{shell}");
        assert_eq!(s.read("terminated").trim(), daemon, "{shell}");
        assert!(
            alive(&ctl.id().to_string()),
            "{shell}: the ctl process was signalled"
        );
        let _ = ctl.kill();
        let _ = ctl.wait();
    }
}

/// `docker kill --signal HUP` (rehash) and `--signal USR2` (hot upgrade) reach the daemon in the pidfile, once each,
/// and neither stops it or the entry point; a stop afterwards still exits 0.
#[test]
fn hup_and_usr2_reach_the_daemon() {
    for shell in shells() {
        let s = Setup::new(&shell, "serve");
        let mut entry = s.start(&[]);
        let daemon = until("daemon started", || {
            let pid = std::fs::read_to_string(s.pidfile()).ok()?;
            Some(pid.trim().to_owned()).filter(|p| !p.is_empty())
        });
        kill(&entry.id().to_string(), "-HUP");
        until("HUP forwarded", || {
            s.read("signals").contains("HUP").then_some(())
        });
        kill(&entry.id().to_string(), "-USR2");
        until("USR2 forwarded", || {
            s.read("signals").contains("USR2").then_some(())
        });
        assert_eq!(
            s.read("signals"),
            format!("HUP {daemon}\nUSR2 {daemon}\n"),
            "{shell}"
        );
        assert!(alive(&daemon), "{shell}: the daemon was stopped");
        assert_eq!(
            entry.try_wait().unwrap(),
            None,
            "{shell}: the entry point ended"
        );
        kill(&entry.id().to_string(), "-TERM");
        assert_eq!(exit_code(&mut entry), Some(0), "{shell}");
    }
}

/// `docker run <image> run --config <file> --pidfile <path>`: one `run`, and the given paths instead of the defaults.
#[test]
fn run_arguments_replace_the_defaults() {
    for shell in shells() {
        let s = Setup::new(&shell, "serve");
        let config = s.dir.join("other.toml");
        std::fs::write(&config, "").unwrap();
        let pidfile = s.dir.join("other.pid-file");
        let mut entry = s.start(&[
            "run",
            &format!("--config={}", config.display()),
            "--pidfile",
            pidfile.to_str().unwrap(),
        ]);
        let daemon = until("daemon started", || {
            let pid = std::fs::read_to_string(&pidfile).ok()?;
            Some(pid.trim().to_owned()).filter(|p| !p.is_empty())
        });
        assert_eq!(
            s.read("args").trim(),
            format!(
                "run --config={} --pidfile {}",
                config.display(),
                pidfile.display()
            ),
            "{shell}"
        );
        kill(&daemon, "-TERM");
        // The daemon stopped by itself and left 0 next to its pidfile.
        assert_eq!(exit_code(&mut entry), Some(0), "{shell}");
    }
}

/// After an upgrade the successor crashes without a clean stop: the entry point exits non-zero, though the first
/// daemon exited 0.
#[test]
fn a_successor_that_crashes_makes_the_container_fail() {
    for shell in shells() {
        let s = Setup::new(&shell, "upgrade-crash");
        let mut entry = s.start(&[]);
        let successor = s.wait_for("successor.pid");
        s.wait_pidfile(successor.trim());
        assert_eq!(exit_code(&mut entry), Some(1), "{shell}");
        assert!(s.read("terminated").is_empty(), "{shell}");
    }
}

/// After an upgrade a stop reaches the successor (the pid in the pidfile), which stops cleanly: exit 0.
#[test]
fn a_stop_after_an_upgrade_reaches_the_successor() {
    for shell in shells() {
        let s = Setup::new(&shell, "upgrade");
        let mut entry = s.start(&[]);
        let successor = s.wait_for("successor.pid");
        let successor = successor.trim();
        s.wait_pidfile(successor);
        // The first daemon has handed over and exited.
        until("the first daemon exited", || {
            (std::fs::read_dir(s.dir.join("proc")).unwrap().count() == 1).then_some(())
        });
        kill(&entry.id().to_string(), "-TERM");
        assert_eq!(exit_code(&mut entry), Some(0), "{shell}");
        assert_eq!(s.read("terminated").trim(), successor, "{shell}");
    }
}

/// A pidfile that names a process which is not a daemon (its pid reused): the stop goes to the daemons instead, and
/// the other process is left alone.
#[test]
fn a_pidfile_naming_another_process_is_not_trusted() {
    for shell in shells() {
        let s = Setup::new(&shell, "wrong-pidfile");
        let mut other = Command::new("sleep").arg("30").spawn().unwrap();
        let other_pid = other.id().to_string();
        std::fs::write(s.dir.join("other.pid"), &other_pid).unwrap();
        let other_entry = s.dir.join("proc").join(&other_pid);
        std::fs::create_dir_all(&other_entry).unwrap();
        std::fs::write(
            other_entry.join("stat"),
            format!("{other_pid} (sleep) S 1\n"),
        )
        .unwrap();
        std::fs::write(other_entry.join("comm"), "sleep\n").unwrap();
        std::fs::write(other_entry.join("cmdline"), "sleep\x0030\0").unwrap();
        let mut entry = s.start(&[]);
        s.wait_pidfile(&other_pid);
        kill(&entry.id().to_string(), "-TERM");
        assert_eq!(exit_code(&mut entry), Some(0), "{shell}");
        assert!(
            !s.read("terminated").is_empty(),
            "{shell}: the daemon was not stopped"
        );
        assert!(
            alive(&other_pid),
            "{shell}: the other process was signalled"
        );
        let _ = other.kill();
        let _ = other.wait();
    }
}
