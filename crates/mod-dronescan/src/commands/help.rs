//! HELP [command], ported from GNUWorld's `HELPCommand.cc`: every command with its syntax and description, or one
//! command's. Any user may run it. HELP SPAM comes with the SPAM commands.

use rustworld_core::BoxFuture;

use super::{COMMANDS, CommandCtx, Reply, list, lookup};

/// HELP's reply for `args`.
pub(super) fn help_lines(args: &[String]) -> Reply {
    if let [word] = args {
        let name = word.to_ascii_uppercase();
        let Some(command) = lookup(&name) else {
            return vec![format!("Unknown command '{name}'. Type HELP for a list.")];
        };
        let mut out = vec![
            format!("Command    : {name}"),
            format!("Syntax     : {name} {}", (command.syntax)())
                .trim_end()
                .to_owned(),
        ];
        if !command.description.is_empty() {
            out.push(format!("Description: {}", command.description));
        }
        match name.as_str() {
            "LIST" => {
                out.extend([" ".to_owned(), "Subcommands:".to_owned()]);
                out.extend(list::help_lines());
            }
            "ACCESS" => out.extend(
                [
                    " ",
                    "Examples:",
                    "  ACCESS           - Show your own access info",
                    "  ACCESS SomeUser  - Show access info for SomeUser",
                ]
                .map(str::to_owned),
            ),
            "MODUSER" => {
                out.extend([" ", "Examples:", "  MODUSER ACCESS SomeUser 200"].map(str::to_owned))
            }
            _ => {}
        }
        return out;
    }
    let mut out = vec!["Available commands:".to_owned(), " ".to_owned()];
    for command in COMMANDS {
        let usage = format!("{} {}", command.name, (command.syntax)());
        let desc = if command.description.is_empty() {
            String::new()
        } else {
            format!("- {}", command.description)
        };
        out.push(
            format!("  {:<30} {desc}", usage.trim_end())
                .trim_end()
                .to_owned(),
        );
    }
    out.extend([
        " ".to_owned(),
        "Type HELP <command> for more details.".to_owned(),
    ]);
    out
}

/// HELP [command].
pub(super) fn help_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = help_lines(cx.args);
    Box::pin(async move { lines })
}
