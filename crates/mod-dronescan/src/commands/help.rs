//! HELP [command], ported from GNUWorld's `HELPCommand.cc`: every command with its syntax and description, or one
//! command's, or HELP SPAM [section]. Any user may run it.

use rustworld_core::BoxFuture;

use super::{COMMANDS, CommandCtx, Reply, list, lookup, spam};

/// HELP's reply for `args`.
pub(super) fn help_lines(args: &[String]) -> Reply {
    // HELPCommand.cc 366-387: HELP SPAM <section>, whatever follows.
    if let [first, section, ..] = args
        && first.eq_ignore_ascii_case("SPAM")
    {
        return spam::help::section(section);
    }
    if let [word] = args {
        let name = word.to_ascii_uppercase();
        // HELPCommand.cc 393-397: HELP SPAM is the overview.
        if name == "SPAM" {
            return spam::help::OVERVIEW
                .iter()
                .map(|l| (*l).to_owned())
                .collect();
        }
        let Some(command) = lookup(&name) else {
            return vec![format!("Unknown command '{name}'. Type HELP for a list.")];
        };
        // HELPCommand.cc 409-413: `Syntax     : %s %s` keeps its space when the syntax is empty.
        let mut out = vec![
            format!("Command    : {name}"),
            format!("Syntax     : {name} {}", (command.syntax)()),
        ];
        if !command.description.is_empty() {
            out.push(format!("Description: {}", command.description));
        }
        match name.as_str() {
            "LIST" => out.extend(list::help_lines()),
            "ACCESS" => out.extend(
                [
                    " ",
                    "Examples:",
                    "  ACCESS           - Show your own access info",
                    "  ACCESS SomeUser  - Show access info for SomeUser",
                ]
                .map(str::to_owned),
            ),
            "CHECK" => out.extend(
                [" ", "Examples:", "  CHECK #drones", "  CHECK SomeNick"].map(str::to_owned),
            ),
            "SET" => out.extend(
                [
                    " ",
                    "Options:",
                    "  CC           - channelCutoff: the fewest users a channel needs to be checked",
                    "  CM           - channelMargin: the share of abnormal users that fails ABNORMALS (0 to 1)",
                    "  NM           - nickMargin: how far from the average score a nick stays normal (0 to 1)",
                    "  GL           - jcGlineEnable: ON or OFF, G-lines on join floods (ON needs jc_gline_enable)",
                    "  REALCUTOFF   - COMMONREAL: how many users sharing a real name fail a channel",
                    "  MAXCHANS     - MAXCHANS: the channel count from which a user counts as normal",
                    "  CHANNELRANGE - RANGE: the score range a channel must exceed (0 to 1)",
                    "Every channel is checked again afterwards (not after GL); a reload restores the config's values.",
                    " ",
                    "Examples:",
                    "  SET CM 0.75",
                    "  SET CHANNELRANGE 0.25",
                    "  SET GL OFF",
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
        // HELPCommand.cc 452-457: `  %-30s %s`, the space kept when there is no description.
        out.push(format!("  {:<30} {desc}", usage.trim_end()));
    }
    out.extend([
        " ".to_owned(),
        "Type HELP <command> for more details.  For SPAM: HELP SPAM [section]".to_owned(),
    ]);
    out
}

/// HELP [command].
pub(super) fn help_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = help_lines(cx.args);
    Box::pin(async move { lines })
}
