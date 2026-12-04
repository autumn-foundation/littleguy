# ADR 0056: the config in the environment

## Status

Accepted, 2026-12-04. It builds M5.12.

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
`lg serve` and `lg keys import` use it in place of a file.

- The text must parse, or the start fails and names the variable. A bad
  config never runs.
- `lg` writes the text to `<data home>/littleguy/lg.env.toml`, then reads
  that file as if `--config` named it. A rename replaces the file whole.
  So a reload, the camel route check and the tenant paths of `[fleet]`
  work as with a file. A relative tenant path is relative to the data
  folder.
- `--config` (or `LG_CONFIG`) beside `LG_CONFIG_TOML` fails the start.
  Two sources of one config are a mistake, not a precedence rule.
- An empty variable counts as unset.

A new config takes a restart with a new environment. That is what zerg
does: it writes the service again and restarts it.

## Consequences

- The config holds no secret: each secret is a variable named by an `_env`
  key, as before. So the text may sit in the environment of the service
  and in the database of zerg.
- An edit of `lg.env.toml` on the host lasts until the next start, which
  writes the text again.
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
