//! House keys sealed with the key ring of `LG_SAN_MATEO_KEY` (ADR 0040).
//!
//! A house key is a secret that littleguy sends itself: a model key, the
//! search key, a chat token, or a variable that the config names. Each one
//! used to live in the environment. Now the ring of [`KEY_VAR`] seals each
//! one into [`FILE`] beside the database, so the environment holds one
//! secret instead of many.
//!
//! [`HouseKeys`] is the one lookup of the daemon. It reads a secret by its
//! variable name. A sealed value wins over the environment
//! (`littleguy_core::house_keys::source`). A name that the file does not
//! hold comes from the environment, so a setup with no file works as
//! before.
//!
//! The owner writes the file with `lg keys` ([`cli`]). The daemon reads it
//! at start only.
//!
//! The file also holds [`WORKSPACE_KEY`], the data key of the workspace
//! snapshots. The daemon makes it at its first start with a ring (ADR
//! `the-workspace-is-encrypted-at-rest`).

#[cfg(feature = "sealed-keys")]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "sealed-keys")]
use anyhow::Context;
use anyhow::Result;
use autumn_harvest::payload_codec::PayloadCodecs;
use littleguy_core::house_keys::{Source, source};

#[cfg(feature = "sealed-keys")]
pub mod cli;
#[cfg(feature = "sealed-keys")]
mod store;

#[cfg(feature = "sealed-keys")]
pub use store::{Store, ring};

/// The variable that holds the active key of the ring: 32 random bytes in
/// base64. It is the one bootstrap secret.
#[cfg(feature = "sealed-keys")]
pub const KEY_VAR: &str = "LG_SAN_MATEO_KEY";

/// The variable that holds the id of [`KEY_VAR`]. A rotation changes it.
#[cfg(feature = "sealed-keys")]
pub const KEY_ID_VAR: &str = "LG_SAN_MATEO_KEY_ID";

/// The variable that holds the retired keys that still open data:
/// `id=base64,id=base64`. It is set only while a rotation runs.
#[cfg(feature = "sealed-keys")]
pub const RETIRED_VAR: &str = "LG_SAN_MATEO_KEY_RETIRED";

/// The id of [`KEY_VAR`] when [`KEY_ID_VAR`] is unset. San Mateo sealed its
/// first tokens under this id.
#[cfg(feature = "sealed-keys")]
pub const DEFAULT_KEY_ID: &str = "k1";

/// The sealed file, beside `lg.db`.
pub const FILE: &str = "house-keys.json";

/// The name of the data key of the workspace snapshots in [`FILE`]. It is
/// not a variable name, so `lg keys set` and `lg keys import` refuse it, and
/// no variable of the environment has it.
#[cfg(feature = "sealed-keys")]
pub const WORKSPACE_KEY: &str = "workspace-key";

/// The codec key id in the envelope of each snapshot. A rotation of the
/// ring seals [`WORKSPACE_KEY`] again and does not change the data key, so
/// this id stays.
#[cfg(feature = "sealed-keys")]
const WORKSPACE_KEY_ID: &str = "w1";

/// The house keys that each build knows by name. `lg keys import` seals
/// these, and the variables that the config names.
#[cfg(feature = "sealed-keys")]
pub const KNOWN: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    // The token of a relay that holds a ChatGPT plan.
    "LG_CHATGPT_PLAN_TOKEN",
    crate::tools::SEARCH_KEY_ENV,
    "DISCORD_BOT_TOKEN",
    "SLACK_BOT_TOKEN",
    "SLACK_APP_TOKEN",
    "SLACK_SIGNING_SECRET",
];

/// Reads one environment variable.
pub type Env = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The environment of this process.
#[must_use]
pub fn process_env() -> Env {
    Arc::new(|name: &str| std::env::var(name).ok())
}

/// The sealed file beside `db`.
#[must_use]
pub fn path_for(db: &Path) -> PathBuf {
    db.parent().unwrap_or_else(|| Path::new(".")).join(FILE)
}

