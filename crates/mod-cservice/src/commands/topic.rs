//! TOPIC (TOPICCommand.cc 46-104): X sets a registered channel's topic for a user.
//!
//! `TOPIC <#channel> <topic>` runs the channel preamble (50, the empty-channel notice with the name as typed), then
//! refuses a topic over 145 bytes (141) and sets `(<user>) <topic>` as X, the topic its words joined by a space
//! (`assemble(2)`). The limit is on what is sent, `(<user>) <topic>`; GNUWorld's is on the topic as typed (T12, user
//! decision 2026-12-23).

use rustworld_core::Ctx;
use rustworld_mesh::{Action, Source, State};

use crate::Cservice;
use crate::channel::act;
use crate::commands::op::{EmptyName, channel_preamble};
use crate::dispatch::Request;

/// `level::topic` (levels.h 59).
pub const LEVEL_TOPIC: i32 = 50;
/// `MAX_TOPIC_LENGTH` (include/gnuworld_config.h 78).
pub const MAX_TOPIC_LENGTH: usize = 145;
/// `language::topic_max_len` (responses.h 177).
pub const TOPIC_MAX_LEN: i32 = 141;

/// TOPIC `<#channel> <topic>`.
pub async fn topic(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let name = req.words[1];
    let Some(p) = channel_preamble(m, ctx, net, req, name, LEVEL_TOPIC, EmptyName::Typed) else {
        return false;
    };
    let topic = format!("({}) {}", p.user.user_name, req.words[2..].join(" "));
    if topic.len() > MAX_TOPIC_LENGTH {
        let text = m.texts().response(
            Some(p.user.language_id),
            TOPIC_MAX_LEN,
            "ERROR: Topic cannot exceed 145 chars",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let Some(me) = ctx.my_pseudo() else {
        return true;
    };
    act(
        ctx,
        Action::Topic {
            source: Source::PseudoAct(me),
            channel: p.net_name,
            text: topic,
        },
    );
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
