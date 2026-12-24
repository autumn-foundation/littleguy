//! The `[san_mateo]` section: the shared table of San Mateo (ADR
//! `the-shared-san-mateo-table`).
//!
//! [`Settings`] of the San Mateo crate parses and checks the table, so lg
//! and San Mateo read one table in one way. lg adds five things:
//!
//! - `app_link` of an integration. San Mateo has no such key yet
//!   (san-mateo issue 130), so lg takes it out before the parse.
//! - `require_purpose`, a switch of the grant that lg mints (ADR
//!   `a-provider-call-says-why`). lg takes it out before the parse too.
//! - The name of the token key of `remote`. The shared table reads
//!   `bearer_env` as `token_env`, and lg calls another route for each one
//!   (ADR `calls-through-a-grant`).
//! - The checks that only lg makes, such as a loopback `bind` (ADR 0015).
//! - The JSON schema. `Settings` derives none, so [`RawSanMateo`] mirrors
//!   it. A test fails when the two differ.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use san_mateo::settings::{IntegrationSettings, RemoteSettings, Settings};
use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use thiserror::Error;

/// The default San Mateo address.
pub const DEFAULT_SAN_MATEO_BIND: &str = "127.0.0.1:3003";

/// The key of the GitHub App link in an integration table.
const APP_LINK: &str = "app_link";

/// The key that makes the grant of lg refuse a call with no purpose.
const REQUIRE_PURPOSE: &str = "require_purpose";

/// The key of the token variable in the remote table.
const TOKEN_ENV: &str = "token_env";

/// The older name of `token_env` in the remote table.
const BEARER_ENV: &str = "bearer_env";

/// Why no type here is read.
macro_rules! schema_only {
    ($($item:item)*) => {
        $(
            #[expect(dead_code, reason = "only the JSON schema reads this type")]
            $item
        )*
    };
}

schema_only! {
    /// The San Mateo settings.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields)]
    pub(super) struct RawSanMateo {
        /// A San Mateo elsewhere, such as zerg, that keeps the connections.
        /// Each call then goes there, and lg keeps no credential.
        remote: Option<RawRemote>,
        /// The loopback address of the connect pages and the OAuth callback.
        bind: Option<String>,
        /// A `providers.yaml` whose providers join the built-in catalog. `~`
        /// is the home folder. A relative path starts at the folder of the
        /// config.
        catalog: Option<String>,
        /// Makes the grant that lg mints refuse a call that says no goal
        /// and no intent. lg says both on each tool call. Not allowed with
        /// `remote`, which mints its own grant. Off by default.
        #[schemars(default)]
        require_purpose: bool,
        /// The OAuth integrations that San Mateo keeps tokens for.
        #[schemars(default)]
        integration: Vec<RawIntegration>,
    }

    /// A San Mateo elsewhere (ADR `calls-through-a-grant`).
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct RawRemote {
        /// The base URL of the remote. With `token_env`, a call goes to
        /// `<url>/grant/proxy/<integration>/<path>`.
        url: String,
        /// The variable that holds the San Mateo grant token.
        token_env: Option<String>,
        /// The older form, for one release more: the variable that holds the
        /// bearer token of a proxy. A call then goes to
        /// `<url>/<integration>/proxy/<path>`. Use `token_env`.
        bearer_env: Option<String>,
    }

    /// One OAuth integration that San Mateo keeps tokens for.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct RawIntegration {
        /// The integration key, such as `google`.
        key: String,
        /// The provider name in the San Mateo catalog.
        provider: String,
        /// The OAuth client id.
        client_id: Option<String>,
        /// The variable that holds the OAuth client secret. For a GitHub App,
        /// the variable holds the PEM private key of the app.
        client_secret_env: Option<String>,
        /// The scopes to ask for.
        #[schemars(default)]
        scopes: Vec<String>,
        /// The public link of a GitHub App, such as
        /// `https://github.com/apps/my-app`, for the provider `github-app`. A
        /// connect goes to the install page of the app.
        app_link: Option<String>,
    }
}

/// A San Mateo setting is not valid. Each text names the key.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SanMateoError {
    /// San Mateo refuses the table.
    #[error("{0}")]
    Table(String),
    /// The bind address is not a loopback address.
    #[error("san_mateo.bind `{0}` is not a loopback address: OAuth callbacks stay on this machine")]
    NotLoopback(SocketAddr),
    /// The remote URL has a character that a URL must escape.
    #[error("san_mateo.remote.url `{0}` has a space, a quote or a backslash")]
    RemoteUrl(String),
    /// The link of a GitHub App is not `https://github.com/apps/<slug>`.
    #[error(
        "san_mateo.integration.app_link `{0}` is not a GitHub App link such as \
         https://github.com/apps/my-app"
    )]
    AppLink(String),
    /// The link of a GitHub App is set with `remote`.
    #[error(
        "san_mateo.integration.app_link is not allowed with remote: the remote keeps it, \
         so remove it"
    )]
    RemoteAppLink,
    /// The switch of the local grant is on with `remote`.
    #[error(
        "san_mateo.require_purpose is not allowed with remote: the remote mints the grant, \
         so set it there and remove it here"
    )]
    RemotePurpose,
    /// San Mateo takes the key, and lg has no use for it.
    #[error("san_mateo.{0} has no use in lg: {1}. Remove it")]
    NotInLg(&'static str, &'static str),
}

