# ADR: A reflex answers a move

## Status

Accepted, 2026-12-31. Steps 1 and 2 of the build order are
built, and the littleguy part of step 3, and the reflexes of a skill from
step 4. Mark
asked whether littleguy has tool hooks, and
said "I don't just want to copy stuff". Then: "I love reflexes, we should
put customizable reflexes into littleguy. That actually gets pretty cool
with how skills work too?" The first built-in reflex is the index reflex
(ADR `a-code-search-asks-the-index`): a `grep` for a symbol also gets the
answer of the shared index.

**Changed 2027-01-01.** Mark: "I think we need to rethink a couple of things
we've built in littleguy directly", "We should just have reflexes in
littleguy", "the index reflex should be in zerg". So littleguy holds the
engine and no reflex of its own. The rules come from the config, as
`[[reflex]]` tables. The index reflex that is built in goes away when zerg
brings its own. Each text below says what holds now.

## Context

The agents skip help that they can see. `autumn-coder` has the five main
index tools in each model call, and called none in its last 1,200 or so.
The same holds for skills. A skill reaches a run in three ways today, and
each one has a gap:

| Way | Gap |
|---|---|
| The listing | Shows the core skills only (ADR `skills-behind-a-catalog`) |
| `discover_skills` | The model must think of it |
| The gate (ADR `a-gate-picks-the-context`) | Reads the message, before the work starts. It never runs on a tick |

So a skill that says how to fix a linker error does not show up when the
linker fails, twenty calls into a heartbeat. The message never named a
linker. The failure is the signal, and nothing listens for it.

Other work:

- **Claude Code hooks** can add text after a tool call, and a skill can
  bring hooks. Those start only once the skill is loaded. A hook matches a
  tool name, or an argument with a pattern, and usually runs a program.
  We found no measure of its effect in the part of the docs that we read.
- **Replit** puts short reminders at the end of the trace. It reports that
  this moved the agent more than the system prompt did, that the return
  fell after three or four reminders at once, and that the cached prompt
  stayed whole. This is a company report, not a controlled study.
- **arXiv 2611.10884** finds that a reminder does not keep an agent on a
  procedure. A state machine at the tool calls does. So a reflex is no
  rule. A thing that must not happen belongs in the permissions.

## Decision

**A reflex notices what the agent does, and adds a short text to the
result of that call.** It has three parts: `when`, `then` and `expect`.
**The skill holds the how. The reflex holds the when.**

```toml
[[reflex]]
name = "linker-fails"
when = { move = "fails", command = "cargo *", output = "linking with .* failed" }
then = { skill = "fix-linking" }
```

The next model call then reads, inside the result of the failed build:

```json
"reflex_notes": [{"from": "linker-fails", "text": "The skill fix-linking is for this: a Rust link step that fails on a Sprite. Read it with load_skill."}]
```

This turns the order of a skill hook around. There, a loaded skill starts
its hooks. Here, the reflex is what brings the skill in.

### A reflex sees moves, not tools

An agent searches code with `grep_files`, or with `rg` inside a script of
`run_code`, or in a job. A rule on tool names misses most of these. So
`littleguy_core::moves` reads a call and its result, and says what the
agent did:

| Move | Fields |
|---|---|
| `searches` | `pattern`, `symbol` (it looks for a name in code), `path` |
| `reads` | `path` |
| `edits` | `path` |
| `runs` | `command`, `output` |
| `fails` | `command`, `output` |
| `calls` | `tool`: any call, for what the others miss |

A `runs` takes an `output` too, because a script such as `cargo test | tail`
ends with 0 when a test fails. A rule with an `output` and a `fails` rule
answer after the script ran. Each other rule answers beside the call.

One script can hold several moves. The reader is code, with no model. A
script that it cannot read gives `calls` only, never a guess.

`times = 3` asks for the third such move on the same subject in one op,
such as the third edit of one file. That is a pattern of calls. The count
is in memory, so a restart starts it again.

Patterns use the `regex` crate, which has no slow patterns. The size of a
pattern and the text that it reads are bounded.

### What it may do

| `then` | What it adds | Who may write it |
|---|---|---|
| `skill = "name"` | The name of the skill and its description | A skill, the owner |
| `say = "..."` | A fixed text of at most 600 characters | A skill, the owner |
| `ask = { tool, with }` | The answer of a read-only tool, cut to 2,000 characters, within 2 seconds | The config |

The arguments of an `ask` can hold `{symbols}`, `{pattern}`, `{path}`,
`{command}` and `{repo}`. `{symbols}` is the few names of the search that are
new in the op, with a space between them. `{repo}` is the repository of the
project that the call names, and a call with no project does not match such a
rule. The tool decides what its answer says. So it returns a short text, and
an empty one when it knows nothing.

