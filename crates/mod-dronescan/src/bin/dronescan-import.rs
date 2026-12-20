//! `dronescan-import`: copies a GNUWorld mod.dronescan database into mod.dronescan's schema.
//!
//! ```text
//! DRONESCAN_IMPORT_FROM=<GNUWorld database URL> DRONESCAN_IMPORT_TO=<RustWorld database URL> \
//!     dronescan-import [--dry-run] [--force] [--account-id <account>=<id>]...
//! ```
//!
//! The URLs may also be given as `--from` and `--to`, but arguments show in the process list, and database URLs
//! usually carry passwords, so the environment variables are the better choice.
//!
//! The target gets the module's migrations first, then everything is written in one transaction. `--dry-run` rolls
//! that transaction back and only prints the summary (the migrations stay applied). A target that already has rows in
//! the tables written is refused unless `--force` is given, which updates the rows with the same key; nothing is
//! deleted. GNUWorld's dronescan stores no account IDs, and RustWorld's users are identified by account and account
//! ID only: `--account-id <account>=<id>` gives a user's ID. A user without one is pending: it is listed, and the
//! module adds it at its first Ready with the ID of a client logged in to the account or from the account lookup, or
//! drops it when neither has one. See `rustworld_mod_dronescan::import` for the mapping.

#![warn(missing_docs)]

use std::process::ExitCode;

use clap::Parser;
use rustworld_mod_dronescan::import::{self, Options};
use sqlx::PgPool;

/// Import a GNUWorld mod.dronescan database into RustWorld's mod.dronescan schema.
#[derive(Parser)]
#[command(name = "dronescan-import", version)]
struct Args {
    /// PostgreSQL URL of the GNUWorld dronescan database (read only). Prefer the environment variable: arguments
    /// show in the process list.
    #[arg(
        long,
        value_name = "URL",
        env = "DRONESCAN_IMPORT_FROM",
        hide_env_values = true
    )]
    from: String,
    /// PostgreSQL URL of the database RustWorld's dronescan instance uses. Prefer the environment variable:
    /// arguments show in the process list.
    #[arg(
        long,
        value_name = "URL",
        env = "DRONESCAN_IMPORT_TO",
        hide_env_values = true
    )]
    to: String,
    /// Roll the import back and only print what it would do. The module's migrations are still applied to the
    /// target (they create its schema and tables).
    #[arg(long)]
    dry_run: bool,
    /// Import into a target that already has rows: those with the same key (account, name, nick, channel) are
    /// updated. Nothing is deleted.
    #[arg(long)]
    force: bool,
    /// The account ID (ircu2's acc_id, X's user ID) of a GNUWorld user's account, which GNUWorld does not store. A
    /// user without one is left pending for the module, which looks the ID up at its first Ready. Repeat for each
    /// user; an account given with different IDs uses none.
    #[arg(long = "account-id", value_name = "ACCOUNT=ID", value_parser = account_id)]
    account_ids: Vec<(String, i64)>,
}

/// `<account>=<id>` with a non-zero ID; the account in lower case, as the users table keys it.
fn account_id(arg: &str) -> Result<(String, i64), String> {
    let (account, id) = arg
        .split_once('=')
        .ok_or_else(|| format!("{arg:?} is not <account>=<id>"))?;
    let id: i64 = id
        .trim()
        .parse()
        .map_err(|_| format!("{id:?} is not an account ID"))?;
    if id <= 0 {
        return Err(format!("account ID {id} must be above zero"));
    }
    let account = account.trim().to_ascii_lowercase();
    if !rustworld_util::irc::valid_account(&account) {
        return Err(format!("{account:?} is not a services account name"));
    }
    Ok((account, id))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    // The URLs may carry passwords, so errors name the side, never the URL.
    let source = match PgPool::connect(&args.from).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "dronescan-import: cannot connect to the source (--from, DRONESCAN_IMPORT_FROM): {e}"
            );
            return ExitCode::FAILURE;
        }
    };
    let target = match PgPool::connect(&args.to).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "dronescan-import: cannot connect to the target (--to, DRONESCAN_IMPORT_TO): {e}"
            );
            return ExitCode::FAILURE;
        }
    };
    let opts = Options {
        dry_run: args.dry_run,
        force: args.force,
        account_ids: args.account_ids,
    };
    match import::run(&source, &target, &opts).await {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dronescan-import: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::{Args, account_id};

    #[test]
    fn the_urls_can_come_from_the_environment() {
        let cmd = Args::command();
        for (arg, var) in [
            ("from", "DRONESCAN_IMPORT_FROM"),
            ("to", "DRONESCAN_IMPORT_TO"),
        ] {
            let a = cmd.get_arguments().find(|a| a.get_id() == arg);
            let env = a.and_then(|a| a.get_env()).and_then(|e| e.to_str());
            assert_eq!(env, Some(var), "{arg}");
        }
    }

    #[test]
    fn the_arguments_parse() {
        Args::command().debug_assert();
    }

    #[test]
    fn account_ids_are_account_equals_a_positive_id() {
        assert_eq!(account_id("Alice=7001"), Ok(("alice".to_owned(), 7001)));
        for bad in ["alice", "alice=0", "alice=-3", "alice=x", "bad name=5"] {
            assert!(account_id(bad).is_err(), "{bad}");
        }
    }
}
