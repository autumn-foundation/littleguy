# ADR: A linter for prompts

## Status

Accepted, 2026-12-24. Mark sent the spec of a prompt linter that one of
his agents wrote, and its MVP is built here. The rules changed where their
sources did not hold (see Context).

## Context

A prompt has bugs that a program can prove: a clock before the static text
breaks the provider cache, and a tool can name a choice that its schema
does not hold. Nothing here looked for them, except a few tests that each
pin one case. The skill gate (ADR `a-skill-proves-its-gain`) measures what
a text does, but each measure costs model calls.

The spec asks for Clippy, not Grammarly: no model, no score and no
rewrite. Each rule carries its evidence, and a rule that is wrong in more
than about 10% of its findings goes.

### The sources

Each source of the eight rules was read. Several did not show what the
spec said:

| Rule | The spec cites | What the source shows | The rule rests on |
|---|---|---|---|
| `CACHE001`, `CACHE002` | "up to 98% of input is cache reads", no source | Not found | arXiv 2610.34817: 120 real cache fixes, with volatile values, reordered prefixes and unstable serialization. arXiv 2601.06007 |
| `SEC001` | ASPI (2605.17324) | Attacks through clarifying questions. It tests neither the system role nor delimiters | arXiv 2403.14720: marks around outside text cut attack success from over 50% to under 2% on GPT models |
| `STRUCT001` | Freehand (2612.02442): 150 to 250 words win by 5.1 points at 49% lower cost | One prompt of about 200 words, 45% lower cost, and the tools changed with the prompt. On three weaker models the long harness wins | arXiv 2602.11988: context files cost 20% more. Files from developers gain 2.4%, which is not significant. arXiv 2505.16944: over 6,000 words, almost no answer follows every rule |
| `STRUCT002` | AgentIF (2505.16944) | Conditions are harder to follow. It does not test nesting | The same, and arXiv 2611.04367: conditional rules are followed less often than direct ones on 3 of 4 agents |
| `STRUCT003` | Semantic Gravity Wells (2601.08070) | One 7B model told not to say one word | arXiv 2611.04367: prohibitions are followed less often than direct rules on 2 of 4 agents |
| `STRUCT005` | "models obey stale constants 94% of the time", no source | Not found | arXiv 2611.22525: skills that keep values lose more after a change in 2 of 4 settings, and no more in the other 2 |
| `TOOL001` | None | | JSON Schema itself |

Another number of the spec is about images: UniGenBench++ (2510.18701)
measures text-to-image prompts. Its longer English prompts score 5.2
points higher on matched checks.

So the four structure rules are weak leads. Their bounds, 350 words, four
conditions and 40%, are ours. No paper sets them.

## Decision

- **A crate of its own, `littleguy-lint`, with the binary `lg-lint`.** The
  library knows nothing of littleguy, so zerg can call it in process.
  `lint` checks a bundle, `compare` checks two renders, and `lint_text`
  checks one text with no tools and no skills.
- **The bundle is one list in the order of the request.** The spec had a
  static list and a volatile list. Two lists cannot show a volatile part
  that comes too early, which is what `CACHE001` looks for. Each part names
  its role, how it changes and who wrote it.
- **`CACHE002` needs two renders.** One render cannot show an unstable
  order. A list that is not sorted can be stable: littleguy sends the core
  tools first.
- **Only a proof is an error.** `CACHE001`, `CACHE002`, `SEC001` and
  `TOOL001` are errors, and `lg-lint` exits with 1. The rest are warnings.
  A template hole counts only when it closes and holds template syntax:
  `{date}` and `{now:%Y}`, not `{date: string}`, which is an output shape.
  `CACHE001` reads no hole in a code block, because it can be an example.
  `SEC001` does: a fence is a common way to wrap outside text, and it does
  not hold that text. A property is required by its text only when the text
  has no condition: "Required when `id` is empty" is right to stay out of
  `required` (issue 679).
- **`compare` reports an unstable prefix, not each cache miss.** It finds a
  static part with another text, place or role, and tools in another order
  or as other bytes. A tool or a part that comes or goes also misses the
  cache, but it is a real change of the prompt, so `compare` says nothing.
- **A bundle with another key does not read.** A raw API request holds its
  prompt in `system` and `messages`. A check that skips them would pass a
  prompt that nobody read.
- **`TOOL001` does not ask for a `required` list.** A tool with only
  optional fields needs none. The rule fires when the text says "required"
  and the schema does not, when `required` names no property, when the text
  lists closed choices that the schema does not hold, and when a prompt
  names a tool that the model does not have.
  Outside a charter a name of one word does not count: "the `jq` tool" is
  a program.
- **A finding has a stable rule id and a byte span**, so a page can mark
  the text and give its own words for the rule.
- **`<!-- lg-lint: allow(STRUCT002) -->` turns a rule off** for its line
  and the next line with text. For a finding about a whole text it works
  from anywhere. Outside text allows nothing.
- **A test lints the real request** of a daemon on `lg.toml.example`, and
  compares the requests of two messages. A file cannot show a bug of the
  assembly.
- **No proof in Verus.** The linter gives advice and guards no state.
  Property tests hold the one invariant that a caller needs: a span is a
  place in the text of the owner.

## The false positives

Each finding was read by hand, on 2026-12-24. "Ours" is the default system
prompt, the fleet prompt of zerg, the guide of the metaskill, the
`CLAUDE.md` and `AGENTS.md` files of six repositories and the two skills
in them: 14 texts. "Others" is 52 skills of another vendor.

| Rule | Ours | Others | Changed after the first run |
|---|---|---|---|
| `STRUCT001` | 0 | 0 | No |
| `STRUCT002` | 0 | 1, right | It fired on three conditions: 4 findings, 2 of them wrong. It needs four now |
| `STRUCT003` | 0 | 0. The highest share is 21% | No |
| `STRUCT005` | 2, right | 0 | It fired on each version: 22 findings on ours, about 20 of them wrong, such as "since 0.7.0". It reads a claim about now, and no code, quote or front matter |
| `SEC001`, `CACHE001` in a text | 0 | 0 | No |

The real request of a daemon on `lg.toml.example`, with each tool in the
request, has no error, and neither has the change between two messages.

So nothing that is left is wrong, but there are only three findings, and
the rules were tuned on the same texts. This does not show a rate under
10%. A rule that is wrong on new text goes, or its bound moves.

Two were wrong on new text the same day (issue 679), and both were errors:
`CACHE001` on an output shape, and `TOOL001` on a condition. The Decision
has their new bounds. Each one now misses some real bugs, such as "Required.
Send it when the user asks", because an error needs a proof.

## Not built

- The other rules of the spec, a local embedding pass and SARIF output.
- The check in `propose_skill`. The spec waits for the noise to be tuned
  out, and our own skills are too few to show that.
- The tools of zerg. Its gateway builds its own schemas.