**A reflex only adds.** It never blocks, changes or repeats a call. The
permission model stays the one place that says no (ADR
`one-permission-model`). It also runs no program of its own.

**It keeps quiet by habit.** A reflex speaks once per subject in an op,
and at most three texts reach one op. With nothing to add, it says
nothing. A failure or a late answer is silent, and the result of the
call goes on as it is.

### Where reflexes come from

1. **The config**: `[[reflex]]` tables in `lg.toml`. A control plane that
   writes the config of its agents brings its reflexes there, beside the
   `[[mcp.server]]` whose tool they ask. So littleguy knows nothing about the
   index, and the same rule works for any server on a laptop. An `ask` whose
   tool is not there stays silent, with a warning at start. The
   question has the workspace of the call, so a tool such as `read_file`
   answers only beside a call that has one.
2. **A skill**: one fenced block with the word `reflexes` in the body of its
   `SKILL.md`. Changed 2027-01-01 from a file beside it. The vet, the evals, a
   merge, an edit and a share all read the body, so each one covers the
   reflexes with no work of its own. A second file would need a place in each,
   and one that is forgotten is a gap. Another tool shows the block as
   code, which does no harm. With no `then`, the reflex names its skill. It
   may also `say` a text. A skill brings at most 4, and the name on the page
   is `<skill>/<name>`. A block that is not valid refuses the skill, with the
   reason. The reflexes follow the folder: an accept starts them, and a retire
   ends them, with no reload.
3. **The owner**: a form on the Workspace page and in zerg, with no
   command line. Each reflex has an on switch there, whatever its source.

### Try it on the past first

The runtime database keeps each tool call for `[runs] keep_days`. So
before a reflex starts, littleguy runs its `when` over those calls, with
no model and no cost. The owner sees "would have spoken in 6 of the 212 past
tasks that called a tool" and up to three of the calls. The assistant gets the
same answer from `propose_skill`. A `when` that never matched is not refused,
since the case may be new. The page says that it never matched.

- **Where.** A button on a skill draft, before the owner accepts it, and one
  beside each reflex on the Reflexes page. `lg reflexes try <name>` and
  `lg reflexes try --draft <number>` do the same. A page does not run it by
  itself, because the read can take seconds.
- **The same rules.** The try reads a call with the same code as the running
  reflex: its moves, its subjects, `times`, and the silence after the run
  loaded the skill. Switches, the hold-out and the three texts of one op do
  not count, since they say when a reflex may speak and not what it notices.
- **A time limit, not a count.** The read goes from the newest op back and
  stops after five seconds. The database of a busy agent has gigabytes. The
  answer then says that older tasks do not count.
- **Results on demand.** A rule on `fails` or `output` needs the result of a
  call. The engine keeps results in the event log with no index on the call.
  So the try reads them only for a command that the rule names.

### Does it change anything

Each reflex has an `expect`, a move that should follow, or an `expect_none`,
one that should stop. For `then.skill` it is a `load_skill` of that skill,
and nobody has to write it. A `say` or an `ask` without one does not load,
because nobody could see whether it helps. The index reflex expects no later
search for a name.

- **One op in four is held back.** The reflex matches, stays silent and
  writes its row. The hash of the op and the reflex picks the arm, so a
  retry gets the same one.
- **A held op does the same work.** The index reflex asks the index in a
  held op too, and then drops the answer. So both groups wait as long,
  and both count only the ops that had a text to give.
- **`reflex_log`** in `memory.db` has one row per reflex and op: the arm,
  the characters added, and how often the needless thing came later. For
  the index reflex that is any later code search for a name in the op. The
  wrapper counts it as it happens, so no code reads the transcript again.
  An op counts one hour after its first match, when it is most likely
  over. A row holds no text of the call.
- **`reflex_verdict`** is a kernel with a Verus proof. It compares the two
  shares. Under 20 ops in either group it says `measuring`. After that, a
  difference of 10 points or more is `works`, and less is `quiet`.
- **A quiet reflex stops speaking**, whatever its source. The page shows
  why, and the owner can turn it on for good with `always`.
  A change of the rule starts a new measure. The switch belongs to the name,
  so it stays.

This is a filter for the useless, not a proof. We computed how it errs at
20 held and 60 shown ops:

| Share that did it: held, shown | Ends as `works` |
|---|---|
| 30%, 30% (no effect) | 22% |
| 10%, 10% (no effect) | 11% |
| 30%, 50% | 81% |
| 20%, 60% | over 99% |

