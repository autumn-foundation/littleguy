# ADR 0066: The profile of the owner

## Status

Accepted, 2026-12-06. Milestone M5.21. Mark asked on 2026-12-06 for a
user section in zerg that reaches his agents, as the `USER.md` of other
harnesses does. zerg ADR 0021 is the other half.

## Context

Other harnesses keep a file about the person:

- **Hermes Agent** keeps `USER.md` in `~/.hermes/memories/`. The agent
  writes it with its `memory` tool (`target: "user"`), up to 1375
  characters. The prompt takes a frozen copy at the start of a session, so
  the prefix cache holds.
- **OpenClaw** keeps `USER.md` in the workspace, up to 4000 characters. The
  person edits it in the Control UI. In multi-user mode an agent can also
  change it through a tool. It loads in every session, apart from
  `MEMORY.md`.

littleguy already has the Hermes half. The engine memory has a `user`
block (`[memory] user_chars`) that the assistant writes and the nightly
consolidation rewrites. That block holds what the assistant learns. It
has no place for the words of the owner: a pass can rewrite them, and the
owner cannot set them from zerg.

The system prompt is no place either. The refine loop proposes overlays
that replace the whole system prompt. An overlay drops a profile inside
the prompt, or copies a stale one.

## Decision

- `lg.toml` takes `[user] about`, a text of at most 4000 characters. An
  empty text sets no profile. The owner writes it. The assistant has no
  tool that changes it.
- A model wrapper (`owner_profile.rs`) puts the profile in a system
  message before every other message of each request of the assistant.
  The engine profile never holds it, so an overlay cannot drop it.
- The profile goes first. It is the most stable text of a request, so a
  provider cache keeps it in the prefix. The system prompt, the skills and
  the memory snapshot follow it.
- A head line tells the model that these are the words of the owner, and
  that what it learns belongs in its memory.
- `user` is a profile section of a reload (ADR 0018). A new text applies
  from the next message.
- zerg keeps one profile for each owner on its account page and puts it
  in the base config of each agent of that owner. An agent config that
  sets `[user]` itself wins, so `about = ""` turns the profile off for
  one agent, such as a game character.

## Consequences

- The profile costs about one token for each four characters, in every
  model call of the assistant. It counts in no request cap, because the
  wrapper adds it after the engine checks the cap. At 4000 characters
  that is about 4 KB.
- The council, the refine proposer and the research children of other
  harnesses keep their own prompts. The sweep children of the assistant
  share its model, so they see the profile too.
- The assistant cannot correct the profile. When it learns that the
  profile is out of date, it says so to the owner, and the owner edits
  it. A proposal that edits the profile can come later, through the
  proposals that zerg already shows.
