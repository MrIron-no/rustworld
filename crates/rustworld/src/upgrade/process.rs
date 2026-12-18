//! The process around a hot upgrade: the pidfile, systemd notification, the default binary, the binary check and
//! the check that the predecessor is gone.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TARGET: &str = "rustworld::upgrade";

/// A name next to `path` for a temporary file: `path` with `.<tag>-<random hex>` appended.
fn temp_name(path: &Path, tag: &str) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    // `RandomState` is seeded from the OS's randomness; the pid and a counter keep names apart within a process.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u64(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{tag}-{:016x}", h.finish()));
    PathBuf::from(name)
}

/// Writes `pid` to `path` atomically: a temporary file next to it, with a random name, renamed over it. The temporary
/// file is created anew and never through a symlink (`O_EXCL`), and the rename replaces whatever is at `path` (a
/// symlink included) without following it.
pub fn write_pidfile(path: &Path, pid: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = temp_name(path, "tmp");
    // `create_new` is O_CREAT|O_EXCL, which never follows a symlink at the final component either.
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&tmp)?;
    let written = f
        .write_all(format!("{pid}\n").as_bytes())
        .and_then(|()| f.sync_all());
    drop(f);
    match written.and_then(|()| std::fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Checks that the pidfile at `path` can be written: a temporary file can be created (and is removed again) in its
/// directory. The error names the path.
pub fn check_pidfile_dir(path: &Path) -> Result<(), String> {
    let probe = temp_name(path, "probe");
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(format!(
            "{}: the pidfile cannot be written there: {e}",
            path.display()
        )),
    }
}

/// Tells systemd (`Type=notify`) about the process; does nothing without `NOTIFY_SOCKET`.
pub fn notify(state: &str) {
    if let Err(e) = ircu3_platform::sd_notify(state) {
        tracing::warn!(target: TARGET, error = %e, "sd_notify failed");
    }
}

/// How often a fresh start that waits for a seed tells systemd it is still starting.
pub const SEED_WAIT_NOTIFY_EVERY: Duration = Duration::from_secs(10);

/// How far each of those messages extends systemd's start timeout (`EXTEND_TIMEOUT_USEC`): three rounds, so a late
/// round does not let it run out.
pub const SEED_WAIT_EXTEND: Duration = Duration::from_secs(30);

/// What a fresh start tells systemd (`Type=notify`) while it waits for a seed, through `send` ([`notify`] in the
/// daemon): the status once, and on every round an extension of the start timeout, so `TimeoutStartSec` does not stop
/// a wait that may last until the network operator has added the member. [`SeedWaitNotice::ready`] then sends
/// `READY=1`, clearing the status if a wait set it.
pub struct SeedWaitNotice<F> {
    send: F,
    waiting: bool,
}

impl<F: FnMut(&str)> SeedWaitNotice<F> {
    /// A notice that has sent nothing yet.
    pub fn new(send: F) -> SeedWaitNotice<F> {
        SeedWaitNotice {
            send,
            waiting: false,
        }
    }

    /// One round of the wait: the status on the first, and the start timeout extended by [`SEED_WAIT_EXTEND`].
    pub fn tick(&mut self) {
        let extend = format!("EXTEND_TIMEOUT_USEC={}", SEED_WAIT_EXTEND.as_micros());
        if self.waiting {
            (self.send)(&extend);
        } else {
            self.waiting = true;
            (self.send)(&format!(
                "STATUS=waiting for a network config from a seed\n{extend}"
            ));
        }
    }

    /// The daemon serves: `READY=1`.
    pub fn ready(&mut self) {
        (self.send)(if self.waiting {
            "READY=1\nSTATUS="
        } else {
            "READY=1"
        });
    }
}

/// The default `[upgrade] binary`: `argv[0]` made absolute against the start-up directory; a bare name (found on
/// `PATH`) falls back to the running executable's path.
pub fn absolute_argv0(argv0: &Path, cwd: &Path, exe: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    if argv0.is_absolute() {
        return argv0.to_path_buf();
    }
    if argv0.components().count() > 1 {
        return cwd.join(argv0);
    }
    exe().unwrap_or_else(|| cwd.join(argv0))
}

