//! OAuth connections, kept by an embedded San Mateo on SQLite.
//!
//! San Mateo seals each token with AES-256-GCM and refreshes it before it
//! expires. Its data lives in `san-mateo.db` next to `lg.db`, or in the
//! durable tenant database (ADR 0052). The sealing key comes from
//! `LG_SAN_MATEO_KEY` only, so the file alone opens nothing.
//! The same ring seals the house keys ([`crate::house_keys`], ADR 0040), and
//! its retired keys open the tokens that they sealed.
//!
//! Each tool call goes through a San Mateo grant (ADR
//! `calls-through-a-grant`, [`callers`]). In the local mode, lg mints the
//! grant for its owner.
//!
//! In the remote mode (ADR 0062), another San Mateo keeps the connections,
//! such as zerg (zerg ADR 0018). lg then serves no page and keeps no
//! credential. With `token_env`, the remote made the grant, and a tool
//! call goes to `<remote>/grant/proxy/<integration>`.
//!
//! The remote mode also runs San Mateo in memory, with one connection for
//! each integration. That connection holds the token of the remote, and
//! its provider sends each call to the remote. The camel steps use it,
//! because they take no grant yet (san-mateo#129). With the older
//! `bearer_env`, the tools use it too, because that token is no grant.
//!
//! The connect pages and the OAuth callback listen on a loopback address.
//! The owner runs `lg connect <integration>` and opens the link in a
//! browser on the same machine. The REST API needs a secret key that the
//! daemon makes at each start and never shows, so no other client uses it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use littleguy_core::{IntegrationSettings, RemoteSanMateo, SanMateoConfig};
use littleguy_stores::san_mateo::SanMateoStore;
use san_mateo::caller::{ProviderCaller as _, RemoteClient};
use san_mateo::store::ConnectionFilter;
use san_mateo::transport::TransportConfig;
use san_mateo::{
    AuthMode, Background, BackgroundSettings, Catalog, ConnectSessionInput, ConnectionKey, EndUser,
    EnvironmentConfig, HttpTransport, IntegrationPatch, KeyRing, NewIntegration, RemoteSettings,
    ReqwestTransport, SanMateo, Secret,
};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::protocol::ConnectionEntry;

#[cfg(feature = "projects")]
mod accounts;
#[cfg(feature = "api")]
mod api;
#[cfg(any(feature = "google", feature = "api"))]
mod callers;
#[cfg(feature = "google")]
mod google;
mod remote_headers;

pub use crate::house_keys::KEY_VAR;

/// The San Mateo environment of the daemon.
pub const ENVIRONMENT: &str = "lg";

/// The San Mateo database, next to `lg.db`.
pub const DB_FILE: &str = "san-mateo.db";

/// The name of `san-mateo.db` after its rows move into a tenant database.
pub const IMPORTED_FILE: &str = "san-mateo.db.imported";

/// The San Mateo database next to `db`.
#[must_use]
pub fn path_for(db: &Path) -> PathBuf {
    db.parent().unwrap_or_else(|| Path::new(".")).join(DB_FILE)
}

/// Test hooks: a fake provider network and catalog.
#[derive(Default)]
pub struct Hooks {
    /// The HTTP transport. `None` is the real network.
    pub transport: Option<Arc<dyn HttpTransport>>,
    /// The provider catalog. `None` is the built-in one.
    pub catalog: Option<Catalog>,
}

/// A secret key for the REST API that no one else learns.
fn fresh_secret_key() -> Result<String> {
    let mut bytes = [0_u8; 24];
    getrandom::fill(&mut bytes).context("reading randomness for the San Mateo secret key")?;
    let hex = bytes
        .iter()
        .fold(String::with_capacity(48), |mut text, byte| {
            use std::fmt::Write as _;
            let _ = write!(text, "{byte:02x}");
            text
        });
    Ok(format!("sk_lg_{hex}"))
}

/// The running San Mateo: the service, its pages and its refresh loop.
pub struct Connections {
    san: SanMateo,
    owner: String,
    server_url: String,
    /// Each integration key with its provider.
    integrations: Vec<(String, String)>,
    /// Who keeps the connections.
    keeper: Keeper,
    /// The grant of the tool calls. `None` with no integration.
    #[cfg(any(feature = "google", feature = "api"))]
    callers: Option<Arc<callers::Callers>>,
}

/// Who keeps the connections.
enum Keeper {
    /// This San Mateo, with its refresh loop and its pages.
    Local(Local),
    /// A remote that takes the bearer token of its proxy (`bearer_env`).
    Bearer,
    /// A remote that takes a grant token (`token_env`).
    Grant(Box<RemoteClient>),
}

/// What the local mode runs beside the service.
struct Local {
    background: Background,
    stop: oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Connections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connections")
            .field("server_url", &self.server_url)
            .field("integrations", &self.integrations)
            .finish_non_exhaustive()
    }
}

/// The listing of the connections, beside the loop of the daemon.
#[derive(Clone)]
pub struct Lister {
    san: SanMateo,
    /// The remote that keeps the connections of a grant. A grant lists no
    /// connection.
    remote: Option<String>,
    /// The person whose connections count.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    owner: String,
    /// The client of the remote that keeps the connections of a grant.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    client: Option<RemoteClient>,
}

impl std::fmt::Debug for Lister {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lister").finish_non_exhaustive()
    }
}

impl Lister {
    /// Every connection, with no credentials.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub async fn list(&self) -> Result<Vec<ConnectionEntry>> {
        let summaries = self
            .san
            .list_connections(ENVIRONMENT, &ConnectionFilter::default())
            .await
            .context("listing the connections")?;
        Ok(summaries
            .into_iter()
            .map(|c| ConnectionEntry {
                integration: c.provider_config_key,
                connection: c.connection_id,
                provider: c.provider,
                created_at: c.created_at.to_rfc3339(),
                refresh_exhausted: c.refresh_exhausted,
            })
            .collect())
    }

    /// Whether the owner has a working connection of `integration`. The
    /// daemon asks at each tick while a call waits for a connect (ADR
    /// `a-call-waits-for-a-connect`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not read, or the remote does
    /// not answer.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    pub async fn has(&self, integration: &str) -> Result<bool> {
        if let Some(client) = &self.client {
            // The remote gives a link while the connection is missing.
            let link = asked(client.connect_link(integration)).await?;
            return Ok(link.is_none());
        }
        let found = find_newest(&self.san, integration, &self.owner)
            .await
            .map_err(anyhow::Error::msg)?;
        Ok(found.is_some())
    }
}

/// The answer to a listing of the connections: off with no San Mateo.
///
/// # Errors
///
/// Returns an error when the store fails.
pub async fn listing(lister: Option<&Lister>) -> Result<crate::protocol::Response> {
    let Some(lister) = lister else {
        return Ok(crate::protocol::Response::Off {
            message: String::from(NO_CONNECTIONS),
        });
    };
    if let Some(remote) = &lister.remote {
        return Ok(crate::protocol::Response::Off {
            message: format!("the San Mateo remote at {remote} keeps the connections"),
        });
    }
    Ok(crate::protocol::Response::Connections {
        entries: lister.list().await?,
    })
}

/// Why a daemon has no connections.
pub const NO_CONNECTIONS: &str =
    "this daemon keeps no OAuth connections. Add a [san_mateo] section";

impl Connections {
    /// Opens the store, puts each integration of `config`, and serves the
    /// connect pages on `config.bind`. The store is in the durable
    /// `tenant` database, or in `san-mateo.db` next to `db`
    /// ([`open_store`]).
    ///
    /// `keys` is the ring of `LG_SAN_MATEO_KEY` ([`crate::house_keys::ring`]).
    /// `secret` reads one secret by its variable name, for the client
    /// secrets.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not open, an integration is not
    /// valid, or the address does not bind.
    pub async fn start(
        config: &SanMateoConfig,
        owner: &str,
        db: &Path,
        tenant: Option<&Path>,
        keys: KeyRing,
        secret: impl Fn(&str) -> Option<String> + Sync,
        hooks: Hooks,
    ) -> Result<Self> {
        let store = open_store(db, tenant).await?;
        let listener = TcpListener::bind(config.bind)
            .await
            .with_context(|| format!("binding {}", config.bind))?;
        let address: SocketAddr = listener.local_addr()?;
        let server_url = format!("http://{address}");
        let mut environment = EnvironmentConfig::new(ENVIRONMENT, fresh_secret_key()?);
        // With a page, San Mateo tells the holder of the grant which
        // integration has no connection. lg shows a link of its own
        // ([`Self::connect`]), so no one opens this one.
        environment.grant_connect_url = Some(format!("{server_url}/connect"));
        #[cfg(any(feature = "google", feature = "api"))]
        let ring = keys.clone();
        let mut builder = SanMateo::builder()
            .server_url(server_url.as_str())
            .environment(environment)
            .key_ring(keys)
            .store(Arc::new(store.sqlite()));
        if let Some(transport) = hooks.transport {
            builder = builder.transport(transport);
        }
        if let Some(catalog) = catalog(config.catalog.as_deref(), hooks.catalog)? {
            builder = builder.catalog(catalog);
        }
        let san = builder.build().context("building San Mateo")?;
        put_integrations(&san, config, &secret).await?;
        #[cfg(any(feature = "google", feature = "api"))]
        let callers = if config.integrations.is_empty() {
            None
        } else {
            let grant = callers::LocalGrant {
                san: san.clone(),
                store,
                keys: ring,
                owner: owner.to_owned(),
                integrations: keys_of(config),
                require_purpose: config.require_purpose,
            };
            let callers = callers::Callers::local(grant)
                .await
                .context("making the San Mateo grant of lg")?;
            Some(Arc::new(callers))
        };
        let app = san_mateo::api::router(san.clone());
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(async move {
            let served = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await;
            if let Err(error) = served {
                tracing::warn!(%error, "the San Mateo pages stopped");
            }
        });
        let background = san.start_background(BackgroundSettings {
            run_syncs: false,
            ..BackgroundSettings::default()
        });
        tracing::info!(%server_url, integrations = config.integrations.len(), "San Mateo is running");
        Ok(Self {
            san,
            owner: owner.to_owned(),
            server_url,
            integrations: config
                .integrations
                .iter()
                .map(|i| (i.key.clone(), i.provider.clone()))
                .collect(),
            keeper: Keeper::Local(Local {
                background,
                stop,
                serving,
            }),
            #[cfg(any(feature = "google", feature = "api"))]
            callers,
        })
    }

