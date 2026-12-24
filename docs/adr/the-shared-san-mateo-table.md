# ADR: The shared San Mateo table

## Status

Accepted, 2026-12-23. Issue 537. It amends
[ADR 0004](0004-oauth-with-san-mateo.md) and
[ADR 0062](0062-a-remote-san-mateo.md). Roadmap entry
[the-shared-san-mateo-table](../roadmap/the-shared-san-mateo-table.md).

## Context

lg parsed and checked `[san_mateo]` with its own types, and created and
updated the integrations with its own code. San Mateo 0.3 ships the same
table as `san_mateo::settings::Settings` (san-mateo ADR 0017). Two parsers
of one table drift apart. The remote key already differed: lg said
`bearer_env`, and San Mateo says `token_env`.

## Decision

- **`Settings` parses and checks the table.** lg deserializes the section
  into it and calls `Settings::validate`. An error names the key, such as
  `san_mateo.integration.key`.
- **lg keeps the checks that only lg makes**, as a second step: a loopback
  `bind` (ADR 0015), a GitHub App link, and a remote URL with no quote,
  space or backslash. lg writes that URL into the catalog of the remote.
- **`SanMateo::apply_integrations` applies the integrations.** It reads
  every client secret first, so an unset variable changes nothing.
- **`app_link` stays a key of lg.** San Mateo has none yet
  (san-mateo issue 130). lg takes it out before the parse, and puts it in
  the custom config of the integration after the apply.
- **`bearer_env` and `token_env` both work in `remote`.** A config with
  both fails. Each one has its own route
  ([calls through a grant](calls-through-a-grant.md)).
- **`[[san_mateo.trusted_issuer]]` fails with a clear error.** It lets the
  clients of an identity provider sign in to San Mateo. lg offers that
  sign-in to no one: its San Mateo listens on loopback for the connect
  pages.
- **`environment` fails too.** lg keeps every connection in the
  environment `lg`. Another name would hide the stored connections.
- **Scopes beside `remote` leave a note.** San Mateo refuses them. lg
  accepted them and did not use them, so a config that has them must not
  stop an agent at an upgrade. lg drops them and tells the owner.
- **A catalog can be TOML** (san-mateo ADR 0043). The published San Mateo
  0.3.0 reads YAML only. JSON is YAML, so lg gives it the TOML as JSON.
  `Catalog::from_file` replaces that step at the next San Mateo release.

### The JSON schema

`Settings` derives no `JsonSchema` (san-mateo issue 130). So lg keeps
schema types that mirror it, with the names that zerg reads: `RawSanMateo`,
`RawRemote` and `RawIntegration`. A test compares their keys with the keys
that `Settings` reads. A San Mateo release with a new key fails that test,
so no key arrives unseen.

zerg reads `RawRemote.token_env` in the schema as "this lg calls through a
grant" (zerg PR 375), and then sends a grant token with the URL of the
grant route. Issue 536 made lg call through a grant, and added the key to
the schema ([ADR](calls-through-a-grant.md)).

## Options

| Option | Result |
|---|---|
| Keep the parser of lg and copy each new key | Rejected. The two already drifted. |
| Put the parse behind the `oauth` feature | Rejected. A config section of a missing feature must fail with the name of the feature (ADR 0026), and `[api]`, `[patches]` and `[projects]` check their integration against this section. |
| Wait for san-mateo issue 130 | Rejected. Only `app_link` and the schema need it, and both have a small stand-in. |

## Consequences

- `littleguy-core` depends on the portable core of `san-mateo`, with no
  HTTP client, also in a build with no `oauth` feature.
- An integration with no `client_id` in the config now clears the stored
  one. Before, the old id stayed.
- A blank `provider`, and a query or a fragment in the remote URL, fail the
  config.
- An error about an integration names the key of the table, not the value.
