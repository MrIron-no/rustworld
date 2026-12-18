//! Checks of the file sinks for `rustworld check-config`: that the daemon will be able to create its log files.

use std::path::{Path, PathBuf};

use crate::config::{LogConfig, SinkKind};

/// What [`check_file_sinks`] found: warnings to print, and the first error, if any.
#[derive(Debug, Default)]
pub struct FileSinkReport {
    /// Problems that do not stop the daemon by themselves.
    pub warnings: Vec<String>,
    /// A file sink whose log file cannot be created: the daemon would not start.
    pub error: Option<String>,
}

/// Checks every file sink's `path`. A relative path is warned: the daemon resolves it against its working
/// directory (`/` under systemd), not against the config file. For an absolute path the user running the check must
/// be able to create the log file: a probe file is created in its directory, or in the nearest existing parent when
/// the directory is missing (the daemon creates it), and removed again.
pub fn check_file_sinks(cfg: &LogConfig) -> FileSinkReport {
    let mut report = FileSinkReport::default();
    for path in cfg
        .sink
        .iter()
        .filter(|s| s.kind == SinkKind::File)
        .filter_map(|s| s.path.as_deref())
    {
        if path.is_relative() {
            report.warnings.push(format!(
                "file sink {}: a relative path is resolved against the daemon's working directory (/ under \
                 systemd), not against the config file; use an absolute path",
                path.display()
            ));
            continue;
        }
        if report.error.is_none() {
            report.error = probe_dir(path).err();
        }
    }
    report
}

/// Whether the daemon can create log file `path`: its directory exists and a file can be created in it, or the
/// directory is missing and can be created (the appender creates missing directories), which is probed in the nearest
/// directory that exists.
fn probe_dir(path: &Path) -> Result<(), String> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
        _ => PathBuf::from("/"),
    };
    let bad = |what: String| Err(format!("file sink {}: {what}", path.display()));
    let mut existing = dir.as_path();
    loop {
        match std::fs::metadata(existing) {
            Ok(m) if m.is_dir() => break,
            Ok(_) => return bad(format!("{} is not a directory", existing.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match existing.parent() {
                Some(up) => existing = up,
                None => return bad("no part of the path exists".into()),
            },
            Err(e) => return bad(format!("{} cannot be read: {e}", existing.display())),
        }
    }
    let probe = existing.join(format!(".rustworld-log-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) if existing == dir => bad(format!(
            "the log file cannot be created in {}: {e}",
            dir.display()
        )),
        Err(e) => bad(format!(
            "{} does not exist and cannot be created in {}: {e}",
            dir.display(),
            existing.display()
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::config::SinkConfig;

    fn file_sink(path: &Path) -> LogConfig {
        let mut sink = SinkConfig::console();
        sink.kind = SinkKind::File;
        sink.path = Some(path.to_owned());
        LogConfig {
            sink: vec![sink],
            ..LogConfig::default()
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rw-logcheck-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_writable_directory_passes() {
        let dir = temp_dir("ok");
        let report = check_file_sinks(&file_sink(&dir.join("rw.log")));
        assert!(report.error.is_none(), "{:?}", report.error);
        assert!(report.warnings.is_empty());
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "probe left behind"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_directory_that_can_be_created_passes() {
        let dir = temp_dir("missing");
        let report = check_file_sinks(&file_sink(&dir.join("a/b/rw.log")));
        assert!(report.error.is_none(), "{:?}", report.error);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "probe or directory left behind"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_in_the_way_is_an_error() {
        let dir = temp_dir("file");
        std::fs::write(dir.join("f"), b"").unwrap();
        let report = check_file_sinks(&file_sink(&dir.join("f/rw.log")));
        std::fs::remove_dir_all(&dir).unwrap();
        let e = report.error.unwrap();
        assert!(e.contains("is not a directory"), "{e}");
    }

    #[test]
    fn a_read_only_directory_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("ro");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write anyway: then there is nothing to test.
        let writable = std::fs::File::create(dir.join("x")).is_ok();
        let report = check_file_sinks(&file_sink(&dir.join("rw.log")));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if writable {
            return;
        }
        let e = report.error.unwrap();
        assert!(e.contains("the log file cannot be created in"), "{e}");
    }

    #[test]
    fn a_relative_path_is_warned_not_probed() {
        let report = check_file_sinks(&file_sink(Path::new("rustworld.log")));
        assert!(report.error.is_none());
        assert_eq!(report.warnings.len(), 1);
        assert!(
            report.warnings[0].contains("working directory"),
            "{:?}",
            report.warnings
        );
    }
}