/// The `[san_mateo]` table as the file holds it.
#[derive(Debug)]
pub(super) struct SanMateoTable {
    settings: Settings,
    /// The `app_link` of each integration, in the order of the file.
    app_links: Vec<Option<String>>,
    /// Whether the remote names its token with `bearer_env`.
    bearer: bool,
    /// Whether the grant of lg requires a purpose.
    require_purpose: bool,
}

impl<'de> Deserialize<'de> for SanMateoTable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut table = toml::Table::deserialize(deserializer)?;
        let app_links = take_app_links(&mut table).map_err(D::Error::custom)?;
        let require_purpose = match table.remove(REQUIRE_PURPOSE) {
            None => false,
            Some(toml::Value::Boolean(on)) => on,
            Some(_) => {
                return Err(D::Error::custom(
                    "san_mateo.require_purpose: must be true or false",
                ));
            }
        };
        let names = |key: &str| {
            table
                .get("remote")
                .is_some_and(|remote| remote.get(key).is_some())
        };
        let bearer = names(BEARER_ENV);
        // The shared table reads both keys as one field, so its error
        // names `token_env` twice and never `bearer_env`.
        if bearer && names(TOKEN_ENV) {
            return Err(D::Error::custom(
                "san_mateo.remote has both token_env and bearer_env: keep token_env for a \
                 grant token, or bearer_env for the token of a proxy",
            ));
        }
        let settings = table.try_into().map_err(D::Error::custom)?;
        Ok(Self {
            settings,
            app_links,
            bearer,
            require_purpose,
        })
    }
}

/// Takes `app_link` out of each integration of `table`. An entry of
/// another shape stays, and [`Settings`] refuses it.
fn take_app_links(table: &mut toml::Table) -> Result<Vec<Option<String>>, &'static str> {
    let entries = table
        .get_mut("integration")
        .and_then(toml::Value::as_array_mut)
        .into_iter()
        .flatten();
    entries
        .map(
            |entry| match entry.as_table_mut().and_then(|e| e.remove(APP_LINK)) {
                None => Ok(None),
                Some(toml::Value::String(link)) => Ok(Some(link)),
                Some(_) => Err("san_mateo.integration.app_link: must be a string"),
            },
        )
        .collect()
}

/// A San Mateo elsewhere that keeps the connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSanMateo {
    /// The base URL of the remote, with no trailing slash.
    pub url: String,
    /// The variable of its token, and with it the route of a call.
    pub token: RemoteToken,
}

/// The variable that holds the token of a [`RemoteSanMateo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteToken {
    /// `token_env`: a grant token, for `<url>/grant/proxy/<integration>`.
    Grant(String),
    /// `bearer_env`: the token of a proxy at `<url>/<integration>/proxy`.
    /// It goes one release after `token_env` came.
    Bearer(String),
}

impl RemoteSanMateo {
    /// The variable that holds the token.
    #[must_use]
    pub fn token_var(&self) -> &str {
        match &self.token {
            RemoteToken::Grant(name) | RemoteToken::Bearer(name) => name,
        }
    }

    /// Whether the token is a San Mateo grant.
    #[must_use]
    pub const fn is_grant(&self) -> bool {
        matches!(self.token, RemoteToken::Grant(_))
    }
}

/// The San Mateo settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanMateoConfig {
    /// The San Mateo that keeps the connections, in the remote mode.
    pub remote: Option<RemoteSanMateo>,
    /// The loopback address of the connect pages and the OAuth callback.
    pub bind: SocketAddr,
    /// The integrations.
    pub integrations: Vec<IntegrationSettings>,
    /// The public link of each GitHub App by its integration key, with no
    /// trailing slash.
    pub app_links: BTreeMap<String, String>,
    /// A provider catalog whose providers join the built-in ones.
    /// [`super::Config::expand_folders`] expands `~` and joins a relative path
    /// to the config folder.
    pub catalog: Option<PathBuf>,
    /// Whether the grant that lg mints refuses a call with no purpose (ADR
    /// `a-provider-call-says-why`).
    pub require_purpose: bool,
}

