//! The headers of a camel step on the grant proxy of a remote San Mateo.
//!
//! The grant proxy sends on only `Content-Type` and the headers with the
//! prefix [`PREFIX`]. The San Mateo in memory knows no grant, so it sends
//! each header plain. [`Prefixed`] adds the prefix. Without it, the provider
//! would not see the idempotency key of a step.

use std::sync::Arc;

use san_mateo::HttpTransport;
use san_mateo::transport::{HttpRequest, HttpResponse, TransportError};

/// The prefix of a header that the grant proxy sends to the provider.
const PREFIX: &str = "san-mateo-proxy-";

/// The headers that the grant proxy reads itself.
const PLAIN: [&str; 2] = ["authorization", "content-type"];

/// A transport that adds [`PREFIX`] to each header for the provider.
pub struct Prefixed {
    inner: Arc<dyn HttpTransport>,
}

impl Prefixed {
    /// `inner`, with the prefix on each header for the provider.
    pub const fn new(inner: Arc<dyn HttpTransport>) -> Self {
        Self { inner }
    }
}

/// `name` as the grant proxy takes it.
fn prefixed(name: String) -> String {
    let lower = name.to_ascii_lowercase();
    if PLAIN.contains(&lower.as_str()) || lower.starts_with(PREFIX) {
        name
    } else {
        format!("{PREFIX}{lower}")
    }
}

impl HttpTransport for Prefixed {
    fn send<'life0, 'async_trait>(
        &'life0 self,
        mut request: HttpRequest,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        request.headers = request
            .headers
            .into_iter()
            .map(|(name, value)| (prefixed(name), value))
            .collect();
        self.inner.send(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_header_for_the_provider_gets_the_prefix() {
        for (name, sent) in [
            ("authorization", "authorization"),
            ("Content-Type", "Content-Type"),
            ("Idempotency-Key", "san-mateo-proxy-idempotency-key"),
            ("san-mateo-proxy-accept", "san-mateo-proxy-accept"),
        ] {
            assert_eq!(prefixed(String::from(name)), sent);
        }
    }
}
