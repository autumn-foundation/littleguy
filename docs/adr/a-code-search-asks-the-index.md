# ADR: A code search asks the index

## Status

Accepted, 2026-12-31, and built. Mark, on agents that do not use the index:
"when it goes to make a grep call, we can detect that". It does not replace
ADR `the-shared-index`: its skill is still an idea. This is step 1 of the
build order of ADR `a-reflex-answers-a-move`.

**On its way out, 2027-01-01.** Mark: "the index reflex should be in zerg".
A `[[reflex]]` of the config with the name `index` takes the place of this
one, with its switch. Once zerg writes that rule, the code of this ADR goes
away.

## Context

zerg gives each coding agent the read tools of the shared index of its
owner, and keeps them in sight. The agents do not call them. From
2026-12-30 20:30 to 2026-12-31 16:30 UTC the whole fleet made five index
calls. One coding agent made none in about 1,200 model calls, with the five
tools in its list.

The agents do search code. They call `run_code` with a `grep` or an `rg`.
How often is unknown: the guard adds `run_code` after the other tools get
their spans, so no trace and no metric counts it.

More words in a prompt cost tokens in each request, and the words that are
there did not work. The moment of the search is known exactly, and the
pattern of the search is the question.

## Decision

**The search is the question.** When the script of a `run_code` call with a
`project` searches files for a symbol, `lg` asks the index about the symbol
beside the run. It adds the answer to the result, in the list under the key
`reflexes`. The first search of a name already gets it.

- **The search never changes.** The script runs as written, and each field
  of its result stays. The reflex adds a key or nothing.
- **Only a symbol asks.** `snake_case`, `CamelCase`, a path such as
  `gate::pick`, or a name after a word such as `fn` or `struct`. Plain text,
  a filter such as `cargo test | grep failed`, and a search of only logs
  and text files ask nothing.
- **It says nothing when it knows nothing.** No match, an error and a slow
  index add no text.
- **It is short.** Three names in one call and 600 characters for each at most. A name
  gets one answer in a run. The answer names the place, the callers, the
  tests, the count of failures and the commit that the index read. It says
  which tool has the rest.
- **It costs little time.** The question goes out with the call. The call
  waits for it until two seconds after its start at most. An index that
  sleeps can miss that, and a later search of the name asks again.
- **The answer is outside text.** The index holds text of other agents and
  of repositories. The mark of outside text (ADR 0036) is set before the
  text goes in. At the start of each op the mark is set again while a result
  with the key is in the transcript. The flow rules read the labels of a
  tool, and `run_code` of a project Sprite already has `untrusted_input`.
- **It only reads.** The reflex calls the tool inside `run_code`, where no
  tool policy sees it. So it takes only a tool with the effect `read_only`.

**The parts are apart.** ADR `a-reflex-answers-a-move` designs the
general reflexes. They can take over each part:

| Part | Where | Knows |
|---|---|---|
| Trigger | `littleguy-core/src/moves.rs` | A script, and its searches. No index. |
| Kernel | `littleguy-core/src/reflex.rs` | Counts alone. Proved with Verus. |
| Action | `littleguy/src/reflexes/index.rs` | Names in, a text out. No script. |
| Log and wrapper | `littleguy/src/reflexes.rs` | Joins them around `run_code`. |

**Each search is counted.** `run_code` gets the span and the metrics of each
other tool. Each call that searches files writes one log line, `a reflex met
a call`: the run, the project, the number of searches and names, how it
ended, the bytes that it added and the wait. The end is `added`, `unknown`,
`late`, `again`, `plain` or `failed`. The line never holds the script. It
holds a name only when the index knows it, because any other name can be
text that the agent looks for, such as a key.

## Options

| Option | Result |
|---|---|
| Say it in the prompt or in AGENTS.md | Not enough alone. The tools are in sight, and the agents do not call them. |
| Refuse the search, and name the index tool | Rejected. It costs a round, and the index can be behind the files. |
| Answer from the index in place of the search | Rejected. The index is a lead as of its last scan. The files are the truth. |
| Wait for the second or third search | Rejected by Mark: the first one already is the moment. |
| Hooks that run a command of the owner | Not here. ADR `a-reflex-answers-a-move` rejects them. |

## Consequences

- The feature `index-reflex` needs `project-sprite` and `mcp`. It is in the
  `full` build that the fleet runs. With no `index-read` server it does
  nothing, and it logs nothing.
- A search can wake the index Sprite of the owner. One answer for each name
  in a run bounds that.
- With `approve = "untrusted"`, an answer in the transcript makes a local
  `run_code` call wait for approval. A call on a project Sprite never waits.
- The reader of scripts is not a shell. It expands no variable, and it does
  not see a search inside a Python script.
- Whether the answers help is not measured yet. The log says how often a
  reflex adds text. The general design plans to hold back a share of the
  answers and compare.
