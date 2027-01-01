# ADR: A gate picks the context

## Status

Accepted, 2026-12-11. ADR `a-tick-asks-the-gate-too` adds the ticks. Mark asked for it after his skills littleguy found
arXiv 2612.10543 (gwSkills). Mark: "it's all context injection ...
putting a smart if (system 1 model) in front of that would be good,
versus any deterministic conditional logic." The skills littleguy filed
idea #9 with the same ask: no resident descriptions, a selector before the
session, coarse to fine, a load event, and a fresh measure when the
routing changes. It follows ADR `skills-behind-a-catalog` and ADR
`tools-behind-a-catalog`.

## Context

The paper measures four research tasks and SkillsBench with Claude Haiku
4.5 and other models. Its findings:

- Curated skills bring small models close to frontier models.
- The gain goes away when the library grows. With two skills, Haiku loaded
  one in 30 of 30 sessions. With eight more skills, it loaded none. With
  the full SkillsBench library of 307 skills, it loaded a needed skill in
  2 of 24 sessions.
- A generic nudge helps little (7 of 24).
- A router fixes it. Before the session, a decision model answers one yes
  or no question per skill, from the task and the name and description of
  the skill. It keeps up to four skills with a probability of 0.5 or more.
  One line in the instructions names them. With the Jev model of
  TypeSafe, Haiku loaded a needed skill in 23 of 24 sessions. An open
  contrastive model did less well (14 of 24). So the router model
  matters.

littleguy has the failure today. ADR `skills-behind-a-catalog` keeps only
the core skills in the listing, and the model must call `discover_skills`
first. The tools catalog does the same for tools. The shared library of
zerg pushes each owner skill into each agent, so each library grows. And
littleguy cannot tell a skill that a run used from one that was only
there.

Each place where littleguy puts context in a request is a fixed rule
today:

| Place | Rule today | Gate |
| --- | --- | --- |
| Skill listing (`skill_catalog`) | The core skills of `[skills] catalog_keep`, always | This ADR |
| Tools catalog (`catalog`) | The core tools of `[tools] catalog_keep`, always | This ADR |
| Memory snapshot (`memory`, `prefix`) | The whole `memory` and `user` blocks, each op | Later: name `recall` hits |
| Notes, plans, projects | Only on a tool call | Later: name the notes or project that fit |
| Owner profile, AGENTS.md (`owner_profile`) | Always, first in the request | No |
| Clock line (`clock`) | Always, at the head of the message | No |
| Tick prompt and tick rule (`wake`, `ticks`) | Time and attendance | The work that a tick reads: ADR `a-tick-asks-the-gate-too` |

The profile, AGENTS.md and the clock stay fixed. They are small, and the
profile is the head of the prompt cache. A gate there would change the
prefix at each op and cost more than it saves.

## Decision

- **A gate is a smart if.** `littleguy_core::gate::Gate` takes the message
  and a list of questions, and answers one probability for each, in
  thousandths. A question names a piece of context: its kind, its name and
  what it is for. A gate never writes context. It only picks from the
  list, so an untrusted message can pick a piece but cannot add one.
- **Two gates.** `jev` asks the Jev model of TypeSafe: one Noul question
  per piece, all in one request. `url` is the full endpoint:
  `https://api.typesafe.ai/v1/systemone` by default. `OpenRouter` serves
  the same request and answer at `https://openrouter.ai/api/alpha/decisions`
  with the model `~typesafe/jev-latest`, so an owner with an `OpenRouter` key
  needs no second account. The key is a house key, `TYPESAFE_API_KEY` by
  default (`OPENROUTER_API_KEY` through `OpenRouter`), never a config value. `words`
  counts shared words, with no network. It is the stand-in for tests and
  for an owner with no key. It is the fixed rule that a model gate
  replaces, so the ADR does not recommend it.
- **Coarse to fine.** Each request also asks coarse questions. One per
  kind: does this message need a skill (a tool) at all? And one per skill
  category: a skill may say `category: <word>` in its frontmatter.
  A revision keeps the category of the skill with the same name. A piece
  passes only when its kind passes and its category, if it has one,
  passes. Past `at_least`, a kind that fails names nothing. All questions
  go in the same request, so the coarse step adds no round trip.
- **The pick is a kernel.** `gate::pick` orders the pieces by probability
  and keeps each one that `gate::takes` passes: inside the first `max`, and
  over the threshold or inside the first `at_least`.
  `formal/verus/src/gate.rs` proves that a pick never passes `max`, that
  each piece past the floor reaches the threshold, and that each piece
  inside both bounds passes.
