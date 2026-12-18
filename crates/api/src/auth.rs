//! Bearer-token authentication against argon2 hashes.
//!
//! Tokens are checked against the configured argon2 PHC hashes. Successful verifications are cached for [`CACHE_TTL`]
//! keyed by `blake3(token)`, so argon2 does not run on every request. At most [`MAX_CONCURRENT_VERIFICATIONS`] argon2
//! verifications run at once; past that, requests get 503 `busy`. Authorization is by instance (derived from the
//! request path; paths outside `/api/<instance>` need `core`) and access level (GET/HEAD read, everything else write).
//! What the accepted token may reach is attached to the request as an [`AuthorizedModules`] extension (never the
//! [`TokenSpec`] itself, which holds the hash), so a core route that names an instance in its query, such as
//! `/api/core/audit`, can check that instance too. The module dispatcher removes it before a module router runs.
//!
//! # Fail-closed behaviour
//!
//! - A missing, malformed or unknown token gets 401; a valid token without
//!   the right instance or access level gets 403.
//! - A configured hash that is not a valid argon2 PHC string is logged at WARN
//!   and can never match; it does not disable the other tokens.
//! - A path that names no instance is treated as `core`.
//! - The wildcard `"*"` in a token's `modules` never covers `core`; core
//!   access must be granted by name.
//! - Replacing the tokens ([`Authenticator::set_tokens`]) clears the cache, so a
//!   revoked token stops working on the next request.
//!
//! The 60 second cache and the concurrency cap together bound the cost of
//! argon2, which is deliberately slow: a client cannot make the server spend
//! unbounded CPU by sending many distinct bad tokens, because the extra
//! requests are turned away with 503 instead of queueing.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// How long a successful verification stays cached.
pub const CACHE_TTL: Duration = Duration::from_secs(60);

/// Upper bound on argon2 verifications running at the same time.
pub const MAX_CONCURRENT_VERIFICATIONS: usize = 4;

/// Token access level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// `GET` and `HEAD` only.
    Read,
    /// Every method.
    Write,
}

/// One configured bearer token (mirrors the core's `[[api.token]]` config entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSpec {
    /// Label used in logs; never the token itself.
    pub name: String,
    /// argon2 PHC string of the bearer token.
    pub hash: String,
    /// Instance names or `"*"`; `"core"` for `/api/core`.
    pub modules: Vec<String>,
    /// What the token may do on the paths it reaches.
    pub access: Access,
}

impl TokenSpec {
    /// Whether this token may reach `instance`. `"*"` never covers `core`.
    pub fn allows_instance(&self, instance: &str) -> bool {
        self.modules
            .iter()
            .any(|m| m == instance || (m == "*" && instance != "core"))
    }

    /// Whether this token's access level permits `method`.
    pub fn allows_method(&self, method: &Method) -> bool {
        match self.access {
            Access::Write => true,
            Access::Read => is_read(method),
        }
    }
}

/// What an accepted token may reach, as the auth layer attaches it to a request: the instances and access level, and
/// the token's name for logs. It carries nothing secret (no hash), so handing it to a handler leaks nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedModules {
    /// The token's label, for logs.
    pub token: String,
    /// The token lists `"*"`: every instance except `core`.
    pub all: bool,
    /// The instances the token names (including `core` if granted).
    pub names: BTreeSet<String>,
    /// The token's access level.
    pub access: Access,
}

impl AuthorizedModules {
    /// The reach of `spec`, without its hash.
    pub fn of(spec: &TokenSpec) -> AuthorizedModules {
        AuthorizedModules {
            token: spec.name.clone(),
            all: spec.modules.iter().any(|m| m == "*"),
            names: spec.modules.iter().filter(|m| *m != "*").cloned().collect(),
            access: spec.access,
        }
    }

    /// Whether the token may reach `instance`; the same rule as [`TokenSpec::allows_instance`].
    pub fn allows_instance(&self, instance: &str) -> bool {
        self.names.contains(instance) || (self.all && instance != "core")
    }
}

fn is_read(method: &Method) -> bool {
    method == Method::GET || method == Method::HEAD
}

/// Paths reachable without a token.
const PUBLIC_PATHS: [&str; 2] = ["/healthz", "/readyz"];

