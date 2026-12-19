# Private modules

A private module is a RustWorld module whose code stays out of this repository. It is the counterpart of a GNUWorld
module cloned into the GNUWorld tree from a private repository. Rust has no stable ABI, and RustWorld forbids
`unsafe`, so modules are never loaded at run time. A private repository instead builds its own `rustworld` binary:
the stock daemon from this repository, plus its own modules.

The daemon is the library function `rustworld::main_with`. The stock binary is `main_with(|_| {})`. A private binary
passes a function that registers its own kinds:

```rust
// crates/rustworld-ddd/src/main.rs in the private repository
fn main() {
    rustworld::main_with(|registry| {
        registry.register(rustworld_mod_ddd::KIND, rustworld_mod_ddd::factory);
    });
}
```

That binary has every command of the stock one (`run`, `ctl`, `check-config`, `grant`, `hash-token`), and every
built-in module. `main_with` refuses a kind that a built-in module already has: the command exits with an error and
does nothing.

## Layout of the private repository

The private repository is its own Cargo workspace:

```text
rustworld-ddd/
├── Cargo.toml            the workspace: rustworld crates by git rev
├── Cargo.lock            committed; start from RustWorld's at the same rev
├── rust-toolchain.toml   copied from RustWorld
├── clippy.toml           copied from RustWorld
├── .cargo/config.toml    git-fetch-with-cli, so cargo can reach the private repositories
└── crates/
    ├── mod-ddd/          the module: KIND, factory, migrations, tests
    └── rustworld-ddd/    the binary, named `rustworld`
```

The workspace `Cargo.toml` pins RustWorld to one commit, as RustWorld pins ircu3. Every RustWorld crate must name the
same URL and `rev`:

```toml
[workspace]
members = ["crates/*"]
resolver = "3"

[workspace.package]
edition = "2024"
license = "GPL-2.0-or-later"

[workspace.dependencies]
rustworld = { git = "ssh://git@github.com/MrIron-no/rustworld.git", rev = "<full commit>" }
rustworld-core = { git = "ssh://git@github.com/MrIron-no/rustworld.git", rev = "<full commit>" }
rustworld-mesh = { git = "ssh://git@github.com/MrIron-no/rustworld.git", rev = "<full commit>" }
rustworld-util = { git = "ssh://git@github.com/MrIron-no/rustworld.git", rev = "<full commit>" }
rustworld-db = { git = "ssh://git@github.com/MrIron-no/rustworld.git", rev = "<full commit>" }
rustworld-mod-ddd = { path = "crates/mod-ddd" }
# Third-party crates at the versions RustWorld's workspace uses (serde, toml, tokio, sqlx, tracing, ...).

[workspace.lints]
# Copy RustWorld's [workspace.lints] so the module meets the same rules (no unwrap outside tests, no unsafe).
```

The ircu3 crates come along through RustWorld. They are pinned in RustWorld's workspace, so the private binary always
speaks the ircu3 version of the RustWorld commit it pins. Tests use the same helpers as the modules in this
repository: `rustworld-mesh = { ..., features = ["testkit"] }` as a dev-dependency.

The binary crate names its binary `rustworld`, so the install recipe, the systemd unit and a hot upgrade treat it as
the stock one:

```toml
# crates/rustworld-ddd/Cargo.toml
[package]
name = "rustworld-ddd"
version = "0.1.0"
edition.workspace = true
publish = false

[[bin]]
name = "rustworld"
path = "src/main.rs"

[dependencies]
rustworld.workspace = true
rustworld-mod-ddd.workspace = true
```

The module crate is written as in [modules.md](modules.md). Its migrations are embedded with `sqlx::migrate!` in the
module's own crate, as `mod-ccontrol` does, so nothing in this repository changes for it.

## Building and installing

In the private repository:

```sh
cargo build --release --locked -p rustworld-ddd   # target/release/rustworld
```

Install it with this repository's `just install`, pointing `BIN` at the private build:

```sh
sudo BIN=/path/to/rustworld-ddd/target/release/rustworld just install
```

To move to a newer RustWorld, change the `rev` in every RustWorld entry together, run `cargo update -p rustworld`, and
run the module's tests. A hot upgrade between two private builds works like one between stock builds
([hot-upgrade.md](hot-upgrade.md)). A hot upgrade to a stock binary fails while a private module's instance is
configured, because the stock binary does not know its kind.

## What stays out of this repository

- The module's code, config examples, documentation and tests.
- Its kind name in `docs/config.md`'s list of built-in kinds.
- Any `[[module]]` entry for it in `examples/`.

The container image in [deployment.md](deployment.md) builds the stock binary. A private build needs its own
Dockerfile, built the same way, with `-p rustworld-ddd` in place of `-p rustworld`.