/// Refuses an upgrade binary that someone other than root or this process's user (`euid`) could have replaced, and
/// returns its canonical path (the one to start). The path is canonicalized (symlinks resolved); then the file must
/// be a regular file owned by root or `euid` and not writable by group or others, and every directory from `/` down
/// to it owned by root or `euid` and not writable by group or others, unless it is root-owned and sticky (such as
/// `/tmp`, where nobody else may replace an entry). The error says why.
///
/// The check and the start are two steps: whoever may replace the file between them passed this check (root or
/// `euid`). A start by descriptor (`fexecve` on the checked file) would close that gap; it waits for
/// `ircu3_platform` to offer one.
pub fn check_binary(path: &Path, euid: u32) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let canonical = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let shown = canonical.display();
    let meta = std::fs::metadata(&canonical).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    if meta.uid() != 0 && meta.uid() != euid {
        return Err(format!(
            "{shown} is owned by uid {}, not by root or this process's user (uid {euid})",
            meta.uid()
        ));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "{shown} is writable by group or others (mode {:o}); chmod 755 it",
            meta.mode() & 0o7777
        ));
    }
    for dir in canonical.ancestors().skip(1) {
        let dir_meta = std::fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let (uid, mode) = (dir_meta.uid(), dir_meta.mode());
        if uid != 0 && uid != euid {
            return Err(format!(
                "{shown} is in directory {} owned by uid {uid}, not by root or this process's user (uid {euid})",
                dir.display()
            ));
        }
        let sticky_root = uid == 0 && mode & 0o1000 != 0;
        if mode & 0o022 != 0 && !sticky_root {
            return Err(format!(
                "{shown} is in directory {} that group or others may write (mode {:o})",
                dir.display(),
                mode & 0o7777
            ));
        }
    }
    Ok(canonical)
}

