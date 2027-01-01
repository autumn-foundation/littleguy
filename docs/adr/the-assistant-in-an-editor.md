# ADR: The assistant in an editor

## Status

Accepted, 2026-12-11. Mark: "littleguy and zed interop". Nothing was built
until Mark agreed to this design. zerg ADR `an-editor-reaches-an-agent` is
the other half, for an agent on a Sprite. Mark chose "both, existing
first" (2026-12-11): the bridge reaches the existing assistant first, and
a fresh local agent (`lg acp --run`) comes after.
Mark merged the design and said to build it (2026-12-11). Built: step 1
(#291), step 2 (#295), step 3 (the owner hook streams the editor kinds,
`lg-acp` reaches zerg, and the release ships it; zerg#167), step 4
(`editor_run` behind `[editor] run`), step 5 (`editor_stop`; see "Stop"
below), step 6 (`lg acp --run`; see "A fresh assistant").
The build changed three names of the zerg transport (corrected
2026-12-14). Only the `lg-acp` binary takes it: `lg-acp --zerg <url>`.
The editor token names the agent (`zed.<agent>.<token>`), so there is no
`--agent` flag. The token is in `LG_EDITOR_TOKEN`.
The examples below show the built names.

## Context

### The Agent Client Protocol

Zed made the Agent Client Protocol (ACP) for agents that are not part of
the editor. These facts were checked on 2026-12-11:

- ACP is JSON-RPC 2.0. The editor is the client. It starts the agent as a
  subprocess and talks to it over stdin and stdout, one message per line.
  The agent may log to stderr. stdio is the only transport in the spec. A
  Streamable HTTP transport is a draft RFD. Custom transports are allowed.
  ([transports](https://agentclientprotocol.com/protocol/transports))
- The baseline agent methods are `initialize`, `authenticate`,
  `session/new` and `session/prompt`. `session/load`, `session/list`,
  `session/resume`, `session/set_mode` and `session/set_config_option`
  are optional, each behind a capability.
  ([overview](https://agentclientprotocol.com/protocol/overview))
- The agent streams `session/update` notifications: message chunks, tool
  calls, plans, available commands, mode changes and usage.
- A tool call has an id, a title, a `kind` (read, edit, delete, move,
  search, execute, think, fetch, other), a status (pending, in_progress,
  completed, failed), content and locations. Content may be a diff
  (`path`, `oldText`, `newText`) or a terminal.
  ([tool calls](https://agentclientprotocol.com/protocol/tool-calls))
- The agent asks the editor for permission with
  `session/request_permission`. The options are `allow_once`,
  `allow_always`, `reject_once` and `reject_always`. The answer is an
  option or `cancelled`.
- The editor offers optional methods back to the agent:
  `fs/read_text_file` (it sees unsaved buffers), `fs/write_text_file`,
  and `terminal/create` with `output`, `wait_for_exit`, `kill` and
  `release`.
- `session/new` gives the agent a `cwd` and a list of MCP servers. A stdio
  server is required of every agent. HTTP and SSE servers are behind
  capabilities.
  ([session setup](https://agentclientprotocol.com/protocol/session-setup))
- The Rust crate is `agent-client-protocol` (5.9.0 today), with
  `agent-client-protocol-rmcp` beside it. The bridge does not depend on
  it. It and its schema crate turn on the `preserve_order` feature of
  `serde_json`, and Cargo unifies features, so the key order of every
  JSON map in `lg` would change, the stored and hashed ones too. The
  bridge keeps its own copy of the few messages that it uses
  (`littleguy-acp::schema`), with tests that pin their shape.

### Zed

- Zed adds a custom agent under `agent_servers` in its settings: `"type":
  "custom"`, a `command`, `args` and `env`. A custom agent is a command.
  Zed has no setting for an agent at a URL.
  ([external agents](https://zed.dev/docs/ai/external-agents))
- The ACP registry lists agents for a one-click install. It takes only
  agents with an `authMethods` sign-in.
- Zed may forward its own MCP servers to an external agent.
- JetBrains editors and others speak ACP too. A bridge for Zed works for
  them.

### littleguy

- An assistant has one conversation. Every channel of the owner feeds it:
  the web chat, `lg chat`, Discord, Slack and the zerg page.
  `new_conversation` starts it over.
- `lg chat` sends a `Request` over the socket of `lg serve`.
  `chat_stream` answers with a `Piece` line for each piece of text, then
  the `Response`. `POST /hooks/owner` takes the same requests, and zerg
  calls it for its agent page (ADR 0051, ADR 0058).
- The engine streams model text only (`LiveEvent::Start` and `Delta`).
  It sends no tool event. `trace.rs` already wraps each tool to record its
  calls.
- A call that waits answers `waiting` with an approval number. `lg
  approve` and `lg deny` decide it, and the answer of the run goes to the
  requester.
- The SQLite runtime takes `<db>.lock`. A second process on the database
  of a running `lg serve` fails to open it. So `lg run`, which opens the
  daemon in its own process, cannot share the database of the assistant.

## Decision

### One bridge: `lg acp`

`lg acp` is an ACP agent on stdio. It holds no database and runs no
model. It is a client of a running assistant, as `lg chat` is. Zed starts
it:

```json
"agent_servers": {
  "littleguy": { "type": "custom", "command": "lg", "args": ["acp"] }
}
```

For an agent on zerg, the agent page gives the whole entry:

```json
"agent_servers": {
  "scout": {
    "type": "custom",
    "command": "lg-acp",
    "args": ["--zerg", "https://zerg.example"],
    "env": { "LG_EDITOR_TOKEN": "zed.scout.…" }
  }
}
```

It reaches the assistant over one of two transports:

- **Local.** The socket of `lg serve`, as `lg chat` finds it.
- **zerg.** `lg-acp --zerg <url>`, with an editor token in
  `LG_EDITOR_TOKEN`. The token names the agent. zerg relays each request to the owner hook of the
  Sprite (zerg ADR `an-editor-reaches-an-agent`).

The bridge is the same for both. Only the transport changes.

The bridge runs where the editor runs, and that is often Windows or
macOS. `lg` built on Unix only then, and runs on Windows since ADR
`lg-runs-on-windows`. So the bridge is its own small crate, `littleguy-acp`, with no
engine, store or model in it. It builds on Linux, macOS and Windows. Its
binary is `lg-acp`, and `lg acp` runs the same code. The release
adds an `lg-acp` asset for each of the three systems. The Linux files
come first. The others join the release of the same commit, so `edge` can
lack them for a while. The local transport
is part of `lg`, so `lg-acp` reaches a Sprite through zerg only.

The bridge keeps its own copy of the few wire kinds that it uses
(`littleguy_acp::wire`). The `Request` and `Response` of the daemon reach
into the stores, so they cannot move to `littleguy-core`. A test of the
`littleguy` crate checks that each copy reads and writes the same JSON as
the daemon. A response kind that the bridge does not know reads as
`other`, so a newer daemon never breaks an older bridge.

```mermaid
flowchart LR
  Zed -- "ACP over stdio" --> Bridge["lg acp"]
  Bridge -- "socket" --> Local["lg serve (this machine)"]
  Bridge -- "HTTPS, editor token" --> Zerg["zerg /editor"]
  Zerg -- "owner hook" --> Sprite["lg serve (Sprite)"]
```

Zed is one more channel of the owner. It talks to the same assistant,
with its memory, notes, skills, clock and conversation. It does not make
a new agent.

### What maps to what

| ACP | littleguy |
|---|---|
| `initialize` | No `embeddedContext`, no images, no `loadSession`, no MCP capability and no auth method. |
| `session/new` | The session attaches to the one conversation. It does not start it over. The session id is random. `cwd` becomes the root of the editor tools. |
| forwarded MCP servers | Ignored, with one line on stderr. Tools come from the config of the assistant and the zerg gateway (ADR 0012 of zerg). A server on this machine is out of reach of a Sprite. |
| `session/prompt` | A new `editor_chat` request, which streams as `chat_stream` does. The message id is the session id and the prompt number, so a retry delivers once. A prompt of only white space ends its turn at once and starts no op. |
| text block | The text of the owner. |
| resource link | The path, in the text. |
| embedded resource | Not offered, so the editor sends a link. The assistant reads the file with `editor_read`, which brings outside text (`untrusted_input`), so the Rule of Two holds. A text in the prompt could not carry that label. |
| `agent_message_chunk` | Each `Piece::Delta`. Each model call is its own paragraph. A piece that the stream lost comes from the response line at the end. A model that does not stream shows only its answer. |
| `tool_call`, `tool_call_update` | A new `Piece::Tool` line: the call key (run, round and call id), the tool name, a title, the phase and the outcome. A tool wrapper sends it, as `trace.rs` records calls. The title is the shown text of the approval card, masked and capped. The kind comes from the effect: read only is `read`, a write is `edit`, `run_code` is `execute`, a fetch is `fetch`, the rest `other`. |
| `session/request_permission` | A `busy` answer: another call holds the assistant. The bridge asks about that call, then sends the message again with the same id, up to three times. The answer after an approval comes whole, not as a stream. |
| `session/request_permission` | A `waiting` answer. The bridge reads the call from `approvals`, and offers `allow_once` and `reject_once`. A choice sends `approve` or `deny`. `cancelled` leaves the wait open for the other channels. |
| `session/cancel` | The bridge ends the prompt with `cancelled` at once. A cancel counts when it comes after its prompt in the order of the lines, also before the task of the prompt starts. The bridge then sends `editor_stop` for the stream that ran, so the op stops (see "Stop"). |
| `available_commands_update` | `/new` (`new_conversation`), `/approvals`, `/ahead`, `/lately`, `/spend` and `/recall`, sent after `session/new`. A prompt that is one of them goes as an `editor_command`. The daemon runs the owner request that it names and answers with the text that `lg` prints. |
| `session/set_mode` (step 2, with `editor_edit`) | Two modes: `ask` (each `editor_edit` waits for a permission) and `edit` (edits go without asking; Zed still shows each one for review). `ask` is the default. |
| stop reasons | `end_turn` for a reply. `cancelled` for a cancel. `refusal` for `no_answer` and `dropped`. |

### Editor tools

An op that an editor message starts gets the files of the editor:

- `editor_read` (`ReadOnly`): `path`, `line`, `limit`. The bridge calls
  `fs/read_text_file`, so the assistant sees unsaved text.
- `editor_edit` (`Write`): a list of `{path, old, new}` or `{path,
  create}` edits, all or none, as `project_edit` takes them, and the same
  `edit::apply` kernel. The bridge reads each file through the editor,
  the daemon applies the edits, and the bridge calls `fs/write_text_file`.
  The tool call carries each diff, so Zed shows it for review. It never
  deletes a file.
- `editor_run` (`External`): a command in a terminal of the editor. It
  runs on the machine of the owner, outside every sandbox of littleguy.
  So it waits for a permission each time, in each mode, it offers no
  `allow_always`, and `[editor] run` is off by default: without it the
  tool does not exist. The permission shows the whole call: each argument
  is one quoted line, and a character that does not show is an escape. The bridge uses the ACP `terminal/*` methods only
  when the editor offers `terminal`, shows the terminal on the tool call,
  kills the command 8 minutes after its call, and releases the terminal.
  The tool gives the model the exit code and the end of the output, as
  untrusted input. No shell reads `command` and `args`.

A decision from the editor streams too, as an `editor_decide` request.
After an approval the op goes on in another drive. Without a stream, it
would find no editor, and an `editor_edit` that a flow rule held could
never write. A decision on a busy call is the call of another message,
so it goes as a plain `approve` or `deny`. An editor message ends with
one line that names the folder and the tools that reach it, so the model
knows which files are which. The words of the owner come first, so the
title of the conversation and a find snippet show them.

The bridge checks each path again on its own machine: the real path of
the file, or of its nearest folder that exists, lies in the real path of
the folder of the session. The daemon may run on a Sprite, where it
cannot see a symbolic link of the laptop. In `ask` mode, an `editor_edit`
shows each diff on its tool call and waits for one permission for the
whole set. In `edit` mode, it writes at once.

The daemon sends each editor call as a `Piece::EditorCall` line on the
stream. The bridge does it and sends the result back with a new
`editor_answer` request on a second connection. The tool waits up to 60
seconds, then fails with "the editor did not answer". Each tool result is
a durable step of the engine, so a replay never calls the editor again.

An `editor_answer` can hold a whole file or a long output, so it has a
higher limit than other request lines (issue #305). The daemon accepts
an `editor_answer` of the owner up to 8 MiB. Each other line, and each
line of another user, keeps the 64 KiB limit. The kernel
`littleguy-core::request_size` holds this rule, and Verus proves it. The
bridge measures an answer before it sends it. An answer over 8 MiB goes
as a failure that gives its size, for example "the file is too large for
the editor link". When the daemon refuses an answer, the bridge sends one
failure with the reason. Thus the tool fails at once and does not wait 60
seconds.

The editor tools sit behind the tool catalog (ADR `tools-behind-a-
catalog`), so the frozen prefix of the cache stays the same. Outside the
op of an editor message, each one fails with "no editor is attached". So
a tick, a reflection or a colleague message never reaches the files of
the owner. A wake that is due within a few seconds of an editor message
may run first and take the run that the daemon expects for the op. So
then the daemon names no run: the op streams nothing, its editor tools
fail with "no editor is attached", and the answer comes whole at the
end. The daemon names the run after the context gate, which may wait on
a model, so the gap before the drive stays short. Each path must lie under the `cwd` of the session, after `..`
and symbolic links resolve. The kernel `is_tree_path` of
`littleguy-core::patch_path` checks the path that the model gives: it is
relative, and no segment is empty, `.`, `..` or `.git`. It is the patch
path rule without the `.github` rule. Verus proves it, with a
`verus_mirror` block. A path can also be a `file:` URI (RFC 8089). Each
`%` escape of a URI decodes, so in the folder `/w`,
`file:///w/my%20notes.md` reads as `my notes.md`. A plain path does not decode, because a name can have a
`%`. When no file has a plain path with `%` escapes, the error gives
the decoded path. On a
Windows folder, `file:///C:/p/a.rs` reads as `C:/p/a.rs`. There the
daemon also refuses a name that Windows reads as another file: a
drive, a stream (`a.rs:x`), a short name (`GIT~1`), a device (`CON`) or
a last `.` or space. The kernel does not check these names.

The files on a Sprite (`[projects]`) and the files of the editor are not
the same. In an editor op, the project tools still act on the clone on
the Sprite. The prompt says which is which.

### Features

`acp` is a cargo feature, on by default (ADR 0026). It holds `lg acp`,
the `editor_chat` and `editor_answer` requests, the editor tools and
`[editor]`. A build without it refuses an `[editor]` section at start.

### Not now

- **Zed as an MCP client of littleguy.** littleguy has no MCP server. ACP
  already gives Zed the whole assistant. A recall toolset for any MCP
  client belongs to the zerg gateway, if it is ever wanted.
- **littleguy as an ACP client.** It could drive Claude Code or Gemini CLI
  as a tool. That is a different idea.
- **The ACP registry.** It needs a sign-in flow. A custom agent in the
  settings is enough for one owner.
- **`session/load` and `session/list`.** A past conversation cannot go on
  (`lg history` reads only). Zed would show a session that it cannot
  continue. The conversation that goes on now can go on, though: ADR
  `an-editor-thread-outlives-a-restart` adds `session/load` for it.

## Alternatives

- **Only a fresh `lg` in each session, as `lg run`.** It works with no
  daemon, but it starts with no memory and no conversation. It cannot open
  the database of a running `lg serve`. It is a coding agent, not the
  assistant. So it comes second, as `lg acp --run` (build step 6).
- **Wait for the HTTP transport of ACP.** It is a draft, and Zed has no
  setting for it. The bridge can take it later in place of the zerg
  transport.
- **A new ACP session for each `session/new`.** The assistant has one
  conversation. Many would split the memory of a chat between channels.
- **The forwarded MCP servers as tools.** They would skip the flow rules
  and the gateway grants, and a Sprite cannot start a command on the
  laptop.

## Consequences

- The owner talks to the same littleguy in Zed as on Discord or the web.
  A message in Zed while another channel runs an op waits its turn, as
  any message does.
- The protocol gains two requests and two pieces. An old `lg serve`
  answers "unknown request", and the bridge says that the assistant is too
  old for an editor.
- Zed keeps an editor token in its settings file. The token reaches one
  agent, and the owner revokes it on the agent page of zerg.
- Each editor call goes from the daemon to the bridge and back. Over zerg
  that is two hops each way. A read of a file takes a fraction of a
  second, not milliseconds.
- A cancel in Zed stops the op at its next tool call, not in the middle
  of a model turn (see "Stop").

## Stop

`editor_stop {message_id}` names the message or decision of the stream
that the editor cancelled. It answers at once, beside the loop, because
the op holds the loop. It stops the op only while that message drives,
and answers `stopped {stopped}`. A stop of a message whose op ended
stops nothing. The message can also be a `chat_stream` with no editor. The
Stop button of the zerg chat relies on that, so do not limit it to editors
(zerg ADR `the-owner-stops-a-chat`).

- Each editor call that waits ends with a failure, because the editor no
  longer listens.
- Each later tool call of the op fails before it runs. The model reads
  why, and that it should end the turn.
- After the drive, a stopped op gets an engine interrupt, and the drive
  goes on. A call that waits for an approval ends, so no approval is
  left for the owner. An interrupt that comes when no op runs is stale,
  and the engine drops it at the next op.

The SQLite engine takes a signal only between drives, so the interrupt
cannot reach a model turn that runs. The model may still write one more
turn. An engine handle that stages a signal during a drive would stop the
op before that turn. That is an engine ask (autumn-harvest#3102). lg adopts it at an upgrade.

## Limits

The engine gives up on a tool call after 9 minutes
(`DEFAULT_TOOL_TIMEOUT`). The model then reads that the call failed. So
each editor tool stops before the engine, and the bridge stops before the
tool (issue 318):

| Limit | Where | Value |
|---|---|---|
| `ANSWER_WAIT`: one read | tool | 1 min |
| `EDIT_READS_WAIT`: all reads of one edit | tool | 1 min 30 s |
| `WRITE_WAIT`: the write of an edit | tool | 7 min |
| `RUN_WAIT`: a command | tool | 8 min 30 s |
| `PERMISSION_LIMIT`: the owner allows an edit or a command | bridge | 4 min |
| `WRITE_LIMIT`: from the call of a write to its first write | bridge | 5 min |
| `RUN_LIMIT`: from the call of a command to its kill | bridge | 8 min |

An edit takes at most 1.5 + 7 = 8.5 minutes. The bridge starts no write
after `WRITE_LIMIT`. This leaves 2 minutes for the writes and the socket.
A command takes at most 8 minutes in the bridge. This leaves 30 seconds
to kill it and read its output. A command that the owner allows at once
gets more time to run. Tests hold each of these sums.

These sums do not cover each case. The engine gives a call less time when
the deadline of the run is near. A call may also wait in line behind
another one, and the bridge counts its limit from its own start. So a
call that ends with no answer sends a cancel, also when the engine drops
it (issue 322):

- The cancel is an `editor_call` line with the id of that call and the op
  `cancel`. It has the kind of a line that zerg already relays, so zerg
  needs no change.
- The tool keeps a place for the cancel before it sends the call. So a
  stream that is full of text still takes it.
- The bridge reads the stream while it does a call. A cancel ends the
  permission wait or kills the command, and releases the terminal. The
  tool call shows as failed in the editor. A call that waits in line
  never starts.
- An edit that already writes ends whole, so it stays all or none.
- The bridge says `cancels: true` in the folder that it lends. An older
  bridge does not say it and gets no cancel, because it would end the
  prompt on a line that it does not read.

The editor may close while an op runs. The daemon then closes the pieces
of the op. Each editor call that waits, and each later one, fails at once
with "the editor went away" (issue 317). The op goes on, and its text
lands in the conversation. The bridge closes its write side after it
sends its request. So the daemon counts only a closed stream as a
hang-up, not a closed write side.

## A fresh assistant

`lg acp --run` gives each session a fresh assistant at its first prompt.
The bridge takes an opener (`Bridge::fresh`), and each session keeps
what it opened. A session opens the daemon as `lg run` does, on a fresh
database in a private temp folder, and runs its loop on a socket in that
folder. The bridge reaches it as it reaches `lg serve`. So an editor
call still takes the `editor_answer` hop, over a local socket, and
streams, approvals and stops work as they do with `lg serve`. This
reuses the whole daemon instead of a second path for the editor tools.
The setup reads and checks the config once, at the start, so a bad
config fails the start and not the first prompt. `--db` is refused, and
`LG_DB` does not apply. The folder and the loop go with the session when
the bridge ends.

## Build order

One PR each. Each starts with its spec and a failing test.

1. The `littleguy-acp` crate and `lg acp` over the local socket: a copy
   of the wire types in the bridge with drift tests, `editor_chat`,
   `editor_command`, `Piece::Tool`, the permission mapping and the
   commands. A test drives `lg acp`
   with a scripted ACP client against a daemon with a scripted model.
2. `editor_read` and `editor_edit`: `Piece::EditorCall`, `editor_answer`,
   the path kernel and its proof, and the modes.
3. The zerg transport and the `lg-acp` release assets for Linux, macOS
   and Windows, with zerg ADR `an-editor-reaches-an-agent`.
4. `editor_run` behind `[editor] run`.
5. A `stop` request, so a cancel stops the op.
6. `lg acp --run`: a fresh agent in the bridge process, as `lg run` opens
   one, on a temp database of its own for each ACP session. It needs no
   `lg serve`, so it is Unix only, as `lg run` is. Its editor tools call
   the editor directly, with no `editor_answer` hop. `session/new` makes a
   new database, and the session ends with its process.
