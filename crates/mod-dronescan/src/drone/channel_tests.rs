//! The six channel tests (GNUWorld's `*Test.cc`), each a [`ChannelTest`] of weight 10.
//!
//! A test says whether a channel looks **normal**; the weights of the tests that fail add up to the channel's vote
//! (see [`super::Detector::verdict`]). They run in GNUWorld's order, by name:
//!
//! | Test | Fails when | Variable |
//! |---|---|---|
//! | ABNORMALS | the share of abnormal members is above `channel_margin` | (`channel_margin`, SET CM) |
//! | COMMONREAL | `realCutoff` or more members share one real name (compared exactly) | `realCutoff` |
//! | HASALLOP | every member is opped | |
//! | HASOP | no member is opped | |
//! | MAXCHANS | fewer than 3 members are in `maxChans` or more channels | `maxChans` |
//! | RANGE | the range of the members' scores is at most `channelRange` | `channelRange` |
//!
//! RANGE keeps GNUWorld's way of finding the lowest score: a score of 0 (a client never scored) restarts it. Its
//! variable is read as a number with a fraction, where GNUWorld's `atoi` cut `0.2` to 0.

use std::collections::BTreeMap;

use rustworld_mesh::{Channel, State};

use super::score::{Scores, is_normal, score_of};
use crate::config;

/// The weight of every test (GNUWorld registers each with 10).
pub const WEIGHT: u32 = 10;

/// What a test sees.
pub struct TestCx<'a> {
    /// The network.
    pub net: &'a State,
    /// The client scores.
    pub scores: &'a Scores,
    /// ABNORMALS' threshold (GNUWorld's `channelMargin`).
    pub channel_margin: f64,
}

/// The answer of [`ChannelTest::set_variable`].
#[derive(Debug, Clone, PartialEq)]
pub enum SetVariable {
    /// The test has no variable of that name.
    NotMine,
    /// The variable was set.
    Set,
    /// The variable is the test's, but the value is not one it takes: why.
    Invalid(String),
}

/// One channel test.
pub trait ChannelTest: std::fmt::Debug + Send + Sync {
    /// Its name, upper case.
    fn name(&self) -> &'static str;
    /// What it checks (GNUWorld's description).
    fn description(&self) -> &'static str;
    /// The weight it adds to the vote when it fails.
    fn weight(&self) -> u32 {
        WEIGHT
    }
    /// Whether `channel` passes.
    fn is_normal(&self, cx: &TestCx<'_>, channel: &Channel) -> bool;
    /// Sets the variable `var` (upper case) to `value`, if `var` is this test's.
    fn set_variable(&mut self, _var: &str, _value: &str) -> SetVariable {
        SetVariable::NotMine
    }
    /// Its variable and value for STATUS (`realCutoff: 4`); empty without one.
    fn status(&self) -> String {
        String::new()
    }
}

/// `value` as a count, or why not.
fn count(value: &str) -> Result<u32, SetVariable> {
    value
        .parse()
        .map_err(|_| SetVariable::Invalid(format!("{value} is not a whole number from 0")))
}

/// ABNORMALS: the share of abnormal members.
#[derive(Debug, Clone, Copy, Default)]
pub struct Abnormals;

impl ChannelTest for Abnormals {
    fn name(&self) -> &'static str {
        "ABNORMALS"
    }
    fn description(&self) -> &'static str {
        "Checks for the percentage of normal clients."
    }
    fn is_normal(&self, cx: &TestCx<'_>, channel: &Channel) -> bool {
        if channel.members.is_empty() {
            return true;
        }
        let abnormals = channel
            .members
            .keys()
            .filter(|s| !is_normal(cx.scores, **s))
            .count();
        abnormals as f64 / channel.members.len() as f64 <= cx.channel_margin
    }
}

/// COMMONREAL: members sharing a real name.
#[derive(Debug, Clone, Copy)]
pub struct CommonReal {
    /// How many members sharing one real name fail the channel (`realCutoff`).
    pub real_cutoff: u32,
}

impl ChannelTest for CommonReal {
    fn name(&self) -> &'static str {
        "COMMONREAL"
    }
    fn description(&self) -> &'static str {
        "Checks for common realnames"
    }
    fn is_normal(&self, cx: &TestCx<'_>, channel: &Channel) -> bool {
        let mut realnames: BTreeMap<&str, u32> = BTreeMap::new();
        for user in channel.members.keys().filter_map(|s| cx.net.users.get(s)) {
            *realnames.entry(user.realname.as_str()).or_default() += 1;
        }
        realnames.values().all(|&n| n < self.real_cutoff)
    }
    fn set_variable(&mut self, var: &str, value: &str) -> SetVariable {
        if var != "REALCUTOFF" {
            return SetVariable::NotMine;
        }
        match count(value) {
            Ok(n) => {
                self.real_cutoff = n;
                SetVariable::Set
            }
            Err(e) => e,
        }
    }
    fn status(&self) -> String {
        format!("realCutoff: {}", self.real_cutoff)
    }
}

