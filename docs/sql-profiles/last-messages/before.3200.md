# SQL profile: the owner reads a history of 3200 turns

`cargo xtask profile sql --turns 3200`. 292 past conversations of lengths in the cycle [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90], one message in 4 from another source, and the live conversation.

## List the past conversations

3 statements, 216960 VM steps, 5140 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 33.3% | 216931 | 100.0% | 5140 | 3 | 0 | `WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON ...` |
| runtime | 1 | 33.3% | 24 | 0.0% | 0 | 0 | 0 | `SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name ...` |
| runtime | 1 | 33.3% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:192`: 1 calls, 48014 us held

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

## Open 4 conversations ([2, 2273, 4549, 4559], 28 turns shown)

16 statements, 6276 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 25.0% | 4936 | 78.6% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 4 | 25.0% | 836 | 13.3% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 8 | 50.0% | 504 | 8.0% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:362`: 4 calls, 5257 us held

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

## Open the longest conversation (4258, 68 turns of the person, 136 turns shown)

4 statements, 28092 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 25.0% | 23413 | 83.3% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 1 | 25.0% | 2747 | 9.8% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 2 | 50.0% | 1932 | 6.9% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:362`: 1 calls, 12261 us held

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

3 statements, 279132 VM steps, 9229 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 3 | 100.0% | 279132 | 100.0% | 9229 | 0 | 0 | `SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcr...` |

Hold per call site (microseconds, context only):

- `runtime conversations/find.rs:135`: 3 calls, 29897 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0 THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END ELSE coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN coalesce((SELECT CASE WHEN t.signal_seq = s.signal_seq OR coalesce(json_extract(t.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN t.signal_seq ELSE 0 END FROM harvest_signals AS t CROSS JOIN harvest_executions AS f ON f.exec_id = t.exec_id WHERE t.signal_seq >= s.signal_seq AND t.name = ?4 AND f.workflow_name = ?1 AND f.workflow_id = ?2 AND ((json_extract(t.payload_json, '$.op.type') = 'user_message' AND t.idempotency_key LIKE ?3 ESCAPE '\') OR (t.signal_seq > s.signal_seq AND coalesce(json_extract(t.payload_json, '$.op.action'), '') = 'clear_transcript')) ORDER BY t.signal_seq LIMIT 1), 0) END AS first FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0) OR coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript') ORDER BY s.signal_seq DESC /* scan: a find walks the ops newest first and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH t USING INTEGER PRIMARY KEY (rowid>?)
SEARCH f USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```

## Read the plans (240 ideas and 32 goals filed; 16 goals, 53 open and 20 answered ideas shown)

