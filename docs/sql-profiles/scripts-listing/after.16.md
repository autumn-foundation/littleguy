# SQL profile: the scripts listing of 16 kept scripts

`cargo xtask profile sql --scripts 16`.

## List the scripts (16 kept, 8 drafts wait, 50 runs shown)

7 statements, 5686 VM steps, 94 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 14.3% | 3739 | 65.8% | 15 | 0 | 0 | `SELECT r.name, r.outcome FROM scripts AS s CROSS JOIN script_runs AS r WHERE s.usage <> '' AND r.name = s.name AND r.at_...` |
| stores | 1 | 14.3% | 609 | 10.7% | 49 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 14.3% | 500 | 8.8% | 15 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS ...` |
| stores | 1 | 14.3% | 277 | 4.9% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 14.3% | 202 | 3.6% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 14.3% | 191 | 3.4% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 14.3% | 168 | 3.0% | 15 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |

Hold per call site (microseconds, context only):

- `stores script_listing.rs:120`: 1 calls, 48 us held
- `stores script_listing.rs:32`: 1 calls, 118 us held
- `stores script_listing.rs:59`: 1 calls, 89 us held
- `stores script_listing.rs:84`: 1 calls, 53 us held
- `stores scripts.rs:284`: 1 calls, 62 us held
- `stores scripts.rs:402`: 1 calls, 84 us held
- `stores scripts.rs:573`: 1 calls, 56 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT r.name, r.outcome FROM scripts AS s CROSS JOIN script_runs AS r WHERE s.usage <> '' AND r.name = s.name AND r.at_ms >= s.accepted_ms AND r.outcome LIKE 'exited %'
SCAN s
SEARCH r USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS kept, (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = k.draft AND v.name = k.name ORDER BY v.id DESC LIMIT 1) AS newest FROM scripts AS k WHERE k.draft <> 0) AS s LEFT JOIN skill_vets ON id = s.newest
SCAN k
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = d.id ORDER BY v.id DESC LIMIT 1) FROM script_drafts AS d WHERE d.status = 'draft')
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 2
SEARCH d USING COVERING INDEX script_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING COVERING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.name = j.value ->> 0 AND v.digest = j.value ->> 1 AND (v.draft IS NULL OR EXISTS (SELECT 1 FROM script_drafts AS d WHERE d.id = v.draft AND d.status = 'accepted')) ORDER BY v.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 3
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 2
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name
SCAN scripts USING INDEX sqlite_autoindex_scripts_1
```

## One view of a goals, skills, patches or scripts tab

17 statements, 11424 VM steps, 188 full-scan steps, 4 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 2 | 11.8% | 7478 | 65.5% | 30 | 0 | 0 | `SELECT r.name, r.outcome FROM scripts AS s CROSS JOIN script_runs AS r WHERE s.usage <> '' AND r.name = s.name AND r.at_...` |
| stores | 2 | 11.8% | 1218 | 10.7% | 98 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 2 | 11.8% | 1000 | 8.8% | 30 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS ...` |
| stores | 2 | 11.8% | 554 | 4.8% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 2 | 11.8% | 404 | 3.5% | 0 | 2 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 2 | 11.8% | 382 | 3.3% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 2 | 11.8% | 336 | 2.9% | 30 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 1 | 5.9% | 32 | 0.3% | 0 | 1 | 0 | `SELECT id, status, title, why, check_every_secs, next_check_ms, idea, created_ms FROM goals WHERE status IN ('active', '...` |
| stores | 1 | 5.9% | 11 | 0.1% | 0 | 1 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' ORDER BY (SELECT MAX(id) FROM idea_notes WHERE i...` |
| stores | 1 | 5.9% | 9 | 0.1% | 0 | 0 | 0 | `SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id` |

Hold per call site (microseconds, context only):

- `stores plans.rs:733`: 1 calls, 134 us held
- `stores script_listing.rs:120`: 2 calls, 54 us held
- `stores script_listing.rs:32`: 2 calls, 163 us held
- `stores script_listing.rs:59`: 2 calls, 46 us held
- `stores script_listing.rs:84`: 2 calls, 58 us held
- `stores scripts.rs:284`: 2 calls, 66 us held
- `stores scripts.rs:402`: 2 calls, 66 us held
- `stores scripts.rs:573`: 2 calls, 131 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT r.name, r.outcome FROM scripts AS s CROSS JOIN script_runs AS r WHERE s.usage <> '' AND r.name = s.name AND r.at_ms >= s.accepted_ms AND r.outcome LIKE 'exited %'
SCAN s
SEARCH r USING COVERING INDEX script_runs_name (name=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS kept, (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = k.draft AND v.name = k.name ORDER BY v.id DESC LIMIT 1) AS newest FROM scripts AS k WHERE k.draft <> 0) AS s LEFT JOIN skill_vets ON id = s.newest
SCAN k
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = d.id ORDER BY v.id DESC LIMIT 1) FROM script_drafts AS d WHERE d.status = 'draft')
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 2
SEARCH d USING COVERING INDEX script_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING COVERING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER BY id
SEARCH script_drafts USING INDEX script_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.name = j.value ->> 0 AND v.digest = j.value ->> 1 AND (v.draft IS NULL OR EXISTS (SELECT 1 FROM script_drafts AS d WHERE d.id = v.draft AND d.status = 'accepted')) ORDER BY v.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 3
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 2
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name
SCAN scripts USING INDEX sqlite_autoindex_scripts_1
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

