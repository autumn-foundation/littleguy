//! How the daemon signs in to the git host of a project (ADR
//! `projects-with-your-own-account`).
//!
//! Two ways exist. With `git_token_env`, a git proxy stands before the
//! host: the token of the proxy goes to it as a bearer, and the proxy adds
//! the credential of the owner. With no token, git reaches the host itself
//! with the account that the owner connected with `lg connect`. San Mateo
//! gives its token to one git call at a time, in the daemon. No tool, no
//! file and no code of a run gets it.

use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::BoxFuture;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use littleguy_core::{Project, ProjectsConfig};

/// The name in the branches of a config that names none:
/// `lg/littleguy/<topic>`.
const DEFAULT_AGENT: &str = "littleguy";

/// The accounts that the owner connected.
pub trait Accounts: std::fmt::Debug + Send + Sync {
    /// The current token of the account of `integration`, refreshed when it
    /// expires soon. The error says what the owner does next.
    fn token<'a>(&'a self, integration: &'a str) -> BoxFuture<'a, Result<String, String>>;
}

/// The sign-in of every project of a config.
#[derive(Clone)]
pub enum Logins {
    /// The token of the git proxy.
    Proxy(String),
    /// The accounts of the owner.
    Accounts(Arc<dyn Accounts>),
}

impl From<String> for Logins {
    fn from(token: String) -> Self {
        Self::Proxy(token)
    }
}

impl Logins {
    /// The sign-in that `config` asks for. `key` reads a secret by its
    /// variable. The error says what is missing.
    pub fn of(
        config: &ProjectsConfig,
        key: impl FnOnce(&str) -> Option<String>,
        accounts: Option<&Arc<dyn Accounts>>,
    ) -> Result<Self, String> {
        config.git_token_env.as_deref().map_or_else(
            || {
                accounts
                    .map(|accounts| Self::Accounts(Arc::clone(accounts)))
                    .ok_or_else(|| String::from("this lg keeps no connected account"))
            },
            |var| {
                key(var)
                    .map(Self::Proxy)
                    .ok_or_else(|| format!("the token {var} is unset"))
            },
        )
    }

    /// The sign-in for the git calls of `project`.
    #[must_use]
    pub fn login(&self, project: &Project) -> Login {
        match self {
            Self::Proxy(token) => Login::Proxy(token.clone()),
            Self::Accounts(accounts) => Login::Account {
                integration: project.integration.clone(),
                accounts: Arc::clone(accounts),
                last: Arc::default(),
            },
        }
    }

    /// The token of the git proxy. It is empty with no proxy.
    #[must_use]
    pub fn proxy_token(&self) -> &str {
        match self {
            Self::Proxy(token) => token,
            Self::Accounts(_) => "",
        }
    }

    /// The name in the branches of `config`: its `agent`, the agent that the
    /// token of the proxy names, or a fixed name with no proxy. `None` when
    /// the token names nobody.
    #[must_use]
    pub fn agent(&self, config: &ProjectsConfig) -> Option<String> {
        config.agent.clone().or_else(|| match self {
            Self::Proxy(token) => super::agent_of_token(token),
            Self::Accounts(_) => Some(String::from(DEFAULT_AGENT)),
        })
    }
}

/// The sign-in of the git calls of one project.
#[derive(Clone)]
pub enum Login {
    /// The token of the git proxy. An empty one is for local calls only.
    Proxy(String),
    /// The account of the owner.
    Account {
        /// The integration that holds the account.
        integration: String,
        /// The accounts of the owner.
        accounts: Arc<dyn Accounts>,
        /// The token of the last call, which no output shows.
        last: Arc<Mutex<String>>,
    },
}

impl From<String> for Login {
    fn from(token: String) -> Self {
        Self::Proxy(token)
    }
}

