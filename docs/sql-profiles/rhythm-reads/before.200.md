# SQL profile: the owner reads a history of 200 turns

`cargo xtask profile sql --turns 200`. 23 past conversations of lengths in the cycle [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90], one message in 4 from another source, and the live conversation.

## List the past conversations

3 statements, 14260 VM steps, 333 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 33.3% | 14231 | 99.8% | 333 | 3 | 0 | `WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON ...` |
| runtime | 1 | 33.3% | 24 | 0.2% | 0 | 0 | 0 | `SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name ...` |
| runtime | 1 | 33.3% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:192`: 1 calls, 3510 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript'), bounds AS ( SELECT coalesce(lag(seq) OVER (ORDER BY seq), 0) AS lo, seq AS hi FROM clears UNION ALL SELECT coalesce(max(seq), 0), NULL FROM clears ), parts AS ( SELECT b.lo, b.hi IS NULL AS live, min(s.signal_seq) AS id, min(s.received_at) AS started_ms, max(s.received_at) AS last_ms, count(*) AS turns FROM bounds AS b CROSS JOIN harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.signal_seq >= b.lo AND s.signal_seq < coalesce(b.hi, 9223372036854775807) AND +s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' GROUP BY b.lo ) SELECT p.id, p.started_ms, p.last_ms, p.turns, coalesce(json_extract(s.payload_json, '$.op.text'), ''), p.live FROM parts AS p JOIN harvest_signals AS s ON s.signal_seq = p.id ORDER BY p.id DESC /* scan: the listing names every conversation, so it reads each op */
CO-ROUTINE parts
CO-ROUTINE bounds
COMPOUND QUERY
LEFT-MOST SUBQUERY
CO-ROUTINE (subquery-6)
MATERIALIZE clears
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
SCAN clears
USE TEMP B-TREE FOR ORDER BY
SCAN (subquery-6)
UNION ALL
SEARCH clears
SCAN b
SEARCH s USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
USE TEMP B-TREE FOR GROUP BY
SCAN p
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 ORDER BY rowid LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
```

## Open 4 conversations ([2, 191, 282, 289], 20 turns shown)

16 statements, 4637 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 25.0% | 3560 | 76.8% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 4 | 25.0% | 685 | 14.8% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 8 | 50.0% | 392 | 8.5% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:362`: 4 calls, 2250 us held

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
-- SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_extract(j.value, '$[0]') AND e.seq = json_extract(j.value, '$[1]')
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH e USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```

## Open the longest conversation (101, 67 turns of the person, 134 turns shown)

4 statements, 27706 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 25.0% | 23069 | 83.3% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 1 | 25.0% | 2733 | 9.9% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 2 | 50.0% | 1904 | 6.9% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:362`: 1 calls, 14030 us held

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
-- SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_extract(j.value, '$[0]') AND e.seq = json_extract(j.value, '$[1]')
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH e USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```

## Find in the past conversations (["Lisbon trip", "Turn 7:", "dentist"], [50, 1, 0] hits)

3 statements, 20939 VM steps, 653 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 3 | 100.0% | 20939 | 100.0% | 653 | 0 | 0 | `SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcr...` |

Hold per call site (microseconds, context only):

