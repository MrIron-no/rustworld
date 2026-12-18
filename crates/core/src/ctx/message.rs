//! Message helpers: notices, privmsgs, replies to inbound messages and registration check answers.

use rustworld_mesh::{
    Action, ActionId, InboundMessage, InboundTarget, MsgKind, MsgTarget, QueryId, Source,
};

use crate::check::CheckAnswer;

use super::{Ctx, SubmitError};

impl Ctx {
    /// Sends a NOTICE.
    pub fn notice(
        &self,
        source: Source,
        target: MsgTarget,
        text: &str,
    ) -> Result<ActionId, SubmitError> {
        self.submit(Action::Message {
            source,
            target,
            kind: MsgKind::Notice,
            text: text.to_owned(),
        })
    }

    /// Sends a PRIVMSG.
    pub fn privmsg(
        &self,
        source: Source,
        target: MsgTarget,
        text: &str,
    ) -> Result<ActionId, SubmitError> {
        self.submit(Action::Message {
            source,
            target,
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
        })
    }

    /// Answers `msg` with a NOTICE:
    /// - stealth or `secure`: from the server to the sender;
    /// - to a pseudo-user: from that pseudo-user to the sender;
    /// - on a channel: to the channel, from the module's pseudo-user if it has one, else from the server.
    pub fn reply(&self, msg: &InboundMessage, text: &str) -> Result<ActionId, SubmitError> {
        let (source, target) = match &msg.target {
            _ if msg.secure => (Source::Server, MsgTarget::User(msg.from)),
            InboundTarget::Stealth(_) => (Source::Server, MsgTarget::User(msg.from)),
            InboundTarget::Pseudo(s) => (Source::Pseudo(*s), MsgTarget::User(msg.from)),
            InboundTarget::Channel(c) => (
                self.my_pseudo().map_or(Source::Server, Source::Pseudo),
                MsgTarget::Channel(c.clone()),
            ),
        };
        self.notice(source, target, text)
    }

    /// Answers the registration check `query` (from [`crate::NetEvent::RegCheck`]) with `answer`, rendered as the
    /// reply line ircu3 expects. Needs scope `query.answer`.
    pub fn answer_check(
        &self,
        query: QueryId,
        answer: CheckAnswer,
    ) -> Result<ActionId, SubmitError> {
        self.submit(Action::CheckReply {
            query,
            reply: answer.reply_text(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use rustworld_mesh::{Action, InboundTarget, MsgTarget, QueryId, Source};

    use crate::check::CheckAnswer;
    use crate::ctx::tests::{OWN, USER, inbound, notice, submitted};
    use crate::ctx::{Ctx, SubmitError};
    use crate::scope::{Scope, ScopeError};

    #[test]
    fn answer_check_submits_the_reply_text() {
        let (ctx, mut rx) = Ctx::new_for_test("chk", BTreeSet::from([Scope::QueryAnswer]), None);
        let cases = [
            (CheckAnswer::Allow, "OK"),
            (CheckAnswer::Deny("no\r\nway".into()), "NO no  way"),
            (CheckAnswer::Deny(String::new()), "NO Denied"),
            (CheckAnswer::Again("later\0".into()), "AGAIN later"),
        ];
        for (answer, text) in cases {
            let id = ctx.answer_check(QueryId(9), answer).unwrap();
            assert_eq!(
                submitted(&mut rx),
                (
                    id,
                    Action::CheckReply {
                        query: QueryId(9),
                        reply: text.into(),
                    }
                )
            );
        }
    }

    #[test]
    fn answer_check_needs_query_answer() {
        let (ctx, mut rx) = Ctx::new_for_test("chk", BTreeSet::new(), None);
        assert!(matches!(
            ctx.answer_check(QueryId(1), CheckAnswer::Allow),
            Err(SubmitError::Scope(ScopeError::NotGranted { .. }))
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn reply_to_stealth_is_server_notice_to_sender() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        let id = ctx
            .reply(&inbound(InboundTarget::Stealth("Debug".into()), true), "ok")
            .unwrap();
        assert_eq!(
            submitted(&mut rx),
            (id, notice(Source::Server, MsgTarget::User(USER)))
        );
    }

    #[test]
    fn reply_to_secure_message_is_server_notice_even_via_pseudo() {
        let (ctx, mut rx) =
            Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), Some(OWN));
        ctx.reply(&inbound(InboundTarget::Pseudo(OWN), true), "ok")
            .unwrap();
        assert_eq!(
            submitted(&mut rx).1,
            notice(Source::Server, MsgTarget::User(USER))
        );
    }

    #[test]
    fn reply_to_pseudo_is_notice_from_that_pseudo() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::Pseudo]), Some(OWN));
        ctx.reply(&inbound(InboundTarget::Pseudo(OWN), false), "ok")
            .unwrap();
        assert_eq!(
            submitted(&mut rx).1,
            notice(Source::Pseudo(OWN), MsgTarget::User(USER))
        );
    }

    #[test]
    fn reply_to_channel_uses_pseudo_else_server() {
        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::Pseudo]), Some(OWN));
        ctx.reply(&inbound(InboundTarget::Channel("#c".into()), false), "ok")
            .unwrap();
        assert_eq!(
            submitted(&mut rx).1,
            notice(Source::Pseudo(OWN), MsgTarget::Channel("#c".into()))
        );

        let (ctx, mut rx) = Ctx::new_for_test("dbg", BTreeSet::from([Scope::ServerNotice]), None);
        ctx.reply(&inbound(InboundTarget::Channel("#c".into()), false), "ok")
            .unwrap();
        assert_eq!(
            submitted(&mut rx).1,
            notice(Source::Server, MsgTarget::Channel("#c".into()))
        );
    }
}