5 statements, 10368 VM steps, 0 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 4871 | 47.0% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 20.0% | 3686 | 35.6% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 20.0% | 846 | 8.2% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 20.0% | 532 | 5.1% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 433 | 4.2% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:916`: 1 calls, 9779 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC LIMIT 20
SEARCH ideas USING INDEX ideas_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH idea_notes USING COVERING INDEX idea_notes_idea (idea=?)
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

## Recall "Lisbon trip" with the mirror level (8 hits)

5 statements, 4294 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 2475 | 57.6% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 20.0% | 846 | 19.7% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 20.0% | 532 | 12.4% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 433 | 10.1% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| stores | 1 | 20.0% | 8 | 0.2% | 0 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |

Hold per call site (microseconds, context only):

- `stores plans.rs:895`: 1 calls, 453 us held
- `stores scripts.rs:403`: 1 calls, 70 us held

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

23 statements, 141160 VM steps, 0 full-scan steps, 5 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 4.3% | 136583 | 96.8% | 0 | 2 | 0 | `SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS...` |
| stores | 1 | 4.3% | 2475 | 1.8% | 0 | 0 | 0 | `SELECT n.idea, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id ...` |
| stores | 1 | 4.3% | 846 | 0.6% | 0 | 0 | 0 | `SELECT n.goal, n.id, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id ...` |
| stores | 1 | 4.3% | 532 | 0.4% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 4.3% | 433 | 0.3% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| runtime | 2 | 8.7% | 74 | 0.1% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| stores | 1 | 4.3% | 52 | 0.0% | 0 | 2 | 0 | `SELECT store, model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT...` |
| stores | 1 | 4.3% | 32 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 1 | 4.3% | 20 | 0.0% | 0 | 0 | 0 | `INSERT OR IGNORE INTO calendar_ids (id, calendar) VALUES (1, lower(hex(randomblob(16))))` |
| stores | 2 | 8.7% | 16 | 0.0% | 0 | 0 | 0 | `SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads ORDER BY active_ms DESC, id DESC` |
| stores | 2 | 8.7% | 15 | 0.0% | 0 | 0 | 0 | `SELECT calendar FROM calendar_ids WHERE id = 1` |
| stores | 1 | 4.3% | 15 | 0.0% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'cancelled' AND at_ms > ?1 AND at_ms <= ?2 ORDER BY at_ms, id LIMIT ?3` |
| runtime | 1 | 4.3% | 13 | 0.0% | 0 | 0 | 0 | `SELECT min(recorded_at) FROM harvest_llm_ledger` |
| stores | 1 | 4.3% | 10 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 10 | 0.0% | 0 | 0 | 0 | `SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 9 | 0.0% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id` |
| stores | 1 | 4.3% | 9 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1 | 4.3% | 8 | 0.0% | 0 | 0 | 0 | `SELECT name, text, updated_ms FROM notes ORDER BY name` |
| stores | 1 | 4.3% | 5 | 0.0% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 1 | 4.3% | 3 | 0.0% | 0 | 0 | 0 | `COMMIT` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 2 calls, 98 us held
- `runtime runlog.rs:224`: 1 calls, 8657 us held
- `runtime runlog.rs:262`: 1 calls, 17 us held
- `stores memory_left.rs:82`: 1 calls, 184 us held
- `stores notes.rs:99`: 1 calls, 196 us held
- `stores off_ledger.rs:136`: 1 calls, 536 us held
- `stores plans.rs:895`: 1 calls, 299 us held
- `stores seen.rs:103`: 1 calls, 217 us held
- `stores seen.rs:94`: 1 calls, 17 us held
- `stores subthreads.rs:195`: 2 calls, 104 us held
- `stores tick_log.rs:114`: 1 calls, 234 us held
- `stores wakes.rs:396`: 1 calls, 10 us held
- `stores wakes.rs:425`: 1 calls, 43 us held
- `stores wakes.rs:454`: 1 calls, 119 us held
- `stores wakes.rs:457`: 1 calls, 53 us held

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
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT store, model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND NOT EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 4 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY store, model ORDER BY store, 6 DESC, model
CO-ROUTINE (subquery-12)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 3
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 6
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-12)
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
-- SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads ORDER BY active_ms DESC, id DESC
SCAN subthreads USING INDEX subthreads_active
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

## Read the rhythm, the brief wait and the diary of 28 days (3200 turns in the window)

6 statements, 254410 VM steps, 9116 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 2 | 33.3% | 156174 | 61.4% | 9116 | 0 | 0 | `SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name ...` |
| runtime | 1 | 16.7% | 98164 | 38.6% | 0 | 1 | 0 | `SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm...` |
| stores | 1 | 16.7% | 51 | 0.0% | 0 | 1 | 0 | `SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, m...` |
| stores | 1 | 16.7% | 11 | 0.0% | 0 | 0 | 0 | `SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC` |
| stores | 1 | 16.7% | 10 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |

Hold per call site (microseconds, context only):

- `runtime conversations/times.rs:52`: 2 calls, 16239 us held
- `runtime runlog.rs:280`: 1 calls, 1257 us held
- `stores off_ledger.rs:179`: 1 calls, 189 us held
- `stores tick_log.rs:114`: 1 calls, 17 us held
- `stores tick_log.rs:137`: 1 calls, 260 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND s.received_at >= ?5 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq /* scan: the rhythm counts each turn of its window */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY 1 ORDER BY 1
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND NOT EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 4 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY 1 ORDER BY 1
CO-ROUTINE (subquery-12)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 3
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 6
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-12)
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

