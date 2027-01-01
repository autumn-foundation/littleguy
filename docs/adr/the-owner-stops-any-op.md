# ADR: The owner stops any op

## Status

Accepted, 2026-12-31. It extends the stop of ADR
`the-assistant-in-an-editor`. zerg shows the button (zerg ADR
`the-owner-stops-a-chat`).

## Context

`editor_stop` names a message. A heartbeat, a wake and the work that goes on
after a decision have no message that the owner knows. So such an op ran to
its end, for 70 steps if it liked, and the owner could only wait.

The op holds the loop of the daemon while it runs. A stop must reach it
beside the loop, and the engine takes no signal during a drive
(autumn-harvest#3102).

## Decision

- **`running` says what runs now.** The live taps note the run id at the
  start of each model call and each tool call of the assistant. An approved
  tool call runs before the next model call, and it can take minutes. The note
  goes when the drive ends. The answer has the run id, the tool call that runs, and the message
  id when a message started the op. A child run is a part of its op.
- **`stop_run` stops the run that it names, and no other.** An op can end
  between the look of the owner and the press. The next op then goes on,
  because the owner did not see that one.
- **The stop is the one that an editor has.** Each later tool call of the op
  fails without running, also in a child run, and the model ends the turn. If
  the op waits for a decision at the end of the drive, an interrupt ends the
  wait.
- **A stop of a message keeps its mark behind a tick.** A due tick runs
  before the op of a message. The stop of that message must reach the
  message, so the drive of the tick does not take its mark.
- **Both answer beside the loop**, on the socket, on `/hooks/owner` and inside
  `in_subthread`. A side thread with no daemon runs nothing, so neither
  request opens it.
- **No cargo feature.** An owner who runs an agent needs the stop. The refusal
  sits in the wrapper that each tool has already.

## Consequences

- The tool call that runs now still ends. A long command can hold the stop
  for minutes.
- A tick that waits for a batch answer stops after that answer.
- A stop undoes nothing, and background jobs go on.
- The next heartbeat runs at its time. A stop is not a pause.
