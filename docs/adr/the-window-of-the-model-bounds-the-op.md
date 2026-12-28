# ADR: The window of the model bounds the op

## Status

Accepted, 2026-12-12. Mark shared arXiv 2609.20804, "An Empirical Study
of Harness Design for Coding Agents". It follows ADR 0043 (compaction),
ADR `old-tool-results-are-masked` and ADR `a-recap-keeps-what-failed`.
It keeps ADR 0034: the window of the model is the limit of the model,
not a guess.

## Context

The paper holds one harness fixed and varies its context management over
four models, two coding benchmarks and four window sizes (32k to 128k
tokens). It compares five tiers:

- T0 does nothing. A run that outgrows the window ends with an error.
- T1 elides old, bulky tool results to a stub.
- T2 adds a `recall_event` tool that reads a stub back.
- T3 summarizes the middle of the history with the model.
- T4 elides at a soft mark (60% of the window) and summarizes only at a
  hard mark (85%). The system prompt, the task and the last turns stay
  verbatim.

What it measured:

- **The gain is mostly a run that did not die.** On SWE-Bench Verified,
  the managed tiers beat T0 by 35.7 points at 32k and by 2.7 points at
  128k. T0 lost 78.7% of its tasks to overflow at 32k. The managed tiers
  lost none at any size.
- **Elision before a summary costs least.** T4 had the lowest cost in
  seven of eight panels, with a success rate within noise of T1 to T3.
  Early elision makes most summary calls unnecessary.
- **Recall is dead weight.** T2 against T1: 15 wins, 14 losses, 3 ties,
  a mean of -0.36 points. 56% of the T2 and T4 settings never called
  `recall_event`. The larger models almost never called it.

The caveats: one run per task, open-weight models only (Nemotron-3 and
Mistral Medium 3.5), and SWE-Bench Verified is Python only. So the
numbers do not transfer. The direction does, because it is mechanical:
a request over the window fails, whatever the model.

littleguy today:

- **The request cap is not the window.** With no `max_request_bytes`,
  the engine cap is 2 MiB of JSON. That is about 500k tokens. A model
  with a 128k or 200k window refuses the request long before the cap.
- **Compaction is off by default.** Only a `[compaction]` section turns
  on the context reset (ADR 0043). zerg writes no such section, and no
  `max_request_bytes`. So each fleet agent is T0 inside one op. A long
  coding op or a long tick grows until the provider refuses it, and the
  work of the op is lost.
- **The mask moves only when a message ends.** ADR
  `old-tool-results-are-masked` hides each bulky result of an ended
  message. Inside one op, nothing is hidden. The longest ops are the ones
  that need it most.
- **No recall tool.** The placeholder tells the model to call the tool
  again. The paper supports that choice.
- **Stuck detection exists.** The engine `LoopGuard` warns at 3 and stops
  at 5 identical calls in a window of 30. The paper used 5 and 8. No
  change is needed.

## Decision

