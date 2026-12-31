# SQL profile: the nightly look for real cases after 14 days

`cargo xtask profile sql --looks 14`. 32 kept skills, and 400 messages in the history. The phase holds the idle ticks of the daemon up to the look too.

## Look for real cases of each skill

602 statements, 282080 VM steps, 4805 full-scan steps, 83 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 32 | 5.3% | 158975 | 56.4% | 0 | 64 | 0 | `SELECT message FROM gate_log WHERE at_ms > ?2 AND kind = 'skill' AND name = ?1 AND loaded AND message IS NOT NULL GROUP ...` |
| runtime | 17 | 2.8% | 56389 | 20.0% | 2533 | 0 | 0 | `SELECT s.signal_seq, s.received_at, coalesce(json_extract(s.payload_json, '$.op.text'), '') FROM harvest_signals AS s CR...` |
| runtime | 68 | 11.3% | 23188 | 8.2% | 0 | 0 | 0 | `SELECT exec_id, seq, json_extract(event_json, '$.type'), json_extract(event_json, '$.data.name'), json_extract(event_jso...` |
| runtime | 17 | 2.8% | 20570 | 7.3% | 0 | 0 | 0 | `SELECT s.signal_seq, s.idempotency_key FROM json_each(?1) AS j CROSS JOIN harvest_signals AS s ON s.signal_seq = j.value...` |
| runtime | 70 | 11.6% | 13950 | 4.9% | 2272 | 0 | 0 | `SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), s.exec_id, s.idempotency_key FROM harvest_...` |
| runtime | 136 | 22.6% | 3808 | 1.3% | 0 | 0 | 0 | `SELECT j.key, json_extract(e.event_json, ?2) FROM json_each(?1) AS j CROSS JOIN harvest_events AS e ON e.exec_id = json_...` |
| runtime | 70 | 11.6% | 3240 | 1.1% | 0 | 0 | 0 | `SELECT s.idempotency_key, CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') <> 'clear_transcript' THEN...` |
| stores | 17 | 2.8% | 527 | 0.2% | 0 | 0 | 0 | `INSERT INTO session_looks (skill, draft, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (skill, draft) DO UPDATE SET at_ms = exc...` |
| runtime | 80 | 13.3% | 480 | 0.2% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 32 | 5.3% | 434 | 0.2% | 0 | 0 | 0 | `SELECT at_ms FROM session_looks WHERE skill = ?1 AND draft = ?2` |
| stores | 17 | 2.8% | 238 | 0.1% | 0 | 17 | 0 | `SELECT message FROM session_cases WHERE skill = ?1 AND draft = ?2 ORDER BY id` |
| stores | 18 | 3.0% | 90 | 0.0% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 18 | 3.0% | 54 | 0.0% | 0 | 0 | 0 | `COMMIT` |
| stores | 1 | 0.2% | 31 | 0.0% | 0 | 1 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_run...` |
| stores | 1 | 0.2% | 26 | 0.0% | 0 | 0 | 0 | `INSERT INTO skill_evals_meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value` |
| stores | 2 | 0.3% | 24 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 0.2% | 12 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.2% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 1 | 0.2% | 11 | 0.0% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 0.2% | 8 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |
| stores | 1 | 0.2% | 8 | 0.0% | 0 | 0 | 0 | `SELECT name, record, trace, description, body FROM skill_records ORDER BY name` |
| runtime | 1 | 0.2% | 5 | 0.0% | 0 | 0 | 0 | `PRAGMA query_only=1` |

Hold per call site (microseconds, context only):

- `runtime conversations.rs:449`: 17 calls, 1138 us held
- `runtime conversations.rs:491`: 70 calls, 48144 us held
- `runtime conversations/last.rs:55`: 17 calls, 9479 us held
- `stores gate_log.rs:161`: 32 calls, 3567 us held
- `stores prompt_evals.rs:352`: 1 calls, 352 us held
- `stores prompt_evals.rs:632`: 1 calls, 677 us held
- `stores scripts.rs:285`: 1 calls, 102 us held
- `stores session_cases.rs:293`: 17 calls, 269 us held
- `stores session_cases.rs:314`: 32 calls, 709 us held
- `stores session_cases.rs:332`: 17 calls, 2540 us held
- `stores skill_drafts.rs:595`: 1 calls, 77 us held
- `stores skill_evals.rs:1188`: 2 calls, 45 us held
- `stores skill_evals.rs:1205`: 1 calls, 99 us held
- `stores skill_evals.rs:675`: 1 calls, 143 us held
- `stores skill_vets.rs:336`: 1 calls, 82 us held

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

