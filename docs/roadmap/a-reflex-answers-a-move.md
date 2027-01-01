---
status: next
---

Reflexes: a reflex notices what the agent does, such as a search for a
symbol or a failed build, and adds a short text to the result of that
call. A skill can bring its own, so it shows up in the middle of the work
and on a heartbeat. The owner writes them on a page. Each one is tried on
past calls first, and one op in four is held back to see whether it
changes what the agent does
([ADR: a reflex answers a move](../adr/a-reflex-answers-a-move.md)).

Built: `[[reflex]]` tables in the config and a `reflexes` block in a skill,
each one measured, with a switch on the Reflexes page and in `lg reflexes`.
A button there and on a skill draft shows in how many past tasks a reflex
would have spoken. Next: the page where the owner writes one. The index reflex that is built in goes away when zerg has its
own.
