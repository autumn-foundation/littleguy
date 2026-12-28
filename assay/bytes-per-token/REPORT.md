NON-PRODUCTION. NEVER MERGE. Report of a Prospect assay, 2026-12-28.

# ⛏️ Prospect: do three bytes a token keep an op under the window of the model? (kill: 10 of 10 CSV ops lost vs a line of 5)

## 🏁 Verdict

**Kill, on one class.** With the shipped cap, an op that reads numeric CSV
outgrows a 128k window in 10 of 10 runs, under all four tokenizers. A real
refusal ends it as `window_full` and the work is lost. The seven other everyday
classes lost none of 70 ops, at 33% to 84% of the window.

**GPT-5: kill.** Its listed window (400,000) is not what it takes as input
(272,000). CSV lost 5 of 5 ops and `ls -lR` 4 of 5, vs a line of 3.

The premise of the ADR holds for `o200k_base` on English and Rust:
3.6 to 3.9 bytes a token. It does not hold for current Claude models:
Anthropic states 1M tokens is about 2.5M characters.

## 🎯 Question and decision

Question, decision, lines and conditions: `PREREGISTRATION.md`, commit
fc0e3815, before any token count. Two amendments, neither moves a line: the
provider flag (the smoke control caught that `--model openai` never reads the
model list) and an optimized build for the GPT-5 arm. Decider: Mark.

## 📊 Assay

296 ops, none left out. An op is lost when one of its requests holds more
tokens than the window.

### Shipped cap, window 128,000 (the verdict), and the edge classes

| class | ops | o200k lost | cl100k lost | tekken lost | deepseek lost | peak % of window, o200k/cl100k/tekken/deepseek | o200k bytes a token at peak | resets an op |
|---|---|---|---|---|---|---|---|---|
| lockfile | 10 | 0 | 0 | 0 | 0 | 56 / 56 / 69 / 61 | 2.98 to 3.02 | 2.8 |
| json | 10 | 0 | 0 | 0 | 0 | 44 / 44 / 47 / 51 | 3.78 to 4.27 | 3.0 |
| prose-en | 10 | 0 | 0 | 0 | 0 | 44 / 44 / 46 / 45 | 3.81 to 3.89 | 2.0 |
| rust | 10 | 0 | 0 | 0 | 0 | 45 / 45 / 49 / 48 | 3.64 to 3.86 | 2.2 |
| csv | 10 | 10 | 10 | 10 | 10 | 134 / 134 / 153 / 135 | 1.22 to 1.3 | 2.0 |
| git-log | 10 | 0 | 0 | 0 | 0 | 51 / 51 / 59 / 52 | 3.15 to 3.43 | 2.0 |
| zh | 10 | 0 | 0 | 0 | 0 | 49 / 68 / 57 / 43 | 3.35 to 3.53 | 2.0 |
| ls | 10 | 0 | 0 | 0 | 0 | 69 / 69 / 84 / 68 | 2.39 to 2.54 | 2.1 |
| ru | 10 | 0 | 0 | 0 | 0 | 33 / 46 / 39 / 36 | 4.55 to 5.62 | 2.0 |
| ja | 10 | 0 | 0 | 0 | 0 | 43 / 56 / 44 / 41 | 3.84 to 3.95 | 2.0 |
| x-hexdump | 10 | 0 | 0 | 10 | 0 | 98 / 98 / 124 / 97 | 1.7 to 1.75 | 2.0 |
| x-base64 | 10 | 9 | 9 | 10 | 9 | 106 / 111 / 118 / 108 | 1.58 to 1.61 | 2.0 |

Both controls (`prose-en`, `rust`) lost none, so the run is valid. The soft
mark does the work: no request passed 57% of the cap in bytes on
the shipped arm, which is why text of 2.4 bytes a token still fits.

### Alternative: 2 bytes a token, window 128,000

