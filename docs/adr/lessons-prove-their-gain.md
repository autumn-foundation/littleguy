# ADR: Lessons prove their gain

## Status

Accepted, 2026-12-19. Mark asked for it: lesson drafts of zerg get
evals, as skill drafts do. It follows ADR `a-skill-proves-its-gain` and
serves zerg ADR `upstreams-keep-their-lessons`. Roadmap entry
[lessons-prove-their-gain](../roadmap/lessons-prove-their-gain.md).

## Context

zerg keeps numbered lessons per upstream MCP server of an owner. Its
gateway hands the lessons of a tool to an agent before the first call of
that tool (zerg ADR `upstreams-keep-their-lessons`). An agent proposes a
lesson, and the owner accepts it.

A self-written skill can make an agent worse, so a skill draft proves a
gain before the owner accepts it (ADR `a-skill-proves-its-gain`). A
lesson is the same kind of text, written by the same kind of agent. The
owner decided that it must prove its gain the same way.

The eval runner of lg evaluates only its own skill drafts. The two arms
of a skill draft differ in the skills folder that a trial reads. A
lesson does not reach the agent through lg: the gateway of zerg serves
it. A trial calls the gateway with the normal token of the agent, so the
gateway cannot tell which arm should get the lesson.

## Decision

**zerg asks lg to run the evals of a lesson draft, and the gateway makes
the difference between the arms.**

- **Three owner requests.** zerg sends them through the owner hook.
  - `run_lesson_evals` takes the key of the draft (1 to 64 bytes of
    `a-z`, `0-9` and `-`), a null hypothesis, the eval cases, the
    `with_meta` and `without_meta` maps and a reason. The cases follow
    the rules of `propose_skill`, so a case whose checks can never all
    pass is refused. Each meta key and value is non-empty and holds no
    control character. A key holds no `=` and is not a field of the
    trace context. Two equal maps are refused, since the gateway could
    not tell the arms apart. It queues a run with the subject `lesson`
    and the name `lesson:<key>`. A skill name has no colon, so no skill
    shares it. A new run of the same lesson supersedes its open run.
  - `lesson_evals` reads the runs of a lesson, newest first, with their
    cases and trials. It changes nothing.
  - `cancel_lesson_evals` supersedes the open run of a lesson. A lesson
    with no run answers with no runs.

  Each answers with `lesson_evals`: the runs in the shape of the eval
  runs of the Skills listing.
- **The arms differ in `_meta`.** Both arms of a lesson run read the
  skills folder of the agent as it is. Each trial passes the map of its
  arm to `lg run --trial --mcp-meta KEY=VALUE`. Every MCP `tools/call`
  of that trial carries the fields in its `_meta`, beside the trace
  context. zerg signs the marker, and its gateway serves the lesson to
  the `with` arm only. lg never reads the marker.
- **`--mcp-meta` needs `--trial`.** An agent that serves the owner never
  sends a marker. A key of the trace context, such as `traceparent`, is
  refused at the parse, before any call.
- **The rest is the run of a draft.** The trials per arm, the alternation
  of the arms, the daily trial cap, the pin of the config and the
  verdict of `littleguy_core::skill_gate` are those of a skill draft.
  With the evals off, the run ends `off`. A lesson run has no vet, since
  zerg vets its side.
- **The run keeps its metas.** A nullable JSON column, `trial_meta`,
  holds the null hypothesis and both maps (store schema 35). A run that
  stops at the cap or with the daemon, or that starts again on a new
  model or basis, goes on with the same metas. The newest run of each
  lesson stays past the bound of the eval log, so zerg can still read
  its verdict.
- **No new cap.** The cases take the limits that `propose_skill` cases
  have. The meta maps take no new count or length bound.

Lesson evals ride the `skills` feature. A build without it answers each
lesson request with an error that names the feature.

## Consequences

- zerg needs no runner of its own. It reads the verdict with
  `lesson_evals` and shows it beside the draft.
- The gateway decides what each arm sees. A gateway that ignores the
  marker serves both arms alike, and the run shows no gain.
- A trial still calls the real upstream through the gateway, read-only as
  every trial is. The spend lands on the agent, as for a skill draft.
