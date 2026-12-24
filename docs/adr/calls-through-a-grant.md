# ADR: Calls through a grant

## Status

Accepted, 2026-12-23. Issue #536. Roadmap entry
[calls-through-a-grant](../roadmap/calls-through-a-grant.md).

It amends two records. In
[ADR 0031](0031-api-calls-through-san-mateo.md), a tool call no longer
uses the connection of the owner directly. In
[ADR 0062](0062-a-remote-san-mateo.md), the remote mode no longer needs
a synthetic provider for a tool call. Their other decisions stay.

## Context

The API tools and the Google tools called San Mateo with the full right of
the owner. Only the gates of lg kept a write from a heartbeat. San Mateo
kept no record of who called what.

San Mateo 0.3 has grants. A grant is a right for one agent to call the
connections of one end user. It lists integrations, each with or without
write, and it has an expiry. San Mateo logs each call of a grant. A holder
can narrow a grant to a child with less right. The trait `ProviderCaller`
hides whether San Mateo runs in the process or elsewhere.

zerg now makes one grant for each agent (zerg issue #309) and is ready to
hand over its token (zerg issue #310).

## Decision

**Each tool call goes through a `ProviderCaller`.** The local mode uses
`GrantCaller`, and the remote mode uses `RemoteClient`. The tools do not
know which one they have. A test suite runs each tool in both modes, and
expects the same answers and the same refusals.

**In the local mode, lg mints its grant.** The grant is for the owner, over
each integration of the config, with write, for 365 days. San Mateo shows a
token once, so lg seals it with the ring of `LG_SAN_MATEO_KEY` and keeps it
in the San Mateo store, in the table `lg_grant`. The next start uses it
again when it still fits. lg mints a new grant, and revokes the old one,
when:

- the integrations or the owner changed;
- the ring no longer opens the token;
- the grant was revoked, or has 30 days left or less.

A call that finds the grant ended does the same at once.

**A path stays with its integration.** The path goes after a base URL that
names the integration, and the HTTP client resolves dot segments. So
`/../google/x` of `github` is a call to `google`. The grant covers each
integration of the config, so the remote allows it, but `[api]
integrations` does not. `Callers::send` refuses a path with a `.` or `..`
segment, also as `%2e`, before a grant sees it. The rule holds for each
caller and in both modes. The kernel is `littleguy-core::provider_path`,
proved in `formal/verus/src/provider_path.rs`.

**In the remote mode, the remote mints the grant.**
`[san_mateo] remote = { url, token_env }` names the variable of its token.
A call goes to `<url>/grant/proxy/<integration>/<path>`. When that grant
ends, only the remote can give a new one.

**A run that no person watches gets a child grant that only reads.** lg
narrows the grant on the first such call, for seven days, and narrows again
when the child ended. So San Mateo refuses a write of a heartbeat also when
a gate of lg fails. The gates stay as they are.

- The outermost tool policy notes each run before its call, with what the
  engine says about it. A run with no note counts as unwatched.
- The owner who answers a waiting call watches its run at that moment. So
  the daemon notes the run as watched when the answer comes. An approved
  write then goes out, also from a heartbeat and also after a restart. The
  policy notes the run again at its next call.
- After a crash between the policy and the call, the run has no note. Its
  write is refused, and its read works.

**A tool that the owner named keeps its write.** `[permissions] tools`
approves a tool for heartbeats ahead of time (ADR
[one-permission-model](one-permission-model.md)). A named `mail_draft`
takes the full grant on a heartbeat. `api_send` and `mail_send` ask each
time, so a named one writes only after the owner approves that call. The kernel is
`littleguy-core::grant_reach`, proved in `formal/verus/src/grant_reach.rs`.

**The project tools and the patches keep the full grant.** Their own rules
decide which run may write: `unattended = true` on a project, and the press
of the owner on a patch.

**A missing connection parks the call in both modes** (ADR
[a-call-waits-for-a-connect](a-call-waits-for-a-connect.md)). lg asks
`connect_link` whether the connection is missing. In the remote mode, the
notice and `lg connect` show the link of the remote, and the call goes on
once the remote gives no link. The request in the history holds no link.
The remote keeps the connections, so `lg connections` says that its listing
is off.

**`[projects] git_token_env` names the token of the git proxy.** The git
proxy and the project Sprites of zerg take the MCP token, not a grant. With
`bearer_env` the key defaults to it, as before. With `token_env`, both
`git_token_env` and `git_url` are required.

## Exceptions

**The camel steps take no grant yet.** `san-mateo-camel` 0.3 cannot use a
`ProviderCaller` (san-mateo#129). The `san-mateo:` steps keep their path.
In the remote mode, a San Mateo in memory keeps one synthetic provider for
each integration, for these steps only. It sends their calls to the grant
proxy with the grant token. The grant proxy passes on only the headers with
its prefix, so lg adds the prefix. The owner writes each route, so a step
gets no child grant.

**`bearer_env` works for one release more.** Its token is the MCP token of
zerg, not a grant, and its route is `<url>/<integration>/proxy`. The tools
then go through a grant in the San Mateo in memory. So the refusal of a
write on a heartbeat holds there too. lg warns about the key at its start.

## Consequences

- `SanMateo::grant_calls` lists each tool call, refused ones included.
- No token of a grant is in the history, a request record, a log or
  `lg config`. The config holds the name of the variable only.
- A failed token refresh reads differently in the two modes until
  san-mateo#73 is fixed. A test holds the difference, and fails when San
  Mateo has the fix. lg does not map the error itself.
- zerg finds the new keys in the config schema: `RawRemote.token_env` and
  `RawProjects.git_token_env`.
- A move of `san-mateo.db` into a tenant database leaves `lg_grant` behind.
  The next start mints a new grant.