- **The cap follows the window.** A new key, `[model] window`, gives the
  window of the main model in tokens. With no key, `lg serve` and
  `lg run` find it at start and at each model change:
  - For `openrouter`, from the `context_length` of the model in the
    model list of OpenRouter. The daemon reads the list once and keeps
    it in the data folder for a day. A `~` alias reads the window of the
    model that it names in the list. With a base URL, the daemon reads
    `<base URL>/models` first, with the key. A relay may serve the model
    calls only, as zerg does. So when that server has no list with
    windows, the daemon reads the list of OpenRouter itself, with no key
    (issue #522).
  - For `claude`, from a table in `littleguy-models` of the windows that
    Anthropic publishes. A model not in the table has no known window.
  - For `openai` and `offline`, only the key gives a window.

  The derived cap is `window * 3` bytes. JSON of English text and code
  holds about 3.5 to 4 bytes per token, so 3 leaves room. An explicit
  `max_request_bytes` wins over the derived cap. A window that stays
  unknown keeps the engine cap, and `config_summary` and the memory
  health page say "window unknown".
- **Compaction is on by default.** With no `[compaction]` section, the
  defaults of ADR 0043 apply: a reset at 80% of the cap, no bound on the
  resets, the engine bound on the notes. `[compaction] enabled = false`
  turns it off. The cargo feature `compaction` stays. A build without it
  keeps the old behaviour and refuses `enabled = true`.
- **The mask also moves inside an op, at a soft mark.** The masking
  wrapper measures each request that it sends. When a request reaches
  `soft_percent` of the cap (60 by default), it hides each bulky result
  of the op except the recent ones. The recent ones are the last two
  tool rounds, or more rounds while they fit in 30% of the cap. Then the
  mask holds still until a later request reaches the soft mark again.
  So the cache misses once per jump, not on each request, as in ADR
  `the-window-moves-in-halves`. `load_skill` and `save_progress` stay in
  full, as before.
- **The reset stays the hard mark.** The reset at 80% is the summary of
  T4. The recap of ADR `a-recap-keeps-what-failed` keeps what failed.
- **The engine measures what the wrapper sends.** Today the engine
  measures the full window before the wrapper. So a mask inside an op
  cuts the cost of each request, and stops a provider refusal, but the
  reset still comes at the same unmasked size. The paper's saving of
  summary calls needs the engine to measure the request after a model
  wrapper, or to elide itself. That is autumn-harvest issue #3101. Until it ships,
  the soft mark saves tokens only.
- **No recall tool.** The paper finds that models seldom use one and that
  it adds nothing over elision. A hidden result stays one call away.
- **An overflow is an outcome of its own.** A provider that refuses a
  request for its length ends the op as `window_full`, not as a model
  error. `run_log`, the trajectory and the OTel span carry it. The
  owner can count the ops lost to overflow, which is the metric of the
  paper.
- **zerg needs only a schema regen.** `[model] window`,
  `[compaction] enabled` and `[compaction] soft_percent` reach the
  config form of zerg through the JSON Schema (ADR 0059). The agent page
  shows the window and where it came from through `config_summary`.

## Consequences

- A fleet agent on a 200k model resets near 160k tokens instead of
  failing near 200k. A long op goes on with its notes.
- An agent on a large window, such as a 1M model, would get a cap near
  3 MB. The engine refuses an activity input over its own payload cap,
  2 MiB by default (`bounds.rs` of autumn-harvest-agent). So the derived
  cap is the smaller of `window * 3` and that payload cap. Such an agent
  resets before its window is full, as it does today.
- A reset costs a save turn and drops every tool result of the op. The
  soft mark keeps most ops under the reset. Once the engine measures
  after the wrapper, fewer resets come.
- The soft mark changes the masked text of the op once per jump. The
  provider writes the cache from the first masked result on, once.
- A result hidden by the soft mark is one call away. A file or a page
  may have changed. That is a fresh reading, as ADR
  `old-tool-results-are-masked` says.
- The model list of OpenRouter is one GET a day per agent. Offline, the
  window comes from the cache or from the key, or stays unknown.
- The bytes per token are a guess. A request of dense non-English text
  can hold fewer bytes per token. `window_full` shows it, and the owner
  sets `max_request_bytes` lower.
- The paper used no Claude or GPT model. The soft mark and the hard mark
  are its defaults. ADR `the-harness-fits-the-model` measures them on
  the models of the owner.

## Revision: no key sets the window (2026-12-13)

The key `[model] window` is retired. A fleet agent once had `window = 1`
in its config. The cap came out at 3 bytes, compaction turned off, and
each op stopped full before any model call. The owner also read the key
beside `window`, the transcript bound in messages, and the pair was
confusing. The window is a fact of the model, so no key sets it now:

- The window comes from the model list of OpenRouter or the table of lg.
- A named model that neither knows gets one million tokens, as the
  owner chose: most current models have that window. The engine payload
  cap still bounds the request cap. A model with a smaller window that
  neither list knows needs `max_request_bytes`.
- `lg serve` still reads an old config with the key, so an agent starts.
  It logs a warning and ignores the value.
- The JSON Schema leaves the key out, so the config form of zerg no
  longer shows it after a schema regen.
- `max_request_bytes` still bounds the cap for a model that needs it.

## Revision: the window is the input that the model takes (2026-12-28)

An assay ran `lg run` against a provider that counts tokens (issue #766).
It found two wrong windows. Mark chose to correct them and to keep three
bytes a token.

- **GPT-5 takes 272,000 tokens of input.** Its window of 400,000 also holds
  128,000 tokens of answer. OpenAI and OpenRouter give the sum. So with a cap
  for 400,000, dense tool output such as `ls -lR` passed the limit before the
  soft mark. The table now holds the input alone. For a GPT-5 model of 400,000
  tokens or more in the list, lg takes 128,000 off. GPT-5.4, 5.5 and 5.6 have
  1,050,000 tokens by the same rule, so 922,000 of input. Their mini and nano
  models stay at 272,000.
- **Claude has one million tokens from 4.6 on.** The table gave 200,000 to
  each `claude-` model. So with `--model claude`, the cap was 600 KB, and the
  soft mark came near a seventh of the window. Older models keep 200,000.
- **The engine still bounds the cap.** Three bytes for each of a million
  tokens is 3 MB, over the 2 MiB of the engine. So the cap for a current
  Claude model is 2 MiB: the soft mark is near 1.26 MB and the reset near
  1.68 MB. Anthropic counts about 2.5 characters a token, so these are about
  500,000 and 670,000 tokens. Both come before the window is full. A long op
  sends larger requests than before. `max_request_bytes` lowers them.
- **Dense numbers still pass the cap.** Numeric CSV holds 1.2 to 1.6 bytes a
  token, so a long op that reads only that can end as `window_full` on a
  128,000 window. Side threads, `sweep`, jobs and reads in parts keep such
  data out of the conversation. So the three bytes stay.
