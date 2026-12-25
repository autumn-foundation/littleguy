# SQL profile: one heartbeat after 730 days

`cargo xtask profile sql --ticks 730`.

## Run one heartbeat (984 ticks kept, 500 of them briefs, 219 ideas and 29 goals filed)

217 statements, 1657 VM steps, 0 full-scan steps, 6 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| runtime | 183 | 84.3% | 1098 | 66.3% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 3 | 1.4% | 93 | 5.6% | 0 | 3 | 0 | `SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms FROM prompt_runs WHERE...` |
| stores | 1 | 0.5% | 49 | 3.0% | 0 | 0 | 0 | `SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 ORDER BY next_check_ms, id` |
| stores | 1 | 0.5% | 48 | 2.9% | 0 | 0 | 0 | `DELETE FROM tick_log WHERE id > (SELECT MAX(id) FROM tick_log WHERE id < ?1) - ?2 AND id <= ?1 - ?2 AND kind <> ?3` |
| stores | 1 | 0.5% | 47 | 2.8% | 0 | 0 | 0 | `INSERT INTO kept_news (turns, tail, text) VALUES (?1, ?2, ?3)` |
| stores | 1 | 0.5% | 42 | 2.5% | 0 | 0 | 0 | `INSERT INTO tick_log (kind, due_ms, seen_ms, outcome) VALUES (?1, ?2, ?3, ?4)` |
| stores | 3 | 1.4% | 36 | 2.2% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 3 | 1.4% | 36 | 2.2% | 0 | 0 | 0 | `SELECT value FROM prompt_meta WHERE key = ?1` |
| stores | 3 | 1.4% | 36 | 2.2% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 3 | 1.4% | 33 | 2.0% | 0 | 3 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 0.5% | 29 | 1.8% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 1 | 0.5% | 26 | 1.6% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| stores | 3 | 1.4% | 24 | 1.4% | 0 | 0 | 0 | `SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1` |
| stores | 3 | 1.4% | 15 | 0.9% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 1 | 0.5% | 13 | 0.8% | 0 | 0 | 0 | `SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1` |
| stores | 3 | 1.4% | 9 | 0.5% | 0 | 0 | 0 | `COMMIT` |
| stores | 1 | 0.5% | 9 | 0.5% | 0 | 0 | 0 | `SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id` |
| stores | 1 | 0.5% | 7 | 0.4% | 0 | 0 | 0 | `SELECT id, turns, tail, text FROM kept_news ORDER BY id` |
| stores | 1 | 0.5% | 7 | 0.4% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `stores conflict.rs:149`: 1 calls, 61 us held
- `stores held.rs:293`: 1 calls, 74 us held
- `stores plans.rs:661`: 1 calls, 56 us held
- `stores prompt_evals.rs:331`: 3 calls, 436 us held
- `stores prompt_evals.rs:566`: 3 calls, 244 us held
- `stores scripts.rs:285`: 3 calls, 137 us held
- `stores seen.rs:160`: 1 calls, 122 us held
- `stores skill_evals.rs:1148`: 3 calls, 110 us held
- `stores skill_evals.rs:666`: 3 calls, 195 us held
- `stores skill_vets.rs:336`: 3 calls, 48 us held
- `stores tick_log.rs:92`: 1 calls, 90 us held
- `stores wakes.rs:387`: 1 calls, 15 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT id, kind, reason, state, trials, margin, k, note, report, version, created_ms, finished_ms FROM prompt_runs WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1
SEARCH prompt_runs USING INDEX prompt_runs_state (state=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 ORDER BY next_check_ms, id
SEARCH goals USING COVERING INDEX goals_status (status=? AND next_check_ms<?)
```
```text
-- DELETE FROM tick_log WHERE id > (SELECT MAX(id) FROM tick_log WHERE id < ?1) - ?2 AND id <= ?1 - ?2 AND kind <> ?3
SEARCH tick_log USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)
SCALAR SUBQUERY 1
SEARCH tick_log USING INTEGER PRIMARY KEY (rowid<?)
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE state = 'queued' ORDER BY id LIMIT 1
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
-- SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SCAN kept_news
SCALAR SUBQUERY 2
SEARCH kept_news
```
```text
-- SELECT id, subject, name, use_text, text FROM vet_queue ORDER BY id LIMIT 1
SCAN vet_queue
```
```text
-- SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1
SEARCH fact_checks USING INDEX sqlite_autoindex_fact_checks_1 (scope=?)
```
```text
-- SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id
SEARCH wakes USING INDEX wakes_status (status=?)
```
```text
-- SELECT id, turns, tail, text FROM kept_news ORDER BY id
SCAN kept_news
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

