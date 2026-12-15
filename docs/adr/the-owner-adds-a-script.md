# ADR: The owner adds a script

## Status

Accepted, 2026-12-06. It amends ADR 0046. Mark asked for it from zerg:
"Shared scripts?", after the shared skill library of zerg.

Amended 2026-12-15 (issue 202): a hash matches without case, and a retire
of a missing name says that no script has the name.

## Context

A saved script reaches the scripts folder one way only: the assistant
drafts it, and the owner accepts the draft (ADR 0046). zerg shares a
script that the owner accepted on one agent with every agent of the owner.
zerg talks to `lg serve` through the owner hook only (ADR 0015), and the
other agents have no draft of the script. So zerg needs an owner request
that writes an accepted script, as `add_skill` does for a skill (ADR 0067).

A script runs code on a tick with no question. So a write must never land
over a script that the owner did not read.

## Decision

- **An `add_script` owner request.** It takes `name`, `runtime`,
  `description`, `code` and an optional `replace`. It writes the exact
  bytes of `code` to the scripts folder and pins their SHA-256, as an
  accept does. It answers `scripts` with the listing after it. The row has
  `draft = 0`, because no draft has that id.
- **The checks of a draft come first.** A bad name, a runtime that the
  sandbox of this agent lacks, an empty description or empty code is
  refused with its reason.
- **`replace` is a compare-and-swap.** Without it, a name that a script
  has is refused. With it, the add goes through only when the script of
  the name has the SHA-256 in `replace`. So a script that the owner or the
  council accepted since the caller read the listing stays. A replace of a
  name that no script has is refused too. The old file goes to the retired
  folder first. Nothing is deleted.
- **`retire_script` takes an optional `sha256`** with the same rule. A
  script with another hash stays. A retire of a name that no script has
  says "no accepted script is named", with or without `sha256` (issue
  202). So a retry after a lost answer reads "no accepted script is
  named", not "changed".
- **A hash is hex, in any case** (issue 202). `replace`, `sha256` and the
  digest of an accept match without case. The daemon writes and lists
  lower-case hex only.
- **One lock orders every owner write.** An accept, an add and a retire
  each check the row, write the file, then write the row. A lock in the
  process holds across the three steps. A reload builds a new `Scripts`,
  so the lock lives outside it.
- **Only the owner may.** The loop refuses another uid, as for every
  owner request.

```json
{"kind": "add_script", "name": "walk-repo", "runtime": "python3", "description": "Walk a repo.", "code": "print(1)\n", "replace": "9f2c..."}
```

## Consequences

- zerg shares an accepted script with each agent of the owner.
- An owner script skips the draft and the council. The owner is the one
  who decides drafts, and read the code before the add.
- An agent without `[scripts]` refuses the request, with the reason of
  ADR 0046. An agent whose sandbox lacks the runtime refuses it too.
- `replace` and `sha256` are off the wire when absent, so an older caller
  reads the same.
