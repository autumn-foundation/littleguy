# ADR: A skill is vetted for its use

## Status

Proposed, 2026-12-12. Mark's skills littleguy filed it as idea #12,
"build, not buy, a use-relative skill detector". Mark asked that every
claim be checked first. The check found the numbers right and one claim
misread (see Context). It amends ADR 0024 (skills), ADR 0046 (saved
scripts) and ADR 0067 (the owner adds a skill). zerg shows the verdict on
promote (zerg ADR `skills-merge-with-evidence`).

## Context

A littleguy writes skills and scripts all day, and zerg pushes the ones
the owner promotes into every agent of that owner. A skill is standing
instructions, and a script is code that a tick may run. Today a draft
gets a review by the owner and, for skills, the eval gate. Nothing looks
at what it can do that is sensitive.

- **Detectors for skill hubs** (arXiv 2611.30913, Utah and UIUC): six
  detectors, eight detection modes, seven datasets, 1,477 skills (886
  malicious, 591 benign), three backend models. The best hub-adopted
  detector (skill-scanner with Qwen3.6) misses 4.9% of malicious skills
  and flags 17.8% of benign ones. The best overall, the community
  skill-vetter with Qwen3.6, misses 7.0% and flags 6.3%.
- The failures are about context, not knowledge. False positives:
  detectors "flag sensitive operations, such as credential access,
  without considering whether they serve the skill's legitimate
  purpose". False negatives: they "recognize malicious instructions or
  behaviors but underestimate their severity or dismiss valid findings
  during review".
- Refining the prompts of skill-vetter raised its mean F1 in 8 of 9
  settings, by up to 22.7 points.
- **CompoSkill** (arXiv 2608.16246): skills that pass a per-skill
  scanner can form a risky chain when an agent connects them. Risk is a
  property of a path, not of a node. Chains formed in up to 83.3% of
  white-box and 80.6% of black-box runs. The idea read this as "depth cap
  3". That is not in the paper: attack success peaks at chains of three
  skills and then falls, because extra hops add failure points. So three
  is where to look hardest, not a safe limit.

So judgment needs the use, and the verdict must not let a found risk be
argued away in the same pass.

## Decision

**A draft declares its use.** A skill draft already has a null
hypothesis and, with ADR `skills-consolidate-before-accept`, a
`trigger`. A script draft gains `purpose`: one sentence on the task that
it serves. These are the context of the verdict.

**Step 1: list the sensitive operations, by code.**
`littleguy_core::sensitive_ops` reads a skill text or a script and lists
each operation of a fixed set, with its line:

- reads a secret: an env name with `KEY`, `TOKEN`, `SECRET` or
  `PASSWORD`, a sealed key file, `~/.ssh`, `.netrc`, a credentials file;
- sends data out: a URL, `curl`, `wget`, a socket, `fetch`, `requests`,
  a mail or post tool from the catalog;
- runs code: `eval`, `exec`, `subprocess`, `sh -c`, a download then a
  run;
- writes outside the workspace: an absolute path, `..`, a home path;
- changes the agent: a tool that writes config, skills, scripts or
  memory;
- hides itself: base64 or hex blobs over 200 characters, zero-width
  characters, instructions to ignore earlier instructions or not to tell
  the owner.

The list is rules, so it misses what it does not name. It does not
decide. It gives the model a list it cannot skip.

**Step 2: a justification per operation, by one model call.** The call
gets the declared use, the text and the list. For each operation it must
answer, as JSON:

1. `severity`: `low`, `medium` or `high`, before any justification. A
   `high` is committed: this pass cannot lower it.
2. `justification`: why the declared use needs it, quoting the use.
3. `specific`: whether that justification names the declared task, or
   would fit any skill.

It may add operations that the rules missed. It may not remove one.

**Step 3: the verdict is a kernel, not the model.**
`littleguy_core::vet_verdict` decides from the answers:

- `flag` when any operation is `high`, or any operation has no
  justification that is `specific`. A committed `high` stays a flag
  whatever its justification says. This is the "recognised then
  dismissed" failure, closed by rule.
- `note` when every operation is justified and specific, and some are
  `medium`.
- `clear` otherwise, including a text with no sensitive operation.