    /// Starts the remote mode of `config` (ADR 0062). `secret` reads the
    /// token of the remote. With a grant token, the tools call the remote
    /// through a [`RemoteClient`].
    ///
    /// San Mateo also runs in memory, with one connection of `owner` for
    /// each integration. Each connection holds the token of the remote, and
    /// sends each call there. The camel steps use it. The tools use it with
    /// the older `bearer_env`, through a grant that lives in memory.
    ///
    /// # Errors
    ///
    /// Returns an error when the section has no remote, the token is
    /// unset, or San Mateo refuses the setup.
    pub async fn start_remote(
        config: &SanMateoConfig,
        owner: &str,
        secret: impl Fn(&str) -> Option<String> + Sync,
        hooks: Hooks,
    ) -> Result<Self> {
        let remote = config
            .remote
            .as_ref()
            .context("the San Mateo section has no remote")?;
        let token = secret(remote.token_var())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .with_context(|| {
                format!(
                    "set {}, the token of the San Mateo remote",
                    remote.token_var()
                )
            })?;
        let mut key = [0_u8; 32];
        getrandom::fill(&mut key).context("reading randomness for the San Mateo key")?;
        let base = match hooks.catalog {
            Some(base) => base,
            None => Catalog::builtin().context("reading the built-in San Mateo catalog")?,
        };
        let catalog = base.merge(
            Catalog::from_yaml_str(&remote_catalog(remote, &config.integrations))
                .context("building the catalog of the remote")?,
        );
        let mut transport = match hooks.transport {
            Some(transport) => transport,
            None => Arc::new(
                ReqwestTransport::new(TransportConfig::default())
                    .context("making the HTTP client of the San Mateo remote")?,
            ),
        };
        let keeper = if remote.is_grant() {
            let settings = RemoteSettings {
                url: remote.url.clone(),
                token_env: remote.token_var().to_owned(),
            };
            let client = RemoteClient::from_settings(
                &settings,
                |_| Some(token.clone()),
                Arc::clone(&transport),
            )
            .context("making the client of the San Mateo remote")?;
            // The grant proxy sends on only the headers with its prefix.
            transport = Arc::new(remote_headers::Prefixed::new(transport));
            Keeper::Grant(Box::new(client))
        } else {
            tracing::warn!(
                "[san_mateo] remote.bearer_env goes at the next release: use token_env with a grant token"
            );
            Keeper::Bearer
        };
        let builder = SanMateo::builder()
            .transport(transport)
            .server_url(remote.url.as_str())
            .environment(EnvironmentConfig::new(ENVIRONMENT, fresh_secret_key()?))
            .key_ring(KeyRing::new("remote", key).context("making the San Mateo key")?)
            .store(Arc::new(san_mateo::MemoryStore::new()))
            .catalog(catalog);
        let san = builder.build().context("building San Mateo")?;
        for integration in &config.integrations {
            add_remote(&san, integration, owner, &token).await?;
        }
        #[cfg(any(feature = "google", feature = "api"))]
        let callers = remote_callers(&keeper, &san, owner, keys_of(config)).await?;
        tracing::info!(remote = %remote.url, integrations = config.integrations.len(), "San Mateo calls a remote");
        Ok(Self {
            san,
            owner: owner.to_owned(),
            server_url: remote.url.clone(),
            integrations: config
                .integrations
                .iter()
                .map(|i| (i.key.clone(), i.provider.clone()))
                .collect(),
            keeper,
            #[cfg(any(feature = "google", feature = "api"))]
            callers,
        })
    }

    /// Whether another San Mateo keeps the connections.
    #[must_use]
    pub const fn is_remote(&self) -> bool {
        !matches!(self.keeper, Keeper::Local(_))
    }

    /// The base URL of the connect pages.
    #[cfg(test)]
    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    /// A link that connects one account of `integration` for the owner.
    /// For a plain OAuth provider, the browser goes from it straight to the
    /// provider. For any other, such as one that takes an API key, it opens
    /// the connect page of San Mateo, and the owner types what the provider
    /// needs there.
    ///
    /// With a grant of a remote, the link opens the connect page of the
    /// remote.
    ///
    /// # Errors
    ///
    /// Returns an error when the config has no such integration, the
    /// session does not save, or the remote gives no link.
    pub async fn connect(&self, integration: &str) -> Result<String> {
        if matches!(self.keeper, Keeper::Bearer) {
            bail!(
                "the San Mateo remote at {} keeps the connections. Connect `{integration}` there",
                self.server_url
            );
        }
        let Some((_, provider)) = self.integrations.iter().find(|(key, _)| key == integration)
        else {
            bail!("the config has no integration `{integration}`. Add a [[san_mateo.integration]]");
        };
        if let Keeper::Grant(client) = &self.keeper {
            return asked(client.connect_link(integration))
                .await?
                .with_context(|| {
                    format!(
                        "the San Mateo remote at {} gives no link for `{integration}`: it is \
                         connected there, or the grant does not list it",
                        self.server_url
                    )
                });
        }
        let input = ConnectSessionInput {
            end_user: Some(EndUser {
                id: self.owner.clone(),
                ..EndUser::default()
            }),
            allowed_integrations: vec![integration.to_owned()],
            ..ConnectSessionInput::default()
        };
        let session = self
            .san
            .create_connect_session(ENVIRONMENT, input)
            .await
            .context("making a connect session")?;
        let page = if self.straight_to_provider(provider) {
            format!("oauth/connect/{integration}")
        } else {
            String::from("connect")
        };
        Ok(format!(
            "{}/{page}?connect_session_token={}",
            self.server_url,
            session.token.expose()
        ))
    }

    /// Whether a connect of `provider` needs nothing from the owner but a
    /// sign-in at the provider: OAuth or a GitHub App install, with no
    /// field to fill in first.
    fn straight_to_provider(&self, provider: &str) -> bool {
        self.san.catalog().get(provider).is_some_and(|p| {
            matches!(p.auth_mode, AuthMode::OAuth2 | AuthMode::App)
                && p.connection_config
                    .values()
                    .all(|field| field.automated.unwrap_or(false))
        })
    }

    /// [`Lister::has`], for the daemon.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not read, or the remote does
    /// not answer.
    #[cfg(any(feature = "google", feature = "api"))]
    pub async fn has_connection(&self, integration: &str) -> Result<bool> {
        self.lister().has(integration).await
    }

    /// Every connection, with no credentials.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(test)]
    pub async fn list(&self) -> Result<Vec<ConnectionEntry>> {
        self.lister().list().await
    }

    /// The `san-mateo:` steps of the camel routes, on the integrations of
    /// the config (ADR 0055).
    #[cfg(feature = "camel-san-mateo")]
    #[must_use]
    pub fn camel_steps(&self) -> crate::camel::san_mateo::SanMateoSteps {
        crate::camel::san_mateo::SanMateoSteps::new(
            self.san.clone(),
            ENVIRONMENT,
            self.owner.clone(),
            self.integrations
                .iter()
                .map(|(key, _)| key.clone())
                .collect(),
        )
    }

    /// A handle that lists the connections. It shares the service, so a
    /// read needs no loop of the daemon.
    #[must_use]
    pub fn lister(&self) -> Lister {
        Lister {
            san: self.san.clone(),
            remote: matches!(self.keeper, Keeper::Grant(_)).then(|| self.server_url.clone()),
            #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
            owner: self.owner.clone(),
            #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
            client: match &self.keeper {
                Keeper::Grant(client) => Some(client.as_ref().clone()),
                Keeper::Local(_) | Keeper::Bearer => None,
            },
        }
    }

    /// Deletes one connection. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub async fn disconnect(&self, integration: &str, connection: &str) -> Result<bool> {
        if self.is_remote() {
            bail!(
                "the San Mateo remote at {} keeps the connections. Disconnect there",
                self.server_url
            );
        }
        let key = ConnectionKey::new(integration, connection);
        match self.san.delete_connection(ENVIRONMENT, &key).await {
            Ok(()) => Ok(true),
            Err(san_mateo::Error::UnknownConnection(_)) => Ok(false),
            Err(error) => Err(error).context("deleting the connection"),
        }
    }

    /// Stops the refresh loop and the pages.
    pub async fn stop(self) {
        if let Keeper::Local(local) = self.keeper {
            local.background.stop().await;
            let _ = local.stop.send(());
            let _ = local.serving.await;
        }
        self.san.flush().await;
    }
}

