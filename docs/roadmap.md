# Roadmap

The design proposal lives in the project's Claude Doc "Always-on agent on
Harvest: design proposal". Each milestone ends in something the owner can
use.

| Milestone | Delivers | Status |
|---|---|---|
| M0 | `lg serve` and `lg chat` on SQLite, the offline model, the routing kernel and its proof, CI | Done (#1) |
| M0.5 | A Claude model, ported from `examples/autoresearch/src/claude.rs` in autumn-harvest, with thinking-block replay | Done (#2) |
| M0.6 | OpenAI and OpenRouter over one Chat Completions adapter | Done (#3) |
| M1 | Discord direct messages over the gateway, pairing codes, replies sent once | Done (#4) |
| M1.6 | Camel routes (file and timer) that feed the assistant through harvest-camel on SQLite | Done (#5) |
| M1.7 | OAuth connections kept by an embedded San Mateo on SQLite: `lg connect`, `lg connections`, `lg disconnect` | Done (#6) |
| M1.5 | Slack over Socket Mode, with pairing, replies sent once and approval buttons | Done (#13) |
| M1.8 | A cargo feature for each integration, a feature table rendered from the manifests, and a CI matrix over the features | Done (#14) |
| M2 | Durable memory and an episode log in `memory.db`, and a nightly consolidation pass on a cron schedule | Done (#7) |
| M2.1 | A weekday morning brief that stays silent when there is nothing to say | Done (#8) |
| M3.1 | Tools: web fetch with a public-address guard, Brave web search, persistent workspace files | Done (#9) |
| M3.2 | A sandboxed shell, and approve and deny buttons in Discord | Done (#10) |
| M3.3 | An MCP client and flow rules | Done (#11) |
| M4 | Mail and calendar tools on the M1.7 connections, with drafts that wait for approval | Done (#12) |
| M5.1 | The refine loop: profile overlays that the model proposes and the owner activates, `lg refine` | Done (#15) |
| M5.2 | `lg serve` as an autumn-web app, with maud and htmx pages on loopback and `lg ui` sign-in links | Done (#16) |
| M5.3 | Hooks that wake a sleeping host: `[hooks]` and `POST /hooks/tick`, after a Fly Sprite spike | Done (#17) |
| M5.4 | Slack over the Events API, as a hook, for a host that sleeps | Done (#18) |
| M5.5 | Hold a Sprite task while a run is in flight or a hook is open, so a pause never cuts a run ([ADR 0051](adr/0051-littleguy-on-a-sprite.md)) | Planned |
| M5.6 | An owner request hook, so the zerg control plane forwards its pages to `lg serve` ([ADR 0051](adr/0051-littleguy-on-a-sprite.md)) | Done |
| M5.7 | Each hook answer says the next wake of the runtime, and `POST /hooks/wake` takes a wake that the assistant booked on zerg, so zerg wakes a paused Sprite on time ([ADR 0051](adr/0051-littleguy-on-a-sprite.md)) | Done |
| M5.8 | An unread marker on the web chat for news that littleguy sends on its own: a badge, a `(n)` title prefix, a poll that appends news, and an optional notification ([ADR 0052](adr/0052-an-unread-marker-for-news.md)) | Done (#153) |
| M5.9 | The fleet claims its slots in zerg and ships the runtime under the epoch of the claim. `POST /hooks/handoff` ships the last frames and releases the slots for a move ([ADR 0053](adr/0053-slot-ownership-in-zerg.md)) | Done |
| M5.10 | Camel reply routes: `reply = { timeout_secs, actions }` on a `direct:` route, the reply kept by message id, a read-only run by default, a reload in place ([ADR 0054](adr/0054-camel-request-and-reply.md)). A network caller is later work | Done |
| M5.11 | Camel as the integration layer: `san-mateo:` steps in `to` that call a provider with the stored credential, timer routes keyed by body, and `direct:` routes with `tool` that the assistant calls as `call_route` or `send_route` ([ADR 0055](adr/0055-camel-routes-call-providers-through-san-mateo.md)) | Done |
| M5.12 | `LG_CONFIG_TOML`: the whole config in the environment, so a control plane that sets the service environment (zerg) sets the config of each agent ([ADR 0056](adr/0056-the-config-in-the-environment.md)) | Done |
| M5.13 | The council on a fleet: it decides script drafts and, with `tainted = ["goals"]`, goals from runs that read outside text. `split = "owner"` leaves a close vote to the owner, `--council-model-name` picks its model, and each hook answer carries `X-Lg-Waiting` ([ADR 0057](adr/0057-the-council-on-a-fleet.md)) | Done |
| M5.14 | A bubble for each model call of a web chat answer, so a new call no longer writes over the last one, and `chat_stream` through the owner hook as lines, so zerg streams too ([ADR 0058](adr/0058-a-bubble-for-each-model-call.md)) | Done |
| M5.15 | `[model]` in `lg.toml`: the provider, the model name, the reasoning and the council and reviewer models of each agent, over the flags ([ADR 0060](adr/0060-the-model-in-the-config.md)) | Done |
| M5.16 | The owner reads a `recall`: the `recall` request and `lg recall` search the memory as the tool does, with no model call and no write, beside the loop ([ADR 0061](adr/0061-the-owner-reads-a-recall.md)) | Done |
| M5.17 | A remote San Mateo: `[san_mateo] remote` sends each provider call to a proxy elsewhere, such as zerg, and lg keeps no token ([ADR 0062](adr/0062-a-remote-san-mateo.md)) | Done |
| M5.18 | Thin pages before a browser: `web_fetch` flags a page that a script builds and returns its embedded data, a fetch log counts the pages, and `web_fetch_stats` reports the thin share. A `browse` tool waits for the numbers ([ADR 0063](adr/0063-thin-pages-before-a-browser.md)) | Done |
| M5.19 | Code with no network runs unasked: `[sandbox] files = "private"` gives each process call a new root without the files of `lg`, and `approve = "local"` lets such a call run with no wait ([ADR 0064](adr/0064-code-with-no-network-runs-unasked.md)) | Done |
| M5.20 | The assistant reads the time: a clock line in the owner's zone at the head of each message and wake, the `now` tool, and `clock = false` for an agent in another time ([ADR 0065](adr/0065-the-assistant-reads-the-time.md)) | Done |
| M5.21 | The profile of the owner: `[user] about` in `lg.toml`, the words of the owner about themselves, first in each model call of the assistant and out of reach of the refine loop. zerg sends it from the account page ([ADR 0066](adr/0066-the-profile-of-the-owner.md)) | Done |
| M5.22 | The owner adds a skill: the `add_skill` request writes a `SKILL.md` by the owner, through the socket or the owner hook, and lg's skills tab has Add and Edit ([ADR 0067](adr/0067-the-owner-adds-a-skill.md)) | Done |
| F1 | `[fleet]`: the memory, the episodes and the approvals in a tenant database, replicated by autumn-web to a directory or an S3-compatible store, and restored on a new volume | Done (#19) |
| R1 | Reload the config without a restart: a file watch and `lg reload`, camel routes added and removed in place | Done |
| M2.2 | The memory and the episode log in AletheiaDB, every version of each fact kept, embeddings, and a `recall` tool that searches by meaning now or as of a past time ([ADR 0047](adr/0047-memory-on-aletheiadb.md)) | Done |
| M2.3 | `connect`: the facts and episodes between topics, through the Muse engine of AletheiaDB ([ADR 0049](adr/0049-connect-by-meaning.md)). More than memory in AletheiaDB is accepted in [ADR 0050](adr/0050-more-than-memory-in-aletheiadb.md) | Done (#137) |
| M2.6 | The skills and the accepted scripts mirrored into AletheiaDB, the scripts without their code ([ADR 0050](adr/0050-more-than-memory-in-aletheiadb.md), step 3) | Done (#146) |
| M2.7 | The research kept in AletheiaDB: each answered `sweep` row as a finding and the first window of each fetched page, a finding linked to the page it read, and the `recall` kinds `findings` and `pages` ([ADR 0050](adr/0050-more-than-memory-in-aletheiadb.md), option C) | Done (#148) |
| F2 | An agent per tenant on `DatabaseFleet`: one `lg serve` serves many owners, the runtime in `<owner>.harvest.db` ([ADR 0048](adr/0048-an-agent-per-tenant-on-a-database-fleet.md)). The plugin driver per tenant waits on the engine asks of ADR 0048 | Done (#133) |
| F2.1 | The OAuth connections in the tenant database: a copy of the San Mateo store with a connection per call, and a move of `san-mateo.db` at the first start ([ADR 0052](adr/0052-san-mateo-in-the-tenant-database.md)) | Done |
| F3–F6 | The control plane, the wake sweep, the move drill and the operator tools moved to [wheelhorsedev/zerg](https://github.com/wheelhorsedev/zerg) ([ADR 0051](adr/0051-littleguy-on-a-sprite.md)) | Moved |
| M5 | Postgres mode (camel request and reply is M5.10) | Planned |

The fleet milestones F1 and F2 follow the Claude Doc "littleguy on a fleet:
design". The rest moved to zerg. The refine overlay log is in the tenant database from
autumn-harvest 0.11 on. The San Mateo store is in the tenant database too,
on a copy of the store that opens a connection per call. The published
store keeps one connection open, which the replicator of the fleet cannot
allow. The copy goes when san-mateo #10 ships
([ADR 0052](adr/0052-san-mateo-in-the-tenant-database.md)).
F2 keeps a job loop per owner. The plugin refuses the agent with
`sqlite_per_tenant`, so the plugin driver waits on the engine
([ADR 0048](adr/0048-an-agent-per-tenant-on-a-database-fleet.md)).

Each engine gap gets a workaround here first. The engine issues are
autumn-harvest #2603 (approval notices), #2604 (durable episode and
transcript stores) and #2605 (a shared Claude model). `littleguy-stores`
is the #2604 workaround for memory and episodes. The approval records in
`memory.db` and the Discord notice are the #2603 workaround.

The Slack channel uses `autumn-plugin-slack` 0.4 for the signature check
of the Events API only. The plugin has no Socket Mode, its Web API client
cannot be built outside an autumn-web app, and its action routes match a
fixed `action_id`. `littleguy-channels` has its own Socket Mode and Web API
client until the plugin has them.

The Discord channel uses `autumn-plugin-discord` 0.3 for the gateway. Three
gaps get a workaround in `littleguy-channels`: the plugin has no call to
send a channel message or open a DM, a failed connect ends its run, and it
does not resume a session.