## Read the rhythm, the brief wait and the diary of 90 days (3200 turns in the window)

8 statements, 281800 VM steps, 18232 full-scan steps, 2 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 2 | 25.0% | 156174 | 55.4% | 9116 | 0 | 0 | `SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name ...` |
| runtime | 1 | 12.5% | 98164 | 34.8% | 0 | 1 | 0 | `SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm...` |
| runtime | 2 | 25.0% | 27390 | 9.7% | 9116 | 0 | 0 | `SELECT EXISTS (SELECT 1 FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.re...` |
| stores | 1 | 12.5% | 51 | 0.0% | 0 | 1 | 0 | `SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, m...` |
| stores | 1 | 12.5% | 11 | 0.0% | 0 | 0 | 0 | `SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC` |
| stores | 1 | 12.5% | 10 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |

Hold per call site (microseconds, context only):

- `runtime conversations/times.rs:52`: 2 calls, 16658 us held
- `runtime conversations/times.rs:97`: 2 calls, 1482 us held
- `runtime runlog.rs:280`: 1 calls, 1140 us held
- `stores off_ledger.rs:179`: 1 calls, 403 us held
- `stores tick_log.rs:114`: 1 calls, 17 us held
- `stores tick_log.rs:137`: 1 calls, 47 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.received_at FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND s.received_at >= ?5 AND json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' ORDER BY s.signal_seq /* scan: the rhythm counts each turn of its window */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT recorded_at / ?2 * ?2, count(*), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY 1 ORDER BY 1
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT EXISTS (SELECT 1 FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.received_at <= ?4 AND s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2) /* scan: from the oldest signal to the first one of the agent before the moment */
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) FROM (SELECT 0 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM skill_trial_usage WHERE at_ms >= ?1) UNION ALL SELECT 1 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND NOT EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 2 AS store, * FROM (SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND EXISTS (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run WHERE t.id = u.trial AND r.skill IS NOT NULL)) UNION ALL SELECT 3 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM skill_vets WHERE at_ms >= ?1 AND model <> '') UNION ALL SELECT 4 AS store, * FROM (SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, COALESCE(output_tokens, 0) AS output_tokens, COALESCE(cost_usd_micros, 0) AS cost_usd_micros, cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1)) GROUP BY 1 ORDER BY 1
CO-ROUTINE (subquery-12)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 3
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH u USING INDEX prompt_trial_usage_at (at_ms>?)
CORRELATED SCALAR SUBQUERY 6
SEARCH t USING INTEGER PRIMARY KEY (rowid=?)
SEARCH r USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
UNION ALL
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
SCAN (subquery-12)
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

## Send the turns (3200 turns, 292 new conversations, the messages from another source)