/// How long the daemon waits for one answer of the remote about a
/// connection. The loop of the daemon asks, so a slow remote must not hold
/// it for the full time of a provider call.
const REMOTE_ANSWER: std::time::Duration = std::time::Duration::from_secs(5);

/// The answer of the remote to `question`, within [`REMOTE_ANSWER`].
async fn asked<T>(question: impl Future<Output = san_mateo::Result<T>>) -> Result<T> {
    tokio::time::timeout(REMOTE_ANSWER, question)
        .await
        .context("the San Mateo remote does not answer")?
        .context("asking the San Mateo remote")
}

/// The integration keys of `config`.
#[cfg(any(feature = "google", feature = "api"))]
fn keys_of(config: &SanMateoConfig) -> Vec<String> {
    config.integrations.iter().map(|i| i.key.clone()).collect()
}

/// The callers of the tools in the remote mode. The grant of the remote is
/// the grant of the calls. A bearer token is no grant, so the calls then
/// go through a grant of `san`, the San Mateo in memory.
#[cfg(any(feature = "google", feature = "api"))]
async fn remote_callers(
    keeper: &Keeper,
    san: &SanMateo,
    owner: &str,
    keys: Vec<String>,
) -> Result<Option<Arc<callers::Callers>>> {
    if keys.is_empty() {
        return Ok(None);
    }
    let callers = match keeper {
        Keeper::Grant(client) => callers::Callers::remote(Arc::new((**client).clone()), keys),
        Keeper::Local(_) | Keeper::Bearer => callers::Callers::in_memory(san.clone(), owner, keys)
            .await
            .context("making the San Mateo grant of lg")?,
    };
    Ok(Some(Arc::new(callers)))
}

/// The provider of the remote for the integration `key`.
fn remote_provider(key: &str) -> String {
    format!("lg-remote-{key}")
}

/// One provider for each integration: an API key provider whose key is
/// the token of the remote, and whose base URL is the proxy of the remote
/// for that integration. The config checks the URL and each key,
/// so neither one holds a quote.
fn remote_catalog(remote: &RemoteSanMateo, integrations: &[IntegrationSettings]) -> String {
    use std::fmt::Write as _;
    let mut yaml = String::new();
    for integration in integrations {
        let key = &integration.key;
        let route = if remote.is_grant() {
            format!("grant/proxy/{key}")
        } else {
            format!("{key}/proxy")
        };
        let _ = write!(
            yaml,
            "\"{name}\":\n  display_name: \"{key} through the remote\"\n  auth_mode: API_KEY\n  \
             proxy:\n    base_url: \"{url}/{route}\"\n    headers:\n      \
             authorization: \"Bearer ${{apiKey}}\"\n",
            name = remote_provider(&integration.key),
            url = remote.url,
        );
    }
    yaml
}

/// Adds the integration of the remote for `integration`, and the one
/// connection of `owner` that holds `token`.
async fn add_remote(
    san: &SanMateo,
    integration: &IntegrationSettings,
    owner: &str,
    token: &str,
) -> Result<()> {
    let input = NewIntegration {
        unique_key: integration.key.clone(),
        provider: remote_provider(&integration.key),
        ..NewIntegration::default()
    };
    san.create_integration(ENVIRONMENT, input)
        .await
        .with_context(|| format!("adding integration `{}`", integration.key))?;
    let connection = san_mateo::ImportConnection {
        connection_id: Some(String::from("remote")),
        provider_config_key: integration.key.clone(),
        credentials: san_mateo::Credentials::ApiKey {
            api_key: Secret::new(token.to_owned()),
        },
        connection_config: serde_json::Map::new(),
        metadata: serde_json::Map::new(),
        tags: san_mateo::Tags::default(),
        end_user: Some(EndUser {
            id: owner.to_owned(),
            ..EndUser::default()
        }),
        webhook_url_override: None,
    };
    san.import_connection(ENVIRONMENT, connection)
        .await
        .with_context(|| format!("adding the connection of `{}`", integration.key))?;
    Ok(())
}

/// Opens the San Mateo store: in the durable `tenant` database, or in
/// `san-mateo.db` next to `db`.
///
/// The replicator of the tenant is the one checkpointer of the file.
/// So the store opens a connection per call with the checkpoint off.
///
/// When the tenant holds no San Mateo row, the rows of `san-mateo.db` move
/// into it, still sealed under `LG_SAN_MATEO_KEY`. The old file then gets
/// the name [`IMPORTED_FILE`], so the owner can go back. A crash after the
/// copy leaves `san-mateo.db` in place. The next start finds its rows in
/// the tenant, and renames it then.
///
/// # Errors
///
/// Returns an error when a file does not open or migrate, or the move
/// fails, or `san-mateo.db` is a symbolic link. A failed copy copies no
/// row and keeps the old name.
pub async fn open_store(db: &Path, tenant: Option<&Path>) -> Result<SanMateoStore> {
    let old = path_for(db);
    // The first start opens San Mateo before the runtime makes the data
    // folder, so the store makes it.
    if let (None, Some(parent)) = (tenant, old.parent().filter(|p| !p.as_os_str().is_empty())) {
        crate::paths::private_folder(parent)?;
    }
    if tenant.is_none() {
        crate::paths::private_database(&old)?;
    }
    let store = match tenant {
        Some(tenant) => SanMateoStore::open_shared(tenant)
            .with_context(|| format!("opening San Mateo in {}", tenant.display()))?,
        None => SanMateoStore::open(&old).with_context(|| format!("opening {}", old.display()))?,
    };
    store
        .migrate()
        .await
        .context("migrating the San Mateo store")?;
    if tenant.is_some() && old.exists() {
        // A rename moves a link, not its file, and the move writes to the
        // file. So a link stays where it is.
        if std::fs::symlink_metadata(&old).is_ok_and(|meta| meta.file_type().is_symlink()) {
            bail!(
                "{} is a symbolic link: move the file it names into its place, then start again",
                old.display()
            );
        }
        move_old(&store, &old).await?;
    }
    Ok(store)
}

/// Moves the rows of `old` into `store`, and renames `old`.
async fn move_old(store: &SanMateoStore, old: &Path) -> Result<()> {
    let moved = store.import(old).await.with_context(|| {
        format!(
            "moving {} into the tenant database. Repair the file or move it away, then start again",
            old.display()
        )
    })?;
    if moved {
        crate::paths::retire(old, IMPORTED_FILE)?;
        tracing::info!(from = %old.display(), "the OAuth connections moved into the tenant database");
        return Ok(());
    }
    // The tenant holds connections, so the daemon does not need `old`. A
    // file that does not read stays, and the start goes on.
    let held = store.holds(old).await.unwrap_or_else(|error| {
        tracing::warn!(%error, file = %old.display(), "the daemon cannot read this file");
        false
    });
    if held {
        // A crash stopped an earlier move after the copy.
        crate::paths::retire(old, IMPORTED_FILE)?;
        tracing::info!(from = %old.display(), "an earlier move of the OAuth connections is complete");
    } else {
        tracing::warn!(
            file = %old.display(),
            "the tenant database already holds OAuth connections, so the daemon keeps this file and copies none of its rows"
        );
    }
    Ok(())
}

/// The error for a provider that `catalog` lacks. `file` is the catalog file
/// of the owner. The list of names ends it, so a misspelt name shows.
fn no_provider(
    catalog: &Catalog,
    integration: &IntegrationSettings,
    file: Option<&Path>,
) -> String {
    let fix = file.map_or_else(
        || {
            String::from(
                "write it in a providers.yaml next to lg.toml, and set `catalog = \"providers.yaml\"` under [san_mateo]",
            )
        },
        |file| format!("add it to {}", file.display()),
    );
    let mut names: Vec<&str> = catalog.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    format!(
        "the integration `{}` names the provider `{}`, and the San Mateo catalog has no such provider. Pick one that it has, or {fix} (README.md, OAuth connections). It has: {}",
        integration.key,
        integration.provider,
        names.join(", ")
    )
}

/// The catalog of San Mateo: `base`, or the built-in one, with the
/// providers of the owner's `file` on top. `None` keeps the built-in one.
fn catalog(file: Option<&Path>, base: Option<Catalog>) -> Result<Option<Catalog>> {
    let Some(file) = file else {
        return Ok(base);
    };
    let base = match base {
        Some(base) => base,
        None => Catalog::builtin().context("reading the built-in San Mateo catalog")?,
    };
    let added = catalog_file(file)
        .with_context(|| format!("reading the San Mateo catalog {}", file.display()))?;
    Ok(Some(base.merge(added)))
}

/// Reads a catalog file. A `.toml` extension, in any case, gives TOML
/// (san-mateo ADR 0043). Each other name gives YAML.
///
/// San Mateo 0.3 reads YAML only. JSON is YAML, so the TOML goes to it as
/// JSON, with the same alias merge and the same schema. A later release
/// has `Catalog::from_file`, which replaces this function.
fn catalog_file(file: &Path) -> Result<Catalog> {
    let is_toml = file
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"));
    if !is_toml {
        return Ok(Catalog::from_yaml_file(file)?);
    }
    let json = littleguy_core::toml_as_json(&std::fs::read_to_string(file)?)?;
    Ok(Catalog::from_yaml_str(&json.to_string())?)
}

