# ADR: The harness fits the model

## Status

Accepted, 2026-12-12. Mark shared arXiv 2609.20804, "An Empirical Study
of Harness Design for Coding Agents". It follows ADR
`the-window-of-the-model-bounds-the-op`, ADR `coding-in-a-project` and
ADR `one-task-from-the-command-line`.

## Context

The paper holds one coding harness fixed and varies one part at a time,
over three Nemotron-3 sizes (30B, 120B, 550B) and Mistral Medium 3.5,
on SWE-Bench Verified and Terminal-Bench 2.1. Its claim is that no part
is good for every model. Each part must be picked for the model, the
task type and the budget.

**Planning.** An `update_plan` tool keeps one plan for the run. The
harness shows the plan before each model turn and keeps it out of the
history. Measured at a 128k window:

- The 30B model gains 11.6 points on SWE-Bench and 4.5 on Terminal-Bench,
  at a higher cost. Without the plan, 68.6% of its runs end before an
  edit. The plan keeps the run alive long enough to edit.
- The 550B model and Mistral pay about 30% less on SWE-Bench, and lose
  2.0 and 0.4 points. The plan cuts repeated checks after the edit, so
  the run stops sooner.

**The action space.** Eight typed tools (read, write, edit, list, glob,
grep, fetch, bash) against bash alone:

- The 30B model collapses with bash alone: 10.2% against 25.2%. It emits
  calls to tools that are not there.
- The 550B model gains 3.6 points on SWE-Bench with bash alone, at 53%
  less cost. It writes larger edits in fewer calls.
- Mistral loses 23.2 points on SWE-Bench with bash alone, and gains 6.7
  on Terminal-Bench. The best interface depends on the task type too.

The caveats: one run per task, so many Terminal-Bench cells are not
significant. Planning and tools were tested only at one window and one
context tier. The tool interface also bundles a read-before-write check
and a lint after each edit. No Claude or GPT model took part. So the
crossover points do not transfer. The method does.

littleguy today:

- An op has no plan of its own. Goals and ideas (ADR 0020) live across
  days. `save_progress` notes exist only at a context reset.
- A project op has `project_read`, `project_edit` and the other project
  tools, and `run_code` in the checkout on a project Sprite (ADR
  `a-project-runs-on-its-own-sprite`). No setting hides the typed tools.
- `lg run` runs one Harbor task and writes an ATIF trajectory with the
  cost of each call (ADR `one-task-from-the-command-line`, ADR
  `a-trajectory-for-each-op`). So littleguy can run the paper's matched
  comparison on the models that the owner pays for.

## Decision

- **An op keeps a plan.** A cargo feature, `op-plan`, on by default (ADR
  0026), adds one tool, `update_plan`. It takes the whole plan: a list
  of steps, each `todo`, `doing` or `done`, at most 4 KiB. The plan
  belongs to the op and ends with it.
  - A model wrapper shows the plan as the last block of each request,
    after the cached prefix, as the clock line and the gate line do. It
    never enters the engine history, so the cache and the mask of ADR
    `old-tool-results-are-masked` stay as they are.
  - The first request of an op that calls a tool asks for a plan in one
    line. Later requests show the plan.
  - The engine records each `update_plan` call, so replay rebuilds the
    plan.
  - A context reset keeps the plan. It sits beside the `save_progress`
    notes, which say what was found and what failed.
  - `[plan] enabled = false` turns it off. `[plan] ops = "project"` keeps
    it for ops that touch a project and for ticks only.
