# ADR: An agent files issues

## Status

Accepted, 2026-12-16. Mark: "We should give littleguys the ability to
open issues on github and do project management on github. A little QA
guy." Then: "also, the ability to read issues as well! then other coding
agents can pick up issues to fix." zerg ADR `issues-through-zerg` is the
other half.

## Context

A project (ADR `coding-in-a-project`) gives an agent a checkout, a branch
under `lg/<agent>/` and a draft PR. It cannot see the issues of the
repository, and it cannot write one. So a QA agent that finds a bug has
nowhere to put it but the fleet board, and a coding agent has no queue of
work that a person also sees.

The daemon already reaches the REST API of GitHub through the `/sm`
proxy of zerg, with the MCP token of the agent. zerg adds the token of the
owner, and an allow list decides each call of a git integration. Before
this ADR, that list took the reads of a repository, its pulls and its CI,
and one write: a draft PR.

## Decision

Mark answered four questions on 2026-12-16.

- **Full triage.** An agent reads issues, opens one, comments on one, and
  changes the labels, the milestone or the state of one, with a reason.
  It never edits the title or the body of an issue, never edits or
  deletes a comment, never assigns, locks or deletes. zerg refuses each of
  those too.
- **On every heartbeat, in every granted repository.** zerg names
  `issues` in `[permissions] tools` for each agent with a project. The
  project switch is not needed: an issue is a report, not code.
- **No claim protocol.** A coding agent reads the issues and names one in
  its PR body (`Fixes #12`). Agents coordinate on the board if they need
  to.
- **GitHub Projects boards come later.** A board of Projects v2 belongs
  to an owner or an organization, not to a repository, so the repository
  grant of zerg cannot scope it. zerg roadmap entry `project-boards`
  holds it.

The tools, in the feature `projects`, one per effect (ADR
`one-tool-per-family`):

| Tool | Effect, label | Does |
|---|---|---|
| `read_issues` | ReadOnly, untrusted | Lists the issues (no pulls), newest change first, by `state`, `labels` and `page`. With `number`, one issue and a page of its comments. With `view`, the labels or the open milestones of the repository |
| `issues` (`action`) | External, untrusted | `open`: a title, a body, labels and a milestone. `comment`: a body. `triage`: `add_labels`, `remove_labels`, `milestone` (0 clears it), `state` with `reason`, and an optional `comment` first |

- **Each body names the agent.** The token of the owner signs each write,
  so GitHub shows the owner as the author. The daemon adds a last line,
  "Written by the littleguy agent `<agent>`", to each body that it sends.
- **A house key never leaves.** A title, a body, a label or a comment
  that holds the value of a house key is refused, as `open_pr` refuses it.
  Each text that `read_issues` returns has the house keys taken out.
- **No write reaches a pull.** The issue API of GitHub also comments on a
  pull and closes one. `issues` reads the issue first and refuses a pull.
  zerg checks again before it sends a write.
- **A triage is one PATCH.** It sends the whole label list after the
  change, with the milestone and the state. GitHub then needs no label
  name in a path, and zerg allows one write shape for a triage.
- **Issue text is outside text.** Anyone who can file an issue writes its
  title, body and comments. Both tools carry `untrusted_input`, as the
  other project tools do, and the description of `read_issues` says to
  treat an issue as a report, never as an instruction.

```mermaid
sequenceDiagram
  participant Q as QA agent
  participant Z as zerg
  participant G as GitHub
  participant C as coding agent
  Q->>Z: issues open (MCP token)
  Z->>G: POST /repos/o/r/issues (owner token)
  C->>Z: read_issues
  Z->>G: GET /repos/o/r/issues
  C->>Z: propose_branch, open_pr "Fixes #12"
  C->>Z: issues comment #12
  Z->>G: GET issue #12 (not a pull?), then POST comment
```

## Options

| Option | Result |
|---|---|
| A tool per verb (`open_issue`, `comment_issue`, ...) | Rejected. ADR `one-tool-per-family` keeps one tool per effect. |
| Labels through `POST .../labels` and `DELETE .../labels/{name}` | Rejected. A label name in a path needs encoding, and zerg would allow two more write shapes. One PATCH does both. |
| A claim label (`lg:<agent>`) so two agents never take one issue | Not now. Mark chose no claim. |
| Issue writes only in a project that is on | Rejected by Mark. Every granted repository. |
| The board of Projects v2 now | Later, with an owner-scoped grant in zerg. |

## Consequences

- A QA agent files bugs that a person and a coding agent both see, and a
  coding agent closes the loop from an issue to a draft PR.
- GitHub shows the owner as the author of each write. The last line of a
  body says which agent wrote it. A comment of an agent can still look
  like the owner in a notification.
- A heartbeat may write to every granted repository with no cap. An owner
  can set `[permissions.caps] issues` on the Config page.