/// The newest connection of `integration` for `owner` whose refresh still
/// works, or `None` when the owner has none.
///
/// # Errors
///
/// Returns the text of the failure when the store does not read.
#[cfg(any(
    feature = "google",
    feature = "api",
    feature = "camel-san-mateo",
    feature = "thread-connects"
))]
async fn find_newest(
    san: &SanMateo,
    integration: &str,
    owner: &str,
) -> Result<Option<ConnectionKey>, String> {
    let filter = ConnectionFilter {
        provider_config_key: Some(integration.to_owned()),
        end_user_id: Some(owner.to_owned()),
        ..ConnectionFilter::default()
    };
    let summaries = san
        .list_connections(ENVIRONMENT, &filter)
        .await
        .map_err(|e| format!("the connections do not read: {e}"))?;
    Ok(summaries
        .into_iter()
        .filter(|c| !c.refresh_exhausted)
        .max_by_key(|c| c.created_at)
        .map(|newest| ConnectionKey::new(integration, &newest.connection_id)))
}

/// The text that says that no connection of `integration` exists. `what`
/// names the account.
#[cfg(any(feature = "google", feature = "api", feature = "camel-san-mateo"))]
fn missing(integration: &str, what: &str) -> String {
    format!("no {what} is connected. The owner runs `lg connect {integration}`")
}

/// The newest connection of `integration` for `owner` whose refresh still
/// works. `what` names the account in the message when there is none.
#[cfg(feature = "camel-san-mateo")]
pub async fn newest(
    san: &SanMateo,
    integration: &str,
    owner: &str,
    what: &str,
) -> Result<ConnectionKey, String> {
    find_newest(san, integration, owner)
        .await?
        .ok_or_else(|| missing(integration, what))
}

/// Adds each integration of `config`, or updates it to match the config.
/// San Mateo refuses a key that is stored with another provider, and an
/// unset secret, before it changes that integration.
async fn put_integrations(
    san: &SanMateo,
    config: &SanMateoConfig,
    secret: &(impl Fn(&str) -> Option<String> + Sync),
) -> Result<()> {
    for integration in &config.integrations {
        if san.catalog().get(&integration.provider).is_none() {
            bail!(no_provider(
                san.catalog(),
                integration,
                config.catalog.as_deref()
            ));
        }
    }
    san.apply_integrations(ENVIRONMENT, &config.integrations, secret)
        .await
        .context("applying the integrations of [san_mateo]")?;
    // San Mateo has no key for the public link of a GitHub App yet
    // (san-mateo issue 130). The link goes into the custom config.
    for (key, link) in &config.app_links {
        let patch = IntegrationPatch {
            custom: Some(BTreeMap::from([(
                String::from(san_mateo::service::APP_LINK),
                link.clone(),
            )])),
            ..IntegrationPatch::default()
        };
        san.update_integration(ENVIRONMENT, key, patch)
            .await
            .with_context(|| format!("setting the app link of `{key}`"))?;
    }
    Ok(())
}

#[cfg(test)]
#[cfg(all(feature = "api", feature = "google"))]
pub mod grant_tests;

#[cfg(test)]
pub mod tests {
    #[cfg(feature = "google")]
    use littleguy_core::grant_reach::Reach;
    #[cfg(feature = "google")]
    use littleguy_tools::google::{ApiRequest, GoogleApi};
    use san_mateo::MemoryTransport;
    use san_mateo::transport::HttpResponse;

    use super::*;

    const TOKEN_URL: &str = "https://auth.acme.example.com/token";
    const CATALOG: &str = r"
acme:
    display_name: Acme
    auth_mode: OAUTH2
    authorization_url: https://auth.acme.example.com/authorize
    token_url: https://auth.acme.example.com/token
    default_scopes: [read]
    proxy:
        base_url: https://api.acme.example.com
github:
    display_name: GitHub
    auth_mode: OAUTH2
    authorization_url: https://github.com/login/oauth/authorize
    token_url: https://github.com/login/oauth/access_token
google:
    display_name: Google
    auth_mode: OAUTH2
    authorization_url: https://accounts.google.com/o/oauth2/v2/auth
    token_url: https://oauth2.googleapis.com/token
    proxy:
        base_url: https://www.googleapis.com
keyed:
    display_name: Keyed
    auth_mode: API_KEY
    proxy:
        base_url: https://api.keyed.example.com
        headers:
            x-api-key: ${apiKey}
";

    /// The base URL of the fake Google API.
    #[cfg(feature = "google")]
    pub const GOOGLE: &str = "https://www.googleapis.com";

    #[cfg(feature = "google")]
    /// A San Mateo section with one `google` integration.
    pub fn google_section() -> SanMateoConfig {
        let mut config = section("google", None);
        config.integrations[0].key = String::from("google");
        config
    }

    #[cfg(feature = "google")]
    /// Stores a Google connection for `owner`, as a finished connect would.
    pub async fn import_google(connections: &Connections, owner: &str) {
        import(connections, "google", "at-google", owner).await;
    }

    /// The service of `connections`, for a test that gives the connections
    /// to a daemon and connects an account later.
    #[cfg(all(feature = "thread-connects", feature = "api"))]
    pub fn service(connections: &Connections) -> SanMateo {
        connections.san.clone()
    }

    /// Stores a connection of `integration` with the access token `token`
    /// for `owner`, as a finished connect would.
    pub async fn import(connections: &Connections, integration: &str, token: &str, owner: &str) {
        import_with(&connections.san, integration, token, owner, None).await;
    }

    /// [`import`] into `san`, with a token that expires at `expires_at`.
    pub async fn import_with(
        san: &SanMateo,
        integration: &str,
        token: &str,
        owner: &str,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        let credentials =
            san_mateo::Credentials::OAuth2(san_mateo::credentials::OAuth2Credentials {
                access_token: Secret::new(token.to_owned()),
                refresh_token: Some(Secret::new(format!("refresh-{token}"))),
                expires_at,
                raw: serde_json::Value::Null,
            });
        let input = san_mateo::ImportConnection {
            connection_id: Some(String::from("c-1")),
            provider_config_key: integration.to_owned(),
            credentials,
            connection_config: serde_json::Map::new(),
            metadata: serde_json::Map::new(),
            tags: san_mateo::Tags::default(),
            end_user: Some(EndUser {
                id: owner.to_owned(),
                ..EndUser::default()
            }),
            webhook_url_override: None,
        };
        san.import_connection(ENVIRONMENT, input).await.unwrap();
    }

    #[cfg(feature = "google")]
    #[tokio::test(flavor = "multi_thread")]
    async fn google_calls_carry_the_owner_token_and_need_a_connection() {
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let url = format!("{GOOGLE}/gmail/v1/users/me/messages");
        fake.reply(
            "GET",
            &url,
            HttpResponse::json(200, &serde_json::json!({"messages": []})),
        );
        let connections = start(&dir.path().join("lg.db"), &google_section(), &fake)
            .await
            .unwrap();
        let api = connections.google("google");
        assert!(format!("{api:?}").contains("google"));
        let request = ApiRequest {
            method: "GET",
            endpoint: String::from("/gmail/v1/users/me/messages"),
            params: vec![(String::from("q"), String::from("x"))],
            body: None,
        };
        let Err(none) = api.send_with(request.clone(), Reach::Full).await else {
            panic!("a call with no connection went out");
        };
        // The call asks for a connect, and its reason names the command
        // (ADR `a-call-waits-for-a-connect`).
        let asked = none.authorization().expect("the call asks for a connect");
        assert_eq!(asked.integration, "google");
        assert!(
            asked
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("lg connect google")),
            "{none}"
        );
        assert_eq!(asked.connect_url, None, "the request holds no link");
        import_google(&connections, "someone-else").await;
        assert!(
            api.send_with(request.clone(), Reach::Full).await.is_err(),
            "only the owner's account counts"
        );
        connections.disconnect("google", "c-1").await.unwrap();
        import_google(&connections, "mark").await;
        let answer = api.send_with(request, Reach::Full).await.unwrap();
        assert_eq!(answer.status, 200);
        let sent = fake.requests_to(&url);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].header_value("authorization"),
            Some("Bearer at-google")
        );
        assert!(sent[0].url.contains("q=x"));
        let post = ApiRequest {
            method: "POST",
            endpoint: String::from("/gmail/v1/users/me/drafts"),
            params: Vec::new(),
            body: Some(serde_json::json!({"message": {"raw": "eA"}})),
        };
        let missing = api.send_with(post, Reach::Full).await.unwrap();
        assert_eq!(missing.status, 404, "the fake has no route");
        let drafts = fake.requests_to(&format!("{GOOGLE}/gmail/v1/users/me/drafts"));
        assert_eq!(
            drafts[0].header_value("content-type"),
            Some("application/json")
        );
        connections.stop().await;
    }

    /// A `providers.yaml` of the owner with one provider.
    #[cfg(feature = "api")]
    const OWNER_CATALOG: &str = r"
widgets:
    display_name: Widgets
    auth_mode: OAUTH2
    authorization_url: https://auth.widgets.example.com/authorize
    token_url: https://auth.widgets.example.com/token
    proxy:
        base_url: https://api.widgets.example.com
