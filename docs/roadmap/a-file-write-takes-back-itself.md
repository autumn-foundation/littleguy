---
status: done
---

A file write takes back itself: under `[reversibility] mode = "enforce"`,
`write_file` and `delete_file` run with no ask of their class, and the card
of a later call that waits offers their undo. The undo moves the workspace
back to its snapshot from before the call, so a replaced or a deleted file
comes back with its text. A refused call, such as a bad path, no longer
holds the next one ([ADR: a file write takes back
itself](../adr/a-file-write-takes-back-itself.md))
