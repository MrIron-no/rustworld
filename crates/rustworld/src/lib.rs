//! `rustworld`: the RustWorld services daemon and its control CLI, as a library.
//!
//! The `rustworld` binary is [`main_with`] with no extra modules. A build with modules kept outside this repository
//! (a private module) is its own small binary crate that calls [`main_with`] with a function registering them; see
//! `docs/private-modules.md`.
//!
//! One binary, five subcommands:
//!
//! - `run --config <rustworld.toml> [--pidfile <path>]`: the daemon. Startup order, signals and the rehash path are
//!   described in the `run` module; hot upgrade in the `upgrade` module.
//! - `ctl`: a client for the daemon's HTTP API (see the `ctl` module).
//! - `hash-token`: reads a token from stdin and prints the argon2 hash to put in an `[[api.token]]` entry.
//! - `check-config --config <rustworld.toml>`: loads and validates the core config, every enabled module config
//!   and `[logging]`, then exits. Prints `config ok` on success.
//! - `grant --config <rustworld.toml> [--json]`: loads the config as `check-config` does and prints the `[[service]]`
//!   grant (and `[[registration.check]]` entries) the network config needs for the enabled modules (see the `grant`
//!   module).
//!
//! Every subcommand reports failure as `error: <message>` on stderr with exit code 1. `run` and `ctl` execute on a
//! multi-threaded tokio runtime built in `main`; `hash-token`, `check-config` and `grant` are synchronous.
//!
//! The modules compiled into the binary are registered in the `modules` module, plus those
//! [`main_with`] was given.

#![warn(missing_docs)]

mod api_bridge;
mod ctl;
mod grant;
mod metrics;
mod modules;
mod prepare;
mod run;
mod upgrade;

use std::io::BufRead;
use std::path::PathBuf;

use anyhow::Context;
use argon2::{Argon2, PasswordHasher};
use clap::{Parser, Subcommand};

/// The registry [`main_with`] hands to its `modules` function, so a private binary needs no other RustWorld crate to
/// register a module.
pub use rustworld_core::Registry;

/// RustWorld services daemon.
#[derive(Debug, Parser)]
#[command(name = "rustworld", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the daemon.
    Run {
        /// Path of rustworld.toml.
        #[arg(long)]
        config: PathBuf,
        /// Write the daemon's pid here once it serves (atomically; every process a hot upgrade starts rewrites it).
        #[arg(long)]
        pidfile: Option<PathBuf>,
    },
    /// Control a running daemon through its HTTP API.
    Ctl(ctl::CtlArgs),
    /// Read a token from stdin (one line) and print its argon2 PHC string for `[[api.token]]`.
    HashToken,
    /// Load and validate the config (core, modules and `[logging]`), then exit.
    CheckConfig {
        /// Path of rustworld.toml.
        #[arg(long)]
        config: PathBuf,
    },
    /// Print the network grant (`[[service]]`, `[[registration.check]]`) the enabled modules need.
    Grant {
        /// Path of rustworld.toml.
        #[arg(long)]
        config: PathBuf,
        /// Print JSON instead of TOML.
        #[arg(long)]
        json: bool,
    },
}

/// Runs the `rustworld` command line with the built-in modules plus those `modules` registers, and exits the process.
///
/// `modules` is called with an empty [`Registry`] each time the daemon builds its registry (`run`, `check-config`,
/// `grant`, a hot upgrade's new process). A kind it registers that a built-in module already has is refused at
/// start: the command exits with an error and does nothing.
///
/// A private binary's `main`:
///
/// ```no_run
/// rustworld::main_with(|registry| {
///     // registry.register(my_module::KIND, my_module::factory);
///     let _ = registry;
/// });
/// ```
pub fn main_with(modules: fn(&mut Registry)) {
    if let Err(e) = modules::set_extra_modules(modules) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run { config, pidfile } => {
            match runtime().and_then(|rt| rt.block_on(run::run(&config, pidfile.as_deref()))) {
                // At once: an upgrade may leave the control socket's blocking reader behind, which the runtime would
                // otherwise wait for.
                Ok(()) => std::process::exit(0),
                Err(e) => Err(e),
            }
        }
        Command::Ctl(args) => match runtime().and_then(|rt| rt.block_on(ctl::run(args))) {
            Ok(code) => std::process::exit(code),
            Err(e) => Err(e),
        },
        Command::HashToken => hash_token(),
        Command::CheckConfig { config } => run::check_config(&config).map(|()| {
            println!("config ok");
        }),
        Command::Grant { config, json } => grant::run(&config, json),
    };
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the tokio runtime")
}

/// Reads one line from stdin, trims it and prints its argon2 PHC (argon2 defaults, random salt from the OS).
fn hash_token() -> anyhow::Result<()> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("cannot read the token from stdin")?;
    let token = line.trim();
    anyhow::ensure!(!token.is_empty(), "empty token on stdin");
    let phc = Argon2::default()
        .hash_password(token.as_bytes())
        .map_err(|e| anyhow::anyhow!("cannot hash the token: {e}"))?;
    println!("{phc}");
    Ok(())
}
