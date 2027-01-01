# ADR: A side thread picks its model

## Status

Accepted, 2026-12-30. Mark: "for a coding session I should be able to pick the
provider, model name, and reasoning".

## Context

A coding session of zerg is a side thread (ADR
`a-thread-with-its-own-sprite`). All sessions of an owner share one lg, and
`lg serve` builds one model at its start. So a hard task and a small one ran
on the same model, and a change of `[model]` changed each session and needed
a restart.

`[model] reasoning` also worked only with OpenAI and OpenRouter. Claude always
got `high` on the default model, and a ChatGPT plan its own default.

## Decision

**A thread names its model when it opens.** `subthread_open` takes an
optional `model` with `provider`, `name` and `reasoning`, in the words of
`[model]`. The store keeps it on the thread (schema 54), and it never
changes. A thread with none runs on the model of the main chat, as before.

**A part that is not named comes from the main chat only when it fits.** With
the same provider and no name, the thread keeps the name of the main chat.
Another provider or another name starts from its own defaults, because the
name and the effort of the main chat fit the model of the main chat. The open
fills these parts once (ADR `a-new-thread-names-its-model`).

**A choice that cannot run opens no thread.** lg builds the model at the
open, so a missing key, a missing name or a wrong effort is an answer and not
a failed turn. A thread whose choice cannot run later, such as after a key
went, fails with the reason. It never runs on the model of the main chat
instead.

**The request cap follows the window of the picked model.** lg reads that
window when the thread opens.

**A token of a relay never goes to a provider.** On a fleet, each key
variable holds a token of zerg, and `LG_BASE_URL` or `LG_CLAUDE_ENDPOINT`
sends the calls of one provider to the relay. A thread on another provider
goes through `LG_MODEL_RELAY`, a relay that serves each provider under its
name. Without that variable, and with a main chat on a relay, lg refuses the
thread. The kernel `route` decides, and Verus proves that a provider itself
gets the call only when the main chat uses no relay.

**The entry of a thread says what it runs on.** An older lg ignores the
field, and its entry has none. So zerg can tell, and asks for an upgrade.

**Each provider takes an effort.** Claude gets `output_config.effort`, and the
ChatGPT plan gets `reasoning.effort`. `xhigh` and `max` are new levels. Claude
refuses `none` and `minimal`, since its thinking has no off switch. lg does
not keep a table of the levels of each model: the provider refuses a level
that a model lacks, and the turn says so.

## Options

| Option | For | Against |
|---|---|---|
| **The model on the thread** | Each session picks. No restart | One more field in the store |
| `[model]` of the host, changed per session | No change in lg | A restart for each session, and it changes the others |
| One host for each model | No change in lg | One more awake Sprite for each model, and memory is the main cost |

## Consequences

- The reviewer, the vet and the judge of a thread stay on the models of the
  main chat.
- The model of a thread cannot change after its open. Another model would
  start with a cold cache. Open another session for it.
- A `[model] reasoning` on Claude or on a ChatGPT plan stopped the start
  before. It works now.

## Clarification (issue #814)

The `model` object of `subthread_open` accepts only `provider`, `name` and
`reasoning`. A typo must not silently select the main model. An empty object
still asks for the main model. A missing name or invalid effort points to the
field of the request. `lg threads show` prints the same status and model as
`lg threads`, even when the first turn failed and left no history.
