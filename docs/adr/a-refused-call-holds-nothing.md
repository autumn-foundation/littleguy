# ADR: A refused call holds nothing

## Status

Accepted, 2026-12-30. It extends the fix of issue #656 to each tool that
writes.

## Context

Under `[reversibility] mode = "enforce"`, the engine reads the error of a
call. `ErrorKind::Refused` says that the call changed nothing.
`ErrorKind::Tool` of a tool that writes says that the outcome is unknown.
The engine then holds the next call of that tool, until the owner says
what happened.

Most tools gave `Tool` for each error, a bad argument included. So one
call with a missing field held each later call of the tool. The owner got
a question about a call that did nothing.

## Decision

- **A failure before the first effect is `Refused`.** This holds for a bad
  input, a missing project, an edit that does not match, a path that is
  not allowed, a stopped op and a copied placeholder.
- **A failure after the first effect is `Tool`.** This holds for a lost
  answer, a timeout, a push that failed and a cancel of a run. It also
  holds for a local step that fails after a remote write.
- **An HTTP status decides for a remote write.** A 4xx says that the
  server did not do the call, so it is `Refused`. A 408 and each 5xx can
  follow a call that ran, so they are `Tool`.
- **A failed built-in read is `Refused`.** The engine also holds a read
  that returns `Tool`. A missing workspace file must explain where the
  tool looked and leave the next read free (#711). A search of
  the memory or of the catalog with a bad argument is such a read too.
- **A read inside a write tool is `Refused`.** Its failure changed
  nothing, whatever the reason.
- **When in doubt, the kind is `Tool`.** A wrong `Tool` costs the owner
  one look. A wrong `Refused` hides an effect.
- **One place holds the rule.** `littleguy_core::refusal` has `refused`,
  `unsure`, `as_refusal`, `as_unsure` and `answered`. Each tool uses it.

These errors stay `Tool` on purpose:

| Error | Why |
|---|---|
| An MCP server refuses a call, or its tool gives an error | The protocol does not say whether the tool changed something |
| `git push` fails | A push that timed out can still land |
| Code in a sandbox fails to run | Some errors come after the code started |
| A camel route fails | A step before the failure may have sent the call |
| A second start of a job is refused after a lost answer | The first one may have started it |
| An editor fails a write or a command | A file may have changed |

## Consequences

- With `mode = "off"`, the default, a call does the same as before. Two
  texts change. A turn that is cancelled in the editor ends its open
  write or command with "the turn was cancelled". Before, it said that the
  owner refused the call, although the command may have started. An issue
  change that fails after its comment says that the comment went out.
- Under `enforce`, a call that did nothing leaves the tool free. The model
  reads why, and can send a better call at once.
- A new tool that writes uses `littleguy_core::refusal` for its errors.
- An older `lg acp` bridge still answers a cancel with a refusal.

## Alternatives

- **A wrapper that turns each `Tool` into `Refused`.** It cannot see
  whether an effect came first. Rejected.
- **A new default in the engine.** The engine cannot see it either, and a
  tool that forgets the kind must stay on the safe side. Rejected.
