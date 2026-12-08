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

- `runtime conversations.rs:146`: 1 calls, 28446 us held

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

40 statements, 3724399 VM steps, 36456 full-scan steps, 16 sorts, 36456 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 10.0% | 1860586 | 50.0% | 18228 | 8 | 18228 | `WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_mes...` |
| runtime | 4 | 10.0% | 1860414 | 50.0% | 18228 | 8 | 18228 | `WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_mes...` |
| runtime | 14 | 35.0% | 3155 | 0.1% | 0 | 0 | 0 | `SELECT seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_json, '$.dat...` |
| runtime | 14 | 35.0% | 224 | 0.0% | 0 | 0 | 0 | `SELECT json_extract(event_json, '$.data.value.state') FROM harvest_events WHERE exec_id = ?1 AND seq = ?2` |
| runtime | 4 | 10.0% | 20 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:222`: 4 calls, 170311 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\') AS turn, coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AS clear FROM harvest_signals AS s JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 ), marked AS ( SELECT *, sum(clear) OVER (ORDER BY signal_seq) AS part FROM ops ) SELECT m.signal_seq, coalesce(json_extract(m.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM marked AS m JOIN harvest_signals AS s ON s.signal_seq = m.signal_seq WHERE m.turn AND m.part = (SELECT part FROM marked WHERE signal_seq = ?5) ORDER BY m.signal_seq
MATERIALIZE marked
CO-ROUTINE (subquery-5)
SEARCH e USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
SEARCH s USING INDEX idx_harvest_signals_exec_arrival (exec_id=?)
USE TEMP B-TREE FOR ORDER BY
SCAN (subquery-5)
SCAN m
SCALAR SUBQUERY 3
BLOOM FILTER ON marked (signal_seq=?)
SEARCH marked USING AUTOMATIC PARTIAL COVERING INDEX (signal_seq=?)
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- WITH ops AS ( SELECT s.signal_seq, s.received_at, s.payload_json, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\') AS turn, coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AS clear FROM harvest_signals AS s JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 ), marked AS ( SELECT *, sum(clear) OVER (ORDER BY signal_seq) AS part FROM ops ) SELECT signal_seq FROM marked WHERE turn AND part = (SELECT part FROM marked WHERE signal_seq = ?5) ORDER BY signal_seq LIMIT 1
MATERIALIZE marked
CO-ROUTINE (subquery-5)
SEARCH e USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
SEARCH s USING INDEX idx_harvest_signals_exec_arrival (exec_id=?)
USE TEMP B-TREE FOR ORDER BY
SCAN (subquery-5)
SCAN marked
SCALAR SUBQUERY 3
BLOOM FILTER ON marked (signal_seq=?)
SEARCH marked USING AUTOMATIC PARTIAL COVERING INDEX (signal_seq=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_json, '$.data.payload.op.message_id') FROM harvest_events WHERE exec_id = ?1 ORDER BY seq
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
```
```text
-- SELECT json_extract(event_json, '$.data.value.state') FROM harvest_events WHERE exec_id = ?1 AND seq = ?2
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```