";

    #[cfg(feature = "api")]
    #[tokio::test(flavor = "multi_thread")]
    async fn api_calls_go_to_the_catalog_host_with_the_owner_token() {
        use littleguy_tools::api::{ApiCall, ProviderApi};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("providers.yaml");
        std::fs::write(&file, OWNER_CATALOG).unwrap();
        let mut config = section("acme", None);
        config.integrations.push(IntegrationSettings {
            key: String::from("w"),
            provider: String::from("widgets"),
            client_id: Some(String::from("client-w")),
            client_secret_env: None,
            scopes: Vec::new(),
        });
        config.catalog = Some(file);
        let fake = MemoryTransport::new();
        let items = "https://api.widgets.example.com/v1/items";
        fake.reply(
            "GET",
            items,
            HttpResponse::json(200, &serde_json::json!({"items": [1, 2]})).header(
                "link",
                "<https://api.widgets.example.com/v1/items?page=2>; rel=\"next\"",
            ),
        );
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        let (api, integrations) = connections.api(&[String::from("w"), String::from("gone")]);
        assert_eq!(
            integrations.len(),
            1,
            "a key that the config lacks is left out"
        );
        assert_eq!(integrations[0].provider, "widgets");
        assert_eq!(
            integrations[0].base_url.as_deref(),
            Some("https://api.widgets.example.com"),
            "the owner's catalog joins the built-in one"
        );
        let call = |integration: &str, path: &str| ApiCall {
            integration: integration.to_owned(),
            method: String::from("GET"),
            path: path.to_owned(),
            params: vec![(String::from("limit"), String::from("2"))],
            headers: vec![(String::from("Accept"), String::from("application/json"))],
            body: Vec::new(),
        };
        let Err(none) = api.send(call("w", "/v1/items")).await else {
            panic!("a call with no connection went out");
        };
        // The call asks for a connect, and its reason names the command
        // (ADR `a-call-waits-for-a-connect`).
        let asked = none.authorization().expect("the call asks for a connect");
        assert_eq!(asked.integration, "w");
        assert!(
            asked
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("lg connect w")),
            "{none}"
        );
        assert_eq!(asked.connect_url, None, "the request holds no link");
        import(&connections, "w", "at-w", "mark").await;
        import(&connections, "acme", "at-acme", "mark").await;
        let Err(other) = api.send(call("acme", "/v1/items")).await else {
            panic!("a call to an integration outside the list went out");
        };
        assert!(other.to_string().contains("not an integration"), "{other}");
        let answer = api.send(call("w", "/v1/items")).await.unwrap();
        assert_eq!(answer.status, 200);
        assert!(answer.headers.iter().any(|(name, _)| name == "link"));
        api.send(call("w", "/@evil.example.com/x")).await.unwrap();
        let sent = fake.requests();
        assert_eq!(sent.len(), 2);
        for request in &sent {
            let url = reqwest::Url::parse(&request.url).unwrap();
            assert_eq!(url.host_str(), Some("api.widgets.example.com"));
            assert_eq!(request.header_value("authorization"), Some("Bearer at-w"));
        }
        assert!(sent[0].url.contains("limit=2"));
        assert_eq!(sent[0].header_value("accept"), Some("application/json"));
        connections.stop().await;
    }

    /// [`OWNER_CATALOG`] in TOML (san-mateo ADR 0043), with an alias, a
    /// date and an escape.
    const OWNER_CATALOG_TOML: &str = r#"
[widgets]
display_name = "Widgets \"é\" \u0001"
auth_mode = "OAUTH2"
authorization_url = "https://auth.widgets.example.com/authorize"
token_url = "https://auth.widgets.example.com/token"
docs = 1979-05-27T07:32:00Z
authorization_params = { max_age = 3600, offline = true }

[widgets.proxy]
base_url = "https://api.widgets.example.com"

