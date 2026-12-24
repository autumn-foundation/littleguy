# SQL profile: the scripts listing of 16 kept scripts

`cargo xtask profile sql --scripts 16`.

## List the scripts (16 kept, 8 drafts wait, 50 runs shown)

54 statements, 5124 VM steps, 64 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 11 | 20.4% | 3189 | 62.2% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 1 | 1.9% | 609 | 11.9% | 49 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 12 | 22.2% | 360 | 7.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 16 | 29.6% | 240 | 4.7% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 8 | 14.8% | 216 | 4.2% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 1.9% | 202 | 3.9% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 1.9% | 168 | 3.3% | 15 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 4 | 7.4% | 140 | 2.7% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |

Hold per call site (microseconds, context only):

- `stores scripts.rs:279`: 1 calls, 54 us held
- `stores scripts.rs:397`: 1 calls, 89 us held
- `stores scripts.rs:413`: 16 calls, 106 us held
- `stores scripts.rs:468`: 11 calls, 184 us held
- `stores scripts.rs:568`: 1 calls, 47 us held
- `stores skill_vets.rs:212`: 8 calls, 140 us held
- `stores skill_vets.rs:241`: 16 calls, 426 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'
SEARCH script_runs USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND name = ?2 AND draft = ?3 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1
SEARCH scripts USING INDEX sqlite_autoindex_scripts_1 (name=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND draft = ?2 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name
SCAN scripts USING INDEX sqlite_autoindex_scripts_1
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject = ?1 AND name = ?2 AND digest = ?3 AND (draft IS NULL OR (subject = 'skill' AND EXISTS (SELECT 1 FROM skill_drafts d WHERE d.id = v.draft AND d.status = 'accepted')) OR (subject = 'script' AND EXISTS (SELECT 1 FROM script_drafts s WHERE s.id = v.draft AND s.status = 'accepted'))) ORDER BY id DESC LIMIT 1
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
```

## One view of a goals, skills, patches or scripts tab

111 statements, 10300 VM steps, 128 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 22 | 19.8% | 6378 | 61.9% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 2 | 1.8% | 1218 | 11.8% | 98 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 24 | 21.6% | 720 | 7.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 32 | 28.8% | 480 | 4.7% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 16 | 14.4% | 432 | 4.2% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 2 | 1.8% | 404 | 3.9% | 0 | 2 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 2 | 1.8% | 336 | 3.3% | 30 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 8 | 7.2% | 280 | 2.7% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |
| stores | 1 | 0.9% | 32 | 0.3% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 0.9% | 11 | 0.1% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 0.9% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:733`: 1 calls, 217 us held
- `stores scripts.rs:279`: 2 calls, 75 us held
- `stores scripts.rs:397`: 2 calls, 85 us held
- `stores scripts.rs:413`: 32 calls, 159 us held
- `stores scripts.rs:468`: 22 calls, 302 us held
- `stores scripts.rs:568`: 2 calls, 69 us held
- `stores skill_vets.rs:212`: 16 calls, 205 us held
- `stores skill_vets.rs:241`: 32 calls, 569 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'
SEARCH script_runs USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND name = ?2 AND draft = ?3 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1
SEARCH scripts USING INDEX sqlite_autoindex_scripts_1 (name=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND draft = ?2 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name
SCAN scripts USING INDEX sqlite_autoindex_scripts_1
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject = ?1 AND name = ?2 AND digest = ?3 AND (draft IS NULL OR (subject = 'skill' AND EXISTS (SELECT 1 FROM skill_drafts d WHERE d.id = v.draft AND d.status = 'accepted')) OR (subject = 'script' AND EXISTS (SELECT 1 FROM script_drafts s WHERE s.id = v.draft AND s.status = 'accepted'))) ORDER BY id DESC LIMIT 1
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH s USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', 'proposed') ORDER BY status = 'proposed', next_check_ms IS NULL, next_check_ms, id
SEARCH goals USING INDEX goals_status (status=?)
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
-- SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id
SEARCH ideas USING INDEX ideas_status (status=?)
```