- **The typed tools are a choice.** `[projects] tools` takes `typed` (the
  default) or `shell`. `shell` hides `project_read` and `project_edit`
  and leaves `run_code` with the checkout as its work folder. Git, the
  branch and the PR tools stay, because they go through the proxy of
  zerg. `shell` needs `run_code` in each checkout. `run_code` reaches a
  checkout only on a project Sprite, so the config takes `shell` only
  when each project has `sprite = true`. Engine 0.12 binds folders
  read-write (autumn-harvest #2952), but lg binds no local checkout into
  `run_code`. Mark chose this on 2026-12-17.
- **The defaults come from a measurement.** A new xtask command,
  `cargo xtask harness-ablation`, runs a matched comparison:
  - It takes a task set of Harbor, one model and two configs that differ
    in one key, such as `[plan] enabled` or `[projects] tools`.
  - It runs `lg run` on each task under each config, with the same
    message ids.
  - It reads the trajectories and writes one table: the success of each
    config, the cost and the turns of each task, an exact McNemar test
    on the paired outcomes, and Benjamini-Hochberg over the keys of one
    run. The table goes to `docs/harness-ablations/<model>-<key>.md`.
  - The owner runs it and pays for it. CI never runs it. A command with
    no model key in the environment refuses to start.
  - A light set of 20 tasks comes first, as the leaderboard entry asks.
- **The plan and the typed tools stay on until a table says otherwise.**
  The paper finds the plan helps a weak model and saves cost on a strong
  one, with a small loss. The typed tools help a weak model a lot, and
  bash alone loses 23 points for Mistral on SWE-Bench. Both defaults
  lose little where they are wrong. A table on the owner's model can
  change the default of that agent, never the house default alone.
- **zerg needs only a schema regen.** `[plan]` and `[projects] tools`
  reach the config form of zerg through the JSON Schema (ADR 0059).

- **An update rides along** (added 2026-12-27). The tool description and
  the block ask for `update_plan` in the same turn as the next tool call,
  and for no update after the last step. In one night of fleet telemetry,
  87 of 334 model calls of `autumn-coder` followed a turn that only
  updated the plan, and each one sent about 29,000 tokens again. The text
  asks, and nothing refuses an update alone. A refusal would cost one more
  call.

## Consequences

- Each op that uses tools pays for one more tool in the request, about
  150 tokens, and for the plan block at the tail. The tail is outside
  the cached prefix, so the cache holds.
- A weak model, such as a cheap model on a heartbeat, keeps working
  past the first look instead of stopping before an edit.
- A strong model stops after fewer repeated checks. The paper measured
  a small loss in success for that. The ablation shows whether the
  owner's model has it.
- `shell` gives a capable model fewer and larger calls. It also loses
  the edit checks of `project_edit`: the secret scan of each edit stays,
  because the push checks the staged bytes again.
- The ablation costs money: two configs times the task set times the
  price of the model. The command prints the estimate from the price
  list of the model before it starts, and asks for `--yes`.
- An ablation on one model says nothing about another. Each table names
  its model, its task set and the version of `lg`.

## Build notes

Built 2026-12-12, after the design merged.

- The feature is named `op-plan`, as the other features are.
- The plan block is its own user message. A tool message carries no
  text on the OpenAI wire, so the block cannot join it.
- The block never enters the history, but each request keeps the earlier
  blocks of the op, each before the answer that followed it. The wrapper
  builds each one again from the messages before it. So each request
  starts with the exact bytes of the one before: the cache holds, and a
  signed Claude turn replays after the bytes it was signed after. Each
  block stays in the window of the op.
- The engine does not count the blocks, because they are not in its
  history. So with the plan on, the engine gets a smaller cap. The
  difference has two parts: 5% of the model cap for the blocks, and the
  room for the largest save hint. The blocks of one request stop at that
  5%. So the hint fits after them (issue 326). A cap under about
  9.4 KB gets the share alone, so the engine keeps at least half of
  each cap. A plan that a block showed in full shows again in one
  short line, until it changes. A long op then spends a few dozen bytes
  a round, and a request with its blocks and its hint stays under the
  cap of the model.
- The wrapper keeps no state. It reads the newest valid `update_plan`
  call (also one sent through `execute_tool` of the catalog), or the plan
  section of the restored notes.
- `harness-ablation` runs the tasks with `harbor run`, because Harbor
  owns the task containers and the verifiers. The owner gives the prices
  with `--price-in` and `--price-out`. xtask has no HTTP client to read a
  price list.
