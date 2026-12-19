# SQL profile: the owner reads a history of 3200 turns

`cargo xtask profile sql --turns 3200`. 292 past conversations of lengths in the cycle [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90], one message in 4 from another source, and the live conversation.

## List the past conversations

3 statements, 600427 VM steps, 9114 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 33.3% | 600398 | 100.0% | 9114 | 3 | 0 | `WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_mes...` |
| runtime | 1 | 33.3% | 24 | 0.0% | 0 | 0 | 0 | `SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name ...` |
| runtime | 1 | 33.3% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:154`: 1 calls, 20105 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\') AS turn, coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AS clear FROM harvest_signals AS s JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 ), marked AS ( SELECT *, sum(clear) OVER (ORDER BY signal_seq) AS part FROM ops ), parts AS ( SELECT part, min(signal_seq) FILTER (WHERE turn) AS id, min(received_at) FILTER (WHERE turn) AS started_ms, max(received_at) FILTER (WHERE turn) AS last_ms, count(*) FILTER (WHERE turn) AS turns FROM marked GROUP BY part ) SELECT p.id, p.started_ms, p.last_ms, p.turns, coalesce(json_extract(s.payload_json, '$.op.text'), ''), p.part = (SELECT max(part) FROM marked) FROM parts AS p JOIN harvest_signals AS s ON s.signal_seq = p.id WHERE p.turns > 0 ORDER BY p.id DESC
CO-ROUTINE parts
MATERIALIZE marked
CO-ROUTINE (subquery-6)
SEARCH e USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
SEARCH s USING INDEX idx_harvest_signals_exec_arrival (exec_id=?)
USE TEMP B-TREE FOR ORDER BY
SCAN (subquery-6)
SCAN marked
USE TEMP B-TREE FOR GROUP BY
SCAN p
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
SCALAR SUBQUERY 4
SEARCH marked
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 ORDER BY rowid LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
```

## Open 4 conversations ([1, 2272, 4548, 4558], 28 turns shown)

16 statements, 4521 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 25.0% | 3424 | 75.7% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 4 | 25.0% | 825 | 18.2% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 4 | 25.0% | 252 | 5.6% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON...` |
| runtime | 4 | 25.0% | 20 | 0.4% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:295`: 4 calls, 3045 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_json, '$.data.payload.op.message_id') FROM harvest_events WHERE exec_id IN (SELECT value FROM json_each(?1)) ORDER BY exec_id, seq
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
```
```text
-- SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.signal_seq >= coalesce( (SELECT s.signal_seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AND s.signal_seq <= ?5 ORDER BY s.signal_seq DESC LIMIT 1), -9223372036854775808) AND s.signal_seq < coalesce( (SELECT s.signal_seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AND s.signal_seq > ?5 ORDER BY s.signal_seq LIMIT 1), 9223372036854775807) AND s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq
SEARCH s USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)
SCALAR SUBQUERY 1
SEARCH s USING INTEGER PRIMARY KEY (rowid<?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
SCALAR SUBQUERY 2
SEARCH s USING INTEGER PRIMARY KEY (rowid>?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_extract(j.value, '$[0]') AND e.seq = json_extract(j.value, '$[1]')
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH e USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```

## Open the longest conversation (4257, 68 turns of the person, 136 turns shown)

4 statements, 19788 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 25.0% | 16069 | 81.2% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 1 | 25.0% | 2748 | 13.9% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 1 | 25.0% | 966 | 4.9% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON...` |
| runtime | 1 | 25.0% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:295`: 1 calls, 5919 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_json, '$.data.payload.op.message_id') FROM harvest_events WHERE exec_id IN (SELECT value FROM json_each(?1)) ORDER BY exec_id, seq
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
```
```text
-- SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.signal_seq >= coalesce( (SELECT s.signal_seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AND s.signal_seq <= ?5 ORDER BY s.signal_seq DESC LIMIT 1), -9223372036854775808) AND s.signal_seq < coalesce( (SELECT s.signal_seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AND s.signal_seq > ?5 ORDER BY s.signal_seq LIMIT 1), 9223372036854775807) AND s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq
SEARCH s USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)
SCALAR SUBQUERY 1
SEARCH s USING INTEGER PRIMARY KEY (rowid<?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
SCALAR SUBQUERY 2
SEARCH s USING INTEGER PRIMARY KEY (rowid>?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_extract(j.value, '$[0]') AND e.seq = json_extract(j.value, '$[1]')
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH e USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```