- `runtime conversations/find.rs:135`: 3 calls, 3898 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0 THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END ELSE coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN coalesce((SELECT CASE WHEN t.signal_seq = s.signal_seq OR coalesce(json_extract(t.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN t.signal_seq ELSE 0 END FROM harvest_signals AS t CROSS JOIN harvest_executions AS f ON f.exec_id = t.exec_id WHERE t.signal_seq >= s.signal_seq AND t.name = ?4 AND f.workflow_name = ?1 AND f.workflow_id = ?2 AND ((json_extract(t.payload_json, '$.op.type') = 'user_message' AND t.idempotency_key LIKE ?3 ESCAPE '\') OR (t.signal_seq > s.signal_seq AND coalesce(json_extract(t.payload_json, '$.op.action'), '') = 'clear_transcript')) ORDER BY t.signal_seq LIMIT 1), 0) END AS first FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0) OR coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript') ORDER BY s.signal_seq DESC /* scan: a find walks the ops newest first and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH t USING INTEGER PRIMARY KEY (rowid>?)
SEARCH f USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```

## Read the plans (15 ideas and 2 goals filed; 2 goals, 5 open and 8 answered ideas shown)

5 statements, 1288 VM steps, 0 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 726 | 56.4% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 20.0% | 275 | 21.4% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 20.0% | 144 | 11.2% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 20.0% | 94 | 7.3% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 49 | 3.8% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:733`: 1 calls, 475 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC LIMIT 20
SEARCH ideas USING INDEX ideas_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH idea_notes USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
```
```text
-- SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', 'proposed') ORDER BY status = 'proposed', next_check_ms IS NULL, next_check_ms, id
SEARCH goals USING INDEX goals_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id
SEARCH ideas USING INDEX ideas_status (status=?)
```

## Recall "Lisbon trip" with the mirror level (8 hits)

5 statements, 543 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 248 | 45.7% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 20.0% | 144 | 26.5% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 20.0% | 94 | 17.3% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 49 | 9.0% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| stores | 1 | 20.0% | 8 | 1.5% | 0 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |

Hold per call site (microseconds, context only):

- `stores plans.rs:712`: 1 calls, 268 us held
- `stores scripts.rs:403`: 1 calls, 112 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
```
```text
-- SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
```
```text
-- SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', 'proposed') ORDER BY status = 'proposed', next_check_ms IS NULL, next_check_ms, id
SEARCH goals USING INDEX goals_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id
SEARCH ideas USING INDEX ideas_status (status=?)
```
```text
-- SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name
SCAN scripts USING INDEX sqlite_autoindex_scripts_1
```

## Read the other owner pages once each

23 statements, 9371 VM steps, 0 full-scan steps, 5 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 4.3% | 8579 | 91.5% | 0 | 2 | 0 | `SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS...` |
| stores | 1 | 4.3% | 248 | 2.6% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 4.3% | 144 | 1.5% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 4.3% | 94 | 1.0% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 4.3% | 49 | 0.5% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| stores | 1 | 4.3% | 46 | 0.5% | 0 | 2 | 0 | `SELECT store, model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT...` |
| stores | 1 | 4.3% | 32 | 0.3% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 2 | 8.7% | 32 | 0.3% | 0 | 0 | 0 | `SELECT max(seq) FROM harvest_events WHERE exec_id = ?1` |
| runtime | 2 | 8.7% | 30 | 0.3% | 0 | 0 | 0 | `SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1` |
| stores | 1 | 4.3% | 20 | 0.2% | 0 | 0 | 0 | `INSERT OR IGNORE INTO calendar_ids (id, calendar) VALUES (1, lower(hex(randomblob(16))))` |
| stores | 2 | 8.7% | 15 | 0.2% | 0 | 0 | 0 | `SELECT calendar FROM calendar_ids WHERE id = 1` |
| stores | 1 | 4.3% | 15 | 0.2% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'cancelled' AND at_ms > ?1 AND at_ms <= ?2 ORDER BY at_ms, id LIMIT ?3` |
| runtime | 1 | 4.3% | 13 | 0.1% | 0 | 0 | 0 | `SELECT min(recorded_at) FROM harvest_llm_ledger` |
| stores | 1 | 4.3% | 10 | 0.1% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 10 | 0.1% | 0 | 0 | 0 | `SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id` |
| stores | 1 | 4.3% | 9 | 0.1% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1 | 4.3% | 8 | 0.1% | 0 | 0 | 0 | `SELECT name, text, updated_ms FROM notes ORDER BY name` |
| stores | 1 | 4.3% | 5 | 0.1% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 1 | 4.3% | 3 | 0.0% | 0 | 0 | 0 | `COMMIT` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:871`: 2 calls, 124 us held
- `runtime runlog.rs:224`: 1 calls, 358 us held
- `runtime runlog.rs:262`: 1 calls, 25 us held
- `stores memory_left.rs:82`: 1 calls, 41 us held
- `stores notes.rs:99`: 1 calls, 71 us held
- `stores off_ledger.rs:121`: 1 calls, 258 us held
- `stores plans.rs:712`: 1 calls, 230 us held
- `stores seen.rs:103`: 1 calls, 126 us held
- `stores seen.rs:94`: 1 calls, 23 us held
- `stores tick_log.rs:75`: 1 calls, 71 us held
- `stores wakes.rs:272`: 1 calls, 15 us held
- `stores wakes.rs:301`: 1 calls, 49 us held
- `stores wakes.rs:330`: 1 calls, 19 us held
- `stores wakes.rs:333`: 1 calls, 83 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL), cast(avg(latency_ms) AS INTEGER), max(latency_ms) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY model ORDER BY 5 DESC, 2 DESC, model
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
```
```text
-- SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
```
```text
-- SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', 'proposed') ORDER BY status = 'proposed', next_check_ms IS NULL, next_check_ms, id
SEARCH goals USING INDEX goals_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id
SEARCH ideas USING INDEX ideas_status (status=?)
```
```text
-- SELECT store, model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY store, model ORDER BY store, 6 DESC, model
CO-ROUTINE (subquery-8)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH prompt_trial_usage USING INDEX prompt_trial_usage_at (at_ms>?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-8)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SCAN kept_news
SCALAR SUBQUERY 2
SEARCH kept_news
```
```text
-- SELECT max(seq) FROM harvest_events WHERE exec_id = ?1
SEARCH harvest_events USING COVERING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
```
```text
-- SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1
SEARCH harvest_executions USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT calendar FROM calendar_ids WHERE id = 1
SEARCH calendar_ids USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, at_ms, about FROM wakes WHERE status = 'cancelled' AND at_ms > ?1 AND at_ms <= ?2 ORDER BY at_ms, id LIMIT ?3
SEARCH wakes USING INDEX wakes_status (status=? AND at_ms>? AND at_ms<?)
```
```text
-- SELECT min(recorded_at) FROM harvest_llm_ledger
SEARCH harvest_llm_ledger USING COVERING INDEX idx_harvest_llm_ledger_recorded_at
```
```text
-- SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1
SCAN tick_log
```
```text
-- SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1
SCAN memory_left
```
```text
-- SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id
SEARCH wakes USING INDEX wakes_status (status=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT name, text, updated_ms FROM notes ORDER BY name
SCAN notes USING INDEX sqlite_autoindex_notes_1
```

## Read the rhythm, the brief wait and the diary of 28 days (200 turns in the window)

8 statements, 24248 VM steps, 1156 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 2 | 25.0% | 9870 | 40.7% | 578 | 0 | 0 | `SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name ...` |
| runtime | 2 | 25.0% | 8148 | 33.6% | 578 | 0 | 0 | `SELECT min(s.received_at) FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s....` |
| runtime | 1 | 12.5% | 6164 | 25.4% | 0 | 1 | 0 | `SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm...` |
| stores | 1 | 12.5% | 45 | 0.2% | 0 | 1 | 0 | `SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, m...` |
| stores | 1 | 12.5% | 11 | 0.0% | 0 | 0 | 0 | `SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC` |
| stores | 1 | 12.5% | 10 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |

Hold per call site (microseconds, context only):

- `runtime conversations/times.rs:61`: 2 calls, 2017 us held
- `runtime runlog.rs:280`: 1 calls, 227 us held
- `stores off_ledger.rs:164`: 1 calls, 428 us held
- `stores tick_log.rs:75`: 1 calls, 27 us held
- `stores tick_log.rs:98`: 1 calls, 69 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND s.received_at >= ?5 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq /* scan: the rhythm counts each turn of its window */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT min(s.received_at) FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 /* scan: the oldest op of the agent */
SEARCH s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY 1 ORDER BY 1
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY 1 ORDER BY 1
CO-ROUTINE (subquery-8)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH prompt_trial_usage USING INDEX prompt_trial_usage_at (at_ms>?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-8)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC
SEARCH tick_log USING INDEX tick_log_kind (kind=?)
```
```text
-- SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1
SCAN tick_log
```

## Read the rhythm, the brief wait and the diary of 90 days (200 turns in the window)

10 statements, 24260 VM steps, 1156 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 2 | 20.0% | 9870 | 40.7% | 578 | 0 | 0 | `SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name ...` |
| runtime | 2 | 20.0% | 8148 | 33.6% | 578 | 0 | 0 | `SELECT min(s.received_at) FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s....` |
| runtime | 1 | 10.0% | 6164 | 25.4% | 0 | 1 | 0 | `SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm...` |
| stores | 1 | 10.0% | 45 | 0.2% | 0 | 1 | 0 | `SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, m...` |
| runtime | 2 | 20.0% | 12 | 0.0% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 1 | 10.0% | 11 | 0.0% | 0 | 0 | 0 | `SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC` |
| stores | 1 | 10.0% | 10 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |

Hold per call site (microseconds, context only):

- `runtime conversations/times.rs:61`: 2 calls, 1553 us held
- `runtime runlog.rs:280`: 1 calls, 149 us held
- `stores off_ledger.rs:164`: 1 calls, 258 us held
- `stores tick_log.rs:75`: 1 calls, 16 us held
- `stores tick_log.rs:98`: 1 calls, 125 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND s.received_at >= ?5 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq /* scan: the rhythm counts each turn of its window */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT min(s.received_at) FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 /* scan: the oldest op of the agent */
SEARCH s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY 1 ORDER BY 1
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY 1 ORDER BY 1
CO-ROUTINE (subquery-8)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH prompt_trial_usage USING INDEX prompt_trial_usage_at (at_ms>?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-8)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC
SEARCH tick_log USING INDEX tick_log_kind (kind=?)
```
```text
-- SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1
SCAN tick_log
```

## Send the turns (200 turns, 23 new conversations, the messages from another source)

5847 statements, 86739 VM steps, 32 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 555 | 9.5% | 17760 | 20.5% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 290 | 5.0% | 13630 | 15.7% | 0 | 0 | 0 | `SELECT json_extract(event_json, '$.data.value') FROM harvest_events WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 AND js...` |
| stores | 266 | 4.5% | 9835 | 11.3% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| runtime | 532 | 9.1% | 8512 | 9.8% | 0 | 0 | 0 | `SELECT max(seq) FROM harvest_events WHERE exec_id = ?1` |
| runtime | 531 | 9.1% | 8254 | 9.5% | 0 | 0 | 0 | `SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1` |
| stores | 266 | 4.5% | 6916 | 8.0% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 1110 | 19.0% | 5550 | 6.4% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| runtime | 290 | 5.0% | 5220 | 6.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 555 | 9.5% | 4985 | 5.7% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1110 | 19.0% | 3330 | 3.8% | 0 | 0 | 0 | `COMMIT` |
| runtime | 317 | 5.4% | 1902 | 2.2% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 23 | 0.4% | 635 | 0.7% | 0 | 0 | 0 | `INSERT INTO seen_marks (id, turns, tail) VALUES (1, ?1, ?2) ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, tail ...` |
| stores | 1 | 0.0% | 205 | 0.2% | 32 | 0 | 0 | `SELECT id, turns, tail, text FROM kept_news ORDER BY id` |
| runtime | 1 | 0.0% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:871`: 532 calls, 48339 us held
- `stores held.rs:293`: 266 calls, 30467 us held
- `stores seen.rs:160`: 555 calls, 60780 us held
- `stores seen.rs:85`: 23 calls, 1895 us held
- `stores wakes.rs:198`: 266 calls, 39283 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SCAN kept_news
SCALAR SUBQUERY 2
SEARCH kept_news
```
```text
-- SELECT json_extract(event_json, '$.data.value') FROM harvest_events WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 AND json_extract(event_json, '$.type') = 'SideEffectRecorded' AND json_extract(event_json, '$.data.name') = ?2 ORDER BY seq DESC LIMIT 1
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq>? AND seq<?)
```
```text
-- INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake
SCALAR SUBQUERY 1
SEARCH wakes
```
```text
-- SELECT max(seq) FROM harvest_events WHERE exec_id = ?1
SEARCH harvest_events USING COVERING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
```
```text
-- SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1
SEARCH harvest_executions USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, turns, tail, text FROM kept_news ORDER BY id
SCAN kept_news
```

## Run the heartbeat precheck between two goal checks (research on, work: true)

2 statements, 28 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 50.0% | 15 | 53.6% | 0 | 0 | 0 | `SELECT EXISTS (SELECT 1 FROM ideas WHERE status = 'open')` |
| stores | 1 | 50.0% | 13 | 46.4% | 0 | 0 | 0 | `SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 ORDER BY next_check_ms, id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:661`: 1 calls, 20 us held
- `stores plans.rs:688`: 1 calls, 13 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT EXISTS (SELECT 1 FROM ideas WHERE status = 'open')
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SEARCH ideas USING COVERING INDEX ideas_status (status=?)
```
```text
-- SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 ORDER BY next_check_ms, id
SEARCH goals USING COVERING INDEX goals_status (status=? AND next_check_ms<?)
```

