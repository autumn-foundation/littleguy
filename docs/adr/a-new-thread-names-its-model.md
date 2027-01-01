# ADR: A new thread names its model at home

## Status

Accepted, 2026-12-30. It completes ADR `a-thread-picks-its-model` and changes
one rule of it: a part that the owner leaves out is filled once, at the open.

## Context

Mark asked: "for a coding session I should be able to pick the provider, model
name, and reasoning". ADR `a-thread-picks-its-model` gave the request
`subthread_open` a `model`. Only zerg sends it. `lg threads new` and the
button **New thread** of the chat page send none, so an owner without zerg
cannot pick. The lists do not say which model a thread runs on either.

A choice can name one part only, such as `high`. lg kept it as it was and
filled the rest from `[model]` each time the thread opened. So a change of
`[model]` and a restart moved the thread to another model. A thread that named
only `gpt-x` then asked Claude for it (issue 811).

## Decision

- **Both doors take the three parts.** `lg threads new` has `--provider`,
  `--model-name` and `--reasoning`. The form of **New thread** has the same
  three fields behind the fold "Pick a model". One click still opens a thread
  on the model of the main chat.
- **The daemon stays the judge.** The form offers each provider and each
  effort, and keeps no table of what works. A choice that cannot run opens no
  thread. The page shows the reason of the daemon, with the form as the owner
  filled it.
- **The names come from the threads.** The name field suggests the model names
  that the threads of the owner run on. lg asks no provider for a list.
- **The open fills the choice.** The thread keeps the provider, the name and
  the effort that it starts with, also the default model of Claude. The kernel
  `from_main` says when the main chat fills a part: only on the same provider,
  and only for a choice with no name. Verus proves that a filled choice with a
  name takes no part from a later main chat.
- **The lists say it.** `lg threads` shows the model in brackets, and the page
  of a thread shows it beside the name.

The feature is `thread-picker`, on by default. It needs `subthreads`. A build
without it has no flags and no fold. The fill and the lists stay, because
zerg can name a model too.

## Options

| Option | For | Against |
|---|---|---|
| **Fill at the open** | The thread never moves. The entry says what it runs on | The entry holds more than the request |
| Ask for all three parts | Nothing to fill | The owner must know the name of the model in use to change its effort |
| Fill at each open of the daemon | No change | Issue 811 |
| Named presets in `lg.toml` | One word for a choice | A config section, before anyone uses the form twice |

## Consequences

- A thread that opened before this change with a part left out still follows
  `[model]` for that part. lg does not know what it started on.
- A thread with no choice follows the main chat, as before.
- The relay is not a part of the choice. A thread on the provider of the main
  chat uses the route of the main chat, also after a change.
- The main chat cannot pick the model of a thread that it opens. A model can
  cost more, so that needs a decision of the owner first.
