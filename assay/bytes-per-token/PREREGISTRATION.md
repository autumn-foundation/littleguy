NON-PRODUCTION. NEVER MERGE. Apparatus of a Prospect assay, 2026-12-28.

# Pre-registration: does three bytes a token keep an op under the window?

No token count was taken before this file was committed. The tokenizer files
and the corpora were downloaded and listed, not measured.

## Question (falsifiable)

ADR `the-window-of-the-model-bounds-the-op` caps a request at
`window * 3` bytes of JSON and says "The bytes per token are a guess."
**When `lg run` reads tool output of an everyday kind until its window is
full, does each request stay within the window of the model, so that the
soft mark (60%) and the reset (80%) come before the provider refuses?**

## Decision that depends on it

Mark decides on `BYTES_PER_TOKEN` (`crates/littleguy-core/src/compaction.rs`).
- Yes: the constant stays, and the "guess" line of the ADR gets its number.
- No: the constant changes, or lg treats `window_full` as a due reset.

## Conditions

- The real `lg` of main 3b972859, dev build, default features: `lg run`,
  `--model openai --base-url <fake>`, host sandbox as in the README section
  "A coding harness in a container", memory off. Defaults for compaction and
  masking.
- A fake provider on loopback. It lists its model with a `context_length`,
  so lg derives the cap itself. Each turn asks `run_code` to print the next
  chunk of the corpus. It answers a save turn with short notes. It ends the
  op when the op has read 2 x the cap of raw text. It never refuses, and logs
  the token count of each request under each tokenizer. An op is **lost**
  when one of its requests holds more tokens than the window, because a real
  provider refuses that request and the op ends `window_full`.
- Token count: text of each message, arguments of each call and the tool
  definitions, plus 4 a message. This is a floor on the real count, so an
  error favours "yes".
- Chunk size: log-uniform from 4 KB to 60 KB, by seed. Seeds 1 to 10.
- Arms at window 128,000: the shipped cap, and `max_request_bytes` = 2 bytes
  a token (256,000) as the alternative.
- Tokenizers, 4 vendors: `o200k_base` (OpenAI, from the crate tiktoken-rs),
  DeepSeek V3 (PyPI deepseek-tokenizer), Mistral Tekken 240911 (PyPI
  mistral-common), `cl100k_base` (older OpenAI) .
- GPT-5 arm: `context_length` 400,000, as OpenRouter lists it, while OpenAI
  takes 272,000 input tokens. Tokenizer `o200k_base`. Seeds 1 to 5.

## Content classes

- Controls: English prose (`docs/adr`), Rust code (`crates/`).
- Everyday: Cargo.lock, `cargo metadata` JSON, numeric CSV (scikit-learn),
  `git log --stat`, `ls -lR`, and man pages in Chinese, Japanese, Russian.
- Edge (reported, never in the verdict): base64, hexdump.

## Lines (they do not move)

Unit: one op. Cell: class x tokenizer, 10 ops, shipped cap, window 128,000.

- **Pursue (3 is right):** no everyday op lost in any cell.
- **Kill (3 is wrong):** some everyday class loses at least 5 of 10 ops under
  at least 2 of the 4 tokenizers.
- Between: undetermined, with the cells named.
- **GPT-5 line, its own verdict:** kill when some everyday class loses at
  least 3 of 5 ops against 272,000. Pursue when none is lost. Else
  undetermined.
- Validity: each control must lose 0 ops at window 128,000. If one does, the
  apparatus or the premise of the ADR is wrong, and it is reported first.
- The alternative "2 bytes a token" is recommended only when it loses 0
  everyday ops. Its cost is reported as extra resets on the two controls.

## Riskiest assumption, first

The soft mark hides old results at 60% of the cap, before the reset. So the
divisor alone does not say whether an op is lost. The first run tests this:
one Chinese op, end to end.

## Check on the "lost" rule

At least 2 lost ops run again with a provider that refuses over the window
with the 400 of OpenAI. `lg run` must fail with `window_full`.

## Containment, budget, time box

Branch `claude/project-thread-b7ytut` only. Loopback only. No model spend.
One day.

## Prior art

- ADR above and `compaction.rs`: "about 3.5 to 4 bytes per token", for
  English and code, no source given. No other measure in the repo, the issues
  or the assay ledger.
- arXiv 2601.11518: characters a token vary about tenfold across content, and
  a single heuristic is "overly simplistic". It does not measure JSON bytes
  or a harness that masks.
- OpenRouter, "Opus 4.7's New Tokenizer": prompts over 128K hold 1.73 native
  tokens for each 4 ASCII characters. That is about 2.3 characters a token.
  Claude has no public tokenizer, so this assay does not measure it.
- OpenAI community 1344734: GPT-5 refuses over 272,000 input tokens.

## Amendment 1, before any run of the assay itself

The smoke run used `--model openai`. That provider never reads the model
list, so lg took the default window of one million tokens and no soft mark
or reset came. The validity check caught it: the Rust control went to 242k
tokens. The runs use `--model openrouter`, the provider whose cap follows
the listed window. One fake process now serves every op, each on its own
path, to save load time. No line moved. The two smoke ops are in `smoke.jsonl`.

## Amendment 2, before any GPT-5 op ended

The GPT-5 arm ran over a minute an op on the unoptimized build (130 rounds
of up to 1.2 MB each). It was stopped with no op complete. It runs from the
start on the same source built with `opt-level = 1`. The edge classes run
last there. No line moved.
