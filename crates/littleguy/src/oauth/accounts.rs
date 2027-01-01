//! The connected accounts of the owner, for the git calls of `[projects]`
//! (ADR `projects-with-your-own-account`).

use std::sync::Arc;

use autumn_harvest_agent::BoxFuture;
use san_mateo::{Credentials, GetOptions, SanMateo};

use super::{Connections, ENVIRONMENT, find_newest, missing};
use crate::projects::login::Accounts;

/// The accounts that the San Mateo of this `lg` keeps.
struct Kept {
    san: SanMateo,
    owner: String,
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

impl Connections {
    /// The accounts of the owner. `None` when a remote keeps them, because a
    /// remote gives no token away.
    #[must_use]
    pub fn accounts(&self) -> Option<Arc<dyn Accounts>> {
        (!self.is_remote()).then(|| {
            Arc::new(Kept {
                san: self.san.clone(),
                owner: self.owner.clone(),
            }) as Arc<dyn Accounts>
        })
    }
}

/// The secret of `credentials` that a git host takes as a password.
fn password(credentials: &Credentials) -> Option<&str> {
    match credentials {
        Credentials::ApiKey { api_key } => Some(api_key.expose()),
        Credentials::Basic { password, .. } => Some(password.expose()),
        other => other.bearer_token(),
    }
}

impl Accounts for Kept {
    fn token<'a>(&'a self, integration: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let key = find_newest(&self.san, integration, &self.owner)
                .await?
                .ok_or_else(|| missing(integration, "account"))?;
            let connection = self
                .san
                .get_connection(ENVIRONMENT, &key, GetOptions::default())
                .await
                .map_err(|e| format!("the account of {integration} gives no token: {e}"))?;
            password(&connection.credentials)
                .map(str::to_owned)
                .ok_or_else(|| format!("the account of {integration} holds no token for git"))
        })
    }
}

#[cfg(test)]
mod tests {
    use san_mateo::MemoryTransport;

    use super::super::tests::{import, section, start};
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn git_gets_the_token_of_the_owner_and_of_nobody_else() {
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let connections = start(&dir.path().join("lg.db"), &section("acme", None), &fake)
            .await
            .unwrap();
        let accounts = connections.accounts().unwrap();
        assert!(!format!("{accounts:?}").contains("mark"));
        let none = accounts.token("acme").await.unwrap_err();
        assert!(none.contains("lg connect acme"), "{none}");
        import(&connections, "acme", "at-other", "someone-else").await;
        assert!(accounts.token("acme").await.is_err());
        connections.disconnect("acme", "c-1").await.unwrap();
        import(&connections, "acme", "at-mark", "mark").await;
        assert_eq!(accounts.token("acme").await.unwrap(), "at-mark");
        connections.stop().await;
    }

    #[test]
    fn a_personal_token_is_a_password_too() {
        let key = Credentials::ApiKey {
            api_key: "ghp_x".into(),
        };
        assert_eq!(password(&key), Some("ghp_x"));
        let basic = Credentials::Basic {
            username: String::from("mark"),
            password: "ghp_y".into(),
        };
        assert_eq!(password(&basic), Some("ghp_y"));
        assert_eq!(password(&Credentials::Unauthenticated), None);
    }
}
