//! ADDEXCEPTIONALCHANNEL and REMEXCEPTIONALCHANNEL: the channels the join-flood G-lines leave alone.

use rustworld_core::BoxFuture;

use super::{CommandCtx, Reply, now_ms};

/// The one argument of a channel command when it names a channel (`#` first), or the reply refusing it.
fn channel_arg(cx: &CommandCtx<'_>) -> Result<String, Reply> {
    let [name] = cx.args else {
        return Err(cx.usage());
    };
    if !name.starts_with('#') {
        return Err(vec!["Channel name must start with #".to_owned()]);
    }
    Ok(name.clone())
}

/// ADDEXCEPTIONALCHANNEL <#channel>.
pub(super) fn addexceptionalchannel_command<'a>(
    cx: &'a mut CommandCtx<'_>,
) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let name = match channel_arg(cx) {
            Ok(name) => name,
            Err(reply) => return reply,
        };
        if cx.store.is_exceptional(&name) {
            return vec![format!("Channel {name} is already an exceptional channel")];
        }
        let by = cx.user.account.clone();
        match cx.store.add_exceptional(&name, &by, now_ms()).await {
            Ok(_) => vec![format!(
                "Successfully added {name} to the exceptional channels list"
            )],
            Err(e) => {
                let text = format!("ADDEXCEPTIONALCHANNEL {name}: {e}");
                crate::console::log_only(cx.ctx, tracing::Level::WARN, &text);
                vec![format!(
                    "Failed to add {name} to the exceptional channels list"
                )]
            }
        }
    })
}

/// REMEXCEPTIONALCHANNEL <#channel>.
pub(super) fn remexceptionalchannel_command<'a>(
    cx: &'a mut CommandCtx<'_>,
) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let name = match channel_arg(cx) {
            Ok(name) => name,
            Err(reply) => return reply,
        };
        if !cx.store.is_exceptional(&name) {
            return vec![format!("Channel {name} isn't an exceptionalChannel")];
        }
        match cx.store.remove_exceptional(&name).await {
            Ok(()) => vec![format!(
                "Successfully removed {name} from the exceptional channels list"
            )],
            Err(e) => {
                let text = format!("REMEXCEPTIONALCHANNEL {name}: {e}");
                crate::console::log_only(cx.ctx, tracing::Level::WARN, &text);
                vec![format!(
                    "Failed to remove {name} from the exceptional channels list"
                )]
            }
        }
    })
}