- **One line in the message.** The daemon puts the line under the clock
  line of the message: `[littleguy context] Skills that fit this message:
  ... Tools that fit this message: ...`. The line goes into the message,
  not into the system prompt, so the tools, Tier 0 and the conversation
  stay in the cache. The transcript keeps it, so a replay reads the same
  line. The pages and the answer lookup remove it with the clock line
  (`clock::unstamped`).
- **No resident descriptions.** The listing keeps only the core skills,
  as before. The gate reads every description outside the request. So a
  large library costs the model nothing until a piece fits.
- **A gate never blocks a message.** The daemon waits up to `timeout_ms`.
  A gate that fails or runs late names nothing, and the op goes on.
- **Message ops only.** The gate runs before each op of a message: a
  person, a channel or a colleague. A tick keeps its fixed prompt, and asks
  the gate about the work in its plans (ADR `a-tick-asks-the-gate-too`).
- **A load event.** After each message op, the daemon records one row per
  piece that the gate named or that the run loaded: `load_skill` with its
  name, or a call of a catalog tool. Each row says whether the gate named
  it and whether the run loaded it. The rows go into `gate_log` in
  `memory.db`, with or without `[gate]`. So the owner can see the load
  rate of each skill. `run_log` shows it in the `loads` view. An op that
  waits for a decision records its rows once the decision lets it end.
  A restart while it waits loses that op's rows.
- **Skills only with the refine overlay.** Skills reach a run only through
  the refine overlay, so without `[refine]` the gate asks about no skill.
  It still asks about the catalog tools.
- **A change of routing starts a new measure.** Each row carries a
  fingerprint of the routing: the gate, the model that answered (Jev
  answers with its real version under `jev-latest`), the threshold, `max`,
  `at_least`, and the names of the pieces offered. `loads` counts each
  fingerprint apart, and the daemon logs when it changes. A new skill, a
  new model version or a new threshold then shows as a new row of the
  view, to be measured again.
- **Config.** `[gate]` with `backend` (`jev` or `words`, default `jev`),
  `url`, `model`, `key_env`, `kinds` (`skills`, `tools`), `threshold`
  (0.5), `max` (4), `at_least` (0) and `timeout_ms` (2000). Without the
  section, no gate runs. A cargo feature, `gate`, is on by default (ADR
  0026). A build without it refuses `[gate]` at start.

## The open questions of idea #9

- **A separate call, or a step of the first plan?** A separate call,
  before the op, to a decision model, not to the assistant model. The
  paper shows that the assistant model is the part that fails to pick. A
  planning step would ask the same model the same question, and cost a
  model round. The Jev call costs about a millisecond of money and a few
  hundred milliseconds.
- **Hide the pieces that score low, or show a shortlist?** Hide them from
  the line. They stay reachable: `discover_skills` and `discover_tools`
  still find each piece. An owner who wants a shortlist sets `at_least`,
  which names the best pieces even when none passes. The paper saw that a
  router that names wrong skills makes Haiku open about one wrong skill
  per session.
- **Does AGENTS.md count against the ceiling?** No. AGENTS.md and the
  owner profile are not pieces to pick. They are small, fixed and first in
  the cache. The measured failure comes from many descriptions that
  compete for one choice, and AGENTS.md competes with none. A skill
  that `[skills] catalog_keep` keeps resident does count: keep that list
  short.
- **Read and executed.** The load event records a read (`load_skill`) and
  a call of a catalog tool. A skill has no call of its own, so whether a
  run followed a skill it read is not measured here.

## Consequences

- A message that fits a skill names it before the first model call. The
  model reads it with `load_skill`, with no `discover_skills` round.
- Each message op with a gate costs one Jev request. Jev bills input
  tokens at $0.042 per million: about 100 tokens per piece, so a library
  of 300 pieces costs about $0.0013 per message. It adds 70 to 500 ms.
- The message text and each description go to TypeSafe. An owner who
  does not want that keeps `[gate]` out, or uses `words`.
- The paper names the two best skills when none passes. A message to an
  assistant often needs no skill, so `at_least` is 0 by default. The paper
  saw Haiku open about one wrong skill per session when the router named
  wrong ones.
- The gate line names a catalog tool, but the tool still waits behind
  `execute_tool`. The tools block and the cache stay as they were.
- The memory and notes places in the table are the next consumers.
  Each one needs its own question and its own line, not a new gate.
