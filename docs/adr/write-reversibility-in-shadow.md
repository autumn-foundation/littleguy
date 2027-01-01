# ADR: Write reversibility in shadow

## Status

Proposed, 2026-12-19, by the Nova persona run, for issue #475. It waits
for Mark. ADR `the-owner-undoes-a-step` starts `enforce`.

## Context

autumn-harvest 0.12 ships a reversibility kernel. It classes each tool
call by its scope (read-only, internal, write, external) and by whether
its effect can be taken back (clean, residue, irreversible). Its policy
table asks or denies by cell, and a pivot rule asks once a unit of work
has committed. An agent kind opts in with `AgentProfile::reversibility`,
and the worker sets a ceiling with `AgentHarness::reversibility_ceiling`.
A run takes the lower of the two. The default ceiling is `Off`.

Under `Shadow`, no decision changes. The workflow records the class of
each call and counts what the table and the pivot rule would do. A
durable agent keeps the counters in `AgentState::reversibility`, across
ops and continue-as-new.

`Enforce` gates calls by the table, and it can undo a step while its op
runs. No tool of `lg` compensates its own write yet (issues #476 and
#477), and an undo from an approval needs more wiring (issue #478). So
no one knows how many calls `Enforce` would stop. The counts of a shadow
run answer that.

## Decision

- **A feature.** The cargo feature `reversibility`, on by default (ADR
  0026). A `[reversibility]` section in a build without it fails `lg
  serve` at start.
- **A section.** `[reversibility] mode = "off" | "shadow"`. The default,
  and no section, is `off`. `mode = "enforce"` fails the start, with a
  message that names `shadow`.
- **The wiring.** Under `shadow`, `daemon::harness` sets
  `profile.reversibility = Some(Shadow)` and raises the ceiling of the
  worker to `Shadow`. Under `off`, the profile and the harness stay as
  they were, so an op records no new patch marker.
- **A restart section.** The engine reads the ceiling when it builds the
  worker, and the doc of `reversibility_ceiling` asks for a raise only
  after the workers of the previous release drain. So `reversibility` is
  a `keep!` section of `reload::merge`: a change waits for the next start,
  and the reload names it.
- **One read.** `Request::Reversibility` answers with the mode of the
  running config and the counters of the assistant
  (`Response::Reversibility { mode, counters }`). The read beside the
  loop takes the state from the snapshot. When the snapshot cannot give
  it, the loop reads it with `sqlite::state`. Only the owner may.
- **The tally.** `littleguy-core::reversibility::Tally` sums the calls of
  each basis and cell, and the calls that `Enforce` would have stopped:
  `would_ask`, `would_deny`, `pivot_asks`, and the speculative, receiver
  and pending rules. The engine keeps these counts disjoint, so the sum
  counts each call once. The share is in parts per thousand.
- **The kernel.** `per_mille` holds the share. `formal/verus/src/shadow_load.rs`
  proves that it is 0 to 1000 with no overflow, 0 with no call, 1000 for
  a part at or past the whole (the counts saturate), and the exact
  quotient rounded down otherwise.
- **The surfaces.** `lg reversibility` prints the mode, the share, each
  cell where `Enforce` would ask or deny, the pivot asks, the units and
  the unknown outcomes by cause. The Reversibility page on Manage shows
  the same. Neither changes anything.
- **The waivers.** `shadow` waives the cells that `enforce` lowers: each
  read-only tool, and each `Internal` tool that takes back its own write
  (issues #555 and #556). The engine reads a waiver in both modes, so the
  counts leave out a stop that `enforce` would not make. The counts of
  an earlier release stay in the state and still hold those stops.
- **The words.** The counters stay over a change of the mode. So the text
  reads the starts of each mode: "would have stopped" for ops in shadow,
  "stopped" for ops in enforce, and both for a mix (issue #659).
- **Old counts.** Under `off`, the counts of earlier ops stay readable. A
  line says that they are old and that no new call counts.

## Consequences

- Shadow changes no decision. The approval gate stays, and unattended
  runs stay read-only. A test runs the same calls and the same approval
  wait in `off` and in `shadow`.
- Going back to `off` is safe. Going back to an older `lg` after a shadow
  run is not: the older binary cannot replay the patch markers of the
  engine. This matters for a `durability` restore onto an older release.
- The first counts are large. Only a few built-ins of the engine have a
  class that the harness verifies, and no tool of `lg` compensates its
  own write. So the class of each write reads as irreversible, and the
  table asks for it. The test sees one `would_ask` in the (write,
  irreversible) cell for one workspace `write_file`. A tool that
  compensates (issues #476 and #477) lowers that count. The numbers then
  show whether `Enforce` can be turned on. `write_file` compensates since
  ADR `a-file-write-takes-back-itself`, so it now counts no stop.
- The startup lint test of issue #474
  (`daemon/tests/reruns.rs`) already fails on `UnsafeRetriable` and
  `Clamped` in the tools of a broad config, so this change adds no lint
  test.
- The engine also has an opt-in write ledger
  (`SqliteRuntime::set_write_ledger`). It has no read API in 0.12 beyond
  export, so it stays out.

## Alternatives

- **A live section.** A reload could raise the ceiling at once. The
  engine builds the worker once, and a raise mid-life records new patch
  markers in runs that an older worker may replay. Rejected.
- **The metrics only.** The workflow already emits
  `harvest.agent.reversibility.*` at the end of each run tree, with
  `[telemetry]`. An owner without an exporter sees nothing, and the
  metrics do not add up across ops. The state does.