/// The secrets of the daemon: the opened house keys, then the environment.
#[derive(Clone)]
pub struct HouseKeys {
    /// Each opened house key by name. A `Secret` never shows in a `Debug`
    /// line.
    #[cfg(feature = "sealed-keys")]
    sealed: BTreeMap<String, san_mateo::Secret>,
    /// The codecs of the workspace snapshots: keyed with [`WORKSPACE_KEY`]
    /// when it is open, else plain.
    workspace: PayloadCodecs,
    /// Keeps [`WORKSPACE_KEY`] in the file while this process encrypts
    /// with it.
    #[cfg(feature = "sealed-keys")]
    in_use: Option<Arc<littleguy_stores::held_lock::HeldLock>>,
    env: Env,
}

impl std::fmt::Debug for HouseKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = f.debug_struct("HouseKeys");
        #[cfg(feature = "sealed-keys")]
        out.field("sealed", &self.sealed_names());
        out.finish_non_exhaustive()
    }
}

impl Default for HouseKeys {
    /// The environment of this process, with no sealed key.
    fn default() -> Self {
        Self::env_only(process_env())
    }
}

impl HouseKeys {
    /// A lookup with no sealed key: each secret comes from `env`.
    #[must_use]
    pub fn env_only(env: Env) -> Self {
        Self {
            #[cfg(feature = "sealed-keys")]
            sealed: BTreeMap::new(),
            workspace: PayloadCodecs::default(),
            #[cfg(feature = "sealed-keys")]
            in_use: None,
            env,
        }
    }

    /// [`Self::load`] for a process that runs the assistant. With a ring in
    /// `env`, it also makes [`WORKSPACE_KEY`] when the file has none, so
    /// each workspace snapshot is encrypted.
    ///
    /// The load comes first. So a ring that does not open the file fails
    /// before it seals a new key there.
    ///
    /// # Errors
    ///
    /// As [`Self::load`]. Also when the ring of `env` is not valid, or the
    /// file does not write.
    #[cfg(feature = "sealed-keys")]
    pub fn open(db: &Path, env: &Env) -> Result<Self> {
        let Some(ring) = ring(env.as_ref())? else {
            return Self::load(db, Arc::clone(env));
        };
        let store = Store::beside(db);
        // The mark comes before the read, so no `lg keys remove` falls
        // between the two.
        let in_use = store.use_workspace_key()?;
        let mut keys = Self::load(db, Arc::clone(env))?;
        if !keys.sealed.contains_key(WORKSPACE_KEY) {
            let key = store.workspace_key(&ring)?;
            keys.workspace = workspace_codecs(&key)?;
            keys.sealed.insert(String::from(WORKSPACE_KEY), key);
        }
        keys.in_use = Some(Arc::new(in_use));
        Ok(keys)
    }

    /// [`Self::load`]. This build has no ring, so the workspace snapshots
    /// stay plain.
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    #[cfg(not(feature = "sealed-keys"))]
    pub fn open(db: &Path, env: &Env) -> Result<Self> {
        Self::load(db, Arc::clone(env))
    }

    /// Opens the sealed file beside `db` with the ring of `env`. With no
    /// file, each secret comes from `env`. The log names each variable
    /// that is sealed and also set in `env`.
    ///
    /// # Errors
    ///
    /// Returns an error when the file holds keys and `env` has no
    /// [`KEY_VAR`], when a key does not open with the ring, or when the
    /// file does not read.
    #[cfg(feature = "sealed-keys")]
    pub fn load(db: &Path, env: Env) -> Result<Self> {
        let store = Store::beside(db);
        let names = store.list()?;
        if names.is_empty() {
            return Ok(Self::env_only(env));
        }
        let ring = ring(env.as_ref())?.with_context(|| {
            format!(
                "{} holds sealed keys: set {KEY_VAR} to open them",
                store.path().display()
            )
        })?;
        let sealed = store.open_all(&ring)?;
        let workspace = sealed
            .get(WORKSPACE_KEY)
            .map(workspace_codecs)
            .transpose()?
            .unwrap_or_default();
        let keys = Self {
            sealed,
            workspace,
            in_use: None,
            env,
        };
        for name in keys.shadowed() {
            tracing::warn!(
                "The sealed value of {name} overrides the environment. If the sealed value is stale, \
                 update it with `lg keys set {name}` and restart lg serve. Otherwise, unset {name}."
            );
        }
        tracing::info!(sealed = ?keys.sealed_names(), "the house keys are open");
        Ok(keys)
    }