/// The instance an API path addresses: `/api/<instance>/...` gives `<instance>`
/// (so `/api/core/...` gives `core`). The raw (not percent-decoded) segment is
/// returned; the dispatcher uses the same function so both always agree.
pub fn instance_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/")?;
    let seg = rest.split('/').next().unwrap_or_default();
    if seg.is_empty() { None } else { Some(seg) }
}

/// Why a token was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// No configured token matches.
    Invalid,
    /// Every argon2 permit is in use; try again later.
    Busy,
}

/// Token list and verification cache, swapped together on rotation.
struct AuthState {
    tokens: Arc<[Arc<TokenSpec>]>,
    /// blake3(token) -> (matched spec, expiry).
    cache: BTreeMap<[u8; 32], (Arc<TokenSpec>, Instant)>,
    /// Bumped on every rotation, so in-flight verifications against an old
    /// token list never populate the new cache (or succeed against a revoked token).
    generation: u64,
}

/// Token verifier with a verification cache and bounded argon2 concurrency.
pub struct Authenticator {
    state: RwLock<AuthState>,
    permits: Arc<Semaphore>,
    verifications: AtomicU64,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
}

fn warn_invalid_hashes(tokens: &[TokenSpec]) {
    for t in tokens {
        if PasswordHash::new(&t.hash).is_err() {
            tracing::warn!(target: "rustworld::api", token = %t.name, "invalid argon2 PHC hash; token can never match");
        }
    }
}

impl Authenticator {
    /// Creates a verifier for `tokens`. Hashes that do not parse are logged and skipped at match time.
    pub fn new(tokens: Vec<TokenSpec>) -> Self {
        warn_invalid_hashes(&tokens);
        Self {
            state: RwLock::new(AuthState {
                tokens: tokens.into_iter().map(Arc::new).collect(),
                cache: BTreeMap::new(),
                generation: 0,
            }),
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_VERIFICATIONS)),
            verifications: AtomicU64::new(0),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
        }
    }

    /// Atomically replace the token list and drop every cached verification.
    pub fn set_tokens(&self, tokens: Vec<TokenSpec>) {
        warn_invalid_hashes(&tokens);
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.tokens = tokens.into_iter().map(Arc::new).collect();
        st.cache.clear();
        st.generation = st.generation.wrapping_add(1);
        tracing::info!(target: "rustworld::api", count = st.tokens.len(), "API tokens rotated");
    }

    /// Number of argon2 verifications run so far (observability for tests).
    pub fn argon2_verifications(&self) -> u64 {
        self.verifications.load(Ordering::Relaxed)
    }

    /// Highest number of argon2 verification batches (one per uncached request) seen running at once.
    pub fn peak_argon2_concurrency(&self) -> usize {
        self.peak_in_flight.load(Ordering::Relaxed)
    }

    /// Find the token spec matching `token`, consulting the cache first.
    ///
    /// A cache hit costs no permit. A miss takes one of
    /// [`MAX_CONCURRENT_VERIFICATIONS`] permits without waiting and returns
    /// [`VerifyError::Busy`] if none is free. Only successes are cached, so
    /// invalid tokens always pay the full argon2 cost.
    pub async fn verify(self: &Arc<Self>, token: &str) -> Result<Arc<TokenSpec>, VerifyError> {
        let key: [u8; 32] = *blake3::hash(token.as_bytes()).as_bytes();
        let (tokens, generation) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some((spec, exp)) = st.cache.get(&key)
                && *exp > Instant::now()
            {
                return Ok(Arc::clone(spec));
            }
            (Arc::clone(&st.tokens), st.generation)
        };
        let permit = Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| VerifyError::Busy)?;
        let this = Arc::clone(self);
        let owned = token.to_owned();
        // argon2 is deliberately slow; keep it off the async workers. The permit
        // moves into the closure, so it is held until the work really finishes
        // even if this request is dropped.
        let found = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            this.verify_uncached(&tokens, &owned)
        })
        .await
        .ok()
        .flatten()
        .ok_or(VerifyError::Invalid)?;
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if st.generation != generation {
            // Tokens rotated while verifying; the match is against a stale list.
            return Err(VerifyError::Invalid);
        }
        let now = Instant::now();
        st.cache.retain(|_, (_, exp)| *exp > now);
        st.cache.insert(key, (Arc::clone(&found), now + CACHE_TTL));
        Ok(found)
    }

    fn verify_uncached(&self, tokens: &[Arc<TokenSpec>], token: &str) -> Option<Arc<TokenSpec>> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
        let argon = Argon2::default();
        let found = tokens.iter().find(|spec| {
            let Ok(parsed) = PasswordHash::new(&spec.hash) else {
                return false;
            };
            self.verifications.fetch_add(1, Ordering::Relaxed);
            argon.verify_password(token.as_bytes(), &parsed).is_ok()
        });
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        found.cloned()
    }
}

