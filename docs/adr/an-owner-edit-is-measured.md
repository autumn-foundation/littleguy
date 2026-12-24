# ADR: An owner edit is measured

## Status

Accepted, 2026-12-24. This is the third step of the prompt coach that Mark
approved (zerg ADR `a-prompt-coach`).

## Context

The coach helps the owner to write a system prompt. zerg marks the edit "not
measured", because nobody knows yet whether the new text helps. The prompt
optimizer already compares two texts on held-out cases (ADR
`a-prompt-edit-proves-itself`). But it tests only the edits that its own
model wrote, or the active version after a model change.

## Decision

**A third kind of run, `measure`.** The owner request `prompt_measure` takes
the whole new `system` text. `lg refine measure <file>` sends it too.

- **Two arms, one difference.** The base is the overlay that runs now. The
  edit is the same overlay with the new text as its system prompt. Skills,
  guardrails and bounds are equal in both.
- **Held-out cases only.** The run skips the train, diagnose, edit and
  screen steps. It calls no model but the trials. So it needs three held-out
  cases and no train case.
- **The same verdict.** The proved kernel `prompt_gate` gives `gain`,
  `trim`, `no_gain` or `unmeasured`, with the same trials and margin.
- **It stores no version and changes no config.** The owner holds the text.
  They save it in the config, or they do not.
- **It refuses a measure that says nothing.** That is an empty text, the
  text that runs already, and any text while an active version has a system
  prompt of its own. That version replaces the config text, so an edit of
  the config changes no answer.
- **The run keeps the text.** It is in the report from the first write, so
  a restart goes on with it. A `key` makes a retry safe, as for
  `prompt_optimize`.
- **The alert stays.** A check that found no gain asks the owner to look at
  the active edit. A measure tests a text that does not run, so it neither
  raises nor answers that alert.

## Options

- **Store the text as a version, then check it.** Then each try leaves a
  version. The active version also overrides the config from then on, so
  later edits of the config do nothing.
- **Run every case, train too.** It costs about three times the trials. The
  other verdicts read held-out cases only, so this one would not compare
  with them.
- **Measure after the save.** The old text is gone from the config by then,
  and the agent runs on an unmeasured prompt meanwhile.

## Consequences

- One run is open at a time, so a measure waits for an optimize run to end,
  and the other way round.
- A config change ends the run as `unmeasured`. So the owner saves after the
  run, not during it.
- The checks see what a `contains` or `absent` text can see. A change of tone
  ends as `no_gain`, which does not mean that the edit is bad.
- An owner who changes the text until it passes fits it to the held-out
  cases. New cases from wrong replies are the way out.
