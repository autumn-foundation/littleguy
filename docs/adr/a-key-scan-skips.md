# ADR: A key scan skips

## Status

Accepted, 2026-12-30. A Bolt performance run measured an agent that pushes a
branch. It amends [ADR `coding-in-a-project`](coding-in-a-project.md).

## Context

`propose_branch` refuses a branch that holds the value of a house key. It
reads every byte of each file that the branch changes, from git, and it must:
a cut or a sample could miss a key.

The scan compared each window of the bytes with each key, one call of
`memcmp` for each byte and each key. So its cost was the bytes times the
keys, and both grow. A merged PR of this repository changes files of 280 KB
at the median, and 1.2 MB at the 90th percentile. The set of keys now holds
each retired key of the ring too.

`cargo xtask profile daemon --pushes 3` puts numbers on it: three pushes of
eight files, 200 KB in all, with four keys. The scan took 37% of the
instructions of the messages, and 86% of a push.

## Decision

`littleguy_core::secret_scan::Search` looks for all the keys in one walk. It
is the Horspool search, for more than one value.

- The window is as wide as the shortest key.
- A table of 256 numbers says how far the last byte of the window lets it
  move. A byte that no key holds near its start moves the whole width.
- Where the table says 0, a key can stand there, and each key is compared.

A stream builds the table once. The parts of a stream still carry the end of
the bytes before them, so a key that two parts cut is found, as before.

The scan is a security check, so the proof matters more than the speed.
`formal/verus/src/secret_scan.rs` proves the whole search: a move never
passes a key, and the answer is yes exactly when the bytes hold a key.

## Alternatives

| Option | For | Against |
|---|---|---|
| **A table of moves, in the core** | One walk for all keys, no new crate, and small enough to prove | A loop to keep |
| `memchr::memmem` for each key | Vector code | One walk for each key, and a new direct dependency that no proof covers |
| `aho-corasick` | Built for many values | The same, and more code for four keys |
| Scan only the lines that changed | Fewer bytes | An edit beside an old key would push it, and a diff has cuts of its own |

## Consequences

- The scan of one push costs 0.8 million instructions, not 41.3 million
  (-98%). A push costs 84% less, and a message that edits and pushes 36%
  less.
- More keys and a shorter key let the window move less, so the scan then reads
  more bytes. No key under eight characters is in the set, so the window is
  never narrower than that. One scan of a file of 310 KB, in instructions:

  | Keys | Before | After |
  |---|---|---|
  | 1 of 40 characters | 7,446,236 | 129,727 |
  | 4 of 40 characters | 29,784,857 | 175,053 |
  | 16 of 40 characters | 119,139,355 | 1,376,568 |
  | 16 of 8 characters | 158,671,949 | 3,900,564 |

- `Debug` of `Search` prints how many keys it holds, never a key.
