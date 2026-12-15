//! The `san-mateo:` steps of the camel routes (ADR 0055).
//!
//! The component wraps the component of `san-mateo-camel` on the San Mateo
//! of the daemon. It sets the environment of littleguy, and it allows only
//! the integrations of `[san_mateo]`. A step with no `connectionId` takes
//! the newest connection of the owner at each call, so a connection that
//! the owner makes after the start works at once.
//!
//! San Mateo 0.2 does not send a `POST` or `PATCH` again after a 5xx or a
//! network error unless the call has an idempotency key. So each such step
//! gets a key from the message id of the route and the step URI, when the
//! exchange has none yet ([`idempotency_key`]). A file that is read again
//! keeps its message id, so the provider sees the same key.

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

use super::tools::IDEMPOTENCY_HEADER;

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
        let keyed = !san_mateo::proxy::is_idempotent(&self.inner.endpoint_options(uri)?.method);
        Ok(Box::new(StepEndpoint {
            uri: uri.to_owned(),
            integration,
            named,
            keyed,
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
    /// The method is not idempotent, so the step sends a key.
    keyed: bool,
    inner: SanMateoComponent,
    steps: Arc<SanMateoSteps>,
}

/// The idempotency key of the step `uri` for `exchange`: the route, the
/// message id and a hash of the URI. Two steps of one route get two keys.
/// `None` when the exchange has no message id.
#[must_use]
pub fn idempotency_key(exchange: &Exchange, uri: &str) -> Option<String> {
    let text = |name: &str| {
        exchange
            .input
            .header(name)
            .and_then(|value| value.as_str().map(ToOwned::to_owned))
    };
    let id = text(super::ID_HEADER)?;
    let route = text(super::ROUTE_HEADER).unwrap_or_default();
    Some(format!(
        "lg:{route}:{id}:{:016x}",
        littleguy_core::fnv::fnv1a(uri)
    ))
}

/// Sets the idempotency key of the step `uri`, unless the exchange has one.
/// Returns whether it set one, so the step takes it off after its call and
/// the next step makes its own.
fn add_key(exchange: &mut Exchange, uri: &str) -> bool {
    let has_key = exchange
        .input
        .header(IDEMPOTENCY_HEADER)
        .and_then(|value| value.as_str())
        .is_some_and(|key| !key.trim().is_empty());
    if has_key {
        return false;
    }
    idempotency_key(exchange, uri).is_some_and(|key| {
        exchange
            .input
            .set_header(IDEMPOTENCY_HEADER, camel_api::Value::String(key));
        true
    })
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
        let (keyed, inner, steps) = (self.keyed, self.inner.clone(), Arc::clone(&self.steps));
        Ok(BoxProcessor::from_fn(move |exchange| {
            let (uri, integration) = (uri.clone(), integration.clone());
            let (inner, steps) = (inner.clone(), Arc::clone(&steps));
            async move {
                let mut exchange = exchange;
                let added = keyed && add_key(&mut exchange, &uri);
                let uri = connected(&uri, &integration, named, &steps).await?;
                let mut sent = send(uri, inner, exchange).await?;
                if added {
                    // The key belongs to this step. A later step of the
                    // route makes its own from its own URI.
                    sent.input.remove_header(IDEMPOTENCY_HEADER);
                }
                Ok(sent)
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use camel_api::{Message, Value};

    use super::*;

    fn exchange(id: Option<&str>) -> Exchange {
        let mut message = Message::new("body");
        message.set_header(super::super::ROUTE_HEADER, Value::from("news"));
        if let Some(id) = id {
            message.set_header(super::super::ID_HEADER, Value::from(id));
        }
        Exchange::new(message)
    }

    #[test]
    fn a_key_names_the_route_the_message_and_the_step() {
        let ex = exchange(Some("timer:t@1"));
        let a = idempotency_key(&ex, "san-mateo:acme?path=/a&method=POST").unwrap();
        let b = idempotency_key(&ex, "san-mateo:acme?path=/b&method=POST").unwrap();
        assert!(a.starts_with("lg:news:timer:t@1:"), "{a}");
        assert_ne!(a, b, "two steps get two keys");
        assert_eq!(
            a,
            idempotency_key(&ex, "san-mateo:acme?path=/a&method=POST").unwrap(),
            "the same message gets the same key"
        );
    }

    #[test]
    fn an_exchange_with_no_message_id_gets_no_key() {
        assert!(idempotency_key(&exchange(None), "san-mateo:acme").is_none());
    }

    #[test]
    fn a_key_of_the_caller_stays() {
        let mut ex = exchange(Some("timer:t@1"));
        ex.input
            .set_header(IDEMPOTENCY_HEADER, Value::from("run-1:call-1"));
        assert!(!add_key(&mut ex, "san-mateo:acme?method=POST"));
        assert_eq!(
            ex.input.header(IDEMPOTENCY_HEADER).and_then(Value::as_str),
            Some("run-1:call-1")
        );
        let mut ex = exchange(Some("timer:t@1"));
        assert!(add_key(&mut ex, "san-mateo:acme?method=POST"));
        assert!(ex.input.header(IDEMPOTENCY_HEADER).is_some());
    }
}
