//! This member's own server, by which its users (the modules' pseudo-users and pool users) are told apart from
//! clients. The member is found by its name among the servers of the network config; while it is not there (no config
//! yet, or a config that does not name this member), its users cannot be told apart.

use rustworld_core::Ctx;
use rustworld_mesh::ServerId;
use tracing::Level;

/// The server id of this member in `ctx`'s view of the network, if the network config names it.
pub(crate) fn own_server(ctx: &Ctx) -> Option<ServerId> {
    ctx.net()
        .servers()
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(ctx.member_name()))
        .map(|s| s.id)
}

/// The warning that this member is not in the network config: logged once, and again only after the member was found
/// and lost since.
#[derive(Debug, Default)]
pub(crate) struct UnknownMember {
    warned: bool,
}

impl UnknownMember {
    /// This member's server, or `None` with a WARN (once, until the member is found again) saying that `consequence`
    /// follows.
    pub(crate) fn own_server(&mut self, ctx: &Ctx, consequence: &str) -> Option<ServerId> {
        let own = own_server(ctx);
        match own {
            Some(_) => self.warned = false,
            None if !std::mem::replace(&mut self.warned, true) => {
                let text = format!(
                    "{consequence}: this member ({}) is not in the network config, so its own pseudo-users cannot be \
                     told apart",
                    ctx.member_name()
                );
                ctx.log_event(Level::WARN, None, &text);
            }
            None => {}
        }
        own
    }

    /// Whether the warning was logged and the member has not been found since.
    #[cfg(test)]
    pub(crate) fn warned(&self) -> bool {
        self.warned
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{Arc, RwLock};

    use rustworld_core::CtxParts;
    use rustworld_mesh::State;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    /// A network config naming this member (`test.member`) as server 3.
    const NETWORK: &str = r#"
version = 1
name = "testnet"
admin_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
links = []

[[members]]
id = 3
name = "test.member"
role = "service"
votes = 1
cert_sha256 = "abababababababababababababababababababababababababababababababab"
"#;

    /// A context whose live state is `net`.
    fn ctx(net: State) -> Ctx {
        let (mut parts, _) = CtxParts::for_test("ccontrol");
        parts.snapshot = Arc::new(RwLock::new(Arc::new(net)));
        Ctx::new(parts)
    }

    #[test]
    fn the_member_is_found_by_its_name_in_the_network_config() {
        let known = ctx(StateBuilder::new()
            .netconfig(toml::from_str(NETWORK).unwrap())
            .build());
        assert_eq!(own_server(&known), Some(ServerId(3)));
        assert_eq!(own_server(&ctx(State::new())), None);
    }

    /// The warning is logged once while the member is unknown, and again once it was found and lost.
    #[test]
    fn an_unknown_member_is_warned_about_once_until_found() {
        let unknown = ctx(State::new());
        let known = ctx(StateBuilder::new()
            .netconfig(toml::from_str(NETWORK).unwrap())
            .build());
        let mut u = UnknownMember::default();
        assert!(!u.warned());
        assert_eq!(u.own_server(&unknown, "nothing done"), None);
        assert!(u.warned());
        assert_eq!(u.own_server(&unknown, "nothing done"), None);
        assert!(u.warned());
        assert_eq!(u.own_server(&known, "nothing done"), Some(ServerId(3)));
        assert!(!u.warned());
    }
}
