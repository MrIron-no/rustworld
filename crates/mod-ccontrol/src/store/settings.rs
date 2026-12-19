//! The runtime settings (`ccontrol.settings`), how their stored text is parsed, and how the store writes them.

use std::sync::Arc;
use std::time::Duration;

use rustworld_util::time::{format_duration, parse_duration};

use super::{Result, Store, StoreError};

/// The runtime settings (`ccontrol.settings`), parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How many channel G-lines go out per burst.
    pub gline_burst_count: u32,
    /// The pause between two bursts.
    pub gline_burst_interval: Duration,
    /// How long the automatic clone G-line lasts.
    pub cclones_gline_time: Duration,
    /// Whether G-lines set by others are copied into the G-line table.
    pub sync_network_glines: bool,
    /// GNUWorld's `CClonesTime` (CONFIG `-CClonesTime`), shown by STATUS: the time between announcements per block.
    pub cclones_time: Duration,
    /// GNUWorld's `maxIClones` (CONFIG `-IClones`): the ident limit a group added with LIMITS addisp gets.
    pub max_ident_clones: u32,
    /// GNUWorld's `maxGlineLen` (CONFIG `-GTime`). As in GNUWorld it does not set the length of the automatic G-lines
    /// (that is `cclones_gline_time`, ccontrol.cc:1844); it is kept and shown.
    pub gline_time: Duration,
}

impl Default for Settings {
    /// The values the migration seeds.
    fn default() -> Self {
        Settings {
            gline_burst_count: 5,
            gline_burst_interval: Duration::from_secs(5),
            cclones_gline_time: Duration::from_secs(3600),
            sync_network_glines: true,
            // GNUWorld's seeds (ccontrol.cc:3765-3775).
            cclones_time: Duration::from_secs(60),
            max_ident_clones: 20,
            gline_time: Duration::from_secs(3600),
        }
    }
}

impl Settings {
    /// Sets `key` from its text form and returns the normalised text to store. Counts and durations must be above
    /// zero; durations take the usual `30m` / `1h30m` forms; booleans take `true`/`false`, `yes`/`no`, `on`/`off`
    /// or `1`/`0` in any case. An unknown key or a bad value changes nothing.
    pub fn set(&mut self, key: &str, value: &str) -> Result<String> {
        let bad = |why: String| StoreError::Invalid(format!("{key} = {value:?}: {why}"));
        let duration = || match parse_duration(value) {
            Ok(d) if d.is_zero() => Err(bad("must be longer than zero".to_owned())),
            Ok(d) => Ok(d),
            Err(e) => Err(bad(e.to_string())),
        };
        match key {
            "gline_burst_count" => {
                let n: u32 = value
                    .parse()
                    .map_err(|_| bad("not a whole number".to_owned()))?;
                if n == 0 {
                    return Err(bad("must be at least 1".to_owned()));
                }
                self.gline_burst_count = n;
                Ok(n.to_string())
            }
            "gline_burst_interval" => {
                self.gline_burst_interval = duration()?;
                Ok(format_duration(self.gline_burst_interval))
            }
            "cclones_gline_time" => {
                self.cclones_gline_time = duration()?;
                Ok(format_duration(self.cclones_gline_time))
            }
            "cclones_time" => {
                // Zero is allowed, as in GNUWorld.
                self.cclones_time = parse_duration(value).map_err(|e| bad(e.to_string()))?;
                Ok(format_duration(self.cclones_time))
            }
            "gline_time" => {
                self.gline_time = duration()?;
                Ok(format_duration(self.gline_time))
            }
            "max_ident_clones" => {
                let n: u32 = value
                    .parse()
                    .map_err(|_| bad("not a whole number".to_owned()))?;
                self.max_ident_clones = n;
                Ok(n.to_string())
            }
            "sync_network_glines" => {
                let on = match value.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "on" | "1" => true,
                    "false" | "no" | "off" | "0" => false,
                    _ => return Err(bad("not a boolean".to_owned())),
                };
                self.sync_network_glines = on;
                Ok(on.to_string())
            }
            _ => Err(StoreError::Invalid(format!("unknown setting {key}"))),
        }
    }
}

/// Whether `key` is one of the settings [`Settings`] knows.
pub(super) fn is_setting_key(key: &str) -> bool {
    matches!(
        key,
        "gline_burst_count"
            | "gline_burst_interval"
            | "cclones_gline_time"
            | "sync_network_glines"
            | "cclones_time"
            | "gline_time"
            | "max_ident_clones"
    )
}

impl Store {
    /// The current settings.
    pub fn settings(&self) -> &Settings {
        &self.cache.settings
    }

    /// Sets `key` to `value` (see [`Settings::set`]) and stores the normalised value. An unknown key or a bad value
    /// is `Invalid` and changes nothing.
    pub async fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        let mut settings = self.cache.settings.clone();
        let stored = settings.set(key, value)?;
        sqlx::query(
            "INSERT INTO ccontrol.settings (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(key)
        .bind(stored)
        .execute(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache).settings = settings;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn settings_default_to_the_seed_values() {
        let s = Settings::default();
        assert_eq!(s.gline_burst_count, 5);
        assert_eq!(s.gline_burst_interval, Duration::from_secs(5));
        assert_eq!(s.cclones_gline_time, Duration::from_secs(3600));
        assert!(s.sync_network_glines);
    }

    #[test]
    fn settings_parse_and_normalise() {
        let mut s = Settings::default();
        assert_eq!(s.set("gline_burst_count", "10").unwrap(), "10");
        assert_eq!(s.gline_burst_count, 10);
        assert_eq!(s.set("gline_burst_interval", "90").unwrap(), "1m30s");
        assert_eq!(s.gline_burst_interval, Duration::from_secs(90));
        assert_eq!(s.set("cclones_gline_time", "2H").unwrap(), "2h");
        assert_eq!(s.set("sync_network_glines", "No").unwrap(), "false");
        assert!(!s.sync_network_glines);
        assert_eq!(s.set("sync_network_glines", "on").unwrap(), "true");
        assert!(s.sync_network_glines);
    }

    #[test]
    fn settings_reject_bad_keys_and_values() {
        let mut s = Settings::default();
        for (key, value) in [
            ("bogus", "1"),
            ("gline_burst_count", "x"),
            ("gline_burst_count", "-1"),
            ("gline_burst_count", "0"),
            ("gline_burst_interval", "5x"),
            ("cclones_gline_time", "0"),
            // The length of a G-line without one is the config's `default_gline`, not a setting.
            ("gline_default_time", "1h"),
            ("sync_network_glines", "maybe"),
        ] {
            assert!(
                matches!(s.set(key, value), Err(StoreError::Invalid(_))),
                "{key}={value}"
            );
        }
        assert_eq!(s, Settings::default());
        assert!(!is_setting_key("gline_default_time"));
    }
}
