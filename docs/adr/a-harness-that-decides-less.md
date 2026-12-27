# ADR: A harness that decides less

## Status

Accepted, 2026-12-27. Mark asked for a test of a Freehand-style harness on
his own agents. It follows ADR `the-harness-fits-the-model`.

## Context

Freehand (arXiv 2612.02442, <https://github.com/microsoft/FreeHand>) gives
the model a prompt of about 200 words, one `bash` tool with a time limit
that the model sets, and its own history as a file that it can edit. After
each turn it adds one line with the context size, the tokens, the cost and
the time.

What the paper measured, over five benchmarks:

- With GPT-6-astra, Claude Opus 5.5 and Gemini 4 Carbon, Freehand beats
  the harness of the vendor in each of 11 settings: 5.1 points more on
  average, at 45% less cost.
- One setting alone is weaker. On Terminal-Bench 4 with GPT-6-astra the
  gain is 2.5 points over 63 tasks and 5 rounds. The clear result there is
  the cost: 3.34 USD a task against 6.13 USD.
- With weaker models it loses. DeepSeek V4.1 Flash gets 23.8% with
  Freehand and 28.9% with the harness of its vendor. GPT-6 Sol and Claude
  Sonnet 5.5 lose 5.7 and 6.7 points.
- The editable history is not what wins the points. Freehand without it
  scores the same, and costs 5% more on Terminal-Bench 4 and 18% more on
  Agents' Last Exam. The prompt and the tools of Codex, put back into
  Freehand, cost 52% and 67% more.

So the parts have an order. A short prompt and one tool come first. They
need no new code: the config of `lg` can already turn the rest off. An
editable history is new code in the engine, where the history is a durable
log, and it saves the least.

An `lg` agent with the defaults sends 14 tools and a system prompt of
about 2,000 characters. The bare config sends one tool.

## Decision

- **Three arms on the same tasks.** The files are in
  [`docs/harness-ablations/freehand/`](../harness-ablations/freehand/README.md):
  - `everyday`: `lg` as it comes, with code on the task container.
  - `bare`: one tool, a short prompt that prescribes no workflow, and a
    time limit per call. It has no memory, plan, workspace files or tool
    catalog.
  - `freehand`: Freehand itself, through its own Harbor agent.
- **What each pair says.** `everyday` against `bare` says whether the parts
  of `lg` pay for themselves on a coding task. `bare` against `freehand`
  says whether the editable history and the meter are worth a build.
  littleguy builds neither before that table says so.
- **Each model of the owner has its own run.** The paper predicts opposite
  answers for GPT-6.3-astra and DeepSeek V4.1 Flash, and one table never
  speaks for another model.
- **`cargo xtask harness-ablation` grows to hold it.**
  - `--variant NAME=FILE` is an arm with a whole config.
  - `--rival NAME=FILE` is an arm with another harness. The file holds its
    own arguments of `harbor run`.
  - `--lg` names the Linux `lg`, and the command brings its own Harbor
    agent. Harbor loads an agent as a Python class only, so xtask holds the
    text of the class and writes it into the jobs folder.
  - `--samples` repeats each task. The exact sign-flip test on the passes
    is the exact McNemar test when each task runs once.
  - `--price-cached` prices the tokens of each arm on one list. An exact
    signed-rank test compares the costs, because one long task can decide
    a mean.
  - `--task` picks the tasks by name.
- **`lg run` offers no editor tools.** No editor can connect to it, so
  `editor_read` and `editor_edit` failed at each call, and each request
  paid for them.

## Consequences

- The test measures cost well and success badly. On 16 tasks, only a gap
  of about 6 tasks to 0 is clear. A small loss in success stays unseen,
  so a win for `bare` is a reason to try it on one agent, not a new
  default.
- The tasks are coding tasks in a container. They say nothing about a
  chat, a heartbeat or a memory.
- `everyday` has none of the MCP tools, the memory or the owner profile of
  a fleet agent. A real agent of the fleet sends more in each request, so
  the test understates what those parts cost.
- A call in `lg` ends after 9 minutes, by the cap of the engine. Freehand
  can wait for a day. A task that needs one long command favours Freehand,
  unless the model detaches it with `setsid`.
- Neither price counts the surcharge of a cache write.
- The model key is in the task container, where the code of the model can
  read it. Use a key with a credit limit.