    /// Takes `env` for each secret. This build has no ring, so a sealed
    /// file beside `db` fails the start: the build would ignore its keys.
    ///
    /// # Errors
    ///
    /// Returns an error when the sealed file exists.
    #[cfg(not(feature = "sealed-keys"))]
    pub fn load(db: &Path, env: Env) -> Result<Self> {
        let path = path_for(db);
        if path.exists() {
            anyhow::bail!(crate::features::missing(
                &format!("{}", path.display()),
                "sealed-keys"
            ));
        }
        Ok(Self::env_only(env))
    }

    /// The secret named `name`: its sealed value, else the environment.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<String> {
        let env = (self.env)(name);
        match source(self.sealed_value(name).is_some(), env.is_some()) {
            Source::Sealed => self.sealed_value(name).map(str::to_owned),
            Source::Env => env,
            Source::Missing => None,
        }
    }

    /// The codecs of the workspace snapshots. They encrypt when the sealed
    /// file holds [`WORKSPACE_KEY`]. Each clone shares the key.
    #[must_use]
    pub fn workspace_codecs(&self) -> PayloadCodecs {
        self.workspace.clone()
    }

    /// A lookup function for the parts that take one.
    #[must_use]
    pub fn lookup(self: &Arc<Self>) -> Env {
        let keys = Arc::clone(self);
        Arc::new(move |name: &str| keys.get(name))
    }

    /// The names of the sealed keys, in order.
    #[cfg(feature = "sealed-keys")]
    #[must_use]
    pub fn sealed_names(&self) -> Vec<&str> {
        self.sealed.keys().map(String::as_str).collect()
    }

    /// The sealed names that the environment sets too.
    #[cfg(feature = "sealed-keys")]
    #[must_use]
    pub fn shadowed(&self) -> Vec<&str> {
        self.sealed_names()
            .into_iter()
            .filter(|name| (self.env)(name).is_some())
            .collect()
    }

    #[cfg(feature = "sealed-keys")]
    fn sealed_value(&self, name: &str) -> Option<&str> {
        self.sealed.get(name).map(san_mateo::Secret::expose)
    }

    #[cfg(not(feature = "sealed-keys"))]
    #[expect(
        clippy::unused_self,
        reason = "the sealed build reads self, and both builds share one signature"
    )]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "the sealed build reads a map, so the shared signature is not const"
    )]
    fn sealed_value(&self, _name: &str) -> Option<&str> {
        None
    }
}

/// The codecs that encrypt with the data key `key`. No error shows the key.
#[cfg(feature = "sealed-keys")]
fn workspace_codecs(key: &san_mateo::Secret) -> Result<PayloadCodecs> {
    use autumn_harvest::aead_codec::{AeadCodec, DataKey};
    let key = DataKey::from_base64(key.expose()).with_context(|| format!("the {WORKSPACE_KEY}"))?;
    let codecs = PayloadCodecs::default();
    AeadCodec::new(WORKSPACE_KEY_ID, &key)?.register_with(&codecs)?;
    Ok(codecs)
}

