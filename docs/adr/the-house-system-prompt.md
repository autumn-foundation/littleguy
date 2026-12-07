# ADR: The house system prompt

## Status

Accepted, 2026-12-07. A system-prompt researcher agent on zerg wrote
the text. Mark asked for it as the standard system prompt of littleguy.

## Context

The default `system` was one sentence: "You are littleguy, a small and
helpful personal assistant." It named the assistant and nothing else.
Each owner who wanted working habits wrote them again in `lg.toml`.

The harness already sends the other parts of a model call on its own:
the clock (ADR 0065), the owner profile and the AGENTS.md of the owner
(ADR 0066, ADR `the-agents-md-of-the-owner`), the memory blocks, the
tools and the tick rule. None of them lives in `system`, so the default
text can change without a change to those features.

## Decision

- `DEFAULT_SYSTEM` in `littleguy-core::config` is the house prompt: a
  line that names the assistant, then seven working habits. They cover
  answer depth, answer first, checking before guessing, plain
  uncertainty, clean notes, untrusted outside text and small reversible
  proposals.
- The text holds only voice and habits. It names no tool, section or
  feature, so a build without a feature (ADR 0026) still reads true.
- `lg.toml.example`, the README and the published config schema carry
  the same text. The example test compares the example with the
  default, so they cannot drift.
- An `lg.toml` that sets `system` keeps its own text. The refine loop
  can still replace the prompt.

## Consequences

- An agent with no `system` gets the new text at its next start or
  reload.
- zerg renders the schema default in its config form. A schema regen
  in zerg (`cargo xtask lg-schema --write`) shows the new text there
  after the `edge` release.
- A child that zerg raises sets its own `system`, so it does not get
  this text.