| class | ops | o200k lost | cl100k lost | tekken lost | deepseek lost | peak % of window, o200k/cl100k/tekken/deepseek | o200k bytes a token at peak | resets an op |
|---|---|---|---|---|---|---|---|---|
| lockfile | 10 | 0 | 0 | 0 | 0 | 42 / 42 / 51 / 46 | 2.99 to 3.04 | 4.2 |
| json | 10 | 0 | 0 | 0 | 0 | 31 / 31 / 34 / 36 | 3.7 to 4.41 | 4.2 |
| prose-en | 10 | 0 | 0 | 0 | 0 | 29 / 29 / 30 / 30 | 3.78 to 3.9 | 3.6 |
| rust | 10 | 0 | 0 | 0 | 0 | 33 / 33 / 35 / 35 | 3.61 to 3.82 | 3.8 |
| csv | 10 | 0 | 0 | 0 | 0 | 87 / 87 / 99 / 87 | 1.26 to 1.29 | 3.4 |
| git-log | 10 | 0 | 0 | 0 | 0 | 35 / 35 / 41 / 36 | 3.14 to 3.43 | 3.8 |
| zh | 10 | 0 | 0 | 0 | 0 | 33 / 45 / 38 / 29 | 3.24 to 3.61 | 3.8 |
| ls | 10 | 0 | 0 | 0 | 0 | 46 / 46 / 56 / 45 | 2.41 to 2.58 | 3.7 |
| ru | 10 | 0 | 0 | 0 | 0 | 24 / 31 / 28 / 25 | 4.27 to 5.65 | 3.4 |
| ja | 10 | 0 | 0 | 0 | 0 | 28 / 36 / 29 / 27 | 3.83 to 3.91 | 3.6 |

It loses none, but Tekken CSV peaks at 99% of the window. It costs 1.6 more
resets an op on each control, and prose then uses 29% of the window.

### GPT-5: listed 400,000, takes 272,000

Only the `o200k` column is GPT-5. The others show the same gap on other
tokenizers.

| class | ops | o200k lost | cl100k lost | tekken lost | deepseek lost | peak % of window, o200k/cl100k/tekken/deepseek | o200k bytes a token at peak | resets an op |
|---|---|---|---|---|---|---|---|---|
| git-log | 5 | 0 | 0 | 0 | 0 | 78 / 78 / 91 / 81 | 3.18 to 3.31 | 2.0 |
| csv | 5 | 5 | 5 | 5 | 5 | 195 / 195 / 236 / 195 | 1.27 to 1.36 | 2.0 |
| ls | 5 | 4 | 5 | 5 | 3 | 105 / 105 / 129 / 103 | 2.39 to 2.52 | 2.0 |
| lockfile | 5 | 0 | 0 | 5 | 0 | 85 / 84 / 105 / 93 | 2.96 to 2.96 | 3.0 |
| zh | 5 | 0 | 0 | 0 | 0 | 74 / 99 / 86 / 64 | 3.39 to 3.43 | 2.0 |
| ja | 5 | 0 | 0 | 0 | 0 | 65 / 84 / 66 / 61 | 3.84 to 3.89 | 2.0 |
| ru | 5 | 0 | 0 | 0 | 0 | 47 / 66 / 55 / 51 | 5.33 to 5.63 | 2.0 |
| json | 5 | 0 | 0 | 0 | 0 | 63 / 63 / 69 / 74 | 3.86 to 4.29 | 3.0 |
| rust | 5 | 0 | 0 | 0 | 0 | 68 / 68 / 72 / 72 | 3.67 to 3.81 | 2.0 |
| prose-en | 5 | 0 | 0 | 0 | 0 | 66 / 66 / 68 / 67 | 3.82 to 3.84 | 2.0 |
| x-hexdump | 5 | 5 | 5 | 5 | 5 | 152 / 152 / 191 / 151 | 1.65 to 1.7 | 2.0 |
| x-base64 | 5 | 5 | 5 | 5 | 5 | 163 / 171 / 182 / 167 | 1.53 to 1.55 | 2.0 |

### Check on the "lost" rule

Three CSV ops and three Rust ops ran against a provider that refuses over
128,000. Each CSV op exited 1 with `window_full` after 6 to 15 rounds. Each
Rust op ended normally.

### Exploratory, not in the verdict

More than half of the CSV corpus is a matrix of small integers, a dense case.
So the two halves ran apart, 5 ops each. Both lose every op.

| class | ops | o200k lost | cl100k lost | tekken lost | deepseek lost | peak % of window, o200k/cl100k/tekken/deepseek | o200k bytes a token at peak | resets an op |
|---|---|---|---|---|---|---|---|---|
| csv-float | 5 | 5 | 5 | 5 | 5 | 104 / 104 / 154 / 104 | 1.6 to 1.63 | 2.0 |
| csv-digits | 5 | 5 | 5 | 5 | 5 | 136 / 136 / 153 / 136 | 1.23 to 1.24 | 2.0 |

