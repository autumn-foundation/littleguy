# ADR 0056: the config in the environment

## Status

Accepted, 2026-12-04. It builds M5.12. Amended 2026-12-15: only `lg serve`
writes the file, beside its database (issue #163). Amended 2026-12-15: an
empty variable of a flag counts as unset (issue #164).

## Context

zerg runs each `lg serve` of the fleet as a service on a Sprite (zerg ADR
0005). The Sprites API sets the program, its arguments and its
environment. It writes no file, and its exec call is not documented. So
`lg.toml` had to be in the image of the Sprite, and each agent of one
image had the same config. The operator wants a config per agent: a
template to start from, and an edit later, of the system prompt above
all.

## Decision

**`LG_CONFIG_TOML` holds the whole config as text.** When it is set,
each `lg` command that reads a config uses it in place of a file.

- The text must parse, or the start fails and names the variable. A bad
  config never runs.
- `lg serve` writes the text to a file beside its database, then reads
  that file as if `--config` named it. A rename replaces the file whole.
  So a reload, the camel route check and the tenant paths of `[fleet]`
  work as with a file. A relative tenant path is relative to the data
  folder. See the amendment on issue #163 for the path and the time of
  the write.
- `--config` (or `LG_CONFIG`) beside `LG_CONFIG_TOML` fails the start.
  Two sources of one config are a mistake, not a precedence rule.
- An empty variable counts as unset.

A new config takes a restart with a new environment. That is what zerg
does: it writes the service again and restarts it.

## Consequences

- The config holds no secret: each secret is a variable named by an `_env`
  key, as before. So the text may sit in the environment of the service
  and in the database of zerg.
- An edit of `lg.env.toml` on the host lasts until the next start that
  holds the database. That start writes the text again.
- The environment of a process has a size limit of about 128 KiB per
  variable on Linux. A config, even with a long system prompt, fits.

## Amendment: a release binary and the model in the environment

The first Sprite that zerg made ran nothing: its image had no `lg`. So a
release workflow publishes `lg` for `x86_64-unknown-linux-gnu`, with its
SHA-256, built by `cargo xtask dist` on the oldest supported runner. Each
push to main replaces the `edge` prerelease. Each `v*` tag makes a fixed
release. zerg downloads, checks and runs it (zerg ADR 0008).

`--model` also reads `LG_MODEL`, so the service environment alone picks
the model, as it picks the config.

## Amendment: only the owner of the database writes the file (issue #163)

Each `lg` call with `LG_CONFIG_TOML` wrote `lg.env.toml` first. The
running daemon watches that file. So a failed start, `lg keys import`
and an agent on another database changed the config of the running
daemon. The daemon then ran the config of another process, not its own.

- Each call parses the text in memory. Only `lg serve` writes the file.
- `lg serve` writes the file after it opens the database. At that point
  it holds the lock of the database, so no other `lg serve` writes the
  file. A start that fails before that point writes nothing.
- The file is beside the database. Its name is the name of the database
  without `.db`, and then `.env.toml`: `lg.db` gets `lg.env.toml`. For
  the default database, the file keeps its old path,
  `<data home>/littleguy/lg.env.toml`. Each database has its own file.
- The file is private (mode 0600).
- The config folder does not move. For `LG_CONFIG_TOML`, it is still the
  data folder: `skills/`, `scripts/`, a relative `[projects] dir` and the
  relative paths of `[disk]` start there, at start and at each reload.
- Upgrade: with a custom `--db`, the old `<data home>/littleguy/lg.env.toml`
  stays, and nothing reads it. Remove it. Edit the file beside the
  database.

## Amendment: an empty variable of a flag counts as unset (issue #164)

clap read `LG_DB=` as the value "". So a path failed with "a value is
required", and a model name or a URL got the value "". This was not
true to the rule "an empty variable counts as unset".

- Before it reads the command line, `lg` removes the variable of each
  flag when the variable is set and empty. So `LG_DB=` is the same as no
  `LG_DB`. This is true for each flag that reads a variable, also for a
  new flag.
- Only "" is empty. A value of spaces stays a value.
- `LG_MODEL=` starts the default model, `offline`.
- A flag on the command line still wins over its variable.