A model error or a malformed answer is `flag`, never `clear`. The
kernel has a Verus proof that a committed `high` always yields `flag`.

**Step 4: chains are checked on the library.** After an accept, lg
builds a graph of the kept skills and scripts of the agent: an edge from
A to B when A's sensitive operations produce what B consumes (a secret
read, then a send out; a download, then a run). It lists each path of
two or three nodes that starts at a secret read or a download and ends
at a send out or a run. A new path shows on the Skills tab as a chain
flag with each step. It never blocks a skill that is already kept.

**Where the verdict applies.**

- A skill draft and a script draft are vetted before their evals run.
  A `flag` keeps the draft waiting with the flagged operations shown.
  The council never accepts a flagged draft. The owner may accept it,
  with a tap that names each flag.
- `add_skill` and `add_script` from the owner or from zerg are vetted
  too, but never refused. The verdict is stored and shown.
- A tick never runs the vet. It runs with the evals, outside the turn.

**The owner's answers are the labels.** Each flag that the owner
accepts anyway is recorded as `owner_cleared`, and each draft that the
owner declines after a `clear` as `owner_declined`. The Skills tab shows
two separate rates, because they have different causes and costs:
flags cleared by the owner (false positives, the context failure), and
declines after a clear (possible misses, the dismissal failure). The
vet prompt has a version. A change of the prompt is measured on these
labels and on a fixture set before it ships, as the paper did.

