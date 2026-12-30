# SQL profile: a daemon with a council after 1095 days

`cargo xtask profile sql --council 1095`. The file holds 1099 proposals, and 4 of them wait for the owner.

## Wait for 30 quiet ticks, one each second

310 statements, 6652 VM steps, 0 full-scan steps, 32 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 30 | 9.7% | 2310 | 34.7% | 0 | 30 | 0 | `SELECT kind, id, title, text, tainted FROM ( SELECT 'goal' AS kind, g.id, g.title, g.why AS text, g.created_ms, m.tainte...` |
| stores | 30 | 9.7% | 1350 | 20.3% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'pr...` |
| stores | 30 | 9.7% | 930 | 14.0% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE st...` |
| stores | 30 | 9.7% | 930 | 14.0% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE stat...` |
| runtime | 120 | 38.7% | 720 | 10.8% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 31 | 10.0% | 155 | 2.3% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 31 | 10.0% | 93 | 1.4% | 0 | 0 | 0 | `COMMIT` |
| stores | 1 | 0.3% | 34 | 0.5% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 0.3% | 31 | 0.5% | 0 | 1 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_run...` |
| stores | 1 | 0.3% | 28 | 0.4% | 0 | 0 | 0 | `UPDATE script_drafts SET vet_verdict = ?1 WHERE id = ?2 AND status = 'draft' AND name = ?3 AND description = ?4 AND code...` |
| stores | 1 | 0.3% | 27 | 0.4% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 0.3% | 12 | 0.2% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.3% | 12 | 0.2% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 1 | 0.3% | 12 | 0.2% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 0.3% | 8 | 0.1% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |

Hold per call site (microseconds, context only):

- `stores council.rs:147`: 30 calls, 6875 us held
- `stores council.rs:184`: 30 calls, 11642 us held
- `stores prompt_evals.rs:352`: 1 calls, 134 us held
- `stores prompt_evals.rs:632`: 1 calls, 93 us held
- `stores scripts.rs:262`: 1 calls, 34 us held
- `stores scripts.rs:285`: 1 calls, 52 us held
- `stores skill_evals.rs:1188`: 1 calls, 73 us held
- `stores skill_evals.rs:675`: 1 calls, 52 us held
- `stores skill_vets.rs:211`: 1 calls, 29 us held
- `stores skill_vets.rs:336`: 1 calls, 11 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT kind, id, title, text, tainted FROM ( SELECT 'goal' AS kind, g.id, g.title, g.why AS text, g.created_ms, m.tainted FROM goals g CROSS JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE ?1 AND g.status = 'proposed' AND m.decided = 0 AND (m.tainted = 0 OR ?4) UNION ALL SELECT 'skill', d.id, d.name, d.description || char(10) || char(10) || d.body, d.created_ms, m.tainted FROM skill_drafts d CROSS JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id WHERE ?2 AND d.status = 'draft' AND m.tainted = 0 AND m.decided = 0 AND (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) IN ('gain', 'off') AND COALESCE((SELECT v.verdict FROM skill_vets v WHERE v.subject = 'skill' AND v.draft = d.id ORDER BY v.id DESC LIMIT 1), '') <> 'flag' UNION ALL SELECT 'script', s.id, s.name, 'runtime: ' || s.runtime || char(10) || s.description || char(10) || 'usage: ' || CASE WHEN s.usage = '' THEN 'not declared' ELSE s.usage END || char(10) || char(10) || s.code, s.created_ms, m.tainted FROM script_drafts s CROSS JOIN council_marks m ON m.kind = 'script' AND m.item = s.id WHERE ?3 AND s.status = 'draft' AND m.tainted = 0 AND m.decided = 0 AND (NOT ?5 OR COALESCE(s.vet_verdict, 'flag') <> 'flag') ) ORDER BY created_ms, kind, id LIMIT 1
CO-ROUTINE (subquery-5)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH g USING INDEX goals_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
UNION ALL
SEARCH d USING INDEX skill_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
CORRELATED SCALAR SUBQUERY 3
SEARCH v USING INDEX skill_vets_draft (subject=? AND draft=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
UNION ALL
SEARCH s USING INDEX script_drafts_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
SCAN (subquery-5)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'proposed' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'goal' AND m.item = goals.id)
SEARCH goals USING INDEX goals_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE status = 'draft' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'script' AND m.item = script_drafts.id)
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE status = 'draft' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'skill' AND m.item = skill_drafts.id)
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_runs WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1
SEARCH prompt_runs USING INDEX prompt_runs_state (state=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- UPDATE script_drafts SET vet_verdict = ?1 WHERE id = ?2 AND status = 'draft' AND name = ?3 AND description = ?4 AND code = ?5 AND purpose = ?6 AND vet_verdict IS NOT ?1
SEARCH script_drafts USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND draft = ?2 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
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
-- SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1
SCAN vet_queue
```

## Send 20 messages

479 statements, 8034 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 60 | 12.5% | 2160 | 26.9% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| stores | 40 | 8.4% | 1160 | 14.4% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 20 | 4.2% | 900 | 11.2% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'pr...` |
| stores | 20 | 4.2% | 740 | 9.2% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| stores | 20 | 4.2% | 620 | 7.7% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE st...` |
| stores | 20 | 4.2% | 620 | 7.7% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE stat...` |
| stores | 20 | 4.2% | 520 | 6.5% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 100 | 20.9% | 500 | 6.2% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 100 | 20.9% | 300 | 3.7% | 0 | 0 | 0 | `COMMIT` |
| stores | 40 | 8.4% | 280 | 3.5% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| runtime | 39 | 8.1% | 234 | 2.9% | 0 | 0 | 0 | `PRAGMA data_version` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 60 calls, 1344 us held
- `stores council.rs:147`: 20 calls, 2723 us held
- `stores held.rs:293`: 20 calls, 1488 us held
- `stores seen.rs:160`: 40 calls, 1779 us held
- `stores wakes.rs:222`: 20 calls, 1505 us held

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
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'proposed' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'goal' AND m.item = goals.id)
SEARCH goals USING INDEX goals_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake
SCALAR SUBQUERY 1
SEARCH wakes
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE status = 'draft' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'script' AND m.item = script_drafts.id)
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE status = 'draft' AND NOT EXISTS (SELECT 1 FROM council_marks AS m WHERE m.kind = 'skill' AND m.item = skill_drafts.id)
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH m USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

