# SQL profile: the nightly look for real cases after 90 days

`cargo xtask profile sql --looks 90`. 32 kept skills, and 400 messages in the history. The phase holds the idle ticks of the daemon up to the look too.

## Look for real cases of each skill

673 statements, 854871 VM steps, 5633 full-scan steps, 86 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 32 | 4.8% | 710889 | 83.2% | 0 | 64 | 0 | `SELECT message FROM gate_log WHERE at_ms > ?2 AND kind = 'skill' AND name = ?1 AND loaded AND message IS NOT NULL GROUP ...` |
| runtime | 20 | 3.0% | 66340 | 7.8% | 2980 | 0 | 0 | `SELECT s.signal_seq, s.received_at, coalesce(json_extract(s.payload_json, '$.op.text'), '') FROM harvest_signals AS s CR...` |
| runtime | 79 | 11.7% | 26939 | 3.2% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 20 | 3.0% | 24200 | 2.8% | 0 | 0 | 0 | `SELECT s.signal_seq, s.idempotency_key FROM json_each(?1) AS j CROSS JOIN harvest_signals AS s ON s.signal_seq = j.value...` |
| runtime | 80 | 11.9% | 16225 | 1.9% | 2653 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 158 | 23.5% | 4424 | 0.5% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |
| runtime | 80 | 11.9% | 3735 | 0.4% | 0 | 0 | 0 | `SELECT s.idempotency_key, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN...` |
| stores | 20 | 3.0% | 620 | 0.1% | 0 | 0 | 0 | `INSERT INTO session_looks (skill, draft, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (skill, draft) DO UPDATE SET at_ms = exc...` |
| runtime | 80 | 11.9% | 480 | 0.1% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 32 | 4.8% | 434 | 0.1% | 0 | 0 | 0 | `SELECT at_ms FROM session_looks WHERE skill = ?1 AND draft = ?2` |
| stores | 20 | 3.0% | 280 | 0.0% | 0 | 20 | 0 | `SELECT message FROM session_cases WHERE skill = ?1 AND draft = ?2 ORDER BY id` |
| stores | 21 | 3.1% | 105 | 0.0% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 21 | 3.1% | 63 | 0.0% | 0 | 0 | 0 | `COMMIT` |
| stores | 1 | 0.1% | 31 | 0.0% | 0 | 1 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_run...` |
| stores | 1 | 0.1% | 26 | 0.0% | 0 | 0 | 0 | `INSERT INTO skill_evals_meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value` |
| stores | 2 | 0.3% | 24 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 0.1% | 12 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.1% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 1 | 0.1% | 11 | 0.0% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 0.1% | 8 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |
| stores | 1 | 0.1% | 8 | 0.0% | 0 | 0 | 0 | `SELECT name, record, trace, description, body FROM skill_records ORDER BY name` |
| runtime | 1 | 0.1% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:449`: 20 calls, 816 us held
- `runtime conversations.rs:491`: 80 calls, 13494 us held
- `runtime conversations/last.rs:55`: 20 calls, 4479 us held
- `stores gate_log.rs:161`: 32 calls, 9987 us held
- `stores prompt_evals.rs:352`: 1 calls, 110 us held
- `stores prompt_evals.rs:632`: 1 calls, 154 us held
- `stores scripts.rs:285`: 1 calls, 33 us held
- `stores session_cases.rs:293`: 20 calls, 266 us held
- `stores session_cases.rs:314`: 32 calls, 425 us held
- `stores session_cases.rs:332`: 20 calls, 712 us held
- `stores skill_drafts.rs:595`: 1 calls, 16 us held
- `stores skill_evals.rs:1188`: 2 calls, 42 us held
- `stores skill_evals.rs:1205`: 1 calls, 63 us held
- `stores skill_evals.rs:675`: 1 calls, 67 us held
- `stores skill_vets.rs:336`: 1 calls, 16 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT message FROM gate_log WHERE at_ms > ?2 AND kind = 'skill' AND name = ?1 AND loaded AND message IS NOT NULL GROUP BY message ORDER BY max(id) DESC
SEARCH gate_log USING INDEX gate_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT s.signal_seq, s.received_at, coalesce(json_extract(s.payload_json, '$.op.text'), '') FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND (s.idempotency_key LIKE ?4 ESCAPE '\' OR s.idempotency_key LIKE ?5 ESCAPE '\') AND json_extract(s.payload_json, '$.op.type') = 'user_message' ORDER BY s.signal_seq DESC /* scan: the walk goes from the newest op back and stops at the cap */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_json, '$.data.payload.op.message_id') FROM harvest_events WHERE exec_id IN (SELECT value FROM json_each(?1)) ORDER BY exec_id, seq
SEARCH harvest_events USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
```
```text
-- SELECT s.signal_seq, s.idempotency_key FROM json_each(?1) AS j CROSS JOIN harvest_signals AS s ON s.signal_seq = j.value WHERE s.idempotency_key IS NOT NULL
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.name = ?3 AND s.idempotency_key = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND json_extract(s.payload_json, '$.op.type') = 'user_message' ORDER BY s.signal_seq DESC LIMIT 1 /* scan: from the newest signal back to the message, where it stops */
SCAN s
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_extract(j.value, '$[0]') AND e.seq = json_extract(j.value, '$[1]')
SCAN j VIRTUAL TABLE INDEX 1:
SEARCH e USING INDEX sqlite_autoindex_harvest_events_1 (exec_id=? AND seq=?)
```
```text
-- SELECT s.idempotency_key, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id WHERE s.signal_seq > ?5 AND s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' AND s.idempotency_key LIKE ?4 ESCAPE '\') OR coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript') ORDER BY s.signal_seq LIMIT 1
SEARCH s USING INTEGER PRIMARY KEY (rowid>?)
SEARCH e USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT at_ms FROM session_looks WHERE skill = ?1 AND draft = ?2
SEARCH session_looks USING INDEX sqlite_autoindex_session_looks_1 (skill=? AND draft=?)
```
```text
-- SELECT message FROM session_cases WHERE skill = ?1 AND draft = ?2 ORDER BY id
SEARCH session_cases USING COVERING INDEX sqlite_autoindex_session_cases_1 (skill=? AND draft=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_runs WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1
SEARCH prompt_runs USING INDEX prompt_runs_state (state=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT value FROM skill_evals_meta WHERE key = ?1
SEARCH skill_evals_meta USING INDEX sqlite_autoindex_skill_evals_meta_1 (key=?)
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
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1
SCAN vet_queue
```
```text
-- SELECT name, record, trace, description, body FROM skill_records ORDER BY name
SCAN skill_records USING INDEX sqlite_autoindex_skill_records_1
```

