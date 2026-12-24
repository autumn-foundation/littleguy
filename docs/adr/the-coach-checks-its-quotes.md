# ADR: The coach checks its quotes

## Status

Accepted, 2026-12-24. Mark approved the design of the prompt coach. zerg
asks the questions (zerg ADR `a-prompt-coach`). This is the second step:
the two places where a model helps.

## Context

The coach asks from a fixed list what a charter or a skill leaves out. With
no model, it finds an answer only in a line with the right label. So a
charter that says everything in its own words still gets three questions.
And an answer goes in as one more line, which may repeat or contradict a
vague one above it.

A model could decide what is clear and write the text again. Both go
wrong. In one study, models found unclear tasks with 50% to 89% accuracy
(arXiv 2502.13069). A rewriter adds words, and longer context files cost
over 20% more and tend not to help (arXiv 2602.11988).

## Decision

Two owner requests, each one call to the model of the refine loop. Neither
changes this agent.

- **`coach_quotes`: the model quotes, code checks.** It gets the text and
  at most eight questions. For each question it copies the words that
  answer it, or gives null. The kernel keeps a quote only when the text
  holds it, at 3 words or more and 240 characters or fewer. That is the
  copy check of the research sweep (ADR `a-finding-quotes-its-source`). An
  item with no valid quote stays a question. The model never says that a
  text is good, clear or complete.
- **`coach_tidy`: one edit, inside limits.** The model names one passage
  and writes it again with the answer in it. The kernel refuses an edit
  when:
  - the text does not hold the passage exactly once,
  - the passage starts or ends inside a word,
  - it has more words than the passage and the answer together,
  - it brings a number, a link, a path, a flag or a code name that neither the text
    nor the answer holds,
  - it brings a strict word, such as "never" or "must", that neither the
    passage nor the answer holds,
  - it drops a number, a link, a path, a flag or a code name of the answer.

  A refused edit gets one more try with the reason. After that the answer
  is no edit, with the reason. zerg shows the edit as a diff, and the owner
  takes it or leaves it.
- **Beside the loop.** The requests need no state of the assistant, so they
  answer from the view of the daemon, as a vet dry run does. A chat does
  not wait for them. Both attempts share 60 seconds.
- **On the agent of the owner.** The call runs on the model and the key of
  this agent. A new agent has no Sprite yet, and the AGENTS.md belongs to
  no agent. Both keep the coach with no model.

## Options

- **Ask the model whether an item is covered.** A yes shows nothing that
  the owner can check. A quote does.
- **Let the model return the whole text.** Then each byte needs a check,
  and a long skill costs a long answer. One passage bounds both.
- **A Verus proof of the limits.** The rules are about words and marks of a
  text, which the proofs here do not model. Property tests check them on
  random texts and edits.

## Consequences

- A quote that the text holds may still not answer the question. The panel
  shows it, so the owner sees that.
- The limits catch new facts and new rules. They do not catch a change of
  meaning in plain words, so the owner reads the diff.
- A tool with a plain name, such as `recall`, looks like any other word.
  The name check misses it.
- The feature `coach` needs `refine` and `prompt-optimizer`, whose model it
  uses. An agent with no `[refine]` section answers that the coach is off.
