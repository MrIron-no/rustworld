//! The phase 5 audit fixes and user decisions (2026-12-23) of X's presence: the enforcement notices in the
//! recipient's language (T12), the sweep after a resync, the re-burst's join count, the hot upgrade's parts (T18),
//! X never deopping itself, and a part marking the channel used.

use super::*;
use crate::channel::responses;

/// T12 (user decision 2026-12-23): `OnChannelModeO`'s notices (cservice.cc 4233-4314, hard-coded English there) are
/// looked up in the recipient's language, GNUWorld's text the default; a client not logged in gets English.
#[tokio::test]
async fn enforcement_notices_in_the_recipients_language() {
    let rows: Vec<String> = responses::DEFAULTS
        .iter()
        .map(|(id, text)| {
            let args = " %s".repeat(text.matches("%s").count());
            format!("(5, {id}, 'fr{id}{args}', 0, 0)")
        })
        .collect();
    let setup = format!(
        "INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES {}",
        rows.join(", ")
    );
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-a", 2, true, false)
        .member("#cs-a", 3, true, false)
        .build();
    let Some((mut m, ctx, log, net, _db)) = started("enforce_lang", &setup, net).await else {
        return;
    };
    let id = chan(&m, "#cs-a");
    m.cache.channel_mut(id).unwrap().rt.in_chan = true;
    let alice = user_id(&m, "alice");
    m.cache.bind(ALICE, alice, 1);
    m.cache.user_mut(alice).unwrap().record.language_id = 5;
    m.cache.channel_mut(id).unwrap().record.flags =
        channel_flags::F_NOOP | channel_flags::F_STRICTOP;
    deliver(&mut m, &ctx, &net, opped(BOB, Some(ALICE)), 1).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(ALICE, "fr1004 #cs-a"),
            notice(ALICE, "fr1005 #cs-a"),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["bob", "alice"]),
        ]
    );
    // The setter not logged in: English, the default.
    m.cache.unbind(ALICE);
    m.cache.channel_mut(id).unwrap().record.flags = 0;
    let carol = user_id(&m, "carol");
    m.cache.bind(CAROL, carol, 1);
    m.cache.user_mut(carol).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    deliver(&mut m, &ctx, &net, opped(CAROL, Some(ALICE)), 2).await;
    assert_eq!(
        acts(&log).await,
        [
            notice(
                ALICE,
                "The user carol (carol) has been suspended by a CService Administrator."
            ),
            mode(Source::PseudoAct(ME), "#cs-a", "-oo", &["carol", "alice"]),
        ]
    );
}
