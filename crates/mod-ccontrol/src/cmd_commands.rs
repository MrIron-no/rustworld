//! COMMANDS: changes a command's settings (disabled, need-op, no-log, name, minimum level) in the `commands` table.
//!
//! `-na` renames a command as GNUWorld does (COMMANDSCommand.cc:138-158, ccontrol.cc:4297-4345): the command answers to
//! its new name and, as GNUWorld's command map keeps the old key, to its canonical name too; COMMANDS, ADDCOMMAND,
//! REMCOMMAND and HELP know it by its new name only. Renaming it back to its canonical name drops the new name. The new
//! name is kept in the `alias` column. Replies are GNUWorld's, word for word (COMMANDSCommand.cc:38-196).

use rustworld_core::BoxFuture;
use tracing::Level;

use crate::access::{Level as OperLevel, current_name, resolve, usage};
use crate::commands::{CommandCtx, Reply};
use crate::store::CommandPatch;

/// The longest command name COMMANDS takes (COMMANDSCommand.cc:46, 143).
const MAX_NAME: usize = 128;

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
    // GNUWorld checks the option word's length here (COMMANDSCommand.cc:46-49).
    if option.len() > MAX_NAME {
        return "Command name can't be more than 128 characters.".to_owned();
    }
    // COMMANDSCommand.cc:51.
    cx.chan_log_command();
    let option = option.to_ascii_lowercase();
    let value = args.get(2);
    let Some(target) = resolve(name, cx.store.snapshot()) else {
        return format!("Can't find command name '{name}'");
    };
    let planned = match option.as_str() {
        "-ds" => Ok((
            CommandPatch {
                disabled: Some(true),
                ..CommandPatch::default()
            },
            "Command has been disabled".to_owned(),
            "Error while disabling command".to_owned(),
        )),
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
        "-nl" => on_off_patch(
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
        ),
        "-na" => {
            let Some(new) = value else {
                return "-na must get a new command name".to_owned();
            };
            if new.len() > MAX_NAME {
                return "Command name can't be more than 128 characters".to_owned();
            }
            let snapshot = cx.store.snapshot();
            if current_name(target, snapshot).eq_ignore_ascii_case(new) {
                return "the command is already called like that".to_owned();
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
        "-ml" => {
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
        _ => return "Unknown option for commands, must be -en,-ds,-no,-nl".to_owned(),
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
        // COMMANDSCommand.cc:53-57: the command is looked up before the option is read.
        assert_eq!(
            f.notices(1, "COMMANDS GLINE -en").await,
            ["Can't find command name '-en'"]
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

    /// COMMANDSCommand.cc:58-77: any command may be disabled, HELP and COMMANDS included; the msgchan line is
    /// `COMMANDS %s` (COMMANDSCommand.cc:51).
    #[tokio::test]
    async fn commands_disables_any_command() {
        let Some(mut f) = Fixture::new("commands_disables_any_command").await else {
            return;
        };
        f.take_logs();
        assert_eq!(
            f.notices(1, "COMMANDS -ds HELP").await,
            ["Command has been disabled"]
        );
        assert_eq!(f.take_logs().1, ["COMMANDS -ds HELP"]);
        assert_eq!(
            f.notices(1, "HELP").await,
            ["Sorry, this command is currently disabled"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -ds commands").await,
            ["Command has been disabled"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -en commands").await,
            ["Sorry, this command is currently disabled"]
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
        // GNUWorld's command map keeps the old key (ccontrol.cc:671-681, 4343): the canonical name still runs it.
        let reply = f.notices(1, "GLINE *@x2 1h spam").await;
        assert!(
            reply[0].starts_with("G-line on *@x2 set for 1h, "),
            "{reply:?}"
        );
        // COMMANDS finds it by its current name only (findCommandInMem, ccontrol.cc:4353-4358).
        assert_eq!(
            f.notices(1, "COMMANDS -na GLINE GL2").await,
            ["Can't find command name 'GLINE'"]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -na GL gl").await,
            ["the command is already called like that"]
        );
        // Renaming back to the canonical name drops the new name.
        assert_eq!(
            f.notices(1, "COMMANDS -na GL GLINE").await,
            ["command name has been changed"]
        );
        assert_eq!(f.command_row("GLINE").await.0, None);
        assert_eq!(f.notices(1, "GL *@x 1h spam").await, ["Unknown command"]);
        assert_eq!(
            f.notices(1, "COMMANDS -na KICK").await,
            ["-na must get a new command name"]
        );
        // COMMANDSCommand.cc:142-145: any name up to 128 characters, upper-cased.
        assert_eq!(
            f.notices(1, &format!("COMMANDS -na KICK {}", "k".repeat(129)))
                .await,
            ["Command name can't be more than 128 characters"]
        );
        assert_eq!(
            f.notices(1, &format!("COMMANDS -na KICK k_ck{}", "x".repeat(124)))
                .await,
            ["command name has been changed"]
        );
        assert_eq!(
            f.command_row("KICK").await.0,
            Some(format!("K_CK{}", "X".repeat(124)))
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
        // No audit record (GNUWorld's DailyLog, ccontrol.cc:851); LASTCOM's own msgchan line stays
        // (LASTCOMCommand.cc:49).
        let (audit, log) = f.take_logs();
        assert!(audit.is_empty(), "{audit:?}");
        assert_eq!(log, ["LASTCOM"]);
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
        // COMMANDSCommand.cc:105-133: COMMANDS itself may be left out of the audit log too.
        assert_eq!(
            f.notices(1, "COMMANDS -nl commands on").await,
            ["no log has been enabled"]
        );
        assert_eq!(f.command_row("COMMANDS").await.3, Some(true));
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
        // COMMANDSCommand.cc:159-186: any command's, HELP's included.
        assert_eq!(
            f.notices(1, "COMMANDS -ml HELP coder").await,
            ["command min level has been changed"]
        );
        assert_eq!(f.command_row("HELP").await.4, Some(5));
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
        // COMMANDSCommand.cc:188-190: four options named, two of the six left out.
        assert_eq!(
            f.notices(1, "COMMANDS -xx GLINE").await,
            ["Unknown option for commands, must be -en,-ds,-no,-nl"]
        );
        // COMMANDSCommand.cc:46-49: the length check is on the option word.
        let long = format!("COMMANDS -{} GLINE", "x".repeat(128));
        assert_eq!(
            f.notices(1, &long).await,
            ["Command name can't be more than 128 characters."]
        );
        assert_eq!(
            f.notices(1, "COMMANDS -ds").await,
            ["Usage:  COMMANDS <-ds|-en|-no|-nl|-na|-ml> <command> [value]"]
        );
        // COMMANDS is a CODER command.
        f.notices(1, "MODUSER bob -op off").await;
        f.notices(1, "COMMANDS -no COMMANDS off").await;
        // bob is no IRC operator: refused in silence (ccontrol.cc:816-818).
        assert!(f.send(2, "COMMANDS -ds GLINE").await.is_empty());
    }
}