/// Checks the San Mateo section of a config. The second value is a note
/// for the owner about a key that the remote mode ignores.
pub(super) fn san_mateo(
    table: SanMateoTable,
) -> Result<(SanMateoConfig, Option<String>), SanMateoError> {
    let SanMateoTable {
        mut settings,
        app_links,
        bearer,
        require_purpose,
    } = table;
    refuse_unused(&settings)?;
    let note = settings
        .remote
        .is_some()
        .then(|| drop_remote_scopes(&mut settings.integrations))
        .flatten();
    settings.validate().map_err(|error| match error {
        san_mateo::Error::Invalid(why) => SanMateoError::Table(why),
        other => SanMateoError::Table(other.to_string()),
    })?;
    let remote = settings
        .remote
        .map(|shared| remote(shared, bearer))
        .transpose()?;
    if remote.is_some() && app_links.iter().any(Option::is_some) {
        return Err(SanMateoError::RemoteAppLink);
    }
    if remote.is_some() && require_purpose {
        return Err(SanMateoError::RemotePurpose);
    }
    let bind = settings
        .bind
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 3003)));
    if !bind.ip().is_loopback() {
        return Err(SanMateoError::NotLoopback(bind));
    }
    let mut integrations = settings.integrations;
    let app_links = integrations
        .iter()
        .zip(app_links)
        .filter_map(|(i, link)| Some((i.key.clone(), link?)))
        .map(|(key, link)| Ok((key, app_link(link)?)))
        .collect::<Result<_, _>>()?;
    for integration in &mut integrations {
        integration.client_id = integration.client_id.take().filter(|id| !id.is_empty());
    }
    Ok((
        SanMateoConfig {
            remote,
            bind,
            integrations,
            app_links,
            catalog: settings.catalog,
            require_purpose,
        },
        note,
    ))
}

/// Refuses the keys of the shared table that lg does not use. lg never
/// skips one quietly.
const fn refuse_unused(settings: &Settings) -> Result<(), SanMateoError> {
    if settings.environment.is_some() {
        return Err(SanMateoError::NotInLg(
            "environment",
            "it keeps every connection in one environment",
        ));
    }
    if !settings.trusted_issuers.is_empty() {
        return Err(SanMateoError::NotInLg(
            "trusted_issuer",
            "it offers no San Mateo sign-in to other clients",
        ));
    }
    Ok(())
}

/// Drops the scopes of each integration in the remote mode, and gives a
/// note when there were some.
///
/// San Mateo refuses scopes beside `remote`. lg took them and did not use
/// them, so an agent that has them must still start after an upgrade.
fn drop_remote_scopes(integrations: &mut [IntegrationSettings]) -> Option<String> {
    let mut keys = Vec::new();
    for integration in integrations {
        if !std::mem::take(&mut integration.scopes).is_empty() {
            keys.push(format!("`{}`", integration.key));
        }
    }
    (!keys.is_empty()).then(|| {
        format!(
            "san_mateo.integration.scopes of {} does nothing with remote: the remote keeps \
             the scopes, so remove it",
            keys.join(", ")
        )
    })
}

/// Checks the public link of a GitHub App: `https://github.com/apps/` and
/// a slug. Returns it with no trailing slash.
fn app_link(link: String) -> Result<String, SanMateoError> {
    let trimmed = link.trim_end_matches('/');
    let slug = trimmed.strip_prefix("https://github.com/apps/");
    let plain = slug.is_some_and(|slug| {
        !slug.is_empty()
            && slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    if plain {
        Ok(trimmed.to_owned())
    } else {
        Err(SanMateoError::AppLink(link))
    }
}

/// Checks the remote after [`Settings::validate`], and cuts the trailing
/// slash of its URL. `bearer` says that the table names its token with
/// [`BEARER_ENV`].
///
/// The parse of a URL escapes a quote, and the text here still holds it.
/// lg writes the text into the catalog of the remote, so it takes no such
/// character.
fn remote(remote: RemoteSettings, bearer: bool) -> Result<RemoteSanMateo, SanMateoError> {
    if remote
        .url
        .contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '\\'))
    {
        return Err(SanMateoError::RemoteUrl(remote.url));
    }
    let token = if bearer {
        RemoteToken::Bearer(remote.token_env)
    } else {
        RemoteToken::Grant(remote.token_env)
    };
    Ok(RemoteSanMateo {
        url: remote.url.trim_end_matches('/').to_owned(),
        token,
    })
}

/// The JSON value of a TOML document, for a provider catalog in TOML. A
/// date or time becomes its text.
///
/// # Errors
///
/// Returns an error when `text` is not TOML.
pub fn toml_as_json(text: &str) -> Result<serde_json::Value, toml::de::Error> {
    toml::from_str(text).map(|table| value_as_json(toml::Value::Table(table)))
}

fn value_as_json(value: toml::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        toml::Value::String(text) => Value::from(text),
        toml::Value::Integer(number) => Value::from(number),
        toml::Value::Float(number) => Value::from(number),
        toml::Value::Boolean(on) => Value::from(on),
        toml::Value::Datetime(at) => Value::from(at.to_string()),
        toml::Value::Array(items) => items.into_iter().map(value_as_json).collect(),
        toml::Value::Table(table) => table
            .into_iter()
            .map(|(key, value)| (key, value_as_json(value)))
            .collect(),
    }
}

#[cfg(test)]
mod tests;