/// The variables of `config` that hold a secret and that the daemon reads
/// through [`HouseKeys`]: the hook tokens, the fleet token, each client
/// secret, and each MCP variable. `lg keys import` seals them.
///
/// [`littleguy_core::Config::secret_vars`] is the whole list. It also names
/// the bucket keys of `[durability]` and the bearer of `[telemetry]`. Those
/// come from the environment only, so a sealed copy would not work.
#[must_use]
#[cfg(feature = "sealed-keys")]
pub fn config_names(config: &littleguy_core::Config) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    if let Some(hooks) = &config.hooks {
        names.push(hooks.token_env.clone());
        names.extend(hooks.owner_token_env.iter().cloned());
    }
    if let Some(ownership) = config
        .durability
        .as_ref()
        .and_then(|durability| durability.ownership.as_ref())
    {
        names.push(ownership.token_env.clone());
    }
    if let Some(section) = &config.san_mateo {
        names.extend(
            section
                .integrations
                .iter()
                .filter_map(|i| i.client_secret_env.clone()),
        );
        names.extend(section.remote.iter().map(|r| r.token_var().to_owned()));
    }
    if let Some(projects) = &config.projects {
        names.extend(projects.git_token_env.clone());
    }
    if let Some(relay) = &config.chat_relay {
        names.push(relay.bearer_env.clone());
    }
    if let Some(name) = config
        .memory
        .embeddings
        .as_ref()
        .and_then(|section| section.key_env.clone())
    {
        names.push(name);
    }
    if let Some(littleguy_core::config::GateBackend::Jev { key_env, .. }) =
        config.gate.as_ref().map(|gate| &gate.backend)
    {
        names.push(key_env.clone());
    }
    for server in &config.mcp {
        match &server.transport {
            littleguy_core::McpTransport::Stdio { env, .. } => names.extend(env.iter().cloned()),
            littleguy_core::McpTransport::Http { bearer_env, .. } => {
                names.extend(bearer_env.iter().cloned());
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// The value of each secret that this daemon may hold: the known names,
/// each name that `config` reads as a secret, each sealed name and the ring
/// itself. A patch scans for them, so a secret never reaches a public PR (ADR 0042).
/// A session case holds none either.
#[must_use]
#[cfg(any(feature = "patches", feature = "session-cases"))]
pub fn values(keys: &HouseKeys, config: &littleguy_core::Config) -> Vec<String> {
    let mut names: Vec<String> = KNOWN.iter().map(|name| (*name).to_owned()).collect();
    names.extend(config.secret_vars());
    names.extend(keys.sealed_names().into_iter().map(str::to_owned));
    names.push(String::from(KEY_VAR));
    names.sort();
    names.dedup();
    let mut secrets: Vec<_> = names.iter().filter_map(|name| keys.get(name)).collect();
    // The ring reads the environment directly. Match each key even without its id.
    if let Some(retired) = (keys.env)(RETIRED_VAR) {
        for entry in retired.split(',') {
            if let Some((_, key)) = entry.split_once('=') {
                let key = key.trim();
                if !key.is_empty() {
                    secrets.push(key.to_owned());
                }
            }
        }
    }
    secrets
}

/// The shortest secret that the scan looks for. A shorter value would
/// match ordinary text.
#[cfg(any(feature = "patches", feature = "session-cases"))]
const MIN_SECRET_CHARS: usize = 8;

/// The values of `secrets` that are long enough to scan for.
#[must_use]
#[cfg(any(feature = "patches", feature = "session-cases"))]
pub fn scannable(secrets: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<String> = secrets
        .into_iter()
        .map(|value| value.trim().to_owned())
        .filter(|value| value.chars().count() >= MIN_SECRET_CHARS)
        .collect();
    values.sort();
    values.dedup();
    values
}

#[cfg(test)]
#[cfg(feature = "sealed-keys")]
mod tests;

#[cfg(test)]
#[cfg(not(feature = "sealed-keys"))]
mod plain_tests {
    use super::*;

    #[test]
    fn a_build_without_the_ring_reads_the_environment_and_refuses_a_sealed_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let env: Env = Arc::new(|name: &str| (name == "X").then(|| String::from("v")));
        let keys = HouseKeys::load(&db, Arc::clone(&env)).unwrap();
        assert_eq!(keys.get("X").as_deref(), Some("v"));
        assert_eq!(keys.get("Y"), None);
        std::fs::write(path_for(&db), "{}").unwrap();
        let error = HouseKeys::load(&db, env).unwrap_err().to_string();
        assert!(error.contains("sealed-keys"), "{error}");
    }
}
