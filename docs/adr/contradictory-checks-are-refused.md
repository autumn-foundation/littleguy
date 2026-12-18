# ADR: Contradictory checks are refused

## Status

Accepted, 2026-12-18. Mark picked the substring rule over exact
opposites. It amends [ADR: a skill proves its gain](a-skill-proves-its-gain.md)
and [ADR: a prompt edit proves itself](a-prompt-edit-proves-itself.md):
the checks of a case must be able to pass together.

## Context

A check is `{"contains": text}` or `{"absent": text}`, matched in any
case. A trial scores the share of checks that pass, and a tie counts as
a gain.

A case can ask for text that it also forbids. The task `Reply OK` with
`[{"contains": "OK"}, {"absent": "ok"}]` scores 500 on every answer: `OK`
earns the first check, any other answer the second. Five trials with the
skill and five without tie at 500, and the gate reports `gain`. The
trials cost money and the verdict says nothing.

The defect shows in the checks alone, before any model call.

## Decision

**`skill_gate::refusal` refuses a case with a `Contains` check and an
`Absent` check that no answer passes together.** The test is the one
that `Check::passes` makes, and nothing more:

```rust
fn conflicts(required: &str, forbidden: &str) -> bool {
    required.to_lowercase().contains(&forbidden.to_lowercase())
}
```

- **Sound.** When it holds, an answer that holds `required` holds
  `forbidden` too, since a part of a part is a part. The two checks never
  pass together.
- **Complete for a pair.** When it does not hold, the answer `required`
  passes both checks.
- **Complete for a case.** When no pair conflicts, one answer passes
  every check: each required text, joined by a character that no
  forbidden text holds. A forbidden text in that answer would lie inside
  one required text, and that is a pair. So three checks never conflict
  unless two of them do.

So a case is refused exactly when no answer can earn full credit. The
rule covers equal opposites (`OK` and `ok`, a constant score) and nested
ones (`OK` and `K`, a score capped below full).

The reason names positions and never the texts:
`case 2: check 3 requires text forbidden by check 1, so no answer passes both`.
The prompt paths check one case at a time and say "the case" in place of
"case 1".

**Every intake path meets it.** Skill drafts and metaskill edits read
their evals through `plans::parsed_evals`, and prompt cases, saved or
drafted by a model, through `daemon::prompts`. All three call `refusal`.
The `evals` schema of `propose_skill` says that an absent text must not
be part of a contains text of the same case.

**Checks are compared only within one case.** Opposite checks in two
cases are two questions.

**Stored cases stay as they are.** Nothing reads them through `refusal`,
so a rerun of a kept skill runs its old cases unchanged.

## Alternatives

- **Exact opposites only.** Refuse only equal texts. It catches the
  constant score, but a nested pair still caps every answer below full,
  so the case can never show a clean pass. The rule is no smaller in
  code.
- **Change the scoring or the tie policy.** It touches the proved
  arithmetic and `a_tie_gains`, and it spends the trials before it
  notices anything.
- **Warn and accept.** The trials still run and the gain still counts.

## Consequences

- A deliberate partial-credit rubric must split its two checks into two
  cases.
- The proof of the rule is the argument above. Verus cannot read
  `str::to_lowercase`, so no mirrored proof binds it. Property tests call
  `Check::passes` itself: when the scorer changes, they fail.
- A case that always passes, such as an `absent` check of text that no
  answer holds, still ties both arms at 1000. No check of the text can
  see it. That is a question for the tie policy, not for intake.
