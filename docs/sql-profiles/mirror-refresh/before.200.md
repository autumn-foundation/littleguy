# SQL profile: the owner reads a history of 200 turns

`cargo xtask profile sql --turns 200`. 23 past conversations of lengths in the cycle [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90], one message in 4 from another source, and the live conversation.

## List the past conversations

3 statements, 14245 VM steps, 332 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 33.3% | 14216 | 99.8% | 332 | 3 | 0 | `WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON ...` |
| runtime | 1 | 33.3% | 24 | 0.2% | 0 | 0 | 0 | `SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name ...` |
| runtime | 1 | 33.3% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:204`: 1 calls, 3001 us held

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

## Open 4 conversations ([1, 190, 281, 288], 20 turns shown)

16 statements, 3366 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 25.0% | 2480 | 73.7% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 4 | 25.0% | 670 | 19.9% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 4 | 25.0% | 196 | 5.8% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON...` |
| runtime | 4 | 25.0% | 20 | 0.6% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:330`: 4 calls, 2671 us held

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

## Open the longest conversation (100, 67 turns of the person, 134 turns shown)

4 statements, 19523 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 25.0% | 15833 | 81.1% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 1 | 25.0% | 2733 | 14.0% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 1 | 25.0% | 952 | 4.9% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON...` |
| runtime | 1 | 25.0% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:330`: 1 calls, 9041 us held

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

## Find in the past conversations (["Lisbon trip", "Turn 7:", "dentist"], [50, 1, 0] hits)

6 statements, 26035 VM steps, 651 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 3 | 50.0% | 26020 | 99.9% | 651 | 0 | 0 | `SELECT s.signal_seq, s.received_at, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LI...` |
| runtime | 3 | 50.0% | 15 | 0.1% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations/find.rs:84`: 3 calls, 3850 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.signal_seq, s.received_at, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\') AS turn, coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AS clear, CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0 THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 ORDER BY s.signal_seq DESC /* scan: a find walks the ops newest first and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```

## Read the plans (15 ideas and 2 goals filed; 2 goals, 5 open and 8 answered ideas shown)

