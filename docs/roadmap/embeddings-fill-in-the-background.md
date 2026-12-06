---
status: done
---

Embedding work leaves the open and the write lock: a move to new
dimensions and a new model take the old vectors off locally, and a
background fill embeds the nodes that wait, one short batch write at a
time ([ADR: embeddings fill in the background](../adr/embeddings-fill-in-the-background.md)).
