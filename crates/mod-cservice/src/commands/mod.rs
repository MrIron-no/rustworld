//! The commands that have landed, by name: [`handler`] gives dispatch the one to run.

use crate::dispatch::Handler;

/// The handler of the command `name` (upper case), when its phase has landed.
pub fn handler(_name: &str) -> Option<Handler> {
    None
}
