//! What SET changed at run time ([`SetChanges`]), kept so a hot upgrade carries it (ledger H7, user decision
//! 2026-12-20). GNUWorld has no hot upgrade; a reload (or a restart) still starts from the file, as GNUWorld's SET
//! lasts until the process ends.
//!
//! Only what SET changed is kept, as the words it was given: a restored module replays them through the same parsing
//! ([`Settings::replay`]), so each value is what SET made it, and every setting SET did not touch takes the new file's
//! value. `SET GL ON|OFF` is kept here too; the module applies it to the flood state, and on only while the new file
//! enables G-lines, as SET GL ON itself requires.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::Settings;
use crate::cnum::{atof, atoi_u32};

/// The most test variables kept (the six tests have three).
pub const SAVE_MAX_VARIABLES: usize = 16;

/// The longest word kept for a setting, in bytes (an IRC line is at most 512).
pub const SAVE_MAX_WORD: usize = 512;

/// What SET changed, as the words it was given (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetChanges {
    /// SET CC's value.
    pub cc: Option<String>,
    /// SET CM's value (only one taken: within 0 to 1).
    pub cm: Option<String>,
    /// SET NM's value (likewise).
    pub nm: Option<String>,
    /// Each test variable a test took (upper case), with its value.
    pub tests: BTreeMap<String, String>,
    /// SET GL's last change: whether it turned G-lines on.
    pub gl: Option<bool>,
}

impl SetChanges {
    /// Within [`SAVE_MAX_VARIABLES`] and [`SAVE_MAX_WORD`]: a longer word is dropped (it could not have come in one
    /// line), the variables past the limit too.
    pub fn bounded(mut self) -> SetChanges {
        let short = |w: &Option<String>| w.as_ref().is_none_or(|w| w.len() <= SAVE_MAX_WORD);
        for word in [&mut self.cc, &mut self.cm, &mut self.nm] {
            if !short(word) {
                *word = None;
            }
        }
        self.tests = self
            .tests
            .into_iter()
            .filter(|(var, value)| var.len() <= SAVE_MAX_WORD && value.len() <= SAVE_MAX_WORD)
            .take(SAVE_MAX_VARIABLES)
            .collect();
        self
    }
}

impl Settings {
    /// SET CC: `channel_cutoff` with `atoi` (`dronescan.cc` 731-733).
    pub fn set_cc(&mut self, value: &str) {
        self.channel_cutoff = atoi_u32(value);
        self.changed.cc = Some(value.to_owned());
    }

    /// SET CM or NM (`option`): the margin with `atof`, ignored outside 0 to 1 (`dronescan.cc` 734-753); whether it
    /// was taken.
    #[allow(clippy::manual_range_contains)]
    pub fn set_margin(&mut self, option: &str, value: &str) -> bool {
        let v = atof(value);
        // Not `contains`: GNUWorld's comparisons let a NaN through.
        if v < 0.0 || v > 1.0 {
            return false;
        }
        if option == "CM" {
            self.channel_margin = v;
            self.changed.cm = Some(value.to_owned());
        } else {
            self.nick_margin = v;
            self.changed.nm = Some(value.to_owned());
        }
        true
    }

    /// SET of a test variable (`var` upper case): the test that took it, or `None` (see
    /// [`Settings::set_test_variable`]).
    pub fn set_variable(&mut self, var: &str, value: &str) -> Option<&'static str> {
        let test = self.set_test_variable(var, value)?;
        self.changed.tests.insert(var.to_owned(), value.to_owned());
        Some(test)
    }

    /// Replays what SET changed in an older process, within the bounds; what SET did not change keeps this config's
    /// value. A variable no test takes is dropped.
    pub fn replay(&mut self, changes: SetChanges) {
        let changes = changes.bounded();
        if let Some(cc) = &changes.cc {
            self.set_cc(cc);
        }
        if let Some(cm) = &changes.cm {
            self.set_margin("CM", cm);
        }
        if let Some(nm) = &changes.nm {
            self.set_margin("NM", nm);
        }
        for (var, value) in &changes.tests {
            self.set_variable(var, value);
        }
        self.changed.gl = changes.gl;
    }
}
