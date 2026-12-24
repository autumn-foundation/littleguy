# Roadmap

The roadmap is one file per entry in [`roadmap/`](roadmap/). The design
proposal lives in the project's Claude Doc "Always-on agent on Harvest:
design proposal". Each entry ends in something the owner can use.

Print the table:

```sh
cargo xtask roadmap
```

It lists open work first: next, planned and ideas, then done.

## Add or change an entry

Parallel PRs each added a row to one table here, so almost every PR
conflicted with the one that merged before it. Milestone and ADR numbers
collided too. So each entry is its own file, and new work takes a name,
not a number.

- Add `docs/roadmap/<name>.md`. The name is lower-case words joined by
  hyphens, such as `a-browse-tool.md`. It names the entry everywhere: in
  an ADR, a PR title and zerg.
- Start it with front matter, then say what it delivers:

  ```markdown
  ---
  status: planned
  ---

  A `browse` tool that runs the scripts of a page ...
  ([ADR: a browse tool](../adr/a-browse-tool.md)).
  ```

- `status` is `next`, `planned`, `idea`, `done` or `moved`. Add
  `pr: 42` when the PR is known. Only entries from before the names carry
  an `id` (M0 to M5.22, F1 to F6, R1). Never give a new entry one.
- To finish an entry, change `status` in its own file. Never edit this
  page to add an entry: the check refuses a table row here.

## ADRs

A new ADR is `docs/adr/<name>.md`, with the heading `# ADR: <Title>`, and
no number. Cite it by its name, such as "ADR a-browse-tool". Numbers
stop at 0067, the last one taken before the names. Those files keep
their names, because links point at them. The two files of ADR 0052 are
from before the check.

`cargo xtask ci` and the tests check each entry, each link from an entry
and each ADR name.

## Notes

The fleet milestones F1 and F2 follow the Claude Doc "littleguy on a fleet:
design". The rest moved to zerg. The part that stays is durability, and
one `lg serve` serves one owner
([ADR durability](adr/durability.md)). The refine overlay log is in the tenant database from
autumn-harvest 0.11 on. The San Mateo store is in the tenant database too,
on a copy of the store that opens a connection per call. The published
store keeps one connection open, which the replicator of the fleet cannot
allow. The copy goes when san-mateo #10 ships
([ADR 0052](adr/0052-san-mateo-in-the-tenant-database.md)).
F2 keeps a job loop per owner. The plugin refuses the agent with
`sqlite_per_tenant`, so the plugin driver waits on the engine
([ADR 0048](adr/0048-an-agent-per-tenant-on-a-database-fleet.md)).

Each engine gap gets a workaround here first. Each workaround goes when
its engine fix is on crates.io.

- autumn-harvest #2603 (approval notices) closed in 0.12. The engine notice
  of each wait is now its approval record
  ([ADR](adr/the-engine-sends-the-approval-notice.md)).
- autumn-harvest #2604 (durable episode and transcript stores) shipped in
  0.12, but littleguy cannot use the stores yet. They open the file with
  the checkpoint on, and the replicator of `[durability]` must be the one
  checkpointer. No call changes the limit of a block in a stored scope.
  `littleguy-stores` keeps the memory and the episodes until the engine
  has both (autumn-harvest #3160 and #3161,
  [entry](roadmap/the-engine-keeps-the-memory.md)).
- autumn-harvest #2605 (a shared Claude model) shipped in 0.12 as a port.
  The port does not have the cache marks, the output cap, the cache
  diagnostics, the pricing or the replay rules of littleguy. The Claude
  adapter in `littleguy-models` stays until the engine has hooks for them
  (autumn-harvest #3162, [entry](roadmap/the-engine-claude-model.md)).
- autumn-web 0.12 tries the volume lock once at the release of the slots.
  A forked child makes that try fail. `durability/release.rs` tries again,
  until the engine waits for the lock itself (issue #366).

The Slack channel uses `autumn-plugin-slack` 0.4 for the signature check
of the Events API only. The plugin has no Socket Mode, its Web API client
cannot be built outside an autumn-web app, and its action routes match a
fixed `action_id`. `littleguy-channels` has its own Socket Mode and Web API
client until the plugin has them.

The Discord channel uses `autumn-plugin-discord` 0.3 for the gateway. Three
gaps get a workaround in `littleguy-channels`: the plugin has no call to
send a channel message or open a DM, a failed connect ends its run, and it
does not resume a session.