pub(crate) fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub(crate) fn unauthorized() -> Response {
    let mut resp = error(StatusCode::UNAUTHORIZED, "unauthorized");
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    resp
}

pub(crate) fn bearer(req: &Request) -> Option<&str> {
    let value = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() || token.contains(char::is_whitespace) {
        None
    } else {
        Some(token)
    }
}

/// axum middleware (`from_fn_with_state`): every path except `/healthz` and
/// `/readyz` needs a valid bearer token scoped to the addressed instance. Paths
/// that address no instance (anything but `/api/<instance>...`) need `core`.
pub async fn require_token(
    State(auth): State<Arc<Authenticator>>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if PUBLIC_PATHS.contains(&path) {
        return next.run(req).await;
    }
    let Some(token) = bearer(&req) else {
        tracing::debug!(target: "rustworld::api", ?path, "missing bearer token");
        return unauthorized();
    };
    let spec = match auth.verify(token).await {
        Ok(spec) => spec,
        Err(VerifyError::Busy) => {
            tracing::debug!(target: "rustworld::api", ?path, "argon2 verification limit reached");
            return error(StatusCode::SERVICE_UNAVAILABLE, "busy");
        }
        Err(VerifyError::Invalid) => {
            tracing::debug!(target: "rustworld::api", ?path, "invalid bearer token");
            return unauthorized();
        }
    };
    // Fail closed: a path that names no instance is treated as core.
    let instance = instance_of(path).unwrap_or("core");
    if !spec.allows_instance(instance) || !spec.allows_method(req.method()) {
        // No raw path at WARN: it is attacker-chosen text. The instance segment is Debug-escaped.
        tracing::warn!(target: "rustworld::api", token = %spec.name, method = %req.method(), ?instance, "forbidden");
        return error(StatusCode::FORBIDDEN, "forbidden");
    }
    // Core routes that act for an instance named in the request (such as the audit log) check it against the token.
    req.extensions_mut().insert(AuthorizedModules::of(&spec));
    next.run(req).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use argon2::{Algorithm, Params, PasswordHasher, Version};
    use axum::Router;
    use axum::body::Body;
    use axum::middleware::from_fn_with_state;
    use axum::routing::get;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn auth() -> Arc<Authenticator> {
        let params = Params::new(8, 1, 1, None).unwrap();
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let hash = argon
            .hash_password_with_salt(b"tok", b"testsalt1234")
            .unwrap()
            .to_string();
        Arc::new(Authenticator::new(vec![TokenSpec {
            name: "t".to_string(),
            hash,
            modules: vec!["core".to_string()],
            access: Access::Read,
        }]))
    }

    #[tokio::test]
    async fn busy_when_all_permits_taken() {
        let auth = auth();
        let held: Vec<_> = (0..MAX_CONCURRENT_VERIFICATIONS)
            .map(|_| Arc::clone(&auth.permits).try_acquire_owned().unwrap())
            .collect();
        assert_eq!(auth.verify("tok").await, Err(VerifyError::Busy));
        assert_eq!(auth.argon2_verifications(), 0);
        drop(held);
        assert_eq!(auth.verify("tok").await.unwrap().name, "t");
        // Cached hits need no permit.
        let _held: Vec<_> = (0..MAX_CONCURRENT_VERIFICATIONS)
            .map(|_| Arc::clone(&auth.permits).try_acquire_owned().unwrap())
            .collect();
        assert_eq!(auth.verify("tok").await.unwrap().name, "t");
    }

    #[tokio::test]
    async fn busy_renders_503() {
        let auth = auth();
        let _held: Vec<_> = (0..MAX_CONCURRENT_VERIFICATIONS)
            .map(|_| Arc::clone(&auth.permits).try_acquire_owned().unwrap())
            .collect();
        let app = Router::new()
            .route("/api/core/status", get(|| async { "ok" }))
            .layer(from_fn_with_state(auth, require_token));
        let req = Request::builder()
            .uri("/api/core/status")
            .header("authorization", "Bearer tok")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body, json!({"error": "busy"}));
    }
}
