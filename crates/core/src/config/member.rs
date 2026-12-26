//! `[member]` of `rustworld.toml`: who RustWorld is on the mesh, and where its network config comes from.
//!
//! The signed network config comes one of two ways:
//!
//! - **from a seed** (no `network_config`): `network_admin_key`, `network_cache` and `[[member.seed]]`. At start the
//!   member fetches the signed config from a seed, verifies it against `network_admin_key` and keeps it in
//!   `network_cache`; later starts read the cache. Once the cache exists, the seeds may be left out.
//! - **from a copy** (`network_config`): the signed `network.toml`, copied to the host. Then `network_cache` and
//!   `[[member.seed]]` have no meaning and are refused.
//!
//! The ircu3 backend checks the rest (the admin key's form, the seed addresses, the cache's signatures).

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{ConfigError, invalid};

/// `[member]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberConfig {
    /// Our member name in the signed network config.
    pub name: String,
    /// Our ServerId.
    pub id: u32,
    /// TLS certificate (PEM) for the mesh links, relative to the core file's directory unless absolute.
    pub cert: PathBuf,
    /// Private key (PEM) of `cert`, resolved like it.
    pub key: PathBuf,
    /// A copy of the signed network config, resolved like `cert`; later versions arrive over the mesh. Unset: the
    /// member joins from a seed (`network_cache`, `seed`).
    #[serde(default)]
    pub network_config: Option<PathBuf>,
    /// Without `network_config`: where the network config verified from a seed is kept (resolved like `cert`). The
    /// member writes it, so it must be in a writable directory.
    #[serde(default)]
    pub network_cache: Option<PathBuf>,
    /// `[[member.seed]]`, without `network_config`: running members to fetch the signed network config from.
    #[serde(default)]
    pub seed: Vec<SeedConfig>,
    /// True only on test networks that run an unreleased ircu3 rules version.
    #[serde(default)]
    pub allow_unreleased_rules: bool,
    /// Which mesh backend to run.
    #[serde(default)]
    pub backend: Backend,
    /// The network admin public key (64 hex digits) the signed network configs must carry. With `network_config`
    /// it is optional, but without it no signed config ever applies, so the member never becomes a service member.
    /// Without `network_config` it is required: the config fetched from a seed is verified against it. Validated by
    /// ircu3.
    #[serde(default)]
    pub network_admin_key: Option<String>,
    /// Highest rules version to run. Unset: the highest ircu3 can run (with `allow_unreleased_rules`, the unreleased
    /// ones too). Validated by ircu3.
    #[serde(default)]
    pub max_rules_version: Option<u16>,
    /// `[[member.peer]]`: dial addresses of members (hubs) the network config gives no address.
    #[serde(default)]
    pub peer: Vec<PeerConfig>,
    /// The P10 server name of the network's channel service (GNUWorld's, with mod.cservice), asked with `XQUERY
    /// ISUSER` for an account's ID when the policy backend cannot answer ([`Ctx::account_id`]). Unset: not asked.
    ///
    /// [`Ctx::account_id`]: crate::Ctx::account_id
    #[serde(default)]
    pub channel_service: Option<String>,
}

impl MemberConfig {
    /// The resolved `network_cache` (relative to `base_dir`, the core file's directory, unless absolute).
    pub fn network_cache_path(&self, base_dir: &Path) -> Option<PathBuf> {
        self.network_cache.as_deref().map(|p| base_dir.join(p))
    }

    /// The highest rules version this member runs: `max_rules_version`, else the highest ircu3 can run
    /// (`SUPPORTED_MAX_RULES`, or with `allow_unreleased_rules` `UNRELEASED_MAX_RULES`), as the ircu3 backend
    /// configures its node. A service member does not hold the network's activation back: the network runs a
    /// version once every server advertises it, and a member whose highest is lower then halts.
    pub fn highest_rules_version(&self) -> u16 {
        self.max_rules_version
            .unwrap_or(if self.allow_unreleased_rules {
                ircu3_core::rules::UNRELEASED_MAX_RULES
            } else {
                ircu3_core::rules::SUPPORTED_MAX_RULES
            })
    }
}

/// `[[member.peer]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerConfig {
    /// The member's name in the network config.
    pub name: String,
    /// Its mesh address, `host:port`.
    pub address: String,
}

/// `[[member.seed]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedConfig {
    /// The seed's mesh address, `host:port`.
    pub address: String,
    /// The member the seed must authenticate as. Unset: any member of the fetched config whose pin its certificate
    /// matches.
    #[serde(default)]
    pub name: Option<String>,
}

/// The mesh backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// The real ircu3 mesh, through `ircu3-service`.
    #[default]
    Ircu3,
    /// Tests and development only.
    Fake,
}

/// The longest server name (ircu2's `HOSTLEN`).
const SERVER_NAME_MAX: usize = 63;

/// Whether `name` can be a server's name: 1 to [`SERVER_NAME_MAX`] ASCII letters, digits, `.`, `-` and `_`.
fn server_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= SERVER_NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
}

/// Checks that `[member]` names exactly one source of the network config (see the module docs). `base_dir` is the
/// core file's directory.
pub(super) fn validate(
    path: &Path,
    base_dir: &Path,
    member: &MemberConfig,
) -> Result<(), ConfigError> {
    let err = |key: &str, message: String| Err(invalid(path, format!("member.{key}"), message));
    if let Some(server) = &member.channel_service
        && !server_name_ok(server)
    {
        return err(
            "channel_service",
            format!(
                "`{server}` is no server name: 1 to {SERVER_NAME_MAX} letters, digits, '.', '-' and '_'"
            ),
        );
    }
    if member.network_config.is_some() {
        if !member.seed.is_empty() {
            return err(
                "seed",
                "only without member.network_config (the member then joins from a seed); remove one or the other"
                    .into(),
            );
        }
        if member.network_cache.is_some() {
            return err(
                "network_cache",
                "only without member.network_config (the member then joins from a seed); remove one or the other"
                    .into(),
            );
        }
        return Ok(());
    }
    let Some(cache) = member.network_cache_path(base_dir) else {
        if member.seed.is_empty() {
            return err(
                "network_config",
                "required, unless the member joins from a seed: then set network_admin_key, network_cache and at \
                 least one [[member.seed]]"
                    .into(),
            );
        }
        return err(
            "network_cache",
            "required without member.network_config: where the network config fetched from a seed is kept (in a \
             writable directory)"
                .into(),
        );
    };
    if member.network_admin_key.is_none() {
        return err(
            "network_admin_key",
            "required without member.network_config: the network config fetched from a seed is verified against it"
                .into(),
        );
    }
    if !member.seed.is_empty() {
        return Ok(());
    }
    // `exists` would say "no" for a path that cannot be looked up (a directory without access, say), and the error
    // would then ask for a seed instead of naming the cause.
    match cache.try_exists() {
        Ok(true) => Ok(()),
        Ok(false) => err(
            "seed",
            format!(
                "at least one [[member.seed]] is needed while the network cache {} does not exist",
                cache.display()
            ),
        ),
        Err(e) => err(
            "network_cache",
            format!("{}: cannot be read: {e}", cache.display()),
        ),
    }
}
