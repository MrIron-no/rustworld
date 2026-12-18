//! Reserved targets: `module::*` and `audit::*` events reach the sinks and subscriptions only when emitted through
//! `rustworld_log::runtime::emit`.

#![allow(clippy::unwrap_used)]

use rustworld_log::config::LogConfig;
use rustworld_log::runtime::{emit, emit_message};
use rustworld_log::subscribe::LogRecord;
use tokio::sync::mpsc::Receiver;
use tracing::{Dispatch, Level};

fn drain(rx: &mut Receiver<LogRecord>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(r) = rx.try_recv() {
        out.push(format!("{} {}", r.target, r.text));
    }
    out
}

#[test]
fn forged_module_targets_are_dropped_before_subscriptions() {
    let (sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    let dispatch = Dispatch::new(sub);
    let subscriber = handle.take_subscriber().unwrap();
    let (_s, mut rx) = subscriber.subscribe("ccontrol", Level::INFO);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::warn!(target: "module::ccontrol", "forged");
        tracing::warn!(target: "module::ccontrol::limits", "forged child");
        emit_message("module::ccontrol", Level::WARN, "real");
        emit_message("module::ccontrol::limits", Level::INFO, "real child");
    });
    assert_eq!(
        drain(&mut rx),
        [
            "module::ccontrol real",
            "module::ccontrol::limits real child"
        ]
    );
}

#[test]
fn forged_audit_and_module_targets_reach_no_sink() {
    let dir = std::env::temp_dir().join(format!("rw-reserved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rw.log");
    let src = format!(
        "[logging]\ndefault = \"info\"\n[[logging.sink]]\nkind = \"file\"\npath = {:?}\nformat = \"json\"\nrotation = \"never\"\n",
        path.display().to_string()
    );
    #[derive(serde::Deserialize)]
    struct Root {
        logging: LogConfig,
    }
    let cfg = toml::from_str::<Root>(&src).unwrap().logging;
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info!(target: "audit::ops", "forged audit");
        tracing::info!(target: "audit", "forged bare audit");
        tracing::info!(target: "module", "forged bare module");
        tracing::info!(target: "module::ops", "forged module");
        tracing::info!(target: "auditor", "not reserved");
        emit(
            "audit::ops",
            Level::INFO,
            &["message", "actor"],
            [Some(&"real audit"), Some(&"alice")],
        );
    });
    drop(dispatch);
    drop(handle);
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!text.contains("forged"), "{text}");
    assert!(text.contains("not reserved"), "{text}");
    assert!(text.contains("real audit"), "{text}");
}
