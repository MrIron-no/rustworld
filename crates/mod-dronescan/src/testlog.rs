//! The instance's log records in tests: what the console channel's irc sink would post ([`console`]).
//!
//! A process-wide subscriber ([`install`]) keeps each record under `module::dronescan` on the thread that logged it, so
//! tests running side by side on other threads never see each other's records. A test that sets its own default
//! subscriber passes its events on with [`record`].

use std::cell::RefCell;
use std::sync::Once;

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// The instance's target in the tests (`Ctx::new_for_test*` with instance `dronescan`).
const TARGET: &str = "module::dronescan";

/// A record of the instance: its full target, level and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub target: String,
    pub level: Level,
    pub text: String,
}

thread_local! {
    static SEEN: RefCell<Vec<Record>> = const { RefCell::new(Vec::new()) };
}

struct Message(Option<String>);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = Some(format!("{value:?}"));
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = Some(value.to_owned());
        }
    }
}

struct Capture;

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        record(event);
    }
}

/// Keeps `event` when it is a record of the instance.
pub(crate) fn record(event: &Event<'_>) {
    let meta = event.metadata();
    let target = meta.target();
    if target != TARGET && !target.starts_with("module::dronescan::") {
        return;
    }
    let mut message = Message(None);
    event.record(&mut message);
    let record = Record {
        target: target.to_owned(),
        level: *meta.level(),
        text: message.0.unwrap_or_default(),
    };
    SEEN.with(|s| s.borrow_mut().push(record));
}

/// Installs the process-wide subscriber, once.
pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Another test binary's subscriber may be in place already; this crate's tests set none.
        let _ = tracing::subscriber::set_global_default(Registry::default().with(Capture));
    });
}

/// The records this thread logged since the last call.
pub(crate) fn take() -> Vec<Record> {
    install();
    SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// The records since the last call that the console channel's sink forwards ([`crate::console::log_channel`]), each
/// as `[D] `, `[I] `, `[W] ` or `[E] ` (its level) and the text.
pub(crate) fn console() -> Vec<String> {
    console_at(Level::TRACE)
}

/// [`console`] with the sink capped at `cap` (`[core.log] level`): the records at `cap` or above.
pub(crate) fn console_at(cap: Level) -> Vec<String> {
    let config = crate::config::Config::parse(&toml::Table::new()).unwrap();
    let channel = crate::console::log_channel(&config);
    take()
        .into_iter()
        // tracing orders the more verbose levels higher.
        .filter(|r| forwards(&channel, &r.target) && r.level <= cap)
        .map(|r| format!("{}{}", prefix(r.level), r.text))
        .collect()
}

/// Whether `channel` forwards a record with `target`, as the core's irc sink matches its targets and exclusions.
pub(crate) fn forwards(channel: &rustworld_core::LogChannel, target: &str) -> bool {
    let below = |sub: &String| format!("{TARGET}::{sub}");
    let matches = |prefix: &str| {
        target
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    };
    if channel.exclude.iter().any(|s| matches(&below(s))) {
        return false;
    }
    channel.targets.is_empty() || channel.targets.iter().any(|s| matches(&below(s)))
}

/// The short level of a test line.
fn prefix(level: Level) -> &'static str {
    if level == Level::ERROR {
        "[E] "
    } else if level == Level::WARN {
        "[W] "
    } else if level == Level::INFO {
        "[I] "
    } else {
        "[D] "
    }
}
