---
status: done
---

OpenTelemetry: `[telemetry]` sends traces, metrics and logs over OTLP to
zerg or any collector. Each hook is one trace through the daemon, the
engine and each model, tool and MCP call
([ADR: opentelemetry](../adr/opentelemetry.md))