/// Whether process `pid` (the predecessor, this process's parent: [`super::new::take_over`] declines an offer from
/// any other) has ended, waiting at most `within`. A parent pid other than `pid` means it has: this process was
/// re-parented when it died. Otherwise its pidfd on Linux, elsewhere the parent pid again until `within`. Blocking.
///
/// The pidfd is opened by pid here, not when this process started (`ircu3_platform` opens and waits in one call): if
/// the predecessor dies and its pid is reused in between, the wait watches the wrong process and times out, so the
/// successor gives up rather than taking over from a live one.
pub fn predecessor_gone(pid: u32, within: Duration) -> bool {
    if std::os::unix::process::parent_id() != pid {
        return true;
    }
    match ircu3_platform::pidfd_wait(pid, within) {
        Ok(dead) => dead,
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            let step = Duration::from_millis(10);
            let mut waited = Duration::ZERO;
            while waited < within {
                if std::os::unix::process::parent_id() != pid {
                    return true;
                }
                std::thread::sleep(step);
                waited += step;
            }
            std::os::unix::process::parent_id() != pid
        }
        Err(e) => {
            tracing::warn!(target: TARGET, pid, error = %e, "cannot watch the old process");
            false
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rw-process-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_pidfile_is_replaced_whole() {
        let dir = temp_dir("pidfile");
        let path = dir.join("rustworld.pid");
        write_pidfile(&path, 41).unwrap();
        write_pidfile(&path, 4242).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "4242\n");
        // No temporary file is left behind.
        assert_eq!(entries(&dir), ["rustworld.pid"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_wait_for_a_seed_extends_the_start_timeout_and_says_why() {
        let mut sent = Vec::new();
        let mut notice = SeedWaitNotice::new(|m: &str| sent.push(m.to_string()));
        notice.tick();
        notice.tick();
        notice.ready();
        assert_eq!(
            sent,
            [
                "STATUS=waiting for a network config from a seed\nEXTEND_TIMEOUT_USEC=30000000",
                "EXTEND_TIMEOUT_USEC=30000000",
                "READY=1\nSTATUS=",
            ]
        );
        // Each extension outlasts the rounds between them.
        assert!(SEED_WAIT_EXTEND > 2 * SEED_WAIT_NOTIFY_EVERY);
        // Without a wait, READY=1 alone.
        let mut sent = Vec::new();
        SeedWaitNotice::new(|m: &str| sent.push(m.to_string())).ready();
        assert_eq!(sent, ["READY=1"]);
    }

    #[test]
    fn temporary_names_are_random() {
        let path = Path::new("/run/rustworld.pid");
        let (a, b) = (temp_name(path, "tmp"), temp_name(path, "tmp"));
        assert_ne!(a, b);
        let a = a.to_string_lossy().into_owned();
        assert!(a.starts_with("/run/rustworld.pid.tmp-"), "{a}");
        assert_eq!(a.len(), "/run/rustworld.pid.tmp-".len() + 16, "{a}");
    }

    #[test]
    fn the_pidfile_write_follows_no_symlink() {
        let dir = temp_dir("pidfile-link");
        let victim = dir.join("victim");
        std::fs::write(&victim, "precious\n").unwrap();
        let path = dir.join("rustworld.pid");
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        write_pidfile(&path, 77).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "77\n");
        assert!(
            !std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pidfile_directory_is_checked() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("pidfile-dir");
        let path = dir.join("rustworld.pid");
        assert_eq!(check_pidfile_dir(&path), Ok(()));
        assert!(entries(&dir).is_empty(), "the probe stayed");
        let e = check_pidfile_dir(&dir.join("missing/rustworld.pid")).unwrap_err();
        assert!(e.contains("the pidfile cannot be written there"), "{e}");
        if ircu3_platform::effective_uid() != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let e = check_pidfile_dir(&path).unwrap_err();
            assert!(e.contains("rustworld.pid"), "{e}");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_default_binary_is_the_absolute_argv0() {
        let cwd = Path::new("/srv/rustworld");
        let exe = || Some(PathBuf::from("/proc-exe/rustworld"));
        assert_eq!(
            absolute_argv0(Path::new("/usr/local/bin/rustworld"), cwd, exe),
            PathBuf::from("/usr/local/bin/rustworld")
        );
        assert_eq!(
            absolute_argv0(Path::new("bin/rustworld"), cwd, exe),
            PathBuf::from("/srv/rustworld/bin/rustworld")
        );
        assert_eq!(
            absolute_argv0(Path::new("rustworld"), cwd, exe),
            PathBuf::from("/proc-exe/rustworld")
        );
        assert_eq!(
            absolute_argv0(Path::new("rustworld"), cwd, || None),
            PathBuf::from("/srv/rustworld/rustworld")
        );
    }

    #[test]
    fn a_binary_others_could_replace_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        let dir = temp_dir("binary");
        let sub = dir.join("bin");
        std::fs::create_dir(&sub).unwrap();
        mode(&dir, 0o755);
        mode(&sub, 0o755);
        let bin = sub.join("rustworld-next");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        mode(&bin, 0o755);
        let euid = ircu3_platform::effective_uid();
        let canonical = std::fs::canonicalize(&bin).unwrap();
        assert_eq!(check_binary(&bin, euid), Ok(canonical.clone()));
        // A symlink is followed: the canonical path is checked and returned.
        let link = sub.join("current");
        std::os::unix::fs::symlink(&bin, &link).unwrap();
        assert_eq!(check_binary(&link, euid), Ok(canonical.clone()));
        // Owned by someone else (as seen from another uid); root's files are always accepted.
        if euid != 0 {
            let e = check_binary(&bin, euid + 1).unwrap_err();
            assert!(e.contains("owned by uid"), "{e}");
        }
        mode(&bin, 0o775);
        let e = check_binary(&bin, euid).unwrap_err();
        assert!(e.contains("writable by group or others"), "{e}");
        mode(&bin, 0o755);
        // Every directory on the way counts, not only the file's own.
        for d in [&sub, &dir] {
            mode(d, 0o777);
            let e = check_binary(&bin, euid).unwrap_err();
            assert!(
                e.contains(&format!(
                    "in directory {}",
                    std::fs::canonicalize(d).unwrap().display()
                )),
                "{e}"
            );
            // Sticky helps only a directory root owns.
            mode(d, 0o1777);
            if euid != 0 {
                assert!(check_binary(&bin, euid).is_err());
            }
            mode(d, 0o755);
        }
        assert_eq!(check_binary(&bin, euid), Ok(canonical));
        let e = check_binary(&sub.join("missing"), euid).unwrap_err();
        assert!(e.contains("missing"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_live_parent_is_not_gone() {
        // This process's parent (the test runner) is alive: not gone within a short wait.
        let parent = std::os::unix::process::parent_id();
        assert!(!predecessor_gone(parent, Duration::from_millis(50)));
    }
}
