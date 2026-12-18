//! The permission warnings of the config files: `rustworld.toml` and every enabled module file, owner, writable by
//! others, and readable by others when it holds a database URL.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::config::{file_warnings, load};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh, empty directory under the system temp dir, unique per test call.
fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "rustworld-config-perms-{}-{tag}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, contents: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::write(&path, contents).unwrap();
    path
}

const BASE: &str = r#"
[member]
name = "uworld.undernet.org"
id = 900
cert = "/etc/rustworld/member.crt"
key = "/etc/rustworld/member.key"
network_config = "/etc/rustworld/network.toml"

[database.cservice]
url = "postgres://rustworld@localhost/cservice"
"#;

fn module(instance: &str, config: &str, extra: &str) -> String {
    format!(
        "\n[[module]]\ninstance = \"{instance}\"\nkind = \"debug\"\nconfig = \"{config}\"\n{extra}\n"
    )
}

/// `rustworld.toml` names a binary the daemon executes (`[upgrade] binary`): one others could change is warned about.
#[test]
fn a_config_file_others_could_change_is_warned_about() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("config-perms");
    // No [database.*]: no URL, so being readable is fine.
    let core = write(
        &dir,
        "rustworld.toml",
        &BASE.replace(
            "[database.cservice]\nurl = \"postgres://rustworld@localhost/cservice\"\n",
            "",
        ),
    );
    let loaded = load(&core).unwrap();
    std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o644)).unwrap();
    let euid = owner(&core);
    assert!(file_warnings(&loaded, &core, euid).is_empty());
    for mode in [0o660, 0o646] {
        std::fs::set_permissions(&core, std::fs::Permissions::from_mode(mode)).unwrap();
        let w = file_warnings(&loaded, &core, euid);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("writable by group or others"), "{w:?}");
    }
    std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o644)).unwrap();
    if euid != 0 {
        let w = file_warnings(&loaded, &core, euid + 1);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains(&format!("owned by uid {euid}")), "{w:?}");
    }
    assert!(file_warnings(&loaded, &dir.join("missing.toml"), euid).is_empty());
}

/// A file holding a database URL (rustworld.toml's `[database.*]`, a module file's `[core.database]`) that group or
/// others can read is warned about; every enabled module file is checked like rustworld.toml.
#[test]
fn files_holding_a_database_url_others_can_read_are_warned_about() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let dir = temp_dir("url-perms");
    let own = write(
        &dir,
        "own.toml",
        "[core.database]\nurl = \"postgres://u:s3cr3t@h/db\"\n",
    );
    let plain = write(&dir, "plain.toml", "");
    let off = write(&dir, "off.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}{}",
            module("own", "own.toml", ""),
            module("plain", "plain.toml", ""),
            module("off", "off.toml", "enabled = false"),
        ),
    );
    let loaded = load(&core).unwrap();
    let euid = owner(&core);
    for path in [&core, &own, &plain, &off] {
        mode(path, 0o600);
    }
    assert!(file_warnings(&loaded, &core, euid).is_empty());

    // Readable: warned for the files holding a URL only.
    for path in [&core, &own, &plain, &off] {
        mode(path, 0o644);
    }
    let w = file_warnings(&loaded, &core, euid);
    assert_eq!(w.len(), 2, "{w:?}");
    for (w, path) in w.iter().zip([&core, &own]) {
        assert!(w.starts_with(&path.display().to_string()), "{w}");
        assert!(w.contains("readable by others"), "{w}");
        assert!(w.contains("database URL"), "{w}");
        assert!(!w.contains("s3cr3t"), "{w}");
    }
    // Group read (root:rustworld 0640) is fine.
    mode(&core, 0o640);
    let w = file_warnings(&loaded, &core, euid);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with(&own.display().to_string()), "{w:?}");

    // A module file others can write is warned about like rustworld.toml; a disabled one is not read.
    for path in [&core, &own] {
        mode(path, 0o600);
    }
    mode(&plain, 0o666);
    mode(&off, 0o666);
    let w = file_warnings(&loaded, &core, euid);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with(&plain.display().to_string()), "{w:?}");
    assert!(w[0].contains("writable by group or others"), "{w:?}");
    assert!(w[0].contains("plain"), "{w:?}");
    if euid != 0 {
        let w = file_warnings(&loaded, &core, euid + 1);
        // Owner warnings for all three read files, and plain's writable one.
        assert_eq!(w.len(), 4, "{w:?}");
    }
}

fn owner(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).unwrap().uid()
}
