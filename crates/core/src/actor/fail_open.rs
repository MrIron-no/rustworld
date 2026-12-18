//! Rate limit of the warnings about registration checks the core answered `OK` itself (fail-open).

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;

/// The shortest interval between two warnings about fail-open checks of one instance.
pub const FAIL_OPEN_WARN_EVERY: Duration = Duration::from_secs(10);

/// Rate limit of the "check not delivered; answering OK" warnings: at most one per instance per
/// [`FAIL_OPEN_WARN_EVERY`], carrying the number of fail-open checks since the previous one.
#[derive(Debug, Default)]
pub(super) struct FailOpenWarnings {
    /// Instance → when it was last warned about, and the fail-open checks since (not yet warned about).
    by_instance: BTreeMap<String, (Option<Instant>, u64)>,
}

impl FailOpenWarnings {
    /// Notes one fail-open check of `instance` at `now`. `Some(count)` if a warning is due now, `count` being the
    /// fail-open checks since the previous warning, this one included.
    pub(super) fn note(&mut self, instance: &str, now: Instant) -> Option<u64> {
        let (last, pending) = self.by_instance.entry(instance.to_owned()).or_default();
        *pending += 1;
        if last.is_some_and(|last| now.duration_since(last) < FAIL_OPEN_WARN_EVERY) {
            return None;
        }
        *last = Some(now);
        Some(std::mem::take(pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_open_warnings_are_one_per_instance_per_interval_with_the_count_since() {
        let mut w = FailOpenWarnings::default();
        let t0 = Instant::now();
        assert_eq!(w.note("a", t0), Some(1));
        assert_eq!(w.note("a", t0 + Duration::from_secs(1)), None);
        assert_eq!(w.note("a", t0 + Duration::from_secs(9)), None);
        // Another instance has its own limit.
        assert_eq!(w.note("b", t0 + Duration::from_secs(9)), Some(1));
        assert_eq!(w.note("a", t0 + FAIL_OPEN_WARN_EVERY), Some(3));
        assert_eq!(w.note("a", t0 + Duration::from_secs(19)), None);
        assert_eq!(w.note("a", t0 + Duration::from_secs(25)), Some(2));
    }
}
