# ADR 0050: More than memory in AletheiaDB

## Status

Accepted, 2026-12-01. The owner picked the recommendation: A for the
knowledge tables, then C for research.
Amended 2026-12-15: the section `[fleet]` is `[durability]`
([ADR durability](durability.md)). The text below keeps the old name.

## Context

ADR 0047 moved two things into AletheiaDB: the memory blocks, as one `Fact`
node per version of an entry, and the episodes. Everything else that the
assistant writes stays in `memory.db`, in SQLite:

| What | Table | Written by | Read by |
|---|---|---|---|
| Notes (ADR 0029) | `notes` | `write_note`, `delete_note` | `read_note`, `list_notes` (word rank) |
| Goals and ideas (ADR 0020) | `goals`, `ideas`, `goal_notes`, `idea_notes` | the plan tools, the reflection | `list_plans`, the heartbeat precheck |
| Skill drafts (ADR 0024) | `skill_drafts` | `propose_skill` | `read_skill_draft`, the Skills tab |
| Scripts (ADR 0046) | `script_drafts`, `scripts` | `propose_script`, the owner | `list_scripts`, `read_script` |
| Patches (ADR 0042) | `patches` | `propose_patch` | the owner |
| Operations | `approvals`, `wakes`, `tick_log`, `council_log`, `script_runs`, `sent_reports` | the daemon | the daemon, the self-debug tools |

Two things the assistant learns have no home at all:

- **Research results.** A `sweep` (ADR 0044) returns one short row per
  source to the op that asked. The rows live only in that transcript.
  Compaction or a clear forgets them.
- **What a page said.** `web_fetch` returns text to the op, and the text
  goes the same way.

Three gaps follow:

1. The assistant finds a note, an idea or a skill only by its words.
   `recall` and `connect` (ADR 0049) cannot see them.
2. A note keeps no history. `write_note` replaces the text, so the old
   text is gone. A memory entry keeps every version.
3. The graph has one edge kind, `replaces`. The engines of the reasoning
   cohort that ADR 0049 left off (Prophet, Oracle, trust propagation)
   need edges between kinds. (Amended 2026-12-08: the store now writes
   `REPLACES`, `FROM` and `NEXT` edges. Read [ADR: the memory writes its
   edges](memory-writes-its-edges.md).)

The plugin 0.3.0 re-exports `aletheiadb` and makes each semantic cohort a
feature, so a store can run any engine on any node kind that it writes.

## Options

### A. Index: SQLite stays the record, AletheiaDB mirrors it

Each write to a knowledge table also writes a node with an embedding to
AletheiaDB: a `Note`, `Idea`, `Goal`, `Skill` or `Script` node. SQLite
stays the system of record. The tools, tabs and CLI do not change.
`recall` and `connect` gain those kinds.

- A changed note gets a new node, and the old node gets `ended_ms`, as a
  replaced fact does. So a note gains a history, and `recall` with
  `as_of` finds the old text. With no `as_of`, `recall` shows the closest
  version of each note (ADR 0047, amended 2026-12-08).
- A start pass compares the two stores and writes what the mirror lacks,
  as the embedding pass of ADR 0047 does. A crash between the two writes
  costs a stale hit until the next start, never a lost note.
- With a `[fleet]`, or with `backend = "sqlite"`, the mirror is off and
  the knowledge stays on the fleet. Nothing waits on AletheiaDB on a fleet.
- Cost: two writes per change, one embedding call per change, and a
  reconcile pass at start.

### B. Move: AletheiaDB becomes the record for knowledge

As ADR 0047 did for memory, a store on AletheiaDB replaces the SQLite
store of each knowledge table. The first start copies the rows in once.

- One store, no drift, and the full history of every kind.
- Every store gains a second implementation, and each tab and CLI command
  reads it. The plans, skills and scripts carry rules that the owner
  relies on: the digest of an accepted script, the 20-draft bound, the
  council marks. Each rule moves with its proof and its tests.
- A `[fleet]` loses notes, plans, skills and scripts until AletheiaDB is
  on the fleet (ADR 0047, ADR 0048).

### C. New kinds only: keep what has no home

Only the two homeless kinds go into AletheiaDB, and the tables stay as
they are.

- A `Finding` node per sweep row, with the source, the question of the
  sweep, the time and an embedding. A `Page` node per fetched page, with
  its URL, its fetch time and an embedding of a bounded excerpt.
- Edges give the graph its first real structure: `Finding -FROM-> Page`,
  `Finding -ASKED_IN-> Episode`, and `Fact -LEARNED_IN-> Episode` when a
  consolidation pass names its episodes. The reflection already hears them (ADR 0030).
- Both kinds carry `untrusted_input`. A page is outside text (ADR 0033,
  ADR 0036), so a recall hit of one marks the run.
- A bound on the count is a retention policy, not a cap on model work
  (ADR 0034). `[memory] keep_pages_days` would retract old `Page` nodes.

### Kinds that stay out

- **Operations.** Approvals, wakes, the tick log, the council log, script
  runs and sent reports are records of what the daemon did. Nobody asks
  them a question by meaning, and the self-debug tools read them by time.
- **Patches.** A patch is a diff for the owner to open. Its description
  could join A later.
- **Secrets.** House keys and OAuth tokens never leave their stores (ADR
  0040). No embedding endpoint ever sees one.
- **Past conversations.** The runtime database holds them, and the
  retention of ADR 0035 drops them on purpose. A copy in AletheiaDB would
  defeat `[runs] keep_days`. An episode already keeps the answer of each
  op.

## Recommendation

