# SQL profile: the scripts listing of 32 kept scripts

`cargo xtask profile sql --scripts 32`.

## List the scripts (32 kept, 16 drafts wait, 50 runs shown)

104 statements, 6164 VM steps, 80 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 21 | 20.2% | 2921 | 47.4% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 24 | 23.1% | 720 | 11.7% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 1.0% | 609 | 9.9% | 49 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 32 | 30.8% | 480 | 7.8% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 16 | 15.4% | 432 | 7.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 1 | 1.0% | 394 | 6.4% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 1.0% | 328 | 5.3% | 31 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 8 | 7.7% | 280 | 4.5% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |

Hold per call site (microseconds, context only):

- `stores scripts.rs:279`: 1 calls, 62 us held
- `stores scripts.rs:397`: 1 calls, 79 us held
- `stores scripts.rs:413`: 32 calls, 150 us held
- `stores scripts.rs:468`: 21 calls, 235 us held
- `stores scripts.rs:568`: 1 calls, 34 us held
- `stores skill_vets.rs:212`: 16 calls, 186 us held
- `stores skill_vets.rs:241`: 32 calls, 583 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'
SEARCH script_runs USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND name = ?2 AND draft = ?3 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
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

211 statements, 12380 VM steps, 160 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 42 | 19.9% | 5842 | 47.2% | 0 | 0 | 0 | `SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'` |
| stores | 48 | 22.7% | 1440 | 11.6% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 2 | 0.9% | 1218 | 9.8% | 98 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 64 | 30.3% | 960 | 7.8% | 0 | 0 | 0 | `SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1` |
| stores | 32 | 15.2% | 864 | 7.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 2 | 0.9% | 788 | 6.4% | 0 | 2 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 2 | 0.9% | 656 | 5.3% | 62 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 16 | 7.6% | 560 | 4.5% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |
| stores | 1 | 0.5% | 32 | 0.3% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 0.5% | 11 | 0.1% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 0.5% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:733`: 1 calls, 209 us held
- `stores scripts.rs:279`: 2 calls, 92 us held
- `stores scripts.rs:397`: 2 calls, 79 us held
- `stores scripts.rs:413`: 64 calls, 286 us held
- `stores scripts.rs:468`: 42 calls, 452 us held
- `stores scripts.rs:568`: 2 calls, 64 us held
- `stores skill_vets.rs:212`: 32 calls, 356 us held
- `stores skill_vets.rs:241`: 64 calls, 1064 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT DISTINCT outcome FROM script_runs WHERE name = ?1 AND at_ms >= ?2 AND outcome LIKE 'exited %'
SEARCH script_runs USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND name = ?2 AND draft = ?3 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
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

