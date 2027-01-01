# ADR: Everything runs on a laptop

## Status

Accepted, 2026-12-31. Mark: "if I do cargo build all features on little guy
on my laptop, I should be able to run everything". And: "we can build
extensibility points so things work on zerg, but like with reflexes, the zerg
part should live in zerg."

## Context

littleguy is a personal agent, and zerg runs a fleet of them. Parts of zerg
grew inside littleguy, because a feature of a fleet needs both halves and the
half here was the shorter way. On 2026-12-31:

- `[projects]` does not parse without the San Mateo proxy of zerg. So no
  coding in a repository works on a laptop.
- The mutant gate and `run_code` in a project run only on a project Sprite.
- The prompt coach and the evals of a lesson have no caller but zerg.
- `lg-brain` serves only zerg.

Nothing failed when such code landed. Every test ran with a fake zerg.

## Decision

- **Every feature of littleguy runs on a laptop, with no control plane.**
  `cargo build --all-features` on Linux or on a Mac gives an `lg` whose parts
  all work.
- **A control plane plugs in at a general extension point.** The point has
  neutral names, a written contract and a use without the control plane. The
  rules, the texts and the limits of zerg live in zerg.
- **`cargo xtask boundary` stops new ties.** It counts the lines of `crates/`
  that name zerg or a Sprite, and fails when a change has more of them than
  its base. The code that waits to move is listed in `WAITING`, where a fix
  still lands. That list only shrinks.
- **`cargo xtask laptop` runs the promise.** It builds all features and starts
  `lg serve` on `docs/config/laptop.toml`. CI runs it on macOS. A test fails
  when a config section is not in that file. `NOT_YET` names the ones that
  cannot start yet: `chat_relay` and `scripts`. `projects` left it with ADR
  `projects-with-your-own-account`.

## Options

| Option | Result |
|---|---|
| A rule in `AGENTS.md` only | Rejected. A rule that nothing checks gets missed. |
| A committed count per file | Rejected. Parallel branches conflict in it. The base commit already holds the count. |
| A ban on the words with no list | Rejected for now. A fix to the project Sprites could not land until they move. |
| A count against the base, and a start on a Mac | Accepted. |

## Consequences

- The word check finds a name, not a design. Code that only a fleet can use
  passes when it names neither zerg nor a Sprite. A review still asks: what
  does this do on a laptop?
- The start checks that each section loads. It does not run each tool.
- A test or a comment that needs an example name takes another one.
- The moves follow, one pull request each: projects with the GitHub connection
  of the owner, the project Sprites, the mutant gate, the coach, the lesson
  evals, the neutral names, and `lg-brain` last.
