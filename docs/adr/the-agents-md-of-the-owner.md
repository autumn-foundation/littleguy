# ADR: The AGENTS.md of the owner

## Status

Accepted, 2026-12-06. Mark read a skill that his `skills` agent wrote
and asked: "would it be useful to have like an AGENTS.md, that was
context injected into every agent on zerg". He said "yes please" to it.
zerg ADR `a-shared-skill-library` is the other half.

## Context

Claude Code, Codex and many other harnesses read an `AGENTS.md` or a
`CLAUDE.md`: the standing rules of a project, in every session. The skill
`skill-authoring-and-audit` names the line between that text and a
skill. Passive context holds the rules that apply on almost every turn,
and stays under about 8 KB. A skill holds a procedure that loads on
demand.

littleguy has three texts in each model call today. The system prompt is
the voice of the assistant, and the refine loop can replace it. The
profile of the owner (`[user] about`, ADR 0066) says who the owner is.
The memory blocks hold what the assistant learns. None of them holds the
rules that the owner gives every agent, such as "cite each source" or
"never push to main".

## Decision

- `lg.toml` takes `[user] agents_md`, a text of at most 8000 characters.
  An empty text sets none. The owner writes it. The assistant has no tool
  that changes it.
- The profile wrapper (`owner_profile.rs`) puts it in the same system
  message as the profile, ahead of the profile. One owner sends the same
  text to every agent, so it is the most stable text of a request, and a
  provider cache keeps it in the prefix.
- A head line says that the owner wrote these instructions for every
  agent, and that a request of the owner in the conversation wins over
  them.
- `user` is already a profile section of a reload, so a new text applies
  from the next message.
- The config view shows `user_agents_md_chars`, the length only.

## Consequences

- At 8000 characters the text costs about 2000 tokens in each model call.
  The cap follows the 8 KB bound that the skill names. It counts in no
  request cap, as the profile does not.
- zerg keeps one text for each owner and sends it in the config of each
  agent. An agent config that sets `[user] agents_md` itself wins, so
  `agents_md = ""` turns it off for one agent.
- A procedure still belongs in a skill. The text is for rules, not for
  steps.
