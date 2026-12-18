//! `ccontrol-import`: copies a GNUWorld mod.ccontrol database into mod.ccontrol's schema.
//!
//! ```text
//! CCONTROL_IMPORT_FROM=<GNUWorld database URL> CCONTROL_IMPORT_TO=<RustWorld database URL> \
//!     ccontrol-import [--dry-run] [--force]
//! ```
//!
//! The URLs may also be given as `--from` and `--to`, but arguments show in the process list, and database URLs
//! usually carry passwords, so the environment variables are the better choice.
//!
//! The target gets the module's migrations first, then everything is written in one transaction. `--dry-run` rolls
//! that transaction back and only prints the summary (the migrations stay applied). A target that already has opers
//! is refused unless `--force` is given, which updates the rows already there and replaces the rights overrides of
//! the opers it imports; that is the only deletion it does. The summary lists the rows written per table and every
//! source row left out, with the reason. See `rustworld_mod_ccontrol::import` for the mapping.

#![warn(missing_docs)]

use std::process::ExitCode;

use clap::Parser;
use rustworld_mod_ccontrol::import::{self, Options};
use rustworld_util::time::now_unix_ms;
use sqlx::PgPool;

/// Import a GNUWorld mod.ccontrol database into RustWorld's mod.ccontrol schema.
#[derive(Parser)]
#[command(name = "ccontrol-import", version)]
struct Args {
    /// PostgreSQL URL of the GNUWorld ccontrol database (read only). Prefer the environment variable: arguments
    /// show in the process list.
    #[arg(
        long,
        value_name = "URL",
        env = "CCONTROL_IMPORT_FROM",
        hide_env_values = true
    )]
    from: String,
    /// PostgreSQL URL of the database RustWorld's ccontrol instance uses. Prefer the environment variable:
    /// arguments show in the process list.
    #[arg(
        long,
        value_name = "URL",
        env = "CCONTROL_IMPORT_TO",
        hide_env_values = true
    )]
    to: String,
    /// Roll the import back and only print what it would do. The module's migrations are still applied to the
    /// target (they create its schema and tables, with their default rows).
    #[arg(long)]
    dry_run: bool,
    /// Import into a target that already has opers: existing rows are updated, and the imported opers' rights
    /// overrides are replaced by what their GNUWorld masks grant (the only deletion).
    #[arg(long)]
    force: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    // The URLs may carry passwords, so errors name the side, never the URL.
    let source = match PgPool::connect(&args.from).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "ccontrol-import: cannot connect to the source (--from, CCONTROL_IMPORT_FROM): {e}"
            );
            return ExitCode::FAILURE;
        }
    };
    let target = match PgPool::connect(&args.to).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "ccontrol-import: cannot connect to the target (--to, CCONTROL_IMPORT_TO): {e}"
            );
            return ExitCode::FAILURE;
        }
    };
    let opts = Options {
        dry_run: args.dry_run,
        force: args.force,
    };
    let now = i64::try_from(now_unix_ms()).unwrap_or(i64::MAX);
    match import::run(&source, &target, opts, now).await {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ccontrol-import: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::Args;

    #[test]
    fn the_urls_can_come_from_the_environment() {
        let cmd = Args::command();
        for (arg, var) in [
            ("from", "CCONTROL_IMPORT_FROM"),
            ("to", "CCONTROL_IMPORT_TO"),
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
}
