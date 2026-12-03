//! The `san-mateo:` steps of the camel routes (ADR 0055).
//!
//! The component wraps the component of `san-mateo-camel` on the San Mateo
//! of the daemon. It sets the environment of littleguy, and it allows only
//! the integrations of `[san_mateo]`. A step with no `connectionId` takes
//! the newest connection of the owner at each call, so a connection that
//! the owner makes after the start works at once.

use std::sync::Arc;

use async_trait::async_trait;
use camel_api::{BoxProcessor, BoxProcessorExt, CamelError, Exchange};
use camel_component_api::{
    Component, ComponentContext, Consumer, Endpoint, NoOpComponentContext, ProducerContext,
    RuntimeObservability,
};
use san_mateo::SanMateo;
use san_mateo_camel::{SCHEME, SanMateoComponent};
use tower::ServiceExt;

/// What the `san-mateo:` steps need: the San Mateo of the daemon, its
/// environment, the owner, and the integrations of `[san_mateo]`.
#[derive(Clone)]
pub struct SanMateoSteps {
    san: SanMateo,
    environment: String,
    owner: String,
    integrations: Vec<String>,
}

impl std::fmt::Debug for SanMateoSteps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SanMateoSteps")
            .field("environment", &self.environment)
            .field("owner", &self.owner)
            .field("integrations", &self.integrations)
            .finish_non_exhaustive()
    }
}

impl SanMateoSteps {
    /// The steps on `san`, in `environment`, for the connections of
    /// `owner` to `integrations`.
    #[must_use]
    pub fn new(
        san: SanMateo,
        environment: impl Into<String>,
        owner: impl Into<String>,
        integrations: Vec<String>,
    ) -> Self {
        Self {
            san,
            environment: environment.into(),
            owner: owner.into(),
            integrations,
        }
    }

    /// The camel component of the steps.
    #[must_use]
    pub fn component(&self) -> OwnerSanMateo {
        OwnerSanMateo {
            inner: SanMateoComponent::new(self.san.clone()).environment(self.environment.clone()),
            steps: Arc::new(self.clone()),
        }
    }
}

/// The `san-mateo:` component of littleguy.
#[derive(Debug, Clone)]
pub struct OwnerSanMateo {
    inner: SanMateoComponent,
    steps: Arc<SanMateoSteps>,
}

impl OwnerSanMateo {
    /// Checks the step `uri`, and returns its integration and whether it
    /// names a connection.
    #[expect(
        clippy::result_large_err,
        reason = "the camel component traits take CamelError by value"
    )]
    fn check(&self, uri: &str) -> Result<(String, bool), CamelError> {
        let options = self.inner.endpoint_options(uri)?;
        if options.allow_header_overrides {
            return Err(CamelError::Config(format!(
                "{uri}: littleguy never lets a header pick the connection, method or path"
            )));
        }
        if options.environment != self.steps.environment {
            return Err(CamelError::Config(format!(
                "{uri}: littleguy sets the San Mateo environment"
            )));
        }
        if !self.steps.integrations.contains(&options.integration) {
            return Err(CamelError::Config(format!(
                "{uri}: `{}` is not an integration of [san_mateo]",
                options.integration
            )));
        }
        Ok((options.integration, options.connection_id.is_some()))
    }
}

#[async_trait]
impl Component for OwnerSanMateo {
    fn scheme(&self) -> &str {
        SCHEME
    }

    fn create_endpoint(
        &self,
        uri: &str,
        _ctx: &dyn ComponentContext,
    ) -> Result<Box<dyn Endpoint>, CamelError> {
        let (integration, named) = self.check(uri)?;
        Ok(Box::new(StepEndpoint {
            uri: uri.to_owned(),
            integration,
            named,
            inner: self.inner.clone(),
            steps: Arc::clone(&self.steps),
        }))
    }
}

/// One `san-mateo:` step.
struct StepEndpoint {
    uri: String,
    integration: String,
    named: bool,
    inner: SanMateoComponent,
    steps: Arc<SanMateoSteps>,
}

/// The URI of a step with its connection: `uri` as it is when it names
/// one, or with the newest connection of the owner.
#[expect(
    clippy::result_large_err,
    reason = "a camel processor returns CamelError by value"
)]
async fn connected(
    uri: &str,
    integration: &str,
    named: bool,
    steps: &SanMateoSteps,
) -> Result<String, CamelError> {
    if named {
        return Ok(uri.to_owned());
    }
    let key = crate::oauth::newest(&steps.san, integration, &steps.owner, "account")
        .await
        .map_err(CamelError::ProcessorError)?;
    let id: String = url::form_urlencoded::byte_serialize(key.connection_id.as_bytes()).collect();
    let join = if uri.contains('?') { '&' } else { '?' };
    Ok(format!("{uri}{join}connectionId={id}"))
}

/// Sends `exchange` through the inner component, on the URI of its
/// connection.
#[expect(
    clippy::result_large_err,
    reason = "a camel processor returns CamelError by value"
)]
async fn send(
    uri: String,
    inner: SanMateoComponent,
    exchange: Exchange,
) -> Result<Exchange, CamelError> {
    let endpoint = inner.create_endpoint(&uri, &NoOpComponentContext)?;
    let observe: Arc<dyn RuntimeObservability> = Arc::new(NoOpComponentContext);
    let producer = endpoint.create_producer(observe, &ProducerContext::default())?;
    producer.oneshot(exchange).await
}

impl Endpoint for StepEndpoint {
    fn uri(&self) -> &str {
        &self.uri
    }

    fn create_consumer(
        &self,
        _rt: Arc<dyn RuntimeObservability>,
    ) -> Result<Box<dyn Consumer>, CamelError> {
        Err(CamelError::EndpointCreationFailed(format!(
            "{SCHEME}: is a step: use it in `to`, not in `from`"
        )))
    }

    fn create_producer(
        &self,
        _rt: Arc<dyn RuntimeObservability>,
        _ctx: &ProducerContext,
    ) -> Result<BoxProcessor, CamelError> {
        let (uri, integration, named) = (self.uri.clone(), self.integration.clone(), self.named);
        let (inner, steps) = (self.inner.clone(), Arc::clone(&self.steps));
        Ok(BoxProcessor::from_fn(move |exchange| {
            let (uri, integration) = (uri.clone(), integration.clone());
            let (inner, steps) = (inner.clone(), Arc::clone(&steps));
            async move {
                let uri = connected(&uri, &integration, named, &steps).await?;
                send(uri, inner, exchange).await
            }
        }))
    }
}
