//! The `[telemetry]` section: traces, metrics and logs over OTLP (ADR
//! `opentelemetry`).
//!
//! `lg serve` sends each signal to `<endpoint>/v1/traces`,
//! `<endpoint>/v1/metrics` and `<endpoint>/v1/logs`, as OTLP over HTTP
//! with protobuf. Under zerg the endpoint is the relay of zerg, and the
//! bearer is the MCP token of the agent. Any OTLP collector also takes it.

use schemars::JsonSchema;
use serde::Deserialize;

use super::{ConfigError, chat_relay::service_url, is_variable};

/// The service name when the section names none.
pub const DEFAULT_SERVICE_NAME: &str = "littleguy";

/// The seconds between two metric exports when the section names none.
pub const DEFAULT_METRICS_SECS: u64 = 60;

/// The fewest seconds between two metric exports.
pub const MIN_METRICS_SECS: u64 = 5;

/// The `[telemetry]` section as the file holds it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawTelemetry {
    /// The base URL of the OTLP collector, such as
    /// `https://zerg.example/otlp`. Traces go to `<endpoint>/v1/traces`,
    /// metrics to `/v1/metrics` and logs to `/v1/logs`. It is https, or
    /// http on a loopback host.
    endpoint: String,
    /// The variable that holds the bearer token of the collector. Without
    /// it, the exports send no `Authorization` header.
    bearer_env: Option<String>,
    /// The `service.name` of each signal. The default is `littleguy`.
    service_name: Option<String>,
    /// The percent of new traces to keep, from 0 to 100. A span with a
    /// parent follows the choice of its parent. The default is 100, and 0 is
    /// refused while traces go out, because a ratio of zero drops every one.
    #[schemars(range(min = 1, max = 100))]
    sample_percent: Option<u8>,
    /// Whether spans go out. The default is true.
    traces: Option<bool>,
    /// Whether metrics go out. The default is true.
    metrics: Option<bool>,
    /// Whether log lines go out. The default is true.
    logs: Option<bool>,
    /// The seconds between two metric exports, at least 5. The default
    /// is 60.
    #[schemars(range(min = MIN_METRICS_SECS))]
    metrics_secs: Option<u64>,
}

/// Traces, metrics and logs over OTLP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryConfig {
    /// The base URL of the collector, with no trailing `/`.
    pub endpoint: String,
    /// The variable that holds the bearer token of the collector.
    pub bearer_env: Option<String>,
    /// The `service.name` of each signal.
    pub service_name: String,
    /// The percent of new traces to keep, from 0 to 100.
    pub sample_percent: u8,
    /// Whether spans go out.
    pub traces: bool,
    /// Whether metrics go out.
    pub metrics: bool,
    /// Whether log lines go out.
    pub logs: bool,
    /// The seconds between two metric exports.
    pub metrics_secs: u64,
}

impl TelemetryConfig {
    /// The URL of one signal, such as `traces`.
    #[must_use]
    pub fn signal_url(&self, signal: &str) -> String {
        format!("{}/v1/{signal}", self.endpoint)
    }
}

