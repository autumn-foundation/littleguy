# ADR: A recap keeps what failed

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache` and
ADR `old-tool-results-are-masked`. The research behind them asks for a
recap that keeps failures when the window compacts.

## Context

With a `[compaction]` section, the engine resets the window of a long op
near the request cap (ADR 0043). It first sends a save turn: the window
and a fixed notice. The model saves its progress notes with
`save_progress`. Then the window holds only the system prompt, the task,
the follow-ups, the notes and the steers.

The notes are the only memory of the op after the reset. The engine asks
for "confirmed findings and the next steps". It does not ask for what
failed. A model that saves only its findings forgets that a host refused
its fetch, or that a path does not exist. After the reset it tries the
same call again, and it pays for each dead end twice. In a long op with
several resets it can loop.

Both texts are constants of autumn-harvest-agent 0.11:
`context_reset::RESET_NOTICE` and the description of `save_progress`.
littleguy does not change the engine (CLAUDE.md), so the change is here.

## Decision

- **A model wrapper, `crate::recap`, changes what the provider sees.** It
  follows the wrapper of ADR `old-tool-results-are-masked`. The engine
  keeps its history, its transcript and its replay.
- **`save_progress` gets one more sentence**: "Also save each approach
  that failed, and why, so that you do not try it again." It is the same
  in each request, so the provider cache holds. It guides each save, not
  only the save turn.
- **The save turn gets a digest after the notice.** The wrapper knows the
  save turn by its last message: a user message whose only part is the
  exact `RESET_NOTICE`. It counts the failed calls of the current op by
  tool name, in the order of their first failure, and adds one text part:
  "[littleguy] 3 tool calls failed in this message: `web_fetch` twice,
  `read_file` once. Their errors are above. Put each approach that failed
  in your notes, with why it failed, so that you do not try it again after
  the reset." With no failure, the notice stays as the engine wrote it.
- **A failed call is a result that is a JSON object with an `error` key.**
  The engine writes each failed, denied or refused call so
  (`ToolOutcome::error`, the probe refusal, a refused delegation). The
  window keeps no `is_error` flag, so the wrapper reads the form.
- **The current op starts after the last answer with no tool call**, as in
  ADR `old-tool-results-are-masked`. A failure of an ended message does not
  count. After an earlier reset of the same op, the window holds only the
  task and the notes, so the count starts again there.
- **The digest holds only text of littleguy.** The save turn is a user
  message, and the engine keeps the text of the model out of user
  messages. So the digest copies no error text and no arguments: both can
  carry text from outside. A tool name goes in only when it is plain
  (`crate::tool_name::is_plain`, shared with the masking placeholder).
  Other names count as "other tools". The model reads the errors
  themselves in the window above the notice: the mask of ADR
  `old-tool-results-are-masked` never hides a result of the current op.
- **The digest is bounded.** It lists at most 8 tools and stays under 1
  KiB (`recap::MAX_DIGEST_BYTES`, with a test of the worst case).
- **It needs no switch.** The wrapper runs when the build has the
  `compaction` feature and the config has a `[compaction]` section.
  Without the section there is no `save_progress` and no save turn. It
  wraps the batch model too, so a tick on the batch model gets it.

## Consequences

- After a reset, the notes say which approaches failed, as far as the
  model follows the request. The wrapper asks; it cannot force the model
  to save. A failure-aware recap that does not depend on the model needs
  the engine to keep the failures across the reset. That is a later
  engine upgrade.
- The engine measures the save turn without the digest and the tool
  sentence. So a save turn can pass the cap by up to about 1.1 KiB: the
  digest and the sentence. `max_request_bytes` sits under the window of
  the model with more room than that (ADR 0043), so the provider still
  takes it.
- The test `a_long_op_saves_its_notes_resets_and_answers_from_them` runs
  the real engine: its save turn counts the failed reads, and its
  `save_progress` carries the sentence.
