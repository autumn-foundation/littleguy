# ADR 0063: Post-quantum key exchange for the TLS clients

## Status

Accepted, 2026-12-06. Issue #158, part of autumn-harvest epic #2870.
Mark asked for post-quantum crypto on each public surface after the NSA
advisory of 2 December 2026.

## Context

littleguy opens TLS connections to model providers, to Discord and Slack,
and to the sites of `web_fetch`, `web_search` and remote MCP servers.
These connections carry prompts, API keys and the messages of the owner.
Each client installed `rustls::crypto::ring::default_provider()`, which
offers only classical key exchange. An adversary can record that traffic
today and decrypt it with a quantum computer later.

## Decision

- `littleguy-core::tls` holds one provider: `aws-lc-rs` with the groups
  `X25519MLKEM768`, `MLKEM1024`, `X25519`, `secp256r1` and `secp384r1`, in
  that order. The `pq-tls` feature of `littleguy-core` builds it. Each
  crate with a TLS client turns that feature on.
- Each client calls `littleguy_core::tls::install_default()` before it
  builds. `lg` calls it first in `main`, because the first install of a
  process wins. A dependency such as `autumn-harvest-agent` 0.11 installs
  `ring` when it builds a client first.
- `install_default` logs a warning when the process default does not
  prefer a post-quantum group.
- A test fails when a source of the workspace selects the `ring` provider.

## Why aws-lc-rs

autumn-harvest chose `aws-lc-rs` for the same change (its PR #2874). Its
ML-KEM is audited and FIPS-validated. The pure-Rust `ml-kem` crate is not
audited. The two repositories so install the same provider with the same
group order. `aws-lc-rs` compiles C, as `ring` and the bundled SQLite do.

## Consequences

- A server with `X25519MLKEM768` negotiates it. A server without ML-KEM
  still connects over a classical group, so no integration breaks.
- `aws-lc-sys` joins the build of every feature with a TLS client.
- The engine version that littleguy adopts next may carry the stricter
  `require-pq` policy of autumn-harvest #2866. littleguy can read it then.
