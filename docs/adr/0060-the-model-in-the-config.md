# ADR 0060: The model in the config

## Status

Accepted, 2026-12-05. Milestone M5.15. Mark asked for a model for each
agent on 2026-12-05.
Amended 2026-12-15: the section `[fleet]` is `[durability]`
([ADR durability](durability.md)). The text below keeps the old name.

## Context

`lg serve` takes its model from flags and variables: `--model`
(`LG_MODEL`), `--model-name` (`LG_MODEL_NAME`), `--reasoning`, and the
names of the council and reviewer models. zerg sets the environment of
every Sprite from one list, `ZERG_SPRITE_ENV`. So every agent of a fleet
runs the same model.

zerg already sends the config of each agent in `LG_CONFIG_TOML`
(ADR 0056). The config is the place that differs per agent.

## Decision

- **`[model]` in `lg.toml`.** It has the keys `provider` (`offline`,
  `claude`, `openai` or `openrouter`), `name`, `reasoning` (`none` to
  `high`), `council_name` and `reviewer_name`. Every key is optional.
- **A key that is set wins over its flag and its variable.** A key that
  is not set leaves the flag. So a host with no `[model]` runs as before.
- **The keys stay in the environment.** `[model]` names models, never a
  secret. An agent can use a provider only when its key reaches the
  process.
- **Each owner reads its own `[model]`.** A tenant of `[fleet]` has its
  own config, so it can run its own model.
- **A change waits for a restart**, as `[hooks]` does. The model clients
  are built at start. A zerg send restarts the service, so a send applies
  it.

```toml
[model]
provider = "openrouter"
name = "vendor/model"
council_name = "vendor/small-model"
```

## Consequences

- The zerg config of an agent picks its model. A template can name a
  model, such as a small one for a scout.
- An empty name is refused at load, so a typo fails at start, not at the
  first call.
- An `lg` from before this change refuses `[model]` as an unknown key.
  Upgrade `lg` before a config uses it.