It says that the agent acts differently, not that the work is better. For
a skill, the eval gate says whether the skill helps (ADR
`a-skill-proves-its-gain`). The two together answer both questions. A
trial of a skill holds no reflex back.

### Trust

A reflex text sits in a tool result, and the model did not ask for it. So:

- **The call picks, it never writes.** A page or a log can hold words that
  match an `output` pattern. It can then make an accepted text appear, but
  it cannot put a word in it. A `{pattern}` or a `{path}` in a text comes
  from the arguments of the call, never from its result.
- **The text of a reflex is part of the skill.** The vet reads it with the
  body (ADR `a-skill-is-vetted-for-its-use`). The digests of the vet, of
  the evals and of a draft cover it. So a new reflex on a kept skill is a
  revision, and goes through the same gates.
- **A skill never brings an `ask`.** It would send the words of the agent
  to a tool, with nobody there. The council could accept such a skill with
  no owner. So a skill with an `ask` does not load.
- **An `ask` passes the rules that a call passes.** A call inside a wrapper
  skips the tool policy of the engine. So `ask` takes only a tool with the
  effect `read_only`, never one that always waits for approval, and never a
  tool that sends the words to the open web, such as `web_fetch`.
- **An outside answer marks the conversation.** The index servers carry
  `untrusted_input`, but `run_code` counts as clean (`guard.rs`). So the
  wrapper marks the conversation before it adds such an answer. The reset
  at the start of an op reads the mark from the transcript by tool name, so
  it must also look for the outside text of a reflex. The flow rules of the
  engine read fixed labels. So a tool that such a reflex can answer carries
  the label of the asked tool too.
- **The text of a skill or of the config leaves no mark.** It goes under the
  key `reflex_notes`, and an answer of a tool goes under `reflexes`. Only the
  second key counts as outside text.

### Where it sits

One wrapper, `Reflexed`, around each tool and around `run_code`, which the
guard adds later. It runs the call and then adds its texts to a JSON
object. A result of another shape, or an error, gets nothing in the
first version. The engine stores the result, so a replay reads the same
text and asks nothing again. The prompt prefix never changes, so the cache
holds. The mask hides an old reflex with its result.

The feature is `reflexes`, on by default. The config holds the rules. Each
reflex has a switch in `memory.db`, on the Reflexes page and in
`lg reflexes set`:

| Switch | Effect |
|---|---|
| `measured` | The default, also for a rule of the config. One op in four is held back, and a useless text goes quiet. Turning the switch here starts the numbers again from zero |
| `always` | It speaks in each op, whatever its numbers. Nothing is held back |
| `off` | It stays silent and asks nothing |

A switch in the config would need an edit of a file and a reload, and a
press on a page would have to write that file.

## Options

| Option | Result |
|---|---|
| Hooks that run a program, as in other harnesses | Rejected. A skill that an agent wrote would bring code that runs on each call. A declared reflex can be read, vetted and tried on the past |
| A model that watches each call | Later, as an optional second check. It adds time and money to each call, and patterns may be enough |
| More skills in the listing, or a louder prompt | Rejected. The agents had the index tools in sight and did not use them |
| A reflex that can block | Rejected. That is a second permission model |
| No hold-out | Rejected. We would see that the agent loaded the skill, but not whether it would have anyway |

## Consequences

- A skill works in the middle of a task, and on a heartbeat. The gate does
  neither.
- One time in four, a good reflex stays silent. That is the price of
  knowing. An owner can turn the switch to `always`.
- A rare reflex may stay at `measuring` for months. It keeps speaking.
- With `[sandbox] approve = "untrusted"`, an index answer makes the next
  attended `run_code` wait for the owner. That follows from the label, as
  it does when the model calls the index itself.
- zerg needs its own ADR: the page, the owner form, the schema, and the
  reflexes of a shared skill.

## Build order

1. The index reflex, in its own PR (built). Its reader of shell scripts is
   the first part of `moves`.
2. `reflex_log`, the hold-out, `reflex_verdict` with its proof, the switch
   and the Reflexes page (built). The index reflex is measured with them.
3. `[[reflex]]` in the config, `ask`, `say` and `skill`, the other moves and
   the wrapper around each tool (built). Then zerg brings the index reflex,
   and the one that is built in goes away.
4. The reflexes of a skill, with the vet, the digests and `propose_skill`
   and the try on the past (built).
5. The owner form on the Reflexes page here, then the page in zerg.
6. **Learned reflexes.** After the nightly reflection, code looks for a
   skill that runs loaded after the same kind of move, in three ops or
   more. It drafts the reflex for that skill. The draft goes through the
   gates above.