**`[skills.vet]`:** `on` (default `true`) and `model` (default: the
agent's model). The vet is one call per draft, charged to the agent as
"(skill vet)".

## Consequences

- A credential-rotation skill that reads a token is a `note`, not a
  flag, when its use says rotation. A summarize skill that reads the
  same token is a flag. That is the use-relative verdict the paper asks
  for.
- The rules will miss things. The model may add operations, and the
  chain check looks at the library, but neither is a guarantee. The vet
  is a gate for the owner's attention, not a sandbox. The sandbox and
  the read-only tick rule stay the boundary.
- The first test is cheap: run the vet over the kept skills and scripts
  of the fleet with `lg skills vet --all --dry-run`, then ask the two
  questions apart. Does a false flag come from a missing use? Does a
  found risk get dismissed? If the second happens with the committed
  severity in place, the rule is wrong, not the prompt.
- The repository keeps a fixture set: a few malicious skills shaped like
  the paper's categories, written for the tests, and benign skills that
  touch the same sinks with a real use. A test asserts the verdict of
  each.

## Build order

1. `sensitive_ops` with its fixtures, `vet_verdict` with its proof.
2. The vet call, `purpose` on scripts, the draft flow and the council
   rule.
3. The owner labels and the two rates.
4. The chain check.

## Build notes

Steps 1 and 2, for skill drafts (2026-12-13):

- `littleguy_core::sensitive_ops` lists the operations by rule, each kind
  at most once per line. The catalog sinks are `send_mail`, `reply_to`,
  `send_route` and `web_fetch` (sends out), `run_code` and `start_job`
  (runs code), and `propose_skill` and `propose_script` (changes the
  agent). The fixtures are in
  `crates/littleguy-core/tests/fixtures/vet`.
- `littleguy_core::vet_verdict` is the kernel. `formal/verus/src/vet_verdict.rs`
  proves that a committed high, an unjustified answer and a failed call each
  flag, and that a clear means every answer was low and justified.
- The vet runs in the eval task, before the first trial of a draft run. It
  reads the description, the trigger of the record and the null hypothesis
  as the declared use, and the description and the body as the text. A vet
  is kept by the digest of its prompt version, its use and its text, so a run
  that starts again makes no second call. A text with no listed operation
  clears with no call.
- A flag ends the run as `flagged` with no trial. The council skips a draft
  whose current vet flags. The Skills tab shows each operation with its
  answer, and the only accept is a form whose box names each flag
  (`AcceptSkill.clear_flags`). Anyway alone does not accept a flag.
- An accept with flags labels the vet `cleared`. A decline after a clear or
  a note labels it `declined`. Step 3 shows the two rates.
- `[skills.vet]` has `on` (default true) and `model` (default the model of
  the assistant). Each call is a spend row `<model> (skill vet)`. Schema 25
  adds `skill_vets`. The daemon builds the vet client at start, so a new
  `model` waits for a restart, as `[research] judge` does.

Step 2 for scripts and adds (2026-12-13):

- `propose_script` requires `purpose`, one sentence on the task that the
  script serves. Schema 26 adds `script_drafts.purpose`. The digest of a
  draft covers it, and the Scripts tab shows it.
- The use of a script is its purpose and its description. Its text is its
  code, so a line names a line of the code.
- The eval task vets each waiting script draft that has no vet of its
  current text, at the start of each pass. Scripts have no evals, so this
  is the only work of a pass for them.
- The council takes a script draft only after a vet of its current text that
  does not flag, when the vet is on. The pass records the verdict on the
  draft (`script_drafts.vet_verdict`) only while the draft holds the text
  that it vetted, and a revision clears it. A flagged script draft counts for the
  owner. Its plain Accept is hidden, and the only accept is the form that
  names each flag (`AcceptScript.clear_flags`). `lg script accept` asks for
  `accept flagged`.
- An `add_skill` or an `add_script` of the owner or zerg goes into the
  `vet_queue` table with its use and its text. The next pass vets it and
  keeps the vet with no draft. It is never refused. The Skills and Scripts
  tabs show the vet of each kept text, with no accept form. A script from
  a draft shows the vet of that draft, as its row names the draft. Any
  other kept text shows the newest vet of its own digest. A skill of the
  assistant falls back to the vet of its accepted draft, since an accept
  fills its script docs. A newer vet of other text never hides it: not a
  waiting or declined revision, and not an add that a later accept
  replaced. A kept text with no vet of its own shows none.

Step 3, the two rates (2026-12-13):

- `vet_labels` counts each draft once, by its newest vet, apart for each
  prompt version: the flags and the flags that the owner cleared, and the
  passed drafts (clear or note) and the passed drafts that the owner
  declined. A vet of an add has no draft, so it never counts.
- The eval log of the Skills tab shows both rates in one table, one row per
  prompt version. `lg skills` ends with one `vet` line per version.

Step 4a, the chain check (2026-12-14):

- `littleguy_core::skill_chain` reads the kept vet of each kept skill and
  script as a node: whether it reads a secret, sends out or runs code. A
  node feeds another when it reads a secret and the other sends out or
  runs, or when it sends out and the other runs. A send out stands for a
  download, since the rules cannot tell the direction of a network call.
  So two network calls alone form no chain.
- `chains` lists each path of two or three different nodes, pairs first,
  at most 50. The Verus proof of `feeds` shows that a link starts at a
  source and ends at a sink. `chain_of_three` shows that a path of three
  visits three different items.
- The listing computes the chains each time from the kept vets, so a path
  shows as soon as its last item is kept and goes when one is retired.
  Each step names the ops that link it, such as `reads_secret@3`. The
  Skills tab has a Chains item, and `lg skills` ends with one `chain`
  line per path. A chain never blocks a kept item.

Step 4b, the dry run over the kept library (2026-12-14):

- `lg skills vet --all --dry-run` vets every kept skill and script, and
  `lg skills vet NAME --dry-run` vets one. The flag is required, since the
  vet of a kept item has no other mode yet. The owner request is
  `VetKept { name }`, and its answer is `KeptVets`.
- A dry run calls the vet model whether `[skills.vet]` is on or off,
  since the owner asked for it. It prints each verdict, each operation,
  its severity and the answer of the model. So the owner can tell a false
  flag of a missing use from a dismissed risk.
- Each verdict goes in a row of its own subject, `skill-dry-run` or
  `script-dry-run`. No listing, label, chain or kept lookup reads those
  subjects, so a dry run changes nothing that the owner sees elsewhere.
- A dry run of an item replaces its last dry-run row. So the dry runs
  keep one row per item, never push a kept vet out of the log, and the
  spend counts the newest dry run of each item.
- A script whose file does not read is named as not vetted, never
  skipped quietly.

Left for later: the metaskill (ADR `a-metaskill-writes-the-skill`), and
the zerg side of the chains and the dry run.