/// Checks the `[telemetry]` section.
///
/// # Errors
///
/// Returns [`ConfigError::Telemetry`] when the endpoint is not an https
/// URL, a variable name is not valid, a number is out of its range, or
/// the section turns every signal off.
pub(super) fn telemetry(raw: RawTelemetry) -> Result<TelemetryConfig, ConfigError> {
    let bad = |why: String| Err(ConfigError::Telemetry(why));
    if !service_url(&raw.endpoint) {
        return bad(format!(
            "endpoint `{}` is not an https URL, or an http URL on a loopback host",
            raw.endpoint
        ));
    }
    if let Some(name) = raw.bearer_env.as_deref().filter(|name| !is_variable(name)) {
        return bad(format!(
            "bearer_env `{name}` is not an environment variable name"
        ));
    }
    let service_name = raw.service_name.map_or_else(
        || String::from(DEFAULT_SERVICE_NAME),
        |name| name.trim().to_owned(),
    );
    if service_name.is_empty() {
        return bad(String::from("service_name is empty"));
    }
    let sample_percent = raw.sample_percent.unwrap_or(100);
    if sample_percent > 100 {
        return bad(format!("sample_percent {sample_percent} is over 100"));
    }
    let (traces, metrics, logs) = (
        raw.traces.unwrap_or(true),
        raw.metrics.unwrap_or(true),
        raw.logs.unwrap_or(true),
    );
    // A ratio of zero is not a small ratio: the OpenTelemetry specification
    // calls it non-probabilistic and would have the SDK drop every span, so
    // this section would say that traces go out and send none. `traces =
    // false` says the same thing legibly.
    if sample_percent == 0 && traces {
        return bad(String::from(
            "sample_percent 0 drops every trace: set `traces = false` instead",
        ));
    }
    let metrics_secs = raw.metrics_secs.unwrap_or(DEFAULT_METRICS_SECS);
    if metrics_secs < MIN_METRICS_SECS {
        return bad(format!(
            "metrics_secs {metrics_secs} is under {MIN_METRICS_SECS}"
        ));
    }
    if !(traces || metrics || logs) {
        return bad(String::from(
            "it turns traces, metrics and logs off: remove the section instead",
        ));
    }
    Ok(TelemetryConfig {
        endpoint: raw.endpoint.trim_end_matches('/').to_owned(),
        bearer_env: raw.bearer_env,
        service_name,
        sample_percent,
        traces,
        metrics,
        logs,
        metrics_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Config;
    use super::*;

    fn parse(section: &str) -> Result<Config, ConfigError> {
        Config::parse(&format!("owner = \"m\"\n[telemetry]\n{section}"))
    }

    fn error(section: &str) -> String {
        parse(section).unwrap_err().to_string()
    }

    #[test]
    fn no_section_sends_nothing() {
        assert_eq!(Config::parse("owner = \"m\"").unwrap().telemetry, None);
    }

    #[test]
    fn the_section_takes_its_defaults() {
        let config = parse("endpoint = \"https://zerg.example/otlp/\"").unwrap();
        let telemetry = config.telemetry.unwrap();
        assert_eq!(telemetry.endpoint, "https://zerg.example/otlp");
        assert_eq!(
            telemetry.signal_url("traces"),
            "https://zerg.example/otlp/v1/traces"
        );
        assert_eq!(telemetry.bearer_env, None);
        assert_eq!(telemetry.service_name, DEFAULT_SERVICE_NAME);
        assert_eq!(telemetry.sample_percent, 100);
        assert!(telemetry.traces && telemetry.metrics && telemetry.logs);
        assert_eq!(telemetry.metrics_secs, DEFAULT_METRICS_SECS);
    }

    #[test]
    fn every_key_is_read() {
        let config = parse(
            "endpoint = \"http://127.0.0.1:4318\"\nbearer_env = \"ZERG_MCP_TOKEN\"\n\
             service_name = \"lg-mark\"\nsample_percent = 25\nlogs = false\nmetrics_secs = 15",
        )
        .unwrap();
        let telemetry = config.telemetry.unwrap();
        assert_eq!(telemetry.bearer_env.as_deref(), Some("ZERG_MCP_TOKEN"));
        assert_eq!(telemetry.service_name, "lg-mark");
        assert_eq!(telemetry.sample_percent, 25);
        assert!(telemetry.traces && telemetry.metrics && !telemetry.logs);
        assert_eq!(telemetry.metrics_secs, 15);
    }

    #[test]
    fn a_zero_sample_percent_is_refused_rather_than_dropping_every_trace() {
        // `traces = true` with `sample_percent = 0` said that traces go out
        // while the SDK would drop all of them.
        assert!(
            error("endpoint = \"https://z.example\"\nsample_percent = 0")
                .contains("traces = false")
        );
        // With traces already off, a zero ratio drops nothing that was not
        // dropped already, so it is allowed.
        let config =
            parse("endpoint = \"https://z.example\"\nsample_percent = 0\ntraces = false").unwrap();
        assert_eq!(config.telemetry.unwrap().sample_percent, 0);
        // A single percent is a small ratio, not a dropped one.
        let config = parse("endpoint = \"https://z.example\"\nsample_percent = 1").unwrap();
        assert_eq!(config.telemetry.unwrap().sample_percent, 1);
    }

    #[test]
    fn a_bad_value_names_its_key() {
        assert!(error("endpoint = \"http://zerg.example/otlp\"").contains("not an https URL"));
        assert!(error("endpoint = \"ftp://x\"").contains("endpoint"));
        assert!(
            error("endpoint = \"https://z.example\"\nbearer_env = \"lower\"")
                .contains("bearer_env")
        );
        assert!(
            error("endpoint = \"https://z.example\"\nservice_name = \" \"")
                .contains("service_name")
        );
        assert!(
            error("endpoint = \"https://z.example\"\nsample_percent = 101")
                .contains("sample_percent")
        );
        assert!(
            error("endpoint = \"https://z.example\"\nmetrics_secs = 4").contains("metrics_secs")
        );
        assert!(
            error(
                "endpoint = \"https://z.example\"\ntraces = false\nmetrics = false\nlogs = false"
            )
            .contains("remove the section")
        );
        assert!(error("endpoint = \"https://z.example\"\nheaders = 1").contains("unknown field"));
    }
}
