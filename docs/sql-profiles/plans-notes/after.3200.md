# SQL profile: the owner reads a history of 3200 turns

`cargo xtask profile sql --turns 3200`. 292 past conversations of lengths in the cycle [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90], one message in 4 from another source, and the live conversation.

## List the past conversations

3 statements, 216946 VM steps, 5139 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 33.3% | 216917 | 100.0% | 5139 | 3 | 0 | `WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON ...` |
| runtime | 1 | 33.3% | 24 | 0.0% | 0 | 0 | 0 | `SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 FROM harvest_executions WHERE workflow_name ...` |
| runtime | 1 | 33.3% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:203`: 1 calls, 16313 us held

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

## Open 4 conversations ([1, 2272, 4548, 4558], 28 turns shown)

16 statements, 4521 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 4 | 25.0% | 3424 | 75.7% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 4 | 25.0% | 825 | 18.2% | 0 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 4 | 25.0% | 252 | 5.6% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, '$.data.value.state') FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON...` |
| runtime | 4 | 25.0% | 20 | 0.4% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:329`: 4 calls, 3955 us held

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

- `runtime conversations.rs:329`: 1 calls, 11224 us held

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

6 statements, 366761 VM steps, 9227 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 3 | 50.0% | 366746 | 100.0% | 9227 | 0 | 0 | `SELECT s.signal_seq, s.received_at, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LI...` |
| runtime | 3 | 50.0% | 15 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations/find.rs:84`: 3 calls, 33034 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT s.signal_seq, s.received_at, (json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\') AS turn, coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' AS clear, CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?3 ESCAPE '\' AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), lower(?5)) > 0 THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 ORDER BY s.signal_seq DESC /* scan: a find walks the ops newest first and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```

## Read the plans (240 ideas and 32 goals filed; 16 goals, 53 open and 20 answered ideas shown)

5 statements, 11949 VM steps, 0 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 20.0% | 4963 | 41.5% | 0 | 1 | 0 | `SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coa...` |
| stores | 1 | 20.0% | 4871 | 40.8% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 20.0% | 1150 | 9.6% | 0 | 1 | 0 | `SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coa...` |
| stores | 1 | 20.0% | 532 | 4.5% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 20.0% | 433 | 3.6% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:534`: 1 calls, 2696 us held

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

## Read the other owner pages once each

20 statements, 148724 VM steps, 0 full-scan steps, 9 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 1 | 5.0% | 136581 | 91.8% | 0 | 2 | 0 | `SELECT model, count(*), sum(input_tokens), sum(output_tokens), coalesce(sum(cost_usd_micros), 0), sum(cost_usd_micros IS...` |
| stores | 1 | 5.0% | 4963 | 3.3% | 0 | 1 | 0 | `SELECT n.idea, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN idea_notes AS n WHERE n.idea = j.value AND n.id >= coa...` |
| stores | 1 | 5.0% | 4871 | 3.3% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 5.0% | 1150 | 0.8% | 0 | 1 | 0 | `SELECT n.goal, n.at_ms, n.text FROM json_each(?1) AS j CROSS JOIN goal_notes AS n WHERE n.goal = j.value AND n.id >= coa...` |
| stores | 1 | 5.0% | 532 | 0.4% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 5.0% | 433 | 0.3% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |
| runtime | 1 | 5.0% | 32 | 0.0% | 0 | 0 | 0 | `SELECT json_extract(event_json, '$.data.value') FROM harvest_events WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 AND js...` |
| runtime | 2 | 10.0% | 32 | 0.0% | 0 | 0 | 0 | `SELECT max(seq) FROM harvest_events WHERE exec_id = ?1` |
| stores | 1 | 5.0% | 23 | 0.0% | 0 | 2 | 0 | `SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM skill_trial_us...` |
| stores | 1 | 5.0% | 21 | 0.0% | 0 | 1 | 0 | `SELECT model, SUM(calls), SUM(input_tokens), SUM(output_tokens), SUM(cost_usd_micros), SUM(unpriced) FROM prompt_trial_u...` |
| runtime | 1 | 5.0% | 19 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| runtime | 1 | 5.0% | 15 | 0.0% | 0 | 0 | 0 | `SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1` |
| runtime | 2 | 10.0% | 10 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |
| stores | 1 | 5.0% | 9 | 0.0% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id` |
| stores | 1 | 5.0% | 9 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1 | 5.0% | 8 | 0.0% | 0 | 0 | 0 | `SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 5.0% | 8 | 0.0% | 0 | 0 | 0 | `SELECT name, text, updated_ms FROM notes ORDER BY name` |
| stores | 1 | 5.0% | 8 | 0.0% | 0 | 0 | 0 | `SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:549`: 2 calls, 549 us held
- `runtime runlog.rs:227`: 1 calls, 3102 us held
- `stores memory_left.rs:82`: 1 calls, 103 us held
- `stores notes.rs:98`: 1 calls, 235 us held
- `stores plans.rs:534`: 1 calls, 808 us held
- `stores prompt_evals.rs:458`: 1 calls, 98 us held
- `stores seen.rs:49`: 1 calls, 15 us held
- `stores skill_evals.rs:852`: 1 calls, 191 us held
- `stores tick_log.rs:56`: 1 calls, 190 us held
- `stores wakes.rs:192`: 1 calls, 32 us held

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
-- SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id
SEARCH wakes USING INDEX wakes_status (status=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1
SCAN tick_log
```
```text
-- SELECT name, text, updated_ms FROM notes ORDER BY name
SCAN notes USING INDEX sqlite_autoindex_notes_1
```
```text
-- SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms FROM memory_left ORDER BY id DESC LIMIT ?1
SCAN memory_left
```

## Send the turns (3200 turns, 292 new conversations, the messages from another source)

13713 statements, 156189 VM steps, 0 full-scan steps, 9 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 4266 | 31.1% | 110916 | 71.0% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 4558 | 33.2% | 22790 | 14.6% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 4558 | 33.2% | 13674 | 8.8% | 0 | 0 | 0 | `COMMIT` |
| stores | 292 | 2.1% | 8167 | 5.2% | 0 | 0 | 0 | `INSERT INTO seen_marks (id, turns, tail) VALUES (1, ?1, ?2) ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, tail ...` |
| stores | 9 | 0.1% | 279 | 0.2% | 0 | 9 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms FROM prompt_runs WHERE...` |
| stores | 9 | 0.1% | 108 | 0.1% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 9 | 0.1% | 108 | 0.1% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 9 | 0.1% | 108 | 0.1% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 3 | 0.0% | 39 | 0.0% | 0 | 0 | 0 | `SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1` |

Hold per call site (microseconds, context only):

- `stores conflict.rs:139`: 3 calls, 182 us held
- `stores held.rs:238`: 4266 calls, 454130 us held
- `stores prompt_evals.rs:292`: 9 calls, 1062 us held
- `stores prompt_evals.rs:554`: 9 calls, 642 us held
- `stores seen.rs:32`: 292 calls, 13702 us held
- `stores skill_evals.rs:382`: 9 calls, 1018 us held
- `stores skill_evals.rs:818`: 9 calls, 418 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms FROM prompt_runs WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1
SEARCH prompt_runs USING INDEX prompt_runs_state (state=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> '') FROM skill_eval_runs WHERE state = 'queued' ORDER BY id LIMIT 1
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
-- SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1
SEARCH fact_checks USING INDEX sqlite_autoindex_fact_checks_1 (scope=?)
```