84711 statements, 1304066 VM steps, 499 full-scan steps, 18 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 12798 | 15.1% | 459849 | 35.3% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| stores | 8824 | 10.4% | 282368 | 21.7% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 4266 | 5.0% | 157835 | 12.1% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| stores | 4266 | 5.0% | 110916 | 8.5% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 17648 | 20.8% | 88240 | 6.8% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 8824 | 10.4% | 79406 | 6.1% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| runtime | 10086 | 11.9% | 60516 | 4.6% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 17648 | 20.8% | 52944 | 4.1% | 0 | 0 | 0 | `COMMIT` |
| stores | 292 | 0.3% | 8167 | 0.6% | 0 | 0 | 0 | `INSERT INTO seen_marks (id, turns, tail) VALUES (1, ?1, ?2) ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, tail ...` |
| stores | 1 | 0.0% | 3007 | 0.2% | 499 | 0 | 0 | `SELECT id, turns, tail, text FROM kept_news ORDER BY id` |
| stores | 9 | 0.0% | 279 | 0.0% | 0 | 9 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_run...` |
| stores | 9 | 0.0% | 108 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 9 | 0.0% | 108 | 0.0% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 9 | 0.0% | 108 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 9 | 0.0% | 99 | 0.0% | 0 | 9 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 9 | 0.0% | 72 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |
| stores | 3 | 0.0% | 39 | 0.0% | 0 | 0 | 0 | `SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1` |
| runtime | 1 | 0.0% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 12798 calls, 439899 us held
- `stores conflict.rs:149`: 3 calls, 209 us held
- `stores held.rs:293`: 4266 calls, 551149 us held
- `stores prompt_evals.rs:352`: 9 calls, 1146 us held
- `stores prompt_evals.rs:632`: 9 calls, 605 us held
- `stores scripts.rs:285`: 9 calls, 503 us held
- `stores seen.rs:160`: 8824 calls, 1030007 us held
- `stores seen.rs:85`: 292 calls, 23803 us held
- `stores skill_evals.rs:1188`: 9 calls, 1538 us held
- `stores skill_evals.rs:675`: 9 calls, 905 us held
- `stores skill_vets.rs:336`: 9 calls, 342 us held
- `stores wakes.rs:222`: 4266 calls, 557287 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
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
-- INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake
SCALAR SUBQUERY 1
SEARCH wakes
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, turns, tail, text FROM kept_news ORDER BY id
SCAN kept_news
```
```text
-- SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_runs WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1
SEARCH prompt_runs USING INDEX prompt_runs_state (state=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta, session_evals, evidence FROM skill_eval_runs WHERE state = 'queued' ORDER BY id LIMIT 1
SEARCH skill_eval_runs USING INDEX skill_eval_runs_state (state=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT value FROM prompt_meta WHERE key = ?1
SEARCH prompt_meta USING INDEX sqlite_autoindex_prompt_meta_1 (key=?)
```
```text
-- SELECT value FROM skill_evals_meta WHERE key = ?1
SEARCH skill_evals_meta USING INDEX sqlite_autoindex_skill_evals_meta_1 (key=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1
SCAN vet_queue
```
```text
-- SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1
SEARCH fact_checks USING INDEX sqlite_autoindex_fact_checks_1 (scope=?)
```

## Read the last messages of the owner for the coach (150 of 3200 turns)

2 statements, 167698 VM steps, 4864 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 2 | 100.0% | 167698 | 100.0% | 4864 | 0 | 0 | `SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcr...` |

Hold per call site (microseconds, context only):

- `runtime conversations/find.rs:135`: 2 calls, 13928 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.signal_seq, s.received_at, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0 THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END ELSE coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' THEN coalesce((SELECT CASE WHEN t.signal_seq = s.signal_seq OR coalesce(json_extract(t.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN t.signal_seq ELSE 0 END FROM harvest_signals AS t CROSS JOIN harvest_executions AS f ON f.exec_id = t.exec_id WHERE t.signal_seq >= s.signal_seq AND t.name = ?4 AND f.workflow_name = ?1 AND f.workflow_id = ?2 AND ((json_extract(t.payload_json, '$.op.type') = 'user_message' AND t.idempotency_key LIKE ?3 ESCAPE '\') OR (t.signal_seq > s.signal_seq AND coalesce(json_extract(t.payload_json, '$.op.action'), '') = 'clear_transcript')) ORDER BY t.signal_seq LIMIT 1), 0) END AS first FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0) OR coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript') ORDER BY s.signal_seq DESC /* scan: a find walks the ops newest first and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH t USING INTEGER PRIMARY KEY (rowid>?)
SEARCH f USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```

## Run the heartbeat precheck between two goal checks (research on, work: true)

2 statements, 28 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 50.0% | 15 | 53.6% | 0 | 0 | 0 | `SELECT EXISTS (SELECT 1 FROM ideas WHERE status = 'open')` |
| stores | 1 | 50.0% | 13 | 46.4% | 0 | 0 | 0 | `SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 ORDER BY next_check_ms, id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:844`: 1 calls, 46 us held
- `stores plans.rs:871`: 1 calls, 13 us held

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

