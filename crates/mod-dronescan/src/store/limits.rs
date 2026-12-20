//! The lengths GNUWorld's tables allow (`doc/dronescan.sql`, `varchar(n)`), enforced on every SPAM write before the
//! database is touched (ledger P54, user decision 2026-12-20), and by migration 0004's CHECKs. PostgreSQL counts a
//! `varchar(n)` in characters, so these do. A value over its limit is [`StoreError::Invalid`], which the commands
//! answer with GNUWorld's reply for a failed write of the object; nothing changes. The `text` columns (an event's
//! param and description, its exclusion pattern, a rule's description, an action's reason and its override) have no
//! limit, as in GNUWorld.

use super::spam::{MonitoredChannel, SpamAction, SpamEvent, SpamRule};
use super::spies::SpyClient;
use super::{Result, StoreError};

/// `spam_events.name`, `spam_rules.name`, `spam_actions.name`.
pub const NAME: usize = 100;
/// `spam_exclusions.value`.
pub const EXCLUSION_VALUE: usize = 200;
/// `monitored_channels.name`, `spam_rule_channels.channel_name`.
pub const CHANNEL: usize = 200;
/// `spyclients.nickname`.
pub const SPY_NICK: usize = 30;
/// `spyclients.username`.
pub const SPY_IDENT: usize = 20;
/// `spyclients.hostname`.
pub const SPY_HOST: usize = 100;
/// `spyclients.ip`.
pub const SPY_IP: usize = 45;
/// `spyclients.realname`.
pub const SPY_REALNAME: usize = 50;
/// `spyclients.account`.
pub const SPY_ACCOUNT: usize = 20;
/// `spyclients.modes`.
pub const SPY_MODES: usize = 20;

/// `Invalid` when `value` is longer than `max` characters.
pub fn fits(column: &str, value: &str, max: usize) -> Result<()> {
    if value.chars().count() > max {
        return Err(StoreError::Invalid(format!(
            "{column} is longer than {max} characters"
        )));
    }
    Ok(())
}

/// An event's name.
pub fn event(e: &SpamEvent) -> Result<()> {
    fits("spam_events.name", &e.name, NAME)
}

/// A rule's name.
pub fn rule(r: &SpamRule) -> Result<()> {
    fits("spam_rules.name", &r.name, NAME)
}

/// An action's name.
pub fn action(a: &SpamAction) -> Result<()> {
    fits("spam_actions.name", &a.name, NAME)
}

/// An exclusion's value.
pub fn exclusion(value: &str) -> Result<()> {
    fits("spam_exclusions.value", value, EXCLUSION_VALUE)
}

/// A monitored channel's name.
pub fn monitored(c: &MonitoredChannel) -> Result<()> {
    fits("monitored_channels.name", &c.name, CHANNEL)
}

/// A rule's channel.
pub fn rule_channel(channel: &str) -> Result<()> {
    fits("spam_rule_channels.channel_name", channel, CHANNEL)
}

/// A spy client's fields.
pub fn spy(s: &SpyClient) -> Result<()> {
    fits("spy_clients.nick", &s.nick, SPY_NICK)?;
    fits("spy_clients.ident", &s.ident, SPY_IDENT)?;
    fits("spy_clients.host", &s.host, SPY_HOST)?;
    fits("spy_clients.ip", &s.ip, SPY_IP)?;
    fits("spy_clients.realname", &s.realname, SPY_REALNAME)?;
    fits(
        "spy_clients.account",
        s.account().unwrap_or_default(),
        SPY_ACCOUNT,
    )?;
    fits("spy_clients.modes", &s.modes, SPY_MODES)
}
