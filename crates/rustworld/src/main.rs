//! The `rustworld` binary: the services daemon and its control CLI with the built-in modules (see the library docs).

fn main() {
    rustworld::main_with(|_| {});
}
