# ADR: A machine with no CA bundle uses bundled roots

## Status

Accepted, 2026-12-14. Issue #378. The Prospect assay of a static musl
`lg` found it, and Mark chose to file and fix it.

## Context

Each outbound client of littleguy is a reqwest client on rustls. Reqwest
0.13 checks certificates with the platform verifier, which reads the CA
bundle of the system. On Linux that bundle comes from the
`ca-certificates` package.

Many container base images ship without that package: Debian slim,
Ubuntu, distroless static. A task image of the Harness Leaderboard can be
any of them. On such a machine the build of each client fails with "No CA
certificates were loaded from the system". The model, chat and search
clients then called `unwrap_or_default()`. `reqwest::Client::default()`
builds the same client again and panics. So `lg run --model openai`
panicked at start, even for a plain `http://` base URL. The libc does not
matter: the glibc and the musl builds panic the same way.

## Decision

- `littleguy_core::tls::with_roots` builds each client on the roots of
  the system first. When that build fails, it builds the client again on
  `bundled_roots`: the Mozilla roots of `webpki-roots`, on the same
  post-quantum provider (issue #158). The first fallback of a process
  logs one warning that names `ca-certificates`.
- A client that still does not build keeps its error. Each call returns
  it: a `Config` error of a model, a `Transport` error of a channel, a
  refusal of a web tool. No client panics.
- The model clients, the Discord, Slack and relay clients, `web_search`
  and `web_fetch` use it. The `lg-acp` zerg client already returns its
  build error, and it runs in an editor, not a task image, so it keeps
  the roots of the system.

## Consequences

- A task image without `ca-certificates` reaches an HTTPS model, such as
  the meter of the leaderboard.
- The bundled roots are as old as the `webpki-roots` of the build. A
  machine with a bundle never uses them. A machine without one trusts the
  Mozilla set of that release. Ballast keeps `webpki-roots` current with
  the other dependencies.
- A private CA (a corporate proxy) still needs the bundle of the system.
  The warning says so.