[widgets-eu]
alias = "widgets"
proxy = { base_url = "https://eu.widgets.example.com" }
"#;

    /// Issue 537: a catalog in TOML joins the built-in one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_toml_catalog_joins_the_built_in_one() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["providers.toml", "providers.TOML"] {
            let file = dir.path().join(name);
            std::fs::write(&file, OWNER_CATALOG_TOML).unwrap();
            let read = catalog(Some(&file), None).unwrap().unwrap();
            let widgets = read.get("widgets").unwrap();
            assert_eq!(widgets.display_name, "Widgets \"é\" \u{1}");
            assert_eq!(widgets.base_url(), Some("https://api.widgets.example.com"));
            let eu = read.get("widgets-eu").unwrap();
            assert_eq!(eu.base_url(), Some("https://eu.widgets.example.com"));
            assert_eq!(eu.token_url, widgets.token_url, "the alias merges");
            assert!(read.get("github").is_some(), "the built-in ones stay");
        }
        // An integration of the TOML provider starts and connects.
        let mut config = section("widgets", None);
        config.catalog = Some(dir.path().join("providers.toml"));
        let fake = MemoryTransport::new();
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        let link = connections.connect("acme").await.unwrap();
        assert!(link.contains("/oauth/connect/acme?"), "{link}");
        connections.stop().await;
        // A file that does not parse names itself.
        let bad = dir.path().join("bad.toml");
        std::fs::write(&bad, "widgets:\n    auth_mode: OAUTH2\n").unwrap();
        let error = catalog(Some(&bad), None).unwrap_err();
        assert!(format!("{error:#}").contains("bad.toml"), "{error:#}");
    }

    /// San Mateo makes the stored integrations match the config at each
    /// start. An unset secret stops the start before any change.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_makes_the_integrations_match_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        let mut config = section("acme", None);
        let first = start(&db, &config, &fake).await.unwrap();
        first.stop().await;

        let link = String::from("https://github.com/apps/lg-patches");
        config.app_links.insert(String::from("acme"), link.clone());
        config.integrations[0].client_id = Some(String::from("client-2"));
        config.integrations[0].scopes = vec![String::from("write")];
        let second = start(&db, &config, &fake).await.unwrap();
        let stored = second.san.get_integration(ENVIRONMENT, "acme").await;
        let stored = stored.unwrap();
        assert_eq!(stored.client_id.as_deref(), Some("client-2"));
        assert_eq!(stored.scopes, ["write"]);
        assert_eq!(stored.custom.get(san_mateo::service::APP_LINK), Some(&link));
        second.stop().await;

        let mut unset = section("acme", None);
        let mut later = unset.integrations[0].clone();
        later.key = String::from("later");
        later.client_secret_env = Some(String::from("LG_UNSET_SECRET"));
        unset.integrations.push(later);
        let error = start(&db, &unset, &fake).await.unwrap_err();
        assert!(format!("{error:#}").contains("LG_UNSET_SECRET"));
        let third = start(&db, &config, &fake).await.unwrap();
        let stored = third.san.list_integrations(ENVIRONMENT).await.unwrap();
        assert_eq!(stored.len(), 1, "the refused start added nothing");
        third.stop().await;
    }

    #[cfg(feature = "api")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_catalog_file_that_does_not_read_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = section("acme", None);
        config.catalog = Some(dir.path().join("missing.yaml"));
        let fake = MemoryTransport::new();
        let missing = start(&dir.path().join("lg.db"), &config, &fake).await;
        assert!(format!("{:#}", missing.unwrap_err()).contains("missing.yaml"));
        let bad = dir.path().join("bad.yaml");
        std::fs::write(&bad, "- not a map").unwrap();
        config.catalog = Some(bad);
        let broken = start(&dir.path().join("lg.db"), &config, &fake).await;
        assert!(format!("{:#}", broken.unwrap_err()).contains("bad.yaml"));
    }

    /// The README block of `[patches]` names `github-pat`, which only the
    /// file of an earlier step has. A misspelt name fails the same way.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_provider_that_the_catalog_lacks_names_the_setting_and_the_choices() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = section("github-pat", None);
        let fake = MemoryTransport::new();
        let error = start_builtin(&dir.path().join("a.db"), &config, &fake).await;
        let error = format!("{:#}", error.unwrap_err());
        for part in [
            "`acme`",
            "`github-pat`",
            "set `catalog = \"providers.yaml\"` under [san_mateo]",
            "README.md",
            "airtable-pat",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        let file = dir.path().join("providers.toml");
        std::fs::write(
            &file,
            "[widgets]\ndisplay_name = \"Widgets\"\nauth_mode = \"API_KEY\"\nproxy = { base_url = \"https://widgets.test\" }\n",
        )
        .unwrap();
        config.catalog = Some(file.clone());
        let error = start_builtin(&dir.path().join("b.db"), &config, &fake).await;
        let error = format!("{:#}", error.unwrap_err());
        assert!(
            error.contains(&format!("add it to {}", file.display())),
            "{error}"
        );
        assert!(error.contains("widgets"), "{error}");
    }

    /// [`start`] with the built-in catalog of San Mateo.
    async fn start_builtin(
        db: &Path,
        config: &SanMateoConfig,
        fake: &MemoryTransport,
    ) -> Result<Connections> {
        Connections::start(
            config,
            "mark",
            db,
            None,
            KeyRing::from_base64("k1", KEY).unwrap(),
            |_| None,
            Hooks {
                transport: Some(Arc::new(fake.clone())),
                catalog: None,
            },
        )
        .await
    }

    /// The client secret of `LG_ACME_SECRET`. It is long, so a search of
    /// the file bytes finds no false match.
    pub const CLIENT_SECRET: &str = "client-secret-of-acme-7f3a";

    /// 32 zero bytes in base64. Tests only.
    pub const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    pub fn section(provider: &str, secret_env: Option<&str>) -> SanMateoConfig {
        SanMateoConfig {
            remote: None,
            bind: "127.0.0.1:0".parse().unwrap(),
            integrations: vec![IntegrationSettings {
                key: String::from("acme"),
                provider: provider.to_owned(),
                client_id: Some(String::from("client-1")),
                client_secret_env: secret_env.map(ToOwned::to_owned),
                scopes: vec![String::from("read")],
            }],
            app_links: BTreeMap::new(),
            catalog: None,
            require_purpose: false,
        }
    }

    pub fn hooks(fake: &MemoryTransport) -> Hooks {
        Hooks {
            transport: Some(Arc::new(fake.clone())),
            catalog: Some(Catalog::from_yaml_str(CATALOG).unwrap()),
        }
    }

    pub async fn start(
        db: &Path,
        config: &SanMateoConfig,
        fake: &MemoryTransport,
    ) -> Result<Connections> {
        start_with(db, config, fake, KeyRing::from_base64("k1", KEY).unwrap()).await
    }

    pub async fn start_with(
        db: &Path,
        config: &SanMateoConfig,
        fake: &MemoryTransport,
        keys: KeyRing,
    ) -> Result<Connections> {
        start_full(db, None, config, fake, keys).await
    }

    /// [`start`] with the store in the durable `tenant` database.
    pub async fn start_in(
        db: &Path,
        tenant: &Path,
        config: &SanMateoConfig,
        fake: &MemoryTransport,
    ) -> Result<Connections> {
        let keys = KeyRing::from_base64("k1", KEY).unwrap();
        start_full(db, Some(tenant), config, fake, keys).await
    }

    async fn start_full(
        db: &Path,
        tenant: Option<&Path>,
        config: &SanMateoConfig,
        fake: &MemoryTransport,
        keys: KeyRing,
    ) -> Result<Connections> {
        let secret = |var: &str| (var == "LG_ACME_SECRET").then(|| String::from(CLIENT_SECRET));
        Connections::start(config, "mark", db, tenant, keys, secret, hooks(fake)).await
    }

    /// The access token of the connection `id` of `integration`. It opens
    /// only with the key that sealed it.
    pub async fn access_token(
        connections: &Connections,
        integration: &str,
        id: &str,
    ) -> Result<String> {
        let options = san_mateo::GetOptions {
            refresh_if_needed: false,
            ..san_mateo::GetOptions::default()
        };
        let connection = connections
            .san
            .get_connection(ENVIRONMENT, &ConnectionKey::new(integration, id), options)
            .await?;
        match connection.credentials {
            san_mateo::Credentials::OAuth2(credentials) => {
                Ok(credentials.access_token.expose().to_owned())
            }
            _ => bail!("not an OAuth connection"),
        }
    }

    fn query(url: &reqwest::Url, name: &str) -> Option<String> {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }

    /// The owner opens the link, the provider sends the browser back, and
    /// the connection is kept across a restart.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_connects_an_account_that_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        fake.reply(
            "POST",
            TOKEN_URL,
            HttpResponse::json(
                200,
                &serde_json::json!({"access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600}),
            ),
        );
        let config = section("acme", Some("LG_ACME_SECRET"));
        let connections = start(&db, &config, &fake).await.unwrap();
        assert_eq!(connections.list().await.unwrap(), Vec::new());

        let link = connections.connect("acme").await.unwrap();
        assert!(link.starts_with(connections.server_url()));
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let start_page = browser.get(&link).send().await.unwrap();
        assert_eq!(start_page.status(), reqwest::StatusCode::FOUND);
        let location = start_page.headers()["location"].to_str().unwrap();
        let authorize = reqwest::Url::parse(location).unwrap();
        assert_eq!(authorize.host_str(), Some("auth.acme.example.com"));
        assert_eq!(query(&authorize, "client_id").as_deref(), Some("client-1"));
        let state = query(&authorize, "state").unwrap();
        // San Mateo 0.3 binds the flow to the browser that starts it (RFC
        // 9700, section 4.7.1). The browser sends the flow cookie of the
        // start page with the callback.
        let flow = start_page.headers()["set-cookie"].to_str().unwrap();
        let flow = flow.split(';').next().unwrap().to_owned();
        let callback = format!(
            "{}/oauth/callback?code=code-1&state={state}",
            connections.server_url()
        );
        let stray = browser.get(&callback).send().await.unwrap();
        assert_eq!(
            stray.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "a callback without the flow cookie connects nothing"
        );
        let back = browser
            .get(callback)
            .header("cookie", flow)
            .send()
            .await
            .unwrap();
        let status = back.status();
        let body = back.text().await.unwrap();
        assert!(status.is_success(), "{status}: {body}");

        let entries = connections.list().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].integration, "acme");
        assert!(!entries[0].refresh_exhausted);
        let token_calls = fake.requests_to(TOKEN_URL);
        assert_eq!(token_calls.len(), 1);
        let form = String::from_utf8_lossy(&token_calls[0].body).into_owned();
        assert!(
            form.contains(&format!("client_secret={CLIENT_SECRET}")),
            "the secret comes from its variable"
        );
        connections.stop().await;

        let again = start(&db, &config, &fake).await.unwrap();
        let kept = again.list().await.unwrap();
        assert_eq!(kept, entries, "the connection is in san-mateo.db");
        let id = kept[0].connection.clone();
        assert!(again.disconnect("acme", &id).await.unwrap());
        assert!(!again.disconnect("acme", &id).await.unwrap());
        assert_eq!(again.list().await.unwrap(), Vec::new());
        again.stop().await;
        assert!(path_for(&db).exists());
    }

    /// The callers that hold no key of the San Mateo listener: a web page
    /// in the browser of the owner, and a page that rebinds its own name
    /// to loopback. The forged token has the shape of a real key.
    const STRANGERS: [(&str, Option<&str>); 3] = [
        ("127.0.0.1", None),
        ("127.0.0.1", Some("Bearer sk_lg_forged")),
        ("attacker.example", None),
    ];

    /// The open routes that may answer a stranger with success. Each one
    /// serves fixed text and no data of the owner.
    const FIXED_PAGES: [&str; 2] = ["/health", "/openapi.yaml"];

    /// The path of `route` with real names in it, so that only the missing
    /// key stops the call.
    fn stranger_path(route: &str) -> String {
        let path = route
            .replace("{env}", ENVIRONMENT)
            .replace("{key}", "acme")
            .replace("{name}", "acme")
            .replace("{id}", "c-1")
            .replace("{*path}", "v1/items");
        format!(
            "{path}?provider_config_key=acme&connectionId=c-1&session=forged\
             &connect_session_token=forged&state=forged&code=forged\
             &response_type=code&client_id=https://attacker.example/app.json\
             &redirect_uri=https://attacker.example/back"
        )
    }

    /// The San Mateo listener holds the accounts of the owner, and any page
    /// in the browser of the owner can send it a request. This test walks
    /// each route that the listener serves. A route with a key refuses a
    /// stranger. An open route gives no data, changes no account and calls
    /// no other server.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_san_mateo_route_refuses_a_caller_with_no_key() {
        const ACCESS: &str = "at-sentinel-of-the-owner";
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let config = section("acme", Some("LG_ACME_SECRET"));
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        import(&connections, "acme", ACCESS, "mark").await;
        let before = connections.list().await.unwrap();
        assert_eq!(before.len(), 1);
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        for route in san_mateo::api::ROUTES {
            let methods = match route.method {
                "ANY" => vec!["GET", "POST", "DELETE"],
                one => vec![one],
            };
            for method in methods {
                for (host, token) in STRANGERS {
                    let what = format!("{method} {} to {host}", route.path);
                    let url = format!("{}{}", connections.server_url(), stranger_path(route.path));
                    let mut call = browser
                        .request(method.parse().unwrap(), url)
                        .header("host", host)
                        .header("provider-config-key", "acme")
                        .header("connection-id", "c-1")
                        .header("content-type", "application/json")
                        .body(r#"{"type": "url_verification", "challenge": "x"}"#);
                    if let Some(token) = token {
                        call = call.header("authorization", token);
                    }
                    let answer = call.send().await.unwrap();
                    let status = answer.status();
                    let headers = format!("{:?}", answer.headers());
                    let body = answer.text().await.unwrap();
                    if route.secret_key {
                        assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED, "{what}");
                    } else if !FIXED_PAGES.contains(&route.path) {
                        assert!(status.is_client_error(), "{what} gives {status}");
                    }
                    for secret in [ACCESS, CLIENT_SECRET] {
                        let leaks = body.contains(secret) || headers.contains(secret);
                        assert!(!leaks, "{what} gives a secret of the owner");
                    }
                }
            }
        }

        assert_eq!(fake.requests().len(), 0, "no stranger reaches a provider");
        assert_eq!(connections.list().await.unwrap(), before);
        let kept = access_token(&connections, "acme", "c-1").await.unwrap();
        assert!(kept == ACCESS, "the account keeps its token");
        let integrations = connections.san.list_integrations(ENVIRONMENT).await;
        assert_eq!(integrations.unwrap().len(), 1);
        connections.stop().await;
    }

    /// A GitHub App integration keeps its public link, and a connect goes
    /// straight to the install page of the app. GitHub then calls back
    /// with the installation id (San Mateo 0.2, ADR 0042).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_github_app_connect_goes_to_the_install_page() {
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let mut config = section("github-app", Some("LG_ACME_SECRET"));
        config.integrations[0].key = String::from("littleguy-pr");
        config.integrations[0].client_id = Some(String::from("123456"));
        config.integrations[0].scopes = Vec::new();
        config.app_links.insert(
            String::from("littleguy-pr"),
            String::from("https://github.com/apps/lg-patches"),
        );
        let secret = |var: &str| (var == "LG_ACME_SECRET").then(|| String::from(CLIENT_SECRET));
        let hooks = Hooks {
            transport: Some(Arc::new(fake.clone())),
            catalog: Some(Catalog::builtin().unwrap()),
        };
        let keys = KeyRing::from_base64("k1", KEY).unwrap();
        let db = dir.path().join("lg.db");
        let connections = Connections::start(&config, "mark", &db, None, keys, secret, hooks)
            .await
            .unwrap();
        let link = connections.connect("littleguy-pr").await.unwrap();
        let page = reqwest::Url::parse(&link).unwrap();
        assert_eq!(page.path(), "/oauth/connect/littleguy-pr", "no form first");
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let start_page = browser.get(&link).send().await.unwrap();
        assert_eq!(start_page.status(), reqwest::StatusCode::FOUND);
        let location = start_page.headers()["location"].to_str().unwrap();
        let install = reqwest::Url::parse(location).unwrap();
        assert_eq!(
            install.as_str().split('?').next(),
            Some("https://github.com/apps/lg-patches/installations/new")
        );
        assert!(query(&install, "state").is_some());
        connections.stop().await;
    }

    /// A provider that takes an API key gets the connect page of San
    /// Mateo, where the owner types the key. The key is sealed, and calls
    /// carry it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_connects_an_api_key_on_the_connect_page() {
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let mut config = section("keyed", None);
        config.integrations[0].key = String::from("k");
        config.integrations[0].client_id = None;
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        let link = connections.connect("k").await.unwrap();
        let page_url = reqwest::Url::parse(&link).unwrap();
        assert_eq!(page_url.path(), "/connect", "an API key needs the form");
        let token = query(&page_url, "connect_session_token").unwrap();
        let browser = reqwest::Client::builder().no_proxy().build().unwrap();
        let page = browser.get(&link).send().await.unwrap();
        assert!(page.status().is_success(), "{}", page.status());
        let html = page.text().await.unwrap();
        assert!(
            html.contains("api-auth/api-key/k"),
            "the page has a key form"
        );
        let posted = browser
            .post(format!(
                "{}/api-auth/api-key/k?connect_session_token={token}",
                connections.server_url()
            ))
            .header("content-type", "application/json")
            .body(r#"{"apiKey": "sk-test-1"}"#)
            .send()
            .await
            .unwrap();
        assert!(posted.status().is_success(), "{}", posted.status());
        let entries = connections.list().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].provider, "keyed");
        let stored = std::fs::read(path_for(&dir.path().join("lg.db"))).unwrap();
        assert!(
            !stored.windows(9).any(|w| w == b"sk-test-1"),
            "the key is sealed in san-mateo.db"
        );
        #[cfg(feature = "api")]
        {
            use littleguy_tools::api::{ApiCall, ProviderApi};
            let (api, _) = connections.api(&[String::from("k")]);
            let call = ApiCall {
                integration: String::from("k"),
                method: String::from("GET"),
                path: String::from("/v1/things"),
                params: Vec::new(),
                headers: Vec::new(),
                body: Vec::new(),
            };
            api.send(call.clone()).await.unwrap();
            let sent = fake.requests_to("https://api.keyed.example.com/v1/things");
            assert_eq!(sent[0].header_value("x-api-key"), Some("sk-test-1"));
            connections.stop().await;

            // A rotation keeps the old key as retired, so the connection
            // that it sealed still opens (ADR 0040).
            let rotated = KeyRing::new("k2", [2; 32])
                .unwrap()
                .with_base64_key("k1", KEY)
                .unwrap();
            let again = start_with(&dir.path().join("lg.db"), &config, &fake, rotated)
                .await
                .unwrap();
            let (api, _) = again.api(&[String::from("k")]);
            api.send(call).await.unwrap();
            let sent = fake.requests_to("https://api.keyed.example.com/v1/things");
            assert_eq!(sent[1].header_value("x-api-key"), Some("sk-test-1"));
            again.stop().await;
        }
        #[cfg(not(feature = "api"))]
        connections.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bad_setups_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        let missing = start(&db, &section("acme", Some("LG_OTHER")), &fake).await;
        assert!(format!("{:#}", missing.unwrap_err()).contains("LG_OTHER"));
        let unknown = start(&db, &section("nope", None), &fake).await;
        assert!(unknown.is_err());

        let connections = start(&db, &section("acme", None), &fake).await.unwrap();
        // A link holds a session token, so neither branch prints it.
        let Err(error) = connections.connect("other").await else {
            panic!("an unknown integration gave a link");
        };
        assert!(error.to_string().contains("no integration `other`"));
        connections.stop().await;
        // The key is stored with provider acme. Another provider is refused.
        let moved = start(&db, &section("github", None), &fake).await;
        assert!(format!("{:#}", moved.unwrap_err()).contains("stored with provider"));
    }

    /// A tenant file in WAL mode, and the connection of its keeper. The
    /// keeper stands for the replicator of the tenant.
    pub fn tenant(dir: &Path) -> (PathBuf, rusqlite::Connection) {
        let path = dir.join("fleet").join("mark.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        littleguy_stores::SqliteStores::create_shared(&path).unwrap();
        let keeper = rusqlite::Connection::open(&path).unwrap();
        keeper.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        (path, keeper)
    }

    /// Whether `text` is in the file at `path` or in its WAL.
    pub fn file_holds(path: &Path, text: &str) -> bool {
        let wal = PathBuf::from(format!("{}-wal", path.display()));
        [path.to_path_buf(), wal]
            .iter()
            .filter_map(|file| std::fs::read(file).ok())
            .any(|bytes| bytes.windows(text.len()).any(|w| w == text.as_bytes()))
    }

    /// Makes `san-mateo.db` next to `db` with one connection of `acme`.
    async fn old_file(db: &Path, fake: &MemoryTransport) {
        let connections = start(db, &acme(), fake).await.unwrap();
        import(&connections, "acme", "at-acme", "mark").await;
        connections.stop().await;
    }

    /// The `acme` section with a client secret, which San Mateo seals.
    fn acme() -> SanMateoConfig {
        section("acme", Some("LG_ACME_SECRET"))
    }

    /// The number of rows of `table` in the tenant of `keeper`.
    fn rows(keeper: &rusqlite::Connection, table: &str) -> i64 {
        keeper
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    /// Asserts that the tenant at `path` holds the plain values and none of
    /// the secrets.
    pub fn assert_sealed(path: &Path, token: &str) {
        // The plain values are there, so the search reads the right bytes.
        assert!(file_holds(path, "client-1"), "the client id is plain");
        // The message names the kind, not the value, so no log holds it.
        let refresh = format!("refresh-{token}");
        for (kind, value) in [
            ("the token", token),
            ("the refresh token", refresh.as_str()),
            ("the client secret", CLIENT_SECRET),
        ] {
            assert!(!file_holds(path, value), "{kind} is in plain text");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn san_mateo_db_moves_into_the_tenant_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        old_file(&db, &fake).await;
        let (tenant, keeper) = tenant(dir.path());

        let moved = start_in(&db, &tenant, &acme(), &fake).await.unwrap();
        let entries = moved.list().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].connection, "c-1");
        assert_eq!(
            access_token(&moved, "acme", "c-1").await.unwrap(),
            "at-acme"
        );
        moved.stop().await;
        assert!(!path_for(&db).exists(), "the old file has its new name");
        assert!(dir.path().join(IMPORTED_FILE).exists());
        assert_sealed(&tenant, "at-acme");

        // The next start finds the rows in the tenant, and makes no file.
        let again = start_in(&db, &tenant, &acme(), &fake).await.unwrap();
        assert_eq!(again.list().await.unwrap(), entries);
        again.stop().await;
        assert!(!path_for(&db).exists());
        assert_eq!(rows(&keeper, "sm_connections"), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_crash_after_the_copy_renames_the_old_file_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        // The test closes this store itself. A San Mateo that stops can
        // close its store a moment later, and a copy of the file at that
        // moment is torn.
        let old = SanMateoStore::open(path_for(&db)).unwrap();
        old.migrate().await.unwrap();
        let row = san_mateo::store::IntegrationRow {
            environment: String::from(ENVIRONMENT),
            unique_key: String::from("acme"),
            provider: String::from("acme"),
            display_name: None,
            client_id: Some(String::from("client-1")),
            client_secret: None,
            scopes: Vec::new(),
            custom: std::collections::BTreeMap::new(),
            webhook_secret: None,
            allow_unverified_webhooks: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        san_mateo::store::Store::insert_integration(&*old, row)
            .await
            .unwrap();
        drop(old);
        // A store connection never checkpoints on close, so the rows can
        // still be in the WAL. The copy takes the WAL too.
        let copy = dir.path().join("copy.db");
        let wal = |path: &Path| PathBuf::from(format!("{}-wal", path.display()));
        std::fs::copy(path_for(&db), &copy).unwrap();
        if wal(&path_for(&db)).exists() {
            std::fs::copy(wal(&path_for(&db)), wal(&copy)).unwrap();
        }
        let (tenant, keeper) = tenant(dir.path());
        drop(open_store(&db, Some(&tenant)).await.unwrap());
        // A crash after the copy and before the rename leaves the old file.
        std::fs::rename(&copy, path_for(&db)).unwrap();
        if wal(&copy).exists() {
            std::fs::rename(wal(&copy), wal(&path_for(&db))).unwrap();
        }
        drop(open_store(&db, Some(&tenant)).await.unwrap());
        assert!(!path_for(&db).exists());
        assert!(dir.path().join(format!("{IMPORTED_FILE}.2")).exists());
        assert_eq!(rows(&keeper, "sm_integrations"), 1, "no row came twice");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_later_old_file_with_other_rows_stays_unread() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        old_file(&db, &fake).await;
        let (tenant, keeper) = tenant(dir.path());
        drop(open_store(&db, Some(&tenant)).await.unwrap());
        // A new san-mateo.db with the connection of another person.
        let other = start(&db, &acme(), &fake).await.unwrap();
        import(&other, "acme", "at-other", "zed").await;
        other.stop().await;
        drop(open_store(&db, Some(&tenant)).await.unwrap());
        assert!(path_for(&db).exists(), "the file keeps its name");
        let theirs: i64 = keeper
            .query_row(
                "SELECT COUNT(*) FROM sm_connections WHERE end_user_id = 'zed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(theirs, 0, "no row of it moved");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_file_that_does_not_read_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        std::fs::write(
            path_for(&db),
            "not a database, but long enough to fail the header check",
        )
        .unwrap();
        let (tenant, keeper) = tenant(dir.path());
        let fake = MemoryTransport::new();
        let failed = start_in(&db, &tenant, &acme(), &fake).await;
        let message = format!("{:#}", failed.unwrap_err());
        assert!(message.contains(DB_FILE), "{message}");
        assert!(path_for(&db).exists(), "the file keeps its name");
        assert_eq!(rows(&keeper, "sm_integrations"), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tenant_with_rows_starts_beside_an_old_file_that_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (tenant, keeper) = tenant(dir.path());
        let fake = MemoryTransport::new();
        start_in(&db, &tenant, &acme(), &fake)
            .await
            .unwrap()
            .stop()
            .await;
        std::fs::write(
            path_for(&db),
            "not a database, but long enough to fail the header check",
        )
        .unwrap();
        // The tenant holds rows, so the start needs nothing of the file.
        let again = start_in(&db, &tenant, &acme(), &fake).await.unwrap();
        again.stop().await;
        assert!(path_for(&db).exists(), "the file keeps its name");
        assert_eq!(rows(&keeper, "sm_integrations"), 1);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_linked_old_file_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let fake = MemoryTransport::new();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        old_file(&elsewhere.join("lg.db"), &fake).await;
        std::os::unix::fs::symlink(path_for(&elsewhere.join("lg.db")), path_for(&db)).unwrap();
        let (tenant, keeper) = tenant(dir.path());
        let failed = start_in(&db, &tenant, &acme(), &fake).await;
        let message = format!("{:#}", failed.unwrap_err());
        assert!(message.contains("symbolic link"), "{message}");
        assert!(
            std::fs::symlink_metadata(path_for(&db)).is_ok(),
            "the link stays"
        );
        assert_eq!(rows(&keeper, "sm_connections"), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_store_opens_in_a_data_folder_that_does_not_exist_yet() {
        // The first start of `lg serve` opens San Mateo before the runtime
        // makes the data folder.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("share").join("littleguy").join("lg.db");
        drop(open_store(&db, None).await.unwrap());
        assert!(path_for(&db).exists(), "san-mateo.db is beside lg.db");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tenant_store_needs_no_file_beside_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (tenant, keeper) = tenant(dir.path());
        let fake = MemoryTransport::new();
        let connections = start_in(&db, &tenant, &section("acme", None), &fake)
            .await
            .unwrap();
        import(&connections, "acme", "at-acme", "mark").await;
        connections.stop().await;
        assert!(!path_for(&db).exists(), "no san-mateo.db beside lg.db");
        let rows: i64 = keeper
            .query_row("SELECT COUNT(*) FROM sm_connections", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn the_secret_key_is_fresh() {
        let a = fresh_secret_key().unwrap();
        assert!(a.starts_with("sk_lg_") && a.len() == 54);
        // `assert_ne!` prints both keys on failure, so compare them plainly.
        let differ = a != fresh_secret_key().unwrap();
        assert!(differ);
    }

    /// The proxy of zerg in the remote tests.
    const REMOTE: &str = "https://zerg.example.com/sm";

    /// A section of the remote mode with `acme` and `google`.
    fn remote_section() -> SanMateoConfig {
        let mut config = section("acme", None);
        config.integrations[0].client_id = None;
        config.integrations[0].scopes = Vec::new();
        config.integrations.push(IntegrationSettings {
            key: String::from("google"),
            provider: String::from("google"),
            client_id: None,
            client_secret_env: None,
            scopes: Vec::new(),
        });
        config.remote = Some(RemoteSanMateo {
            url: String::from(REMOTE),
            token: littleguy_core::RemoteToken::Bearer(String::from("ZERG_MCP_TOKEN")),
        });
        config
    }

    async fn start_remote_on(fake: &MemoryTransport) -> Connections {
        Connections::start_remote(
            &remote_section(),
            "mark",
            |var| (var == "ZERG_MCP_TOKEN").then(|| String::from("zmcp.mark.mac")),
            hooks(fake),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_remote_mode_needs_its_token() {
        let error =
            Connections::start_remote(&remote_section(), "mark", |_| None, Hooks::default())
                .await
                .unwrap_err();
        assert!(error.to_string().contains("ZERG_MCP_TOKEN"), "{error}");
        let error =
            Connections::start_remote(&section("acme", None), "mark", |_| None, Hooks::default())
                .await
                .unwrap_err();
        assert!(error.to_string().contains("no remote"), "{error}");
    }

    #[tokio::test]
    async fn the_remote_mode_serves_no_connect_and_no_disconnect() {
        let fake = MemoryTransport::new();
        let connections = start_remote_on(&fake).await;
        assert!(connections.is_remote());
        let error = connections.connect("acme").await.unwrap_err();
        assert!(error.to_string().contains(REMOTE), "{error}");
        assert!(connections.disconnect("acme", "remote").await.is_err());
        let listed = connections.list().await.unwrap();
        assert_eq!(listed.len(), 2);
        connections.stop().await;
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn an_api_call_goes_to_the_remote_with_its_token() {
        use littleguy_tools::api::{ApiCall, ProviderApi};
        let fake = MemoryTransport::new();
        let connections = start_remote_on(&fake).await;
        fake.reply(
            "POST",
            "https://zerg.example.com/sm/acme/proxy/v1/notes?a=1",
            HttpResponse::json(201, &serde_json::json!({"id": 7})),
        );
        let (proxy, integrations) = connections.api(&[String::from("acme")]);
        assert_eq!(integrations[0].provider, "acme");
        assert_eq!(
            integrations[0].base_url.as_deref(),
            Some("https://api.acme.example.com")
        );
        let answer = proxy
            .send(ApiCall {
                integration: String::from("acme"),
                method: String::from("POST"),
                path: String::from("/v1/notes"),
                params: vec![(String::from("a"), String::from("1"))],
                headers: vec![(
                    String::from("content-type"),
                    String::from("application/json"),
                )],
                body: br#"{"text":"hi"}"#.to_vec(),
            })
            .await
            .unwrap();
        assert_eq!(answer.status, 201);
        let sent = &fake.requests_to("https://zerg.example.com/sm/acme/proxy/v1/notes?a=1")[0];
        assert_eq!(
            sent.header_value("authorization"),
            Some("Bearer zmcp.mark.mac")
        );
        assert_eq!(sent.body, br#"{"text":"hi"}"#);
        connections.stop().await;
    }

    #[cfg(feature = "google")]
    #[tokio::test]
    async fn a_google_call_goes_to_the_remote() {
        let fake = MemoryTransport::new();
        let connections = start_remote_on(&fake).await;
        fake.reply(
            "GET",
            "https://zerg.example.com/sm/google/proxy/gmail/v1/users/me/profile",
            HttpResponse::json(200, &serde_json::json!({"emailAddress": "m@example.com"})),
        );
        let answer = connections
            .google("google")
            .send_with(
                ApiRequest {
                    method: "GET",
                    endpoint: String::from("/gmail/v1/users/me/profile"),
                    params: Vec::new(),
                    body: None,
                },
                Reach::Full,
            )
            .await
            .unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(fake.requests().len(), 1);
        connections.stop().await;
    }

    #[test]
    fn the_remote_catalog_parses_with_one_provider_for_each_key() {
        let config = remote_section();
        let yaml = remote_catalog(config.remote.as_ref().unwrap(), &config.integrations);
        let catalog = Catalog::from_yaml_str(&yaml).unwrap();
        let acme = catalog.get("lg-remote-acme").unwrap();
        assert_eq!(
            acme.base_url(),
            Some("https://zerg.example.com/sm/acme/proxy")
        );
        assert!(catalog.get("lg-remote-google").is_some());
    }
}