## What the verdict does not cover

- Claude. It has no public tokenizer, so no op was counted. By reading only:
  the table in `memory_room.rs` gives every `claude-` model 200,000 tokens, and
  Anthropic lists 1M for each model from 4.6 on, `claude-opus-5-5` (the default
  of lg) included. So the cap is 600 KB, and the soft mark of 360 KB comes near
  144k of 1M tokens. That loses no op. It hides and resets early.
- Whether a model does worse work after a reset.

## Options for the decision

1. **Correct the two windows.** GPT-5 to its input limit, and Claude 4.6 and
   later to 1M. For a listed model, `context_length` less the output limit is a
   candidate rule, not checked across the list. This does not fix CSV.
2. **Learn the ratio (recommended).** Each answer reports its prompt tokens. The
   masking wrapper knows the bytes it sent. So the soft mark can use the
   measured bytes a token of this conversation, and 3 stays as the first guess.
   Not built or measured here. This harness is its test: 0 of 10 CSV ops
   lost, and no more resets on the controls.
3. **Set the constant to 2.** One line and its proof. Zero lost here, with 1%
   of room in the worst cell, and more resets for everyone.

Gates for the build: the Verus mirror of `window_cap` (option 3), the cache
tests of the mask, and Bolt for the extra count in each request (option 2).

## 🔍 Prior art

See `PREREGISTRATION.md`. Added during the run:
[Claude models overview](https://platform.claude.com/docs/en/about-claude/models/overview.md)
(windows, 1M tokens is about 2.5M characters),
[GPT-5 input limit](https://community.openai.com/t/huge-gpt-5-documentation-gap-flaw-causing-bugs-input-tokens-exceed-the-configured-limit-of-272-000-tokens/1344734)
(a user report with the error text, no staff answer),
[Opus 4.7 tokenizer](https://openrouter.ai/blog/insights/opus-47-tokenizer-analysis/).

## 🧪 Apparatus and stubs

The real `lg run` on the host sandbox, and `fake.py`, a provider that counts.

- The model is a script: one `run_code` call a round, 4 to 60 KB each. Parallel
  calls would make larger jumps, so real peaks can be higher.
- The count leaves out the chat template of each vendor, except 4 tokens a
  message. It is a floor.
- No answer text, no thinking tokens, and notes of a few words.
- Chinese, Japanese and Russian are man pages with the markup cut out.
- `lg serve`, channels, memory and streams of real vendors are not covered.
- One window (128,000) for the verdict. Other windows are not measured.

## 🔬 Reproduce

Vocabularies: `o200k_base` and `cl100k_base` from the crate tiktoken-rs 0.12.1,
`tekken_240911.json` from mistral-common 1.13.1, `tokenizer.json` from
deepseek-tokenizer 0.3.0, saved as `o200k_base.tiktoken`, `cl100k_base.tiktoken`,
`tekken.json` and `deepseek.json`. Python: tiktoken 0.14.0, tokenizers 0.23.3.
Man pages: Ubuntu noble `manpages-zh`, `-ja`, `-ru`, unpacked to `<man>/zh`, ...
CSV: `sklearn/datasets/data` of scikit-learn 1.10.0.

```sh
CARGO_PROFILE_DEV_OPT_LEVEL=1 cargo build -p littleguy
cd assay/bytes-per-token
python3 -I corpus.py <repo> <man> <csv> <corpus>
python3 -I run.py <lg> <corpus> <vocab> <work> ship prose-en,rust,lockfile,json,csv,git-log,ls,zh,ja,ru 1 10 > ship.jsonl
python3 -I run.py <lg> <corpus> <vocab> <work> two  <same classes> 1 10
python3 -I run.py <lg> <corpus> <vocab> <work> gpt5 <same classes> 1 5
python3 -I run.py <lg> <corpus> <vocab> <work> refuse csv,rust 1 3
python3 table.py 128000 ship.jsonl
```

The `git-log`, `ls`, `json` and `lockfile` corpora come from the machine and
the commit, so their bytes differ on another one.
