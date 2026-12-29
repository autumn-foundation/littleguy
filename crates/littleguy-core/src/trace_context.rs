//! The W3C trace context of the current span, for a call that leaves the
//! process (ADR `opentelemetry`).
//!
//! The tool crates hold no OpenTelemetry crate. So the binary installs one
//! function that reads the context of the current span, and a tool that
//! calls out asks it for the fields to send, such as `traceparent`. Without
//! an installed function, a call sends no trace context.

use std::sync::OnceLock;

/// Reads the trace context of the current span as named fields, such as
/// `traceparent`, `tracestate` and `baggage`.
pub type Reader = fn() -> Vec<(String, String)>;

/// The names of the fields that a reader gives.
///
/// They are those of the W3C trace context propagator, and the W3C baggage
/// that names the coding session (ADR `a-thread-with-its-own-sprite`). A
/// `_meta` field of a run may not take one (ADR `lessons-prove-their-gain`).
pub const FIELDS: [&str; 3] = ["traceparent", "tracestate", "baggage"];

static READER: OnceLock<Reader> = OnceLock::new();

/// Installs `reader`. The first install of a process wins.
pub fn install(reader: Reader) {
    let _ = READER.set(reader);
}

/// The trace context fields of the current span. It is empty when no
/// reader is installed, or no span records.
#[must_use]
pub fn current() -> Vec<(String, String)> {
    READER.get().map_or_else(Vec::new, |read| read())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed() -> Vec<(String, String)> {
        vec![(
            String::from("traceparent"),
            String::from("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
        )]
    }

    #[test]
    fn the_installed_reader_answers_and_the_first_install_wins() {
        install(fixed);
        install(Vec::new);
        let fields = current();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].0, "traceparent");
    }
}
