//! The module registry: the modules of this repository plus those [`crate::main_with`] was given.

use std::sync::OnceLock;

use rustworld_core::Registry;

/// The modules [`crate::main_with`] was given (none for the stock binary): set once at start.
static EXTRA_MODULES: OnceLock<fn(&mut Registry)> = OnceLock::new();

/// Records the modules [`crate::main_with`] was given, refusing a kind a built-in module has.
pub fn set_extra_modules(modules: fn(&mut Registry)) -> anyhow::Result<()> {
    check_extra(modules)?;
    EXTRA_MODULES
        .set(modules)
        .map_err(|_| anyhow::anyhow!("the extra modules are already set"))
}

/// The modules compiled into the binary, by kind: the built-in ones and those [`crate::main_with`] was given.
pub fn registry() -> Registry {
    let mut registry = builtin_registry();
    if let Some(modules) = EXTRA_MODULES.get() {
        modules(&mut registry);
    }
    registry
}

/// The modules of this repository, by kind.
fn builtin_registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(rustworld_mod_debug::KIND, rustworld_mod_debug::factory);
    registry.register(rustworld_mod_s3test::KIND, rustworld_mod_s3test::factory);
    registry.register(
        rustworld_mod_ccontrol::KIND,
        rustworld_mod_ccontrol::factory,
    );
    registry.register(rustworld_mod_cloner::KIND, rustworld_mod_cloner::factory);
    registry.register(
        rustworld_mod_dronescan::KIND,
        rustworld_mod_dronescan::factory,
    );
    registry.register(
        rustworld_mod_cservice::KIND,
        rustworld_mod_cservice::factory,
    );
    registry
}

/// Refuses `modules` when it registers a kind a built-in module has.
fn check_extra(modules: fn(&mut Registry)) -> anyhow::Result<()> {
    let builtin = builtin_registry().kinds();
    let mut extra = Registry::new();
    modules(&mut extra);
    let taken: Vec<&str> = extra
        .kinds()
        .into_iter()
        .filter(|kind| builtin.contains(kind))
        .collect();
    anyhow::ensure!(
        taken.is_empty(),
        "module kind {} is built in and cannot be registered again",
        taken.join(", ")
    );
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_new_kind_is_accepted() {
        check_extra(|_| {}).unwrap();
        check_extra(|r| {
            r.register("private-test", rustworld_mod_debug::factory);
        })
        .unwrap();
    }

    #[test]
    fn a_built_in_kind_is_refused() {
        let e = check_extra(|r| {
            r.register(rustworld_mod_ccontrol::KIND, rustworld_mod_debug::factory);
        })
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "module kind {} is built in and cannot be registered again",
                rustworld_mod_ccontrol::KIND
            )
        );
    }

    #[test]
    fn the_registry_holds_the_built_in_modules() {
        let kinds = registry().kinds();
        for kind in [
            rustworld_mod_debug::KIND,
            rustworld_mod_s3test::KIND,
            rustworld_mod_ccontrol::KIND,
            rustworld_mod_cloner::KIND,
            rustworld_mod_dronescan::KIND,
            rustworld_mod_cservice::KIND,
        ] {
            assert!(kinds.contains(&kind), "{kind}");
        }
    }
}