impl Login {
    /// The value of the `Authorization` header of the next remote call.
    ///
    /// # Errors
    ///
    /// Returns why the account gives no token.
    pub async fn header(&self) -> Result<String, String> {
        match self {
            Self::Proxy(token) => Ok(format!("Bearer {token}")),
            Self::Account {
                integration,
                accounts,
                last,
            } => {
                let token = accounts.token(integration).await?;
                // The git host takes a token as a basic password only.
                let basic = STANDARD.encode(format!("x-access-token:{token}"));
                *last.lock().unwrap_or_else(PoisonError::into_inner) = token;
                Ok(format!("Basic {basic}"))
            }
        }
    }

    /// `text` with no token in it. An empty token is none, because an empty
    /// pattern matches between all letters.
    #[must_use]
    pub fn hide(&self, text: &str) -> String {
        let hidden = |token: &str| {
            if token.is_empty() {
                text.to_owned()
            } else {
                text.replace(token, "<token>")
            }
        };
        match self {
            Self::Proxy(token) => hidden(token),
            Self::Account { last, .. } => {
                hidden(&last.lock().unwrap_or_else(PoisonError::into_inner))
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Accounts with one token for `github`.
    #[derive(Debug)]
    pub struct One(pub &'static str);

    impl Accounts for One {
        fn token<'a>(&'a self, integration: &'a str) -> BoxFuture<'a, Result<String, String>> {
            let found = if integration == "github" {
                Ok(self.0.to_owned())
            } else {
                Err(format!("no account: `lg connect {integration}`"))
            };
            Box::pin(async move { found })
        }
    }

    fn config(token_env: Option<&str>, agent: Option<&str>) -> ProjectsConfig {
        ProjectsConfig {
            mutants: littleguy_core::MutantsConfig::default(),
            review: littleguy_core::ReviewConfig::default(),
            dir: None,
            agent: agent.map(str::to_owned),
            git_url: String::from("https://git.example"),
            git_token_env: token_env.map(str::to_owned),
            tools: littleguy_core::ProjectTools::Typed,
            projects: Vec::new(),
        }
    }

    #[test]
    fn the_config_picks_the_sign_in_and_the_branch_name() {
        let accounts: Arc<dyn Accounts> = Arc::new(One("t"));
        let own = Logins::of(&config(None, None), |_| None, Some(&accounts)).unwrap();
        assert_eq!(own.agent(&config(None, None)).as_deref(), Some("littleguy"));
        assert_eq!(
            own.agent(&config(None, Some("desk"))).as_deref(),
            Some("desk")
        );
        assert_eq!(own.proxy_token(), "");
        // With no account and with no token, the reason names what lacks.
        assert!(Logins::of(&config(None, None), |_| None, None).is_err());
        let unset = Logins::of(&config(Some("GIT"), None), |_| None, Some(&accounts));
        assert!(matches!(unset, Err(why) if why.contains("GIT")));
        // The token of a proxy wins over an account, and names the agent.
        let proxy = config(Some("GIT"), None);
        let token = |_: &str| Some(String::from("zmcp.mark.0123"));
        let through = Logins::of(&proxy, token, Some(&accounts)).unwrap();
        assert_eq!(through.agent(&proxy).as_deref(), Some("mark"));
        let other = Logins::from(String::from("plain"));
        assert_eq!(other.agent(&proxy), None);
        assert_eq!(
            other.agent(&config(Some("GIT"), Some("desk"))).as_deref(),
            Some("desk")
        );
    }

    #[tokio::test]
    async fn an_account_signs_in_with_a_basic_password_that_no_text_shows() {
        let login = |integration: &str| Login::Account {
            integration: integration.to_owned(),
            accounts: Arc::new(One("gho_secret")),
            last: Arc::default(),
        };
        let github = login("github");
        assert_eq!(github.hide("a gho_x"), "a gho_x");
        // `x-access-token:gho_secret` in base64.
        assert_eq!(
            github.header().await.unwrap(),
            "Basic eC1hY2Nlc3MtdG9rZW46Z2hvX3NlY3JldA=="
        );
        assert_eq!(github.hide("bad gho_secret"), "bad <token>");
        let why = login("gone").header().await.unwrap_err();
        assert!(why.contains("lg connect gone"), "{why}");
        let proxy = Login::from(String::from("tok"));
        assert_eq!(proxy.header().await.unwrap(), "Bearer tok");
    }
}