/// HASALLOP: every member opped.
#[derive(Debug, Clone, Copy, Default)]
pub struct HasAllOp;

impl ChannelTest for HasAllOp {
    fn name(&self) -> &'static str {
        "HASALLOP"
    }
    fn description(&self) -> &'static str {
        "Checks if a channel has all ops."
    }
    fn is_normal(&self, _cx: &TestCx<'_>, channel: &Channel) -> bool {
        channel.members.values().any(|m| !m.op)
    }
}

/// HASOP: no member opped.
#[derive(Debug, Clone, Copy, Default)]
pub struct HasOp;

impl ChannelTest for HasOp {
    fn name(&self) -> &'static str {
        "HASOP"
    }
    fn description(&self) -> &'static str {
        "Checks if a channel has no ops."
    }
    fn is_normal(&self, _cx: &TestCx<'_>, channel: &Channel) -> bool {
        channel.members.values().any(|m| m.op)
    }
}

/// MAXCHANS: members in few channels.
#[derive(Debug, Clone, Copy)]
pub struct MaxChans {
    /// The channel count from which a member counts as normal (`maxChans`).
    pub max_chans: u32,
}

/// How many members in `max_chans` or more channels make MAXCHANS pass (GNUWorld's constant).
const MAXCHANS_NORMALS: usize = 3;

impl ChannelTest for MaxChans {
    fn name(&self) -> &'static str {
        "MAXCHANS"
    }
    fn description(&self) -> &'static str {
        "Checks the max channel membership of a channel."
    }
    fn is_normal(&self, cx: &TestCx<'_>, channel: &Channel) -> bool {
        let wanted = usize::try_from(self.max_chans).unwrap_or(usize::MAX);
        channel
            .members
            .keys()
            .filter_map(|s| cx.net.users.get(s))
            .filter(|u| u.channels.len() >= wanted)
            .count()
            >= MAXCHANS_NORMALS
    }
    fn set_variable(&mut self, var: &str, value: &str) -> SetVariable {
        if var != "MAXCHANS" {
            return SetVariable::NotMine;
        }
        match count(value) {
            Ok(n) => {
                self.max_chans = n;
                SetVariable::Set
            }
            Err(e) => e,
        }
    }
    fn status(&self) -> String {
        format!("maxChans: {}", self.max_chans)
    }
}

/// RANGE: the spread of the members' scores.
#[derive(Debug, Clone, Copy)]
pub struct Range {
    /// The score range a channel must exceed to pass (`channelRange`).
    pub channel_range: f64,
}

/// The lowest and highest score of `channel`'s members, as GNUWorld finds them: both start at 0, and a score of 0, or
/// a lowest score still 0, sets the lowest.
pub fn score_range(scores: &Scores, channel: &Channel) -> (f64, f64) {
    let (mut min, mut max) = (0.0f64, 0.0f64);
    for session in channel.members.keys() {
        let score = score_of(scores, *session);
        if score < min || min == 0.0 {
            min = score;
        }
        if score > max {
            max = score;
        }
    }
    (min, max)
}

impl ChannelTest for Range {
    fn name(&self) -> &'static str {
        "RANGE"
    }
    fn description(&self) -> &'static str {
        "Checks the entropy range."
    }
    fn is_normal(&self, cx: &TestCx<'_>, channel: &Channel) -> bool {
        let (min, max) = score_range(cx.scores, channel);
        max - min > self.channel_range
    }
    fn set_variable(&mut self, var: &str, value: &str) -> SetVariable {
        if var != "CHANNELRANGE" {
            return SetVariable::NotMine;
        }
        match value.parse::<f64>() {
            Ok(v) if (0.0..=1.0).contains(&v) => {
                self.channel_range = v;
                SetVariable::Set
            }
            _ => SetVariable::Invalid(format!("{value} is not a number from 0 to 1")),
        }
    }
    fn status(&self) -> String {
        format!("channelRange: {}", self.channel_range)
    }
}

/// The six tests with the variables of `[tests]`, in GNUWorld's order (by name).
pub fn battery(vars: &config::Tests) -> Vec<Box<dyn ChannelTest>> {
    vec![
        Box::new(Abnormals),
        Box::new(CommonReal {
            real_cutoff: vars.real_cutoff,
        }),
        Box::new(HasAllOp),
        Box::new(HasOp),
        Box::new(MaxChans {
            max_chans: vars.max_chans,
        }),
        Box::new(Range {
            channel_range: vars.channel_range,
        }),
    ]
}
