//! Metrics that go to memory.

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Meter, MeterProvider as _};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};

/// Runs `f` on a meter whose metrics go to memory, and returns them.
pub fn metrics_of(f: impl FnOnce(&Meter)) -> Vec<ResourceMetrics> {
    let exporter = InMemoryMetricExporter::default();
    let provider = SdkMeterProvider::builder()
        .with_periodic_exporter(exporter.clone())
        .build();
    f(&provider.meter("test"));
    provider.force_flush().unwrap();
    exporter.get_finished_metrics().unwrap()
}

/// The points of `metric`, as `labels=value`, in order. A histogram gives
/// its sum.
pub fn points(metrics: &[ResourceMetrics], metric: &str) -> Vec<String> {
    fn labels<'a>(attributes: impl Iterator<Item = &'a KeyValue>) -> String {
        let mut all: Vec<String> = attributes
            .map(|kv| format!("{}:{}", kv.key, kv.value))
            .collect();
        all.sort();
        all.join(",")
    }
    let mut out = Vec::new();
    for found in metrics
        .iter()
        .flat_map(ResourceMetrics::scope_metrics)
        .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        .filter(|found| found.name() == metric)
    {
        match found.data() {
            AggregatedMetrics::U64(MetricData::Sum(sum)) => out.extend(
                sum.data_points()
                    .map(|point| format!("{}={}", labels(point.attributes()), point.value())),
            ),
            AggregatedMetrics::U64(MetricData::Gauge(gauge)) => out.extend(
                gauge
                    .data_points()
                    .map(|point| format!("{}={}", labels(point.attributes()), point.value())),
            ),
            AggregatedMetrics::F64(MetricData::Sum(sum)) => out.extend(
                sum.data_points()
                    .map(|point| format!("{}={}", labels(point.attributes()), point.value())),
            ),
            AggregatedMetrics::F64(MetricData::Gauge(gauge)) => out.extend(
                gauge
                    .data_points()
                    .map(|point| format!("{}={}", labels(point.attributes()), point.value())),
            ),
            AggregatedMetrics::F64(MetricData::Histogram(histogram)) => out.extend(
                histogram
                    .data_points()
                    .map(|point| format!("{}={}", labels(point.attributes()), point.sum())),
            ),
            other => panic!("{metric} has a shape that no test reads: {other:?}"),
        }
    }
    out.sort();
    out
}
