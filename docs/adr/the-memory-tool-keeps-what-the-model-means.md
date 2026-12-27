# ADR: The memory tool keeps what the model means

## Status

Accepted. It fixes the three rough edges of issue #241.

## Context

The Snag session of 2026-12-09 found three rough edges in the memory:

1. **A list entry gets a second dash.** The engine shows each entry after
   `- `. A model writes list items, so `- prefers tea` shows as
   `- - prefers tea`.
2. **`old` loses its trailing space.** The engine trims `old`. So
   `old: "fact 1 "` reads as `fact 1`, which more entries hold, and the
   edit fails. A model also copies the shown line `- x` into `old`. No
   entry holds `- x`, so that edit fails too.
3. **A move undercounts the nodes that wait.** `lg embeddings` counted
   only the nodes that held a vector of the old length. A node with no
   vector waits for the fill too.

The engine owns the memory tool, its description and the render. The
rule of this repository is to work around a missing engine piece here.

## Decision

- **A wrapper tidies each edit.** `crate::tidy::Tidy` wraps the memory
  store outside the hold. So the hold, the newer fact and the record see
  the tidy edit. An owner keep and a conflict check do not go through it.
  They send the full text of a stored entry. When that entry changed, the
  edit must fail, and a second read of `old` could find the new entry.
  - A new entry loses the list markers at its start: `-`, `*`, `+` or
    `•`, each with a blank after it. A dash with no blank after it, as
    in `-5 °C`, stays.
  - When the engine cannot find one entry for `old`, the wrapper tries
    `old` as given, then `old` with no marker, then that text trimmed.
    The first text that only one entry holds identifies that entry. A
    text after a marker is a copy of a shown line, so the entry must
    start with it. The wrapper sends the full text of that entry as
    `old`.
  - The wrapper reads the block before each replace and each remove.
- **A copy of the prompt loses its escape** (added 2026-12-27). The prompt
  shows `&`, `<`, `>` and `"` as entities, and a line break as a space. A
  model copied `run &lt;id&gt;` into `old`, and no entry held that text.
  One agent lost at least four edits this way on 2026-12-27.
  - The stored text goes first. When it names no entry, the wrapper
    compares `old` with the shown text of each entry, and sends the full
    stored text of the one that fits.
  - After such a match, the new text loses one level of the escape too. The
    model wrote it from the same prompt.
  - When the stored text matched, an entity in the new text is undone only
    if the entry holds its character and not the entity. So an entry about
    `&lt;` keeps it.
  - An add stays as it is. No entry tells whether `&lt;` is a copy.
- **The full text of an entry is a safe `old`.** An entry that holds the
  full text of entry E also holds the matched text. Only E holds that
  text. Thus the engine edits E and no other entry. The wrapper also
  checks that the trimmed full text matches only E, because the engine
  trims it. A property test checks this.
- **The edit key does not change.** A retried call finds the key in the
  store, and the store changes nothing.
- **The move records the nodes that wait.** After the strip, the journal
  records `waiting`: each node with a text and no vector of the new
  length. The fill finds the same nodes with the same query. A journal
  from before the field shows the old count.
- **Stored entries stay as they are.** An entry with a dash from before
  this fix loses it at its next replace. A migration could change the
  flow labels of an entry, which use its text as their key.

`formal/verus/src/list_marker.rs` proves the marker cut: it stays in the
text, falls after a blank, removes only blanks and markers, and leaves no
marker after blanks alone.

## Consequences

- Fewer memory edits fail, and the prompt shows one dash for each entry.
- A new entry from the memory tool does not start with a list marker and
  a blank. So `- 5 °C` becomes `5 °C`, and `+ 1 for this` becomes
  `1 for this`. `-5 °C` stays.
- A trailing space in `old` now selects an entry where the engine asked
  for more text. With `fact 1 a` and `my fact 1`, `old: "fact 1 "` edits
  `fact 1 a`. The model wrote the space, so this is the entry it means.
- `lg embeddings` shows the count that the fill embeds.
- An entry that an earlier edit stored with `&lt;` stays so until the model
  writes `<` over it.
- When the engine adopts these rules, remove the wrapper.
