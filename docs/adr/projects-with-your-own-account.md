# ADR: Projects with your own account

## Status

Accepted, 2027-01-01. It is the first move of ADR
`everything-runs-on-a-laptop`. Mark approved the list of moves: "Yes, the
whole list".

## Context

`[projects]` refused to parse without `[san_mateo] remote`, because git went
only through the git proxy of zerg. So an `lg` on a laptop could not code in
a repository, although it already held what it needs: San Mateo in `lg` keeps
the GitHub account of the owner, and `[patches]` opens PRs with it.

Three more things broke on a laptop, and no test showed them:

- The name in the branches came only from a token of zerg, `zmcp.<agent>.`.
- GitHub refuses an API call with no `User-Agent`. San Mateo sends none, and
  zerg added one on the way. So `[api]` and `[patches]` had no name either.
- GitHub answers the read of a job log with a link to a storage host. San
  Mateo follows no redirect, and zerg read the link on the way.

## Decision

- **With no proxy, git reaches GitHub itself.** The URL is
  `https://github.com/<owner>/<name>.git`. The account of the integration of
  the project signs in, and the same account opens the PRs.
- **San Mateo gives the token to one git call at a time.** The daemon asks
  for it before each remote call, so a refresh happens in time. The token goes
  in the environment of that call as a basic password, which is what GitHub
  takes. It is in no file, no argument, no log and no tool answer. The trait
  `projects::login::Accounts` is the only way to it, and only the git module
  calls it.
- **The token goes to GitHub only.** The integration must be of the provider
  `github`, `github-app` or `github-pat`. The config has no other git host for
  an account, so no config sends the token elsewhere.
- **A git proxy is the extension point.** `git_url` and `git_token_env`
  together turn it on, with or without a San Mateo remote. The contract: git
  over HTTP at `<git_url>/<integration>/<owner>/<name>.git`, with the token as
  a bearer. The defaults from a `remote` stay, so each config that zerg wrote
  still works.
- **`agent` names the branches**, `lg/<agent>/<topic>`. With no key, it is the
  name in the token of the proxy, or `littleguy`.
- **`lg` names itself to the providers** in each call that leaves from it, and
  reads the link of a job log itself, with no credential.

## Options

| Option | Result |
|---|---|
| The token in a variable, such as `GITHUB_TOKEN` | Rejected. The owner would set up GitHub twice, for git and for the PRs, and the token would be in the environment of the daemon. |
| git through a proxy inside `lg` | Rejected. The token would stay in the same process, for a second HTTP server. |
| The credential helper of the host | Rejected. git here reads no config of the host, so no file there can add a program. |
| The account in San Mateo | Accepted. |

## Consequences

- No proxy checks the push. `lg` pushes only `lg/<agent>/` branches, and the
  owner adds a ruleset for the default branch on GitHub.
- The token of an OAuth app with the scope `repo` reaches each repository of
  the owner. A GitHub App or a fine-grained token reaches the picked ones.
- `run_code` in a checkout and the mutant gate still need a project Sprite.
  They are the next two moves.
- `sprite = true` needs the proxy, and the config says so.
