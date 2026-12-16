# ADR 0059: the config schema

## Status

Accepted, 2026-12-05.

## Context

zerg edits the `lg.toml` of each agent of a fleet (ADR 0056, zerg ADR
0007). Its config page was a text box of TOML. The owner had to know each
section and key, and a typo failed the start of the agent. The page also
could not show a default, so an empty config looked like an agent with no
memory and no tools.

The sections and keys of `lg.toml` are known: the parse reads them into
typed structs with `deny_unknown_fields`. A hand-written copy of that list
in zerg would drift with each new key.

## Decision

**littleguy publishes a JSON Schema of `lg.toml`.** `config_schema()` in
`littleguy-core` derives it with `schemars` from the structs that the
parse reads. So each section, key, type, required key and allowed value
comes from the parse itself. Each description is the doc comment of its
key.

**Each default comes from the parse.** The parse fills a default in code,
so a derive cannot see it. `config::schema` names each default with the
constant or the `Default` impl that the parse reads. A test parses a
config with every default written out and one with none, and the two
configs must be equal. A key whose default depends on another key has no
default in the schema.

**The schema is a committed file.** `docs/config/lg-config.schema.json`
holds it. A test fails when the file differs from `config_schema()`.
`cargo xtask config-schema --write` renders it again. Another test fails
on a key with no description.

**The release ships the schema beside the binary.** `cargo xtask dist`
copies it to `dist/lg-config.schema.json`, so the `edge` release and each
version release carry the schema of their own `lg`. zerg reads the schema
of the release that it installs. A form in zerg then never offers a key
that the running `lg` refuses.

## Consequences

- A new key needs a doc comment on its raw struct, or the description test
  fails. The comment of the raw struct and the checked struct say the same
  thing. Keep them together.
- A new default needs a line in `config::schema`, or the form shows the
  key with no default. The round trip test catches a wrong default, not a
  missing one.
- An optional key with `schemars(schema_with)` needs a serde default.
  `schema_with` hides an `Option` from schemars, so the derive makes the
  key required (issue 170). Two tests catch such a key. One fails on a
  required key with a default. The other fails on a required key that
  a test config leaves out. A third test fails when no test config holds
  a section with a required key.
- When the parse bounds a number key, its raw field sets the same bound
  with `schemars(range)`. Use the constant of the parse where one
  exists. A test writes each bound of the schema into a config. The
  parse must take the bound and refuse one step past it (issue 171). A
  rule across two keys, such as `soft_percent` under `at_percent`, is
  not in the schema. The test sets the other key, and a comment names
  the rule. A derive cannot bound the value of a map, such as
  `[permissions.caps]`. `config::schema` sets that bound.
- `littleguy-core` depends on `schemars`.