**A for notes, ideas, goals and skills, then C for research.** Scripts
join A too, but only the name and the description get an embedding: code
embeds poorly, and the owner reads the code on the Scripts tab.

- A closes gaps 1 and 2 with no change to a tool, a tab or a rule that the
  owner relies on. It keeps the fleet working. It is the smaller and safer
  step, and it can become B later, kind by kind, if the drift ever costs
  more than the second write.
- C closes the gap that hurts most in use: a sweep costs many model calls,
  and its rows vanish at the next compaction. The edges of C are also the
  structure that Prophet, Oracle and trust propagation need, so C is the
  step that makes more of the reasoning cohort useful.
- B is not worth its cost while AletheiaDB is off the fleet.

The order of the build:

1. A, notes first. A `Mirror` trait in `littleguy-stores` with one call
   per change, the reconcile pass, and `recall` kinds `notes`, `ideas`,
   `goals`, `skills`, `scripts`. A property test compares the mirror to
   SQLite after random writes.
2. C, `Finding` and `Page` with their edges, and a `kind` of `findings`
   for `recall`.
3. `Fact -LEARNED_IN-> Episode`, then a later ADR on the engines that the
   edges unlock. (Amended 2026-12-08: this ships as `Fact -FROM-> Episode`
   for a fact of a tool call. A fact of a consolidation pass gets no edge,
   because the pass mark does not name the episode of each fact. Read
   [ADR: the memory writes its edges](memory-writes-its-edges.md).)

## Consequences

- `recall` and `connect` will see notes, ideas, goals, skills and
  scripts, and a note will keep every version.
- Each change to a knowledge table costs a second write and one
  embedding call. A crash between the writes leaves a stale hit until
  the next start, never a lost row.
- A `[fleet]` keeps every knowledge table, because SQLite stays the
  record. The mirror is off there until AletheiaDB is on the fleet.
- Research findings and fetched pages will outlive compaction and clears,
  with `untrusted_input` on every hit.
- The graph gains edges between kinds. A later ADR picks the reasoning
  engines that they unlock.
- Each step ships as its own PR, in the order above.

## Progress

- **Notes.** A `Note` node per version, in the scope
  `agent:assistant/<owner>:notes`. Its `live` key is the scope and the
  name, as a fact's is. `write_note` and `delete_note` write `memory.db`
  first, then the mirror. A failed mirror write only logs. Each start
  compares the two stores before the daemon runs, so no tool writes
  during the compare. The embedding reads the name and the first 8 000
  characters. A hit shows the first 400 characters, and `read_note` reads
  the rest. `recall` takes the kind `notes`, and `connect` seeds from
  notes too.
- **Ideas and goals.** An `Idea` node per version of an open idea and a
  `Goal` node per version of a proposed or active goal, in the scope
  `agent:assistant/<owner>:plans`, named by number. Many writers change
  the plans: the plan tools, the reflection, the council and the owner's
  pages. So the mirror follows none of them. `recall` and `connect` bring
  it level with `memory.db` before each search, and only a changed plan
  costs an embedding. An idea that is answered or dropped, and a goal
  that ends, ends in the mirror, so `as_of` still finds it. `recall` takes
  the kinds `ideas` and `goals`.
- **Skills and scripts.** A `Skill` node per version of each skill that
  loads from the skills folder, and a `Script` node per version of each
  accepted script, in the scope `agent:assistant/<owner>:skills`, named
  by name. A skill embeds its name, its description and its know-how. A
  script embeds its name, its runtime and its description, never its
  code. The refresh before each search covers them too. Until the daemon
  sets the skills folder, the refresh leaves the skills alone, and a
  folder that fails to read is an error. So neither ends every skill in
  the mirror. `recall` takes the kinds `skills` and `scripts`. Waiting
  drafts stay out: `read_skill_draft` and `read_script` read them.
- **Research.** A `Finding` node per answered row of a `sweep` and a `Page`
  node per first window of a `web_fetch`, in the scope
  `agent:assistant/<owner>:research`. The sweep runs in the engine, so no
  tool of littleguy sees its rows. The daemon reads the transcript after
  each op, each tick, each approval and before each clear. The key of an
  item is its tool call id, its label and a digest of what it keeps, so a
  transcript read twice writes nothing new. A call id that a provider
  uses again keeps its new research (ADR `the-content-keys-the-research`).
  Only the rows that the sweep accepted are kept. A page keeps its URL
  after redirects and its first 8 000 characters. A
  finding whose source is the URL of a kept page gets a `FROM` edge to
  that page. `recall` takes the kinds `findings` and `pages`, and `connect`
  seeds from both. Two parts wait. `Finding -ASKED_IN-> Episode` needs the
  episode id of the op, and the transcript does not carry it.
  `[memory] keep_pages_days` waits until the store grows enough to need it.

## Amendment: versions between searches (#861)

A search must see a version even if another write replaced or ended it
before the first search. Keep changes to the searchable text in SQLite at
write time, scoped to the owner. Embed up to 32 changes at once but
apply and acknowledge each separately so a retry cannot replay an older
version over a later one. Reconcile the current records after replay,
using the time of the change for both ends of a replacement. A search
still picks up edits made outside littleguy, but cannot recover versions
that came and went outside it or before this change.

Plan and script changes commit with their records. A skill lives on disk:
compare the visible shelf before and after the file change and commit the
whole difference together. A crash or a failed read or commit between the
file change and that commit has the same limit as an outside edit. The
next search repairs the current state, not an intervening version already
gone. Turning memory off stops capture, including on a live reload.
