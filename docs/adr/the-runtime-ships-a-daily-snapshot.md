# ADR: The runtime ships a daily snapshot

## Status

Accepted, 2026-12-27.

## Context

The queries of the fleet stayed slow with the right plans (ADR
`the-stores-keep-a-connection`). The fleet logs of one hour show what ran
beside them.

- `autumn-coder` shipped a base snapshot of its runtime file: 2.65 GB in
  1,076 s, from 00:26:16 to 00:44:12. Lookups by key took 50 ms to 2.4 s
  every few seconds until 00:40:27. That fits the read and the compression
  of the file, with the upload after them. A mutant run went on until
  00:41:46, so the slow calls stopped before it did.
- `skills` shipped 2.55 GB in 262 s. Before that, one checkpoint of its
  runtime took 44 s. In the same minute, its ticks failed with "database
  is locked".

The replicator reads the whole file for a base snapshot, compresses it onto
the same disk, syncs it, and uploads it. autumn-web starts a new one each
hour by default, and lg kept that default. Both ships came right after a
checkpoint, which is how an expired generation starts.

The runtime file holds each run that ended in the last `[runs] keep_days`,
30 by default. Each run holds the state of the assistant more than once.

## Decision

A runtime file, also the one of a side thread, ships a base snapshot once a
day. The tenant database and the memory keep the hourly one: they hold
megabytes.

The WAL still ships every half of `rpo_secs`. So a crash loses as little as
before.

## Rejected

- **A shorter `keep_days`.** It deletes run logs that the owner can read
  today. That is the choice of the owner. It also frees pages inside the
  file, and the file keeps its size without a `VACUUM`.
- **No snapshot while a run is in flight.** A busy agent would then never
  ship one.

## Consequences

- A busy agent reads, compresses and uploads the file once a day, not once
  an hour. The replica keeps fewer copies of it.
- A restore replays up to a day of WAL, not up to an hour.
- A start of `lg serve` still ships a base snapshot, because the replicator
  forgets its generation when the process ends. A fix belongs in
  autumn-web.
- A snapshot still slows the queries beside it while it runs.
