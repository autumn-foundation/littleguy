# ADR: A provider call says why

## Status

Proposed, 2026-12-24, for issue 538. It builds on
[calls-through-a-grant](calls-through-a-grant.md).

## Context

The call log of a grant says which call went out, not why. San Mateo 0.3
takes a `CallPurpose` on each call: a goal of at most 500 characters and an
intent of at most 255. It writes both to the log. It refuses a longer text,
or a text with a control character, and such a refusal is not in the log
(san-mateo#52). A grant can require both.

lg must decide what each text holds, and where it comes from. The log is
an audit. So a text from outside must not write the goal of a run.

## Decision

**The goal comes from the run, never from the model.** The daemon knows what
started each run, and the outermost tool policy gives the run its goal at
its first call:

| What started the run | Goal |
|---|---|
| A message of the owner | The words of the message |
| A message of a colleague | `a message from the colleague <id>` |
| A message of a camel route | `a message from <sender>`. When a batch holds messages of more routes, it names each sender |
| A timer | Its name: `heartbeat`, `brief` or `reflection` |
| A booked wake | `follow-up on wake <number>` |
| Not known, such as after a crash | `a task that lg did not see start` |

A child run takes the goal of the run that started it, not its own prompt,
because the model wrote that prompt.

- **A follow-up names its number, not its text.** A wake has no title. Its
  `about` is a text of the model, or a wake note of zerg, and the store
  holds both in one column. So a tool result or a wake note can be in it.
  `list_plans` and the wake list of the owner show the text of a number.
- **A heartbeat names its timer.** lg does not know the board post that a
  heartbeat works on. Only the model does, from a tool result.
- The words of a colleague and of a camel route come from outside. So the
  goal names the sender only.
- An unattended run never takes the ask of a person, also when it takes the
  run that the daemon named for the message. The kernel is
  `littleguy-core::call_purpose`, proved in
  `formal/verus/src/call_purpose.rs`.

**The intent comes from the call.** `api_get` and `api_send` take an optional
`intent`, which the model writes. Each Google tool has a fixed intent, such
as `read mail`. Each other tool, and an API call with no intent, says
`call <tool>`. So lg always sends both texts, and a grant that requires a
purpose refuses no call of a tool.

**One place sends the purpose.** A wrapper puts the goal and the intent
around each tool call, and the one function that sends to a grant reads
them. So the project tools and the patches say a purpose too, and both modes
work in one way. The wrapper is inside the tool catalog, so a call through a
meta tool says the purpose of the real tool.

**lg cuts, and never fails.** Each text becomes one line. Spaces and control
characters become one space. A long text ends after a whole word with `…`.

**The goal outlives a restart.** The record of a waiting call keeps the goal
of its run. After a restart, the approved call still says it. The memory
store has schema version 40 for the new column.

**`[san_mateo] require_purpose` is off by default.** It sets the switch of
the grant that lg mints. A change mints a new grant at the next start. With
`remote`, the remote mints the grant, so lg refuses the key there.

## Consequences

- The call log holds the first words of the messages of the owner. In the
  remote mode, the remote keeps that log. The purpose never goes to the
  provider.
- The intent of the model can hold words of a tool result. It is what the
  model claims, not a fact.
- A camel step takes no grant yet (san-mateo#129), so it says no purpose. A
  remote that requires one refuses the camel steps.
- An older lg does not open a memory store of version 40.
- zerg finds the new key in the config schema:
  `RawSanMateo.require_purpose`.