5 statements, 1616 VM steps, 0 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 995 | 61.6% | 0 | 1 | 0 | `SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coa...` |
| stores | 1 | 20.0% | 275 | 17.0% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 20.0% | 203 | 12.6% | 0 | 1 | 0 | `SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coa...` |
| stores | 1 | 20.0% | 94 | 5.8% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 49 | 3.0% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:691`: 1 calls, 331 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.idea, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC LIMIT 20
SEARCH ideas USING INDEX ideas_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH idea_notes USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.goal, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
USE TEMP B-TREE FOR ORDER BY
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

6 statements, 1624 VM steps, 0 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 995 | 61.3% | 0 | 1 | 0 | `SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coa...` |
| stores | 1 | 16.7% | 275 | 16.9% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 16.7% | 203 | 12.5% | 0 | 1 | 0 | `SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coa...` |
| stores | 1 | 16.7% | 94 | 5.8% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 16.7% | 49 | 3.0% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| stores | 1 | 16.7% | 8 | 0.5% | 0 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |

Hold per call site (microseconds, context only):

- `stores plans.rs:691`: 1 calls, 223 us held
- `stores scripts.rs:397`: 1 calls, 69 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.idea, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC LIMIT 20
SEARCH ideas USING INDEX ideas_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH idea_notes USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.goal, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
USE TEMP B-TREE FOR ORDER BY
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

23 statements, 10447 VM steps, 0 full-scan steps, 13 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 4.3% | 8579 | 82.1% | 0 | 2 | 0 | `SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS...` |
| stores | 1 | 4.3% | 995 | 9.5% | 0 | 1 | 0 | `SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coa...` |
| stores | 1 | 4.3% | 275 | 2.6% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 4.3% | 203 | 1.9% | 0 | 1 | 0 | `SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coa...` |
| stores | 1 | 4.3% | 94 | 0.9% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 4.3% | 49 | 0.5% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| runtime | 1 | 4.3% | 32 | 0.3% | 0 | 0 | 0 | `SELECT json_extract(event_json, '$.data.value') FROM harvest_events WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 AND js...` |
| runtime | 2 | 8.7% | 32 | 0.3% | 0 | 0 | 0 | `SELECT max(seq) FROM harvest_events WHERE exec_id = ?1` |
| stores | 1 | 4.3% | 24 | 0.2% | 0 | 2 | 0 | `SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0...` |
| stores | 1 | 4.3% | 23 | 0.2% | 0 | 2 | 0 | `SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0...` |
| stores | 1 | 4.3% | 23 | 0.2% | 0 | 2 | 0 | `SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM skill_trial_us...` |
| stores | 1 | 4.3% | 21 | 0.2% | 0 | 1 | 0 | `SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM prompt_trial_u...` |
| runtime | 1 | 4.3% | 19 | 0.2% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| runtime | 1 | 4.3% | 15 | 0.1% | 0 | 0 | 0 | `SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1` |
| runtime | 2 | 8.7% | 10 | 0.1% | 0 | 0 | 0 | `PRAGMA query_only=1` |
| stores | 1 | 4.3% | 10 | 0.1% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 10 | 0.1% | 0 | 0 | 0 | `SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 4.3% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id` |
| stores | 1 | 4.3% | 9 | 0.1% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1 | 4.3% | 8 | 0.1% | 0 | 0 | 0 | `SELECT name, text, updated_ms FROM notes ORDER BY name` |
| stores | 1 | 4.3% | 7 | 0.1% | 0 | 0 | 0 | `SELECT id, turns, tail, text FROM kept_news ORDER BY id` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:720`: 2 calls, 475 us held
- `runtime runlog.rs:227`: 1 calls, 590 us held
- `stores memory_left.rs:82`: 1 calls, 40 us held
- `stores notes.rs:102`: 1 calls, 30 us held
- `stores plans.rs:691`: 1 calls, 160 us held
- `stores prompt_evals.rs:458`: 1 calls, 28 us held
- `stores seen.rs:69`: 1 calls, 14 us held
- `stores seen.rs:78`: 1 calls, 58 us held
- `stores skill_evals.rs:1010`: 1 calls, 89 us held
- `stores skill_vets.rs:425`: 1 calls, 43 us held
- `stores task_skills.rs:229`: 1 calls, 22 us held
- `stores tick_log.rs:56`: 1 calls, 68 us held
- `stores wakes.rs:251`: 1 calls, 50 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS NULL), cast(avg(latency_ms) AS INTEGER), max(latency_ms) FROM harvest_llm_ledger WHERE recorded_at >= ?1 GROUP BY model ORDER BY 5 DESC, 2 DESC, model
SEARCH harvest_llm_ledger USING INDEX idx_harvest_llm_ledger_recorded_at (recorded_at>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coalesce((SELECT m.id FROM idea_notes AS m WHERE m.idea = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.idea, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX idea_notes_idea (idea=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC LIMIT 20
SEARCH ideas USING INDEX ideas_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH idea_notes USING COVERING INDEX idea_notes_idea (idea=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coalesce((SELECT m.id FROM goal_notes AS m WHERE m.goal = j.value ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0) ORDER BY n.goal, n.id
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH n USING INDEX goal_notes_goal (goal=? AND id>?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX goal_notes_goal (goal=?)
USE TEMP B-TREE FOR ORDER BY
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
-- SELECT json_extract(event_json, '$.data.value') FROM harvest_events WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 AND json_extract(event_json, '$.type') = 'SideEffectRecorded' AND json_extract(event_json, '$.data.name') = ?2 ORDER BY seq DESC LIMIT 1
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq>? AND seq<?)
```
```text
-- SELECT max(seq) FROM harvest_events WHERE exec_id = ?1
SEARCH harvest_events USING COVERING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
```
```text
-- SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0)), SUM(cost_usd_micros IS NULL) FROM skill_vets WHERE at_ms >= ?1 AND model <> '' GROUP BY model ORDER BY 5 DESC, model
SEARCH skill_vets USING INDEX skill_vets_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0)), SUM(cost_usd_micros IS NULL) FROM task_skills WHERE at_ms >= ?1 GROUP BY model ORDER BY 5 DESC, model
SEARCH task_skills USING INDEX task_skills_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM skill_trial_usage WHERE at_ms >= ?1 GROUP BY model ORDER BY 5 DESC, model
SEARCH skill_trial_usage USING INDEX skill_trial_usage_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM prompt_trial_usage WHERE at_ms >= ?1 GROUP BY model ORDER BY model
SEARCH prompt_trial_usage USING INDEX prompt_trial_usage_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_key (workflow_name=? AND workflow_id=?)
```
```text
-- SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1
SEARCH harvest_executions USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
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
```text
-- SELECT id, turns, tail, text FROM kept_news ORDER BY id
SCAN kept_news
```

## Send the turns (200 turns, 23 new conversations, the messages from another source)

4456 statements, 40226 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 266 | 6.0% | 9835 | 24.4% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| stores | 266 | 6.0% | 6916 | 17.2% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 1109 | 24.9% | 5545 | 13.8% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 554 | 12.4% | 4986 | 12.4% | 0 | 0 | 0 | `DELETE FROM kept_news WHERE id NOT IN (SELECT id FROM kept_news ORDER BY id DESC LIMIT ?1)` |
| stores | 554 | 12.4% | 4978 | 12.4% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 554 | 12.4% | 3878 | 9.6% | 0 | 0 | 0 | `SELECT id, turns, tail, text FROM kept_news ORDER BY id` |
| stores | 1109 | 24.9% | 3327 | 8.3% | 0 | 0 | 0 | `COMMIT` |
| stores | 23 | 0.5% | 635 | 1.6% | 0 | 0 | 0 | `INSERT INTO seen_marks (id, turns, tail) VALUES (1, ?1, ?2) ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, tail ...` |
| runtime | 21 | 0.5% | 126 | 0.3% | 0 | 0 | 0 | `PRAGMA data_version` |

Hold per call site (microseconds, context only):

- `stores held.rs:238`: 266 calls, 16526 us held
- `stores seen.rs:60`: 23 calls, 837 us held
- `stores seen.rs:92`: 554 calls, 41827 us held
- `stores wakes.rs:195`: 266 calls, 21595 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake
SCALAR SUBQUERY 1
SEARCH wakes
```
```text
-- DELETE FROM kept_news WHERE id NOT IN (SELECT id FROM kept_news ORDER BY id DESC LIMIT ?1)
SCAN kept_news
LIST SUBQUERY 1
SCAN kept_news
CREATE BLOOM FILTER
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

- `stores plans.rs:643`: 1 calls, 13 us held
- `stores plans.rs:670`: 1 calls, 9 us held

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

