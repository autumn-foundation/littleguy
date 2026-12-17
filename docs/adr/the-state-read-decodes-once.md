# ADR: The state read decodes once

## Status

Accepted, 2026-12-17. A Bolt performance run measured the state read of
each op.

## Context

Each op of a message reads the committed state of the assistant twice,
from the snapshot that the engine records (ADR
`an-op-reads-the-state-snapshot`). The reader is
`runtime_state::StateReader`, and `reads::committed_state` decodes what
it reads.

Callgrind on `cargo xtask profile daemon --messages 45 --idle 30`, on
main 8716ae0 with autumn-harvest 0.12:

| Counter | Baseline |
|---|---|
| program total | 1,178,263,185 instructions |
| op | 20,358,862 instructions each |
| state read | 1,222,098 instructions per op (6.0% of an op) |

A second run with `--toggle-collect=*committed_state*` splits the
55.0M instructions of the 90 reads:

| Share | Where |
|---|---|
| 28% | `serde_json` builds a `Value` tree of the whole snapshot. The decode then clones the `state` member and decodes the clone into an `AgentState`. Both trees drop. |
| 23% | `sqlite3Prepare`: the four queries of each read use `query_row`, which compiles its statement on each call. |
| the rest | The walk of the new events (`json_extract`), and the copy of the snapshot text. |

DHAT on the same run (`--idle 0 --tool dhat`) counts 1,313,677 blocks
and 410,675,870 bytes.

## Decision

- `StateReader::read_with` hands the snapshot text to a decode of the
  caller. `StateReader::read` keeps its JSON value, through the same
  walk.
- `reads::committed_state` decodes a snapshot that holds a state object
  straight into an `AgentState`, in one pass. Any other snapshot takes
  the decode through a JSON value, as before: an omitted snapshot, a
  `state` that is no object, text that is not JSON, a state that does not
  decode. So the answer and the error stay the same. The test
  `a_snapshot_decodes_as_the_decode_through_a_value_does` holds the two
  decodes to one answer on each kind of snapshot.
- The four queries of a read use `prepare_cached`. The reader keeps its
  connection, so a read compiles no statement after the first, unless
  the schema changes.

## Consequences

Same harness, same machine, same session:

| Counter | Before | After | Delta |
|---|---|---|---|
| state read (callgrind, per op) | 1,222,098 | 611,634 | -50.0% |
| op (callgrind) | 20,358,862 | 19,783,626 | -2.8% |
| program total (callgrind, `--idle 30`) | 1,178,263,185 | 1,150,638,090 | -2.3% |
| blocks (DHAT, `--idle 0`) | 1,313,677 | 1,242,302 | -5.4% |
| bytes (DHAT, `--idle 0`) | 410,675,870 | 397,514,345 | -3.2% |

- The tick count follows the wall clock, so the program total moves with
  it. The op and the state read do not.
- The rest of the read is the walk of the new events. Each
  `json_extract` parses an event, and the newest snapshot goes back to
  text. autumn-harvest 0.12 keeps the newest snapshot of each entity in
  `harvest_entity_state` (issue 2259). A read of that one row can replace
  the walk. It needs care: a file from before the projection has no row,
  a delete has a row, and an omitted snapshot is the text `null`.
