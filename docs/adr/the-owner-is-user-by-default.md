# ADR: The owner is $USER by default

## Status

Accepted. It fixes issue #123.

## Context

Three documents say that the owner is `$USER` when `lg.toml` names no
owner. These documents are `lg.toml.example`, the README and the
Dockerfile. But the code used `$USER` only when there was no config file.
A file without `owner` stopped `lg serve` with `missing field owner`.

## Decision

The code does what the documents say. A config that names no `owner`
uses `$USER`. A config that names an owner keeps that owner. lg then
ignores `$USER`.

- `Config::parse_with_owner` and `Config::load_with_owner` take the
  default owner. `Config::parse` and `Config::load` use no default owner.
- `Env::from_process` reads `$USER` one time. lg ignores a `$USER` that
  is empty or only spaces.
- Each path that reads the config uses the same default owner:
  - the start of `lg serve`;
  - the text of `LG_CONFIG_TOML`;
  - a reload, and the route check of a reload;
  - `lg run` and `lg acp --run`. These use `lg` when `$USER` is not set,
    as before.
- A reload uses the `$USER` of the start. So a reload never changes the
  owner. When the file names a different owner, the reload keeps the old
  owner. It reports that the change waits for a restart.
- A config with `[durability]` must name its owner. The owner names the
  tenant files, the replica and the slot. These must not change with
  `$USER`.
- The errors give the fix:
  - no owner and no `$USER`: ``there is no owner: add `owner = "<name>"`
    to the config, or start lg with USER set``;
  - a bad `$USER`: ``USER `<user>` is not a valid owner name``.
- `lg serve` logs the owner at its start.
- The JSON schema does not require `owner`.

## Consequences

- `Config::parse("")` gives `ConfigError::NoOwner`, not
  `ConfigError::Parse`.
- The schema type of `owner` is `string` or `null`. A form or an editor
  that reads the schema accepts a config with no owner.
- A config with no owner gets its identity, `assistant/<owner>`, from the
  environment. A start with a different `$USER` gives a different owner,
  and the memory of the old owner stays under the old name. The start log
  shows the owner, and `lg history` names the owner that it reads, so this
  change is easy to see (issue #424).
- The default owner crosses the API as a string, not as an `OwnerName`.
  lg checks it only when the config names no owner, so a bad `$USER`
  cannot stop a config that names its owner.

## Options

- **Change the documents.** Then the Dockerfile does not do what its
  comment says. The Dockerfile sets `USER=lg` so that a small `lg.toml`
  with no owner starts lg on an empty volume.
- **Change only the error.** Then `lg serve` still stops on the path that
  the documents give.
