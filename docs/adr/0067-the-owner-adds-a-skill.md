# ADR 0067: The owner adds a skill

## Status

Accepted, 2026-12-06. Milestone M5.22. Mark asked for it from zerg: "the
workspace is missing skills, and I want a way for someone to add skills".

## Context

A skill is a `SKILL.md` in the skills folder (ADR 0024). Two paths wrote
one until now. The owner put a file in the folder by hand, or littleguy
drafted a skill and the owner accepted it. On a Sprite the owner has no
shell and no lg pages (ADR 0015), so only the second path is open, and
the owner cannot write a skill at all.

zerg talks to `lg serve` through the owner hook only. A skill from zerg
needs an owner request.

## Decision

- **An `add_skill` owner request.** It takes `name`, `description`,
  `body` and an optional `replace`. It writes `<dir>/<name>/SKILL.md`
  with `author: owner`, syncs the overlay at once, and answers `skills`
  with the listing after it, as accept and retire do.
- **The engine's check comes first.** A name outside 1 to 64 of a-z, 0-9,
  `_` and `-`, an empty or long description, or a large body is refused
  with the engine's reason. So a name never leaves the skills folder.
- **A name that a skill has needs `replace`.** Without it the answer is an
  error and the file stays. So does a folder of that name whose file
  loads under another name, or not at all. With `replace` the old folder
  goes to the retired folder first, as an accepted revision does, whatever
  its file holds. Nothing is deleted.
- **A new name needs room.** At 32 skills, the engine's limit, an add of
  a new name is refused. A replace keeps the count, so it goes through.
- **Only the owner may.** The loop refuses another uid. The owner hook
  relays it as any other request. A relay that allows only named kinds,
  such as zerg's app relay, leaves it out unless it means to allow it.
- **lg's skills tab gets the form.** "Add skill" opens it. "Edit" on a
  skill opens it filled, with replace checked. A refused add shows the
  reason and keeps the text.

```json
{"kind": "add_skill", "name": "deploy", "description": "Ship the site.", "body": "1. Build.", "replace": false}
```

## Consequences

- The owner of an agent on a Sprite writes skills from zerg.
- An owner skill skips the council and the draft queue. The owner is the
  one who decides drafts, so a second gate adds nothing.
- `replace` is off the wire when false, so an older caller reads the same.
