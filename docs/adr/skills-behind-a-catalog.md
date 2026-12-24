# ADR: Skills behind a catalog

## Status

Accepted, 2026-12-11. Mark asked for it: the tools catalog should also
help the prompt cache when an owner adds tools, servers or skills. It
follows ADR `tools-behind-a-catalog`, ADR `a-frozen-prefix-for-the-cache`
and ADR `the-memory-snapshot-follows-the-message`. It also changes when
the meta tools of the tools catalog join the tools. Amended by ADR
`catalogs-search-by-meaning`: `discover_skills` also ranks by meaning.
Amended by ADR `a-skill-proves-its-gain`, 2026-12-24: the lens adds one more
fixed text after the sentence, that the request wins over a skill. It adds
it to a whole listing too, so the lens now wraps the model with `[skills]
catalog` off, where it hides no skill.

## Context

The prompt cache matches an exact byte prefix: the tools, then the system
prompt, then the messages. A change anywhere misses the cache for every
byte after it.

The engine builds one system prompt: the system text, the skill listing,
then the memory snapshot. The listing holds the name and the summary of
each skill (`autumn_harvest_agent::skill`). ADR
`the-memory-snapshot-follows-the-message` moves the snapshot out of the
system prompt. The listing stays in Tier 0. So each new skill, each
accepted `propose_skill` draft and each edit of a summary changed Tier 0.
Each request then missed the cache from Tier 0 on, and the Claude adapter
dropped each kept thinking block, because its key binds the system prompt.

The tools catalog keeps the tools block the same when an MCP server adds
tools. One gap stayed. `Tools::catalogued` added the meta tools only when
the catalog held a tool. A config with no tool to hide, such as one with
the file tools off and no MCP server, got no meta tools. Its first MCP
server then added three tools to the tools block, and the whole cache
missed.

A mid-conversation home for the listing does not help. The only place
that moves less often than Tier 0 is the opening of the op, where the
snapshot goes. That place moves at each op, so the listing would be
written to the cache again at each op. An owner adds a skill rarely, so
that costs more than it saves.

## Decision

- **A skill lens.** A model wrapper, `skill_catalog::SkillLens`, rewrites
  the engine listing in the system prompt. It keeps the line of each core
  skill. It removes each other line. It puts one fixed sentence after the
  heading: "Call `discover_skills` to find a skill. Call `load_skill` with
  a name to read a skill." The listing then depends only on the core
  skills. A new skill that is not core changes no byte of the request.
- **One new tool.** `discover_skills` finds skills by words in the name
  and the description, as `discover_tools` finds tools
  (`littleguy_core::catalog::rank`). It reads the skills folder. The
  engine tool `load_skill` reads a skill, as before, so the catalog needs
  no `describe` or `execute` tool. `discover_skills` only reads. It is a
  core tool, so the tools catalog never hides it. Its definition names
  no skill, so a new skill changes no tool.
- **The lens acts only when the request offers `discover_skills`.** A run
  without that tool sees the whole listing, so it can still find each
  skill.
- **A run with no skill does not see `discover_skills`.** The engine
  offers `load_skill` only when the run has a skill. A research source
  run has none. The lens removes `discover_skills` from a request with no
  `load_skill`, because the run cannot read what it finds. The removal
  is a pure function of the request, so the cache of such a run holds.
- **The lens finds only the real listing.** The engine puts the listing
  last before the snapshot. The lens splits off the snapshot first
  (`prefix::split_snapshot`). It then takes the last engine head (the
  heading, a blank line and the `load_skill` sentence) after a blank
  line, or the head at the start of a text that is all listing. Each line
  after it must be `` - `name`: summary `` with a skill name, up to the
  end. Else the lens changes nothing. A heading that the system text or a
  note quotes stays as it is. A system text that starts with its own
  "## Skills" heading still gets the lens.
- **The lens sits outside every other wrapper.** `daemon::stacked` puts
  it around the recap, the mask, the steady window and the tools lens. So
  each wrapper, the turn key of the Claude adapter, the sticky cache key
  and the provider see one system prompt for each set of other skills.
- **The meta tools join with no tool to hide.** With `[tools] catalog`
  on, `Tools::catalogued` adds the three meta tools even when the catalog
  is empty. The first MCP server then changes no tool that the provider
  sees.
- **A proof.** `littleguy_core::catalog::lists_skill` decides each line.
  `formal/verus/src/catalog.rs` proves that with the lens on, a skill
  stays exactly when it is core, and that with the lens off, each skill
  stays.
- **Config.** `[skills] catalog` turns the skill catalog on or off. It is
  on by default. `[skills] catalog_keep` names the core skills. A name
  must be a skill name. A core name that matches no skill gives a warning
  at the next sync. A cargo feature, `skill-catalog`, is on by default
  (ADR 0026). A build without it refuses each of the two keys at start
  and at a reload. `config_summary` shows the catalog and the core names.
  `discover_skills` needs `[refine]`, because skills reach the assistant
  only through the refine overlay.

## Consequences

- A new skill that is not core, an accepted draft and an edit of such a
  skill keep the tools, Tier 0 and the conversation in the cache. The
  Claude adapter keeps each thinking block of the current op.
- A change of a core skill still changes Tier 0. An owner keeps the core
  list short and stable.
- A message that needs a skill that is not core costs one more model
  round: `discover_skills`, then `load_skill`.
- The engine says "the system prompt lists the skills" when `load_skill`
  names no skill. With the lens on, the prompt lists only the core. The
  listing sentence names `discover_skills`, so the model can still find
  the skill.
- A config with the tools catalog on and nothing to hide now sends three
  meta tools that find nothing. They cost about the same on each call and
  read from the cache.
- `discover_skills` reads the folder, and `load_skill` reads the overlay.
  The daemon syncs the overlay from the folder at each tick, at each
  skill request and before the op of each message. So a skill that is in
  the folder when a message starts loads in that message. The engine reads
  the overlay once per op. So only a skill that arrives during an op can
  show in `discover_skills` before `load_skill` loads it. The next message
  loads it.
- With no skill at all, the engine writes no listing and offers no
  `load_skill`. So the first skill changes the tools block and Tier 0
  once, and so does the removal of the last skill. Each other skill that
  is not core changes nothing.
- With an empty catalog, `discover_tools` says that the catalog has no
  tool yet, and `discover_skills` says that there is no skill yet.
