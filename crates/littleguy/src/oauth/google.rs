//! The Google API of the owner, through the San Mateo proxy. Feature
//! `google`.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, BoxFuture, ErrorKind};
use littleguy_core::grant_reach::Reach;
use littleguy_tools::google::{ApiRequest, ApiResponse, GoogleApi};
use san_mateo::ProxyRequest;

use super::Connections;
use super::callers::Callers;

impl Connections {
    /// The Google API of the owner, through the connection of
    /// `integration`.
    #[must_use]
    pub fn google(&self, integration: &str) -> GoogleProxy {
        GoogleProxy {
            callers: self.callers.clone(),
            integration: integration.to_owned(),
        }
    }
}

/// Sends Google API calls through a San Mateo grant (ADR
/// `calls-through-a-grant`). San Mateo adds the token of the owner and
/// refreshes it, so no token leaves San Mateo.
#[derive(Clone)]
pub struct GoogleProxy {
    callers: Option<Arc<Callers>>,
    integration: String,
}

impl std::fmt::Debug for GoogleProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleProxy")
            .field("integration", &self.integration)
            .finish_non_exhaustive()
    }
}

/// A tool error that the model reads.
fn tool_error(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

impl GoogleProxy {
    /// Sends `request` with the token of the owner, through the grant for
    /// `reach`.
    async fn call(&self, request: ApiRequest, reach: Reach) -> Result<ApiResponse, AgentError> {
        let callers = self.callers.as_ref().ok_or_else(|| {
            tool_error(format!(
                "the config has no integration `{}`",
                self.integration
            ))
        })?;
        let mut proxy = ProxyRequest::new(request.method, request.endpoint);
        proxy.params = request.params;
        if let Some(body) = request.body {
            proxy.body = serde_json::to_vec(&body)
                .map_err(|e| tool_error(format!("the request does not encode: {e}")))?;
            proxy = proxy.header("content-type", "application/json");
        }
        let answer = callers
            .send(reach, &self.integration, proxy, "Google account", "Google")
            .await?;
        Ok(ApiResponse {
            status: answer.status,
            body: answer.body,
        })
    }
}

impl GoogleApi for GoogleProxy {
    fn send_with(
        &self,
        request: ApiRequest,
        reach: Reach,
    ) -> BoxFuture<'_, Result<ApiResponse, AgentError>> {
        Box::pin(self.call(request, reach))
    }
}
