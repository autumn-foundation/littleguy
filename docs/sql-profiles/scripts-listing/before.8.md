# SQL profile: the scripts listing of 8 kept scripts

`cargo xtask profile sql --scripts 8`.

## List the scripts (8 kept, 4 drafts wait, 50 runs shown)

28 statements, 4394 VM steps, 56 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 5 | 17.9% | 3113 | 70.8% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 1 | 3.6% | 609 | 13.9% | 49 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 6 | 21.4% | 180 | 4.1% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 8 | 28.6% | 120 | 2.7% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 4 | 14.3% | 108 | 2.5% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 3.6% | 106 | 2.4% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 3.6% | 88 | 2.0% | 7 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 2 | 7.1% | 70 | 1.6% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |

Hold per call site (microseconds, context only):

- `stores scripts.rs:279`: 1 calls, 46 us held
- `stores scripts.rs:397`: 1 calls, 91 us held
- `stores scripts.rs:413`: 8 calls, 56 us held
- `stores scripts.rs:468`: 5 calls, 113 us held
- `stores scripts.rs:568`: 1 calls, 46 us held
- `stores skill_vets.rs:212`: 4 calls, 79 us held
- `stores skill_vets.rs:241`: 8 calls, 241 us held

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

59 statements, 8840 VM steps, 112 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 10 | 16.9% | 6226 | 70.4% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 2 | 3.4% | 1218 | 13.8% | 98 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 12 | 20.3% | 360 | 4.1% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 16 | 27.1% | 240 | 2.7% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 8 | 13.6% | 216 | 2.4% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 2 | 3.4% | 212 | 2.4% | 0 | 2 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 2 | 3.4% | 176 | 2.0% | 14 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 4 | 6.8% | 140 | 1.6% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |
| stores | 1 | 1.7% | 32 | 0.4% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 1.7% | 11 | 0.1% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 1.7% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:733`: 1 calls, 175 us held
- `stores scripts.rs:279`: 2 calls, 77 us held
- `stores scripts.rs:397`: 2 calls, 119 us held
- `stores scripts.rs:413`: 16 calls, 123 us held
- `stores scripts.rs:468`: 10 calls, 241 us held
- `stores scripts.rs:568`: 2 calls, 145 us held
- `stores skill_vets.rs:212`: 8 calls, 261 us held
- `stores skill_vets.rs:241`: 16 calls, 432 us held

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

