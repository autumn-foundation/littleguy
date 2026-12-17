# ADR: The state read decodes once

## Status

Proposed, 2026-12-17. A Bolt performance run measured the state read of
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
