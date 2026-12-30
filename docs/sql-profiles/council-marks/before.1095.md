# SQL profile: a daemon with a council after 1095 days

`cargo xtask profile sql --council 1095`. The file holds 1099 proposals, and 4 of them wait for the owner.

## Wait for 30 quiet ticks, one each second

310 statements, 358492 VM steps, 0 full-scan steps, 32 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 30 | 9.7% | 156180 | 43.6% | 0 | 30 | 0 | `SELECT kind, id, title, text, tainted FROM ( SELECT 'goal' AS kind, g.id, g.title, g.why AS text, g.created_ms, m.tainte...` |
| stores | 30 | 9.7% | 99810 | 27.8% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE stat...` |
| stores | 30 | 9.7% | 51030 | 14.2% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'pr...` |
| stores | 30 | 9.7% | 50340 | 14.0% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE st...` |
| runtime | 120 | 38.7% | 720 | 0.2% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 31 | 10.0% | 155 | 0.0% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 31 | 10.0% | 93 | 0.0% | 0 | 0 | 0 | `COMMIT` |
| stores | 1 | 0.3% | 34 | 0.0% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 0.3% | 31 | 0.0% | 0 | 1 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms, skill FROM prompt_run...` |
| stores | 1 | 0.3% | 28 | 0.0% | 0 | 0 | 0 | `UPDATE script_drafts SET vet_verdict = ?1 WHERE id = ?2 AND status = 'draft' AND name = ?3 AND description = ?4 AND code...` |
| stores | 1 | 0.3% | 27 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 0.3% | 12 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.3% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 1 | 0.3% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 0.3% | 8 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |

Hold per call site (microseconds, context only):

- `stores council.rs:113`: 30 calls, 13647 us held
- `stores council.rs:147`: 30 calls, 11010 us held
- `stores prompt_evals.rs:352`: 1 calls, 169 us held
- `stores prompt_evals.rs:632`: 1 calls, 20 us held
- `stores scripts.rs:262`: 1 calls, 31 us held
- `stores scripts.rs:285`: 1 calls, 42 us held
- `stores skill_evals.rs:1188`: 1 calls, 53 us held
- `stores skill_evals.rs:675`: 1 calls, 54 us held
- `stores skill_vets.rs:211`: 1 calls, 35 us held
- `stores skill_vets.rs:336`: 1 calls, 34 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT kind, id, title, text, tainted FROM ( SELECT 'goal' AS kind, g.id, g.title, g.why AS text, g.created_ms, m.tainted FROM goals g JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE ?1 AND g.status = 'proposed' AND m.decided = 0 AND (m.tainted = 0 OR ?4) UNION ALL SELECT 'skill', d.id, d.name, d.description || char(10) || char(10) || d.body, d.created_ms, m.tainted FROM skill_drafts d JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id WHERE ?2 AND d.status = 'draft' AND m.tainted = 0 AND m.decided = 0 AND (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) IN ('gain', 'off') AND COALESCE((SELECT v.verdict FROM skill_vets v WHERE v.subject = 'skill' AND v.draft = d.id ORDER BY v.id DESC LIMIT 1), '') <> 'flag' UNION ALL SELECT 'script', s.id, s.name, 'runtime: ' || s.runtime || char(10) || s.description || char(10) || 'usage: ' || CASE WHEN s.usage = '' THEN 'not declared' ELSE s.usage END || char(10) || char(10) || s.code, s.created_ms, m.tainted FROM script_drafts s JOIN council_marks m ON m.kind = 'script' AND m.item = s.id WHERE ?3 AND s.status = 'draft' AND m.tainted = 0 AND m.decided = 0 AND (NOT ?5 OR COALESCE(s.vet_verdict, 'flag') <> 'flag') ) ORDER BY created_ms, kind, id LIMIT 1
CO-ROUTINE (subquery-5)
COMPOUND QUERY
LEFT-MOST SUBQUERY
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=?)
SEARCH g USING INTEGER PRIMARY KEY (rowid=?)
UNION ALL
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=?)
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
CORRELATED SCALAR SUBQUERY 3
SEARCH v USING INDEX skill_vets_draft (subject=? AND draft=?)
UNION ALL
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=?)
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
SCAN (subquery-5)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE status = 'draft' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'skill')
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'proposed' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'goal')
SEARCH goals USING INDEX goals_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE status = 'draft' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'script')
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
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

480 statements, 140020 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 20 | 4.2% | 66540 | 47.5% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE stat...` |
| stores | 20 | 4.2% | 34020 | 24.3% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'pr...` |
| stores | 20 | 4.2% | 33560 | 24.0% | 0 | 0 | 0 | `INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE st...` |
| runtime | 60 | 12.5% | 2160 | 1.5% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| stores | 40 | 8.3% | 1160 | 0.8% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 20 | 4.2% | 740 | 0.5% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| stores | 20 | 4.2% | 520 | 0.4% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 100 | 20.8% | 500 | 0.4% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 100 | 20.8% | 300 | 0.2% | 0 | 0 | 0 | `COMMIT` |
| stores | 40 | 8.3% | 280 | 0.2% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| runtime | 40 | 8.3% | 240 | 0.2% | 0 | 0 | 0 | `PRAGMA data_version` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 60 calls, 1020 us held
- `stores council.rs:113`: 20 calls, 4755 us held
- `stores held.rs:293`: 20 calls, 1001 us held
- `stores seen.rs:160`: 40 calls, 1596 us held
- `stores wakes.rs:222`: 20 calls, 1362 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts WHERE status = 'draft' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'skill')
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals WHERE status = 'proposed' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'goal')
SEARCH goals USING INDEX goals_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
```
```text
-- INSERT INTO council_marks (kind, item, tainted) SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts WHERE status = 'draft' AND id NOT IN (SELECT item FROM council_marks WHERE kind = 'script')
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
LIST SUBQUERY 1
SEARCH council_marks USING COVERING INDEX sqlite_autoindex_council_marks_1 (kind=?)
CREATE BLOOM FILTER
```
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

