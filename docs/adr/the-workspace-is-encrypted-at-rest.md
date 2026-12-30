# ADR: The workspace is encrypted at rest

## Status

Accepted, 2026-12-24. Roadmap entry
[the-workspace-is-encrypted-at-rest](../roadmap/the-workspace-is-encrypted-at-rest.md).
Issue #514.

## Context

The engine keeps the workspace as snapshots under `workspace/`, beside
`lg.db`. It encrypts them when its codec registry has a key. littleguy gave
it an empty registry, so each snapshot was plain text, and the log warned
about it at each start.

Two facts of the engine shape the change:

- A store with a key refuses a snapshot that is not a codec envelope. So a
  key alone breaks each workspace that exists today.
- The key of a snapshot holds the digest of its plain bytes. So a snapshot
  can be encoded again in place, and the history still names it.

## Decision

- **A sealed data key.** The first start with a ring makes 32 random bytes
  and seals them in `house-keys.json` under the name `workspace-key`, with
  the ring of `LG_SAN_MATEO_KEY`
  ([ADR 0040](0040-house-keys-sealed-with-the-key-ring.md)). The lock of
  the file covers the check and the write, so two processes make one key.
  `lg run` makes it too, in its own folder.
- **The engine encrypts.** The key goes in an `AeadCodec` (AES-256-GCM)
  under the codec key id `w1`. The harness and the pages of the owner use
  the same codecs.
- **A read upgrades a plain snapshot.** `workspace_blobs::Upgrade` wraps
  the folder. It gives the engine an envelope of a plain snapshot, and the
  harness writes that envelope back under the same key. The engine still
  checks the digest. A failed write leaves the plain file, and the next
  read tries again.
- **A page writes nothing.** The pages of the owner read beside the job
  loop. The end of an op can delete the snapshot that a page reads, and a
  write would bring it back. So a page upgrades in memory only.
- **The name is not a variable name.** `lg keys set` and `lg keys import`
  take variable names only, so they cannot replace the data key. `lg keys
  remove` refuses it while a workspace folder of any database there exists
  ([ADR](each-database-has-its-own-workspace.md)), and while a running `lg`
  holds the shared lock `workspace-key.lock`. That `lg` would encrypt with
  a key that no file holds. An owner who lost the ring key stops `lg`,
  moves the folder away, removes the key and starts again. That start
  gives the assistant an empty workspace
  ([ADR](a-lost-workspace-starts-empty.md)).
- **With no ring, nothing changes.** The snapshots stay plain, and the
  warning stays, because it is true.

## Alternatives

| Option | For | Against |
|---|---|---|
| Derive the key from `LG_SAN_MATEO_KEY` | No stored secret | A rotation of the ring makes each snapshot unreadable, unless each retired key stays |
| Encrypt every snapshot at start | No plain file stays | It walks the private folder layout of the engine, and a large workspace slows the start |
| **A sealed data key, upgraded on read** | `lg keys reseal` carries it across a rotation, and no snapshot changes | A lost `house-keys.json` loses the workspace |

## Consequences

- A rotation of the ring seals 32 bytes again. No snapshot changes. The
  data key itself does not rotate. The codecs can hold a second key id
  when that is needed.
- `house-keys.json` now exists beside each database that starts with a
  ring. Such a home needs `LG_SAN_MATEO_KEY` at each later start.
- A malformed `LG_SAN_MATEO_KEY` stops the start, also with no
  `[san_mateo]` section.
- A backup needs `house-keys.json` and `workspace/` together. The replica of
  `[durability]` holds the sealed `workspace-key` beside the snapshots
  ([ADR](the-workspace-ships-to-the-replica.md)).
- An `lg` from before this change cannot read an encrypted workspace, so a
  downgrade loses the use of the files until the next upgrade.
- An encrypted snapshot takes about a third more disk, because the
  envelope holds its bytes in base64.
- A plain snapshot stays plain until a file tool runs. The retention of the
  engine deletes it when a newer one replaces it. Deleted bytes can stay on
  the disk.
- An agent of a fleet with a remote San Mateo has no ring, so its
  snapshots stay plain.
