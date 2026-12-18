//! COMMANDS: changes a command's settings (disabled, need-op, no-log, name, minimum level) in the `commands` table.
//!
//! `-na` renames a command as GNUWorld does: the command answers to its new name only, and renaming it back to its
//! canonical name drops the new name. The new name is kept in the `alias` column. Replies are GNUWorld's.

use rustworld_core::BoxFuture;
use tracing::Level;

use crate::access::{Level as OperLevel, current_name, resolve, usage};
use crate::commands::{CommandCtx, Reply};
use crate::store::CommandPatch;

/// The longest name COMMANDS `-na` accepts.
const MAX_ALIAS: usize = 32;

/// The options COMMANDS knows.
const OPTIONS: [&str; 6] = ["-ds", "-en", "-no", "-nl", "-na", "-ml"];

/// COMMANDS <-ds|-en|-no|-nl|-na|-ml> <command> [value]: changes a command's settings in the `commands` table.
pub(crate) fn commands_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { vec![commands_reply(cx).await] })
}

/// One `on`/`off` value, any case.
fn on_off(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Whether `alias` may be a command's new name: 1 to [`MAX_ALIAS`] ASCII letters or digits (so it can never look like
/// an option or carry a control character).
fn valid_alias(alias: &str) -> bool {
    (1..=MAX_ALIAS).contains(&alias.len()) && alias.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The texts of an on/off option (`-no` or `-nl`): what it changes as GNUWorld names it in its error replies and in
/// its success replies.
struct OnOffTexts {
    option: &'static str,
    /// As in "error while setting need op".
    error_name: &'static str,
    /// As in "needop has been enabled".
    done_name: &'static str,
}

/// The patch, success reply and failure reply of an on/off option, or the reply refusing `value`.
fn on_off_patch(
    texts: &OnOffTexts,
    value: Option<&String>,
    patch: impl FnOnce(bool) -> CommandPatch,
) -> Result<(CommandPatch, String, String), String> {
    let option = texts.option;
    let Some(value) = value else {
        return Err(format!("{option} must get a on/off option"));
    };
    let Some(on) = on_off(value) else {
        return Err(format!("unknown option for {option} must be on/off"));
    };
    let (done, failed) = if on {
        (
            format!("{} has been enabled", texts.done_name),
            format!("error while setting {}", texts.error_name),
        )
    } else {
        (
            format!("{} has been disabled", texts.done_name),
            format!("error while removing {}", texts.error_name),
        )
    };
    Ok((patch(on), done, failed))
}

/// The work of COMMANDS; returns the reply line.
async fn commands_reply(cx: &mut CommandCtx<'_>) -> String {
    let args = cx.args;
    let (Some(option), Some(name)) = (args.first(), args.get(1)) else {
        return usage(cx.command, cx.store.snapshot());
    };
    let option = option.to_ascii_lowercase();
    if !OPTIONS.contains(&option.as_str()) {
        return "Unknown option for commands, must be -en,-ds,-no,-nl,-na,-ml".to_owned();
    }
    let value = args.get(2);
    let Some(target) = resolve(name, cx.store.snapshot()) else {
        return format!("Can't find command name '{name}'");
    };
    let planned = match option.as_str() {
        "-ds" => {
            if matches!(target.name, "HELP" | "COMMANDS") {
                return format!("The {} command can't be disabled", target.name);
            }
            Ok((
                CommandPatch {
                    disabled: Some(true),
                    ..CommandPatch::default()
                },
                "Command has been disabled".to_owned(),
                "Error while disabling command".to_owned(),
            ))
        }
        "-en" => Ok((
            CommandPatch {
                disabled: Some(false),
                ..CommandPatch::default()
            },
            "Command has been enabled".to_owned(),
            "Error while enabling command".to_owned(),
        )),
        "-no" => on_off_patch(
            &OnOffTexts {
                option: "-no",
                error_name: "need op",
                done_name: "needop",
            },
            value,
            |on| CommandPatch {
                need_op: Some(Some(on)),
                ..CommandPatch::default()
            },
        ),
        "-nl" => {
            // Changes to the command settings must stay in the audit log.
            if target.name == "COMMANDS" {
                return "The COMMANDS command must always be logged".to_owned();
            }
            on_off_patch(
                &OnOffTexts {
                    option: "-nl",
                    error_name: "no log",
                    done_name: "no log",
                },
                value,
                |on| CommandPatch {
                    no_log: Some(Some(on)),
                    ..CommandPatch::default()
                },
            )
        }
        "-na" => {
            let Some(new) = value else {
                return "-na must get a new command name".to_owned();
            };
            if !valid_alias(new) {
                return format!("Command name must be 1 to {MAX_ALIAS} letters or digits");
            }
            let snapshot = cx.store.snapshot();
            if current_name(target, snapshot).eq_ignore_ascii_case(new) {
                return "the command is already called like that".to_owned();
            }
            if resolve(new, snapshot).is_some() {
                return format!(
                    "There is already a command called {}",
                    new.to_ascii_uppercase()
                );
            }
            // Back to the canonical name: the new name is dropped.
            let alias = (!target.name.eq_ignore_ascii_case(new)).then(|| new.to_ascii_uppercase());
            Ok((
                CommandPatch {
                    alias: Some(alias),
                    ..CommandPatch::default()
                },
                "command name has been changed".to_owned(),
                "error while changing command name".to_owned(),
            ))
        }
        // "-ml", the last of OPTIONS.
        _ => {
            // Every oper must be able to reach HELP.
            if target.name == "HELP" {
                return "The HELP command's min level can't be changed".to_owned();
            }
            let Some(v) = value else {
                return "-ml must get a new min level".to_owned();
            };
            let Some(level) = OperLevel::parse(v) else {
                return "Unknown level, must be CODER,SMT,ADMIN,OPER or UHS".to_owned();
            };
            Ok((
                CommandPatch {
                    min_level: Some(Some(level.as_i16())),
                    ..CommandPatch::default()
                },
                "command min level has been changed".to_owned(),
                "error while changing command min level".to_owned(),
            ))
        }
    };
    let (patch, done, failed) = match planned {
        Ok(planned) => planned,
        Err(reply) => return reply,
    };
    match cx.store.set_command_setting(target.name, &patch).await {
        Ok(_) => done,
        Err(e) => {
            let text = format!("COMMANDS {option} {}: {e}", target.name);
            cx.ctx.log_event(Level::WARN, None, &text);
            failed
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::commands::tests::Fixture;

    /// Whether `lines` is GLINE's answer that it set a G-line on `*@x` (the tracking id in it varies).
    fn gline_set(lines: &[String]) -> bool {
        matches!(lines, [line] if line.starts_with("G-line on *@x set for 1h, "))
    }

    #[tokio::test]
    async fn commands_disable_and_enable() {
        let Some(mut f) = Fixture::new("commands_disable_and_enable").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -ds gline").await,
            ["Command has been disabled"]
        );
        assert!(f.command_row("GLINE").await.1);
        assert_eq!(
            f.notices(1, "GLINE *@x 1h spam").await,
            ["Sorry, this command is currently disabled"]
        );
        // The option comes first.
        assert_eq!(
            f.notices(1, "COMMANDS GLINE -en").await,
            ["Unknown option for commands, must be -en,-ds,-no,-nl,-na,-ml"]
        );
        assert!(f.command_row("GLINE").await.1);
        assert_eq!(
            f.notices(1, "COMMANDS -en GLINE").await,
            ["Command has been enabled"]
        );
        assert!(!f.command_row("GLINE").await.1);
        let reply = f.notices(1, "GLINE *@x 1h spam").await;
        assert!(gline_set(&reply), "{reply:?}");
    }

    #[tokio::test]
    async fn commands_refuses_disabling_help_and_commands() {
        let Some(mut f) = Fixture::new("commands_refuses_disabling_help_and_commands").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -ds HELP").await,
            ["The HELP command can't be disabled"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -ds commands").await,
            ["The COMMANDS command can't be disabled"]
        );
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM ccontrol.commands")
            .fetch_one(&f.pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
        assert_eq!(
            f.notices(1, "HELP HELP").await[0],
            "****** HELP COMMAND ******"
        );
    }

    #[tokio::test]
    async fn commands_rename() {
        let Some(mut f) = Fixture::new("commands_rename").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -na GLINE gl").await,
            ["command name has been changed"]
        );
        assert_eq!(f.command_row("GLINE").await.0.as_deref(), Some("GL"));
        let reply = f.notices(1, "gl *@x 1h spam").await;
        assert!(gline_set(&reply), "{reply:?}");
        let (audit, _) = f.take_logs();
        assert_eq!(audit.last().unwrap()["command"], "GLINE");
        // The old name stops working, as in GNUWorld.
        assert_eq!(f.notices(1, "GLINE *@x 1h spam").await, ["Unknown command"]);
        assert_eq!(
            f.notices(1, "COMMANDS -na GLINE GL2").await,
            ["Can't find command name 'GLINE'"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na GL gl").await,
            ["the command is already called like that"]
        );
        // The freed name may be given to another command, and is then taken.
        assert_eq!(
            f.notices(1, "COMMANDS -na KICK gline").await,
            ["command name has been changed"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na GL gline").await,
            ["There is already a command called GLINE"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na gline KICK").await,
            ["command name has been changed"]
        );
        assert_eq!(f.command_row("KICK").await.0, None);
        // Renaming back to the canonical name drops the new name.
        assert_eq!(
            f.notices(1, "COMMANDS -na GL GLINE").await,
            ["command name has been changed"]
        );
        assert_eq!(f.command_row("GLINE").await.0, None);
        let reply = f.notices(1, "GLINE *@x 1h spam").await;
        assert!(gline_set(&reply), "{reply:?}");
        assert_eq!(f.notices(1, "GL *@x 1h spam").await, ["Unknown command"]);
        assert_eq!(
            f.notices(1, "COMMANDS -na GLINE gline").await,
            ["the command is already called like that"]
        );
        f.notices(1, "COMMANDS -na GLINE GL").await;
        assert_eq!(
            f.notices(1, "COMMANDS -na KICK gl").await,
            ["There is already a command called GL"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na KICK op").await,
            ["There is already a command called OP"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na KICK").await,
            ["-na must get a new command name"]
        );
        // 1 to 32 letters or digits.
        for bad in [
            "X".repeat(33),
            "-ds".to_owned(),
            "gl!".to_owned(),
            "k_ck".to_owned(),
            "ki\u{e9}".to_owned(),
        ] {
            assert_eq!(
                f.notices(1, &format!("COMMANDS -na KICK {bad}")).await,
                ["Command name must be 1 to 32 letters or digits"],
                "{bad}"
            );
        }
        assert_eq!(f.command_row("GLINE").await.0.as_deref(), Some("GL"));
        let longest = "K".repeat(31) + "9";
        assert_eq!(
            f.notices(1, &format!("COMMANDS -na KICK {longest}")).await,
            ["command name has been changed"]
        );
    }

    #[tokio::test]
    async fn commands_need_op() {
        let Some(mut f) = Fixture::new("commands_need_op").await else {
            return;
        };
        // bob is no IRC operator and does not need to be one himself.
        f.notices(1, "MODUSER bob -op off").await;
        let bob_gline = "GLINE *@x 1h spam";
        assert!(f.send(2, bob_gline).await.is_empty());
        assert_eq!(
            f.notices(1, "COMMANDS -no GLINE off").await,
            ["needop has been disabled"]
        );
        assert_eq!(f.command_row("GLINE").await.2, Some(false));
        let reply: Vec<String> = f
            .send(2, bob_gline)
            .await
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert!(gline_set(&reply), "{reply:?}");
        assert_eq!(
            f.notices(1, "COMMANDS -no GLINE ON").await,
            ["needop has been enabled"]
        );
        assert_eq!(f.command_row("GLINE").await.2, Some(true));
        assert!(f.send(2, bob_gline).await.is_empty());
        assert_eq!(
            f.notices(1, "COMMANDS -no GLINE").await,
            ["-no must get a on/off option"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -no GLINE maybe").await,
            ["unknown option for -no must be on/off"]
        );
    }

    #[tokio::test]
    async fn commands_no_log_skips_the_audit() {
        let Some(mut f) = Fixture::new("commands_no_log_skips_the_audit").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -nl LASTCOM on").await,
            ["no log has been enabled"]
        );
        assert_eq!(f.command_row("LASTCOM").await.3, Some(true));
        f.take_logs();
        // The fixture has no audit log configured, so LASTCOM answers that; what matters is that it ran.
        assert_eq!(
            f.notices(1, "LASTCOM").await,
            ["The audit log is not configured"]
        );
        // Neither an audit record nor the module's log line of the command.
        let (audit, log) = f.take_logs();
        assert!(audit.is_empty(), "{audit:?}");
        assert!(!log.iter().any(|l| l.contains("LASTCOM")), "{log:?}");
        assert_eq!(
            f.notices(1, "COMMANDS -nl LASTCOM off").await,
            ["no log has been disabled"]
        );
        assert_eq!(f.command_row("LASTCOM").await.3, Some(false));
        f.take_logs();
        f.notices(1, "LASTCOM").await;
        let (audit, log) = f.take_logs();
        assert_eq!((audit.len(), log.len()), (1, 1));
        assert_eq!(
            f.notices(1, "COMMANDS -nl LASTCOM").await,
            ["-nl must get a on/off option"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -nl LASTCOM x").await,
            ["unknown option for -nl must be on/off"]
        );
        // COMMANDS itself is always audited.
        for value in ["on", "off"] {
            assert_eq!(
                f.notices(1, &format!("COMMANDS -nl commands {value}"))
                    .await,
                ["The COMMANDS command must always be logged"]
            );
        }
        assert_eq!(f.command_row("LASTCOM").await.3, Some(false));
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ccontrol.commands WHERE name = 'COMMANDS'")
                .fetch_one(&f.pool)
                .await
                .unwrap();
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn commands_min_level() {
        let Some(mut f) = Fixture::new("commands_min_level").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -ml GLINE admin").await,
            ["command min level has been changed"]
        );
        assert_eq!(f.command_row("GLINE").await.4, Some(3));
        assert_eq!(
            f.notices(1, "COMMANDS -ml GLINE root").await,
            ["Unknown level, must be CODER,SMT,ADMIN,OPER or UHS"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -ml GLINE").await,
            ["-ml must get a new min level"]
        );
        // HELP stays open to every oper.
        assert_eq!(
            f.notices(1, "COMMANDS -ml HELP coder").await,
            ["The HELP command's min level can't be changed"]
        );
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ccontrol.commands WHERE name = 'HELP'")
                .fetch_one(&f.pool)
                .await
                .unwrap();
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn commands_errors() {
        let Some(mut f) = Fixture::new("commands_errors").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "COMMANDS -ds NOPE").await,
            ["Can't find command name 'NOPE'"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -xx GLINE").await,
            ["Unknown option for commands, must be -en,-ds,-no,-nl,-na,-ml"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -ds").await,
            ["Usage:  COMMANDS <-ds|-en|-no|-nl|-na|-ml> <command> [value]"]
        );
        // COMMANDS is a CODER command.
        f.notices(1, "MODUSER bob -op off").await;
        f.notices(1, "COMMANDS -no COMMANDS off").await;
        assert_eq!(
            f.send(2, "COMMANDS -ds GLINE").await[0].1,
            "You don't have access to that command"
        );
    }
}
