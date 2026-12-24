# ADR: A tick runs on a cheaper model

## Status

Proposed, 2026-12-17, by the Nova persona run. It answers issue #43,
"Heartbeat: run ticks on a cheaper model", which Mark filed on
2026-11-15. It waits for Mark.

## Context

Each heartbeat tick that passes the precheck runs on the model of the
assistant, often the most expensive model in the config. A tick mostly
reads goals, fetches a page and writes a note. A reflection and a memory
pass are the same kind of work. No person waits for any of them.

The engine already runs a tick on a named harness model:
`AgentHeartbeat::model(name)`. littleguy uses this for the batch model of
ADR `unhurried-turns-go-by-batch`: with `[model] batch = "unattended"`,
the harness holds a second model named `batch`, and each unattended arm
names it. The brief and a booked wake keep the live model, because a
person set their time. The council, the reviewer, the research judge and
the skill vet already take a side model of the same provider from
`[model]` or their own section.

What was missing is a cheaper model for the unattended calls, apart from
the batch price.

## Decision

1. **One key, beside the other side models.** `[model] tick_name`, or
   `--tick-model-name` and `LG_TICK_MODEL_NAME`, names the model. It runs
   on the provider of the main model, with its key from the environment
   or the key ring, as the council model does. An empty name fails the
   load.
2. **The same scope as batches.** The tick model takes each call that
   batches would take: each heartbeat tick, each reflection and each
   memory pass. A chat, the brief and a booked wake keep the main model.
   The issue sketched `[heartbeat] model`. The key sits in `[model]`
   instead, because a reflection and a memory pass run with no
   `[heartbeat]` section too, and every other model name is there.
3. **Batches win, and name the tick model.** With both keys, the harness
   holds one unattended model: the batch model, whose batches and live
   fallback name the tick model. So an owner gets both savings. The kernel
   `littleguy_core::tick_model::pick` makes the choice, and
   `formal/verus/src/tick_model.rs` proves that exactly one model takes
   each unattended call, and that the tick model never takes one while
   batches are on.
4. **A smaller window warns.** The daemon bounds each request by the
   window of the main model. A tick model with a smaller window may refuse
   a long tick. So `lg serve` warns at start when the model list or the
   table knows the tick window and it is smaller (`tick_model::fits`). It
   does not fail: a short tick fits most windows, and compaction keeps
   requests short.
5. **A cargo feature.** `tick-model` is on by default (ADR 0026). A build
   without it carries no tick model, and a config with `[model]
   tick_name` fails `lg serve` at start.
6. **The tick model has its own effort** (issue #535). `[model]
   reasoning` fits the main model, so the tick model never takes it.
   `[model] tick_reasoning`, or `--tick-reasoning` and
   `LG_TICK_REASONING`, sets the effort of the tick model, also in its
   batches. With no value, the model thinks as it does by default. A
   value with no tick model, or on a provider that takes no effort, fails
   `lg serve` at start.

## Consequences

- The ledger already records the model of each call, so `lg spend` and
  `model_usage` show the split between the main and the tick model.
- `[model]` applies at a restart, so a new `tick_name` waits for one.
- A tick model that is weaker at tools may call fewer tools well. The
  owner picks the model, and the main model stays one key away.
- Nothing in an unattended run widens. A tick reads the same profile and
  the same tool rules on either model.
