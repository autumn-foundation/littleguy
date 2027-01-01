//! The API of any connected provider, through the San Mateo proxy (ADR
//! 0031). Feature `api`.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, BoxFuture};
use littleguy_core::grant_reach::Reach;
use littleguy_core::refusal::refused;
use littleguy_tools::api::{ApiAnswer, ApiCall, ApiIntegration, ProviderApi};
use san_mateo::ProxyRequest;

use super::Connections;
use super::callers::Callers;

/// The name of `lg` in a call that leaves from here.
const USER_AGENT: &str = concat!("littleguy/", env!("CARGO_PKG_VERSION"));

impl Connections {
    /// The proxy for the integrations in `keys`, and what the tools tell
    /// the model about each one. A key that the config does not have is
    /// left out.
    #[must_use]
    pub fn api(&self, keys: &[String]) -> (ApiProxy, Vec<ApiIntegration>) {
        let integrations: Vec<ApiIntegration> = self
            .integrations
            .iter()
            .filter(|(key, _)| keys.contains(key))
            .map(|(key, provider)| ApiIntegration {
                key: key.clone(),
                provider: provider.clone(),
                base_url: self
                    .san
                    .catalog()
                    .get(provider)
                    .and_then(|p| p.base_url().map(str::to_owned)),
            })
            .collect();
        let proxy = ApiProxy {
            local: !self.is_remote(),
            callers: self.callers.clone(),
            keys: integrations.iter().map(|i| i.key.clone()).collect(),
        };
        (proxy, integrations)
    }
}

/// Sends calls through a San Mateo grant (ADR `calls-through-a-grant`). San
/// Mateo adds the credential of the owner and sends the call to the base URL
/// of the provider, so no credential leaves San Mateo and the call cannot
/// change the host.
#[derive(Clone)]
pub struct ApiProxy {
    callers: Option<Arc<Callers>>,
    /// Whether the calls leave from here, and not from a remote.
    local: bool,
    keys: Vec<String>,
}

impl std::fmt::Debug for ApiProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiProxy")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl ApiProxy {
    /// Sends `call` with the credential of the owner, through the grant for
    /// `reach`.
    async fn call(&self, call: ApiCall, reach: Reach) -> Result<ApiAnswer, AgentError> {
        // The tools check the key too. This check holds for any caller.
        let callers = self
            .callers
            .as_ref()
            .filter(|_| self.keys.contains(&call.integration))
            .ok_or_else(|| {
                refused(format!(
                    "`{}` is not an integration of the API tools",
                    call.integration
                ))
            })?;
        let mut proxy = ProxyRequest::new(&call.method, call.path);
        proxy.params = call.params;
        proxy.body = call.body;
        // GitHub refuses a call that names no agent, and San Mateo adds no
        // name. A remote names itself.
        if self.local
            && !call
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
        {
            proxy = proxy.header("user-agent", USER_AGENT);
        }
        for (name, value) in call.headers {
            proxy = proxy.header(&name, value);
        }
        let place = call.integration.as_str();
        let answer = callers.send(reach, place, proxy, "account", place).await?;
        Ok(ApiAnswer {
            status: answer.status,
            headers: answer.headers,
            body: answer.body,
        })
    }
}

impl ProviderApi for ApiProxy {
    fn send_with(
        &self,
        call: ApiCall,
        reach: Reach,
    ) -> BoxFuture<'_, Result<ApiAnswer, AgentError>> {
        Box::pin(self.call(call, reach))
    }
}
