# SQL profile: the skills listing of 32 kept skills

`cargo xtask profile sql --skills 32`.

## List the skills (32 kept, 16 drafts wait, 40 eval runs shown)

211 statements, 46201 VM steps, 487 full-scan steps, 6 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 60 | 28.4% | 20698 | 44.8% | 0 | 0 | 0 | `SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms FROM skill_trials WHERE run = ?1 ORDER BY case_no, ar...` |
| stores | 2 | 0.9% | 8140 | 17.6% | 286 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.5% | 7488 | 16.2% | 103 | 2 | 0 | `SELECT prompt, SUM(verdict = 'flag'), SUM(verdict = 'flag' AND COALESCE(owner, '') = 'cleared'), SUM(verdict <> 'flag'),...` |
| stores | 3 | 1.4% | 1665 | 3.6% | 0 | 3 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 0.5% | 1323 | 2.9% | 0 | 0 | 0 | `SELECT COALESCE(SUM(state = 'no_gain'), 0), COUNT(*) FROM skill_eval_runs WHERE subject = ?1 AND state IN ('gain', 'no_g...` |
| stores | 1 | 0.5% | 1186 | 2.6% | 29 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 24 | 11.4% | 1103 | 2.4% | 0 | 0 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 20 | 9.5% | 1080 | 2.3% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 32 | 15.2% | 856 | 1.9% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |
| stores | 24 | 11.4% | 840 | 1.8% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject...` |
| stores | 16 | 7.6% | 432 | 0.9% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject =...` |
| stores | 16 | 7.6% | 400 | 0.9% | 0 | 0 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 2 | 0.9% | 304 | 0.7% | 46 | 0 | 0 | `SELECT name, record, trace FROM skill_records ORDER BY name` |
| stores | 1 | 0.5% | 272 | 0.6% | 23 | 0 | 0 | `SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, validated_ms, validated_text FROM skill_...` |
| stores | 1 | 0.5% | 250 | 0.5% | 0 | 0 | 0 | `SELECT name, scope FROM skill_drafts WHERE status = 'accepted' AND scope <> '' ORDER BY name` |
| stores | 1 | 0.5% | 93 | 0.2% | 0 | 1 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 0.5% | 16 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 0.5% | 14 | 0.0% | 0 | 0 | 0 | `SELECT e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, e.evals, e.status, e.created_ms, e.decided_ms, r.stat...` |
| stores | 1 | 0.5% | 12 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM skill_trials WHERE started_ms >= ?1` |
| stores | 1 | 0.5% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 0.5% | 10 | 0.0% | 0 | 0 | 0 | `SELECT id, source, task_digest, metaskill, text, outcome, model, cost_usd_micros, at_ms FROM task_skills ORDER BY id DES...` |
| stores | 1 | 0.5% | 7 | 0.0% | 0 | 0 | 0 | `SELECT digest FROM skill_merge_declines ORDER BY digest` |

Hold per call site (microseconds, context only):

- `stores metaskill_edits.rs:260`: 1 calls, 46 us held
- `stores skill_drafts.rs:310`: 1 calls, 27 us held
- `stores skill_drafts.rs:326`: 3 calls, 315 us held
- `stores skill_drafts.rs:342`: 16 calls, 235 us held
- `stores skill_drafts.rs:364`: 1 calls, 40 us held
- `stores skill_drafts.rs:423`: 24 calls, 406 us held
- `stores skill_drafts.rs:565`: 2 calls, 36 us held
- `stores skill_drafts.rs:669`: 1 calls, 10 us held
- `stores skill_evals.rs:1003`: 2 calls, 429 us held
- `stores skill_evals.rs:1019`: 20 calls, 666 us held
- `stores skill_evals.rs:1040`: 1 calls, 78 us held
- `stores skill_evals.rs:1080`: 1 calls, 31 us held
- `stores skill_evals.rs:1112`: 1 calls, 8 us held
- `stores skill_evals.rs:549`: 1 calls, 37 us held
- `stores skill_evals.rs:939`: 60 calls, 1246 us held
- `stores skill_evals.rs:968`: 1 calls, 13 us held
- `stores skill_evals.rs:984`: 1 calls, 100 us held
- `stores skill_vets.rs:212`: 16 calls, 208 us held
- `stores skill_vets.rs:241`: 32 calls, 968 us held
- `stores skill_vets.rs:281`: 24 calls, 554 us held
- `stores skill_vets.rs:395`: 1 calls, 153 us held
- `stores task_skills.rs:198`: 1 calls, 15 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms FROM skill_trials WHERE run = ?1 ORDER BY case_no, arm, id
SEARCH skill_trials USING INDEX skill_trials_run (run=?)
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE id IN (SELECT MAX(r.id) FROM skill_eval_runs r JOIN skill_evals k ON k.name = r.name WHERE r.state <> 'superseded' AND (r.subject = 'skill' OR r.draft IN (SELECT id FROM skill_drafts WHERE status = 'accepted')) GROUP BY r.name) ORDER BY id DESC
SEARCH skill_eval_runs USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 4
SCAN r USING INDEX skill_eval_runs_name
LIST SUBQUERY 3
SEARCH skill_drafts USING COVERING INDEX skill_drafts_status (status=?)
CREATE BLOOM FILTER
SEARCH k USING COVERING INDEX sqlite_autoindex_skill_evals_1 (name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT prompt, SUM(verdict = 'flag'), SUM(verdict = 'flag' AND COALESCE(owner, '') = 'cleared'), SUM(verdict <> 'flag'), SUM(verdict <> 'flag' AND COALESCE(owner, '') = 'declined') FROM skill_vets WHERE id IN (SELECT MAX(id) FROM skill_vets WHERE draft IS NOT NULL GROUP BY subject, draft) GROUP BY prompt ORDER BY MAX(id) DESC
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 1
SCAN skill_vets USING COVERING INDEX skill_vets_draft
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_of, scope FROM skill_drafts WHERE status = 'draft' ORDER BY id
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT COALESCE(SUM(state = 'no_gain'), 0), COUNT(*) FROM skill_eval_runs WHERE subject = ?1 AND state IN ('gain', 'no_gain', 'unmeasured')
SEARCH skill_eval_runs USING INDEX skill_eval_runs_state (state=?)
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE state <> 'superseded' ORDER BY id DESC LIMIT ?1
SCAN skill_eval_runs
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_of, scope FROM skill_drafts WHERE status = 'accepted' AND name = ?1 ORDER BY id DESC
SEARCH skill_drafts USING INDEX skill_drafts_status (status=? AND name=?)
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE draft = ?1 AND state <> 'superseded' ORDER BY id DESC LIMIT 1
SEARCH skill_eval_runs USING INDEX skill_eval_runs_draft (draft=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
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
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets v WHERE subject = ?1 AND name = ?2 AND EXISTS (SELECT 1 FROM skill_drafts d WHERE d.id = v.draft AND d.status = 'accepted') ORDER BY id DESC LIMIT 1
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
SEARCH d EXISTS USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE subject = ?1 AND draft = ?2 ORDER BY id DESC LIMIT 1
SEARCH skill_vets USING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_of, scope, status FROM skill_drafts WHERE id = ?1 AND status IN ('draft', 'no_gain')
SEARCH skill_drafts USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT name, record, trace FROM skill_records ORDER BY name
SCAN skill_records USING INDEX sqlite_autoindex_skill_records_1
```
```text
-- SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, validated_ms, validated_text FROM skill_evals ORDER BY name
SCAN skill_evals USING INDEX sqlite_autoindex_skill_evals_1
```
```text
-- SELECT name, scope FROM skill_drafts WHERE status = 'accepted' AND scope <> '' ORDER BY name
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
```
```text
-- SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_of, scope FROM skill_drafts WHERE status = 'no_gain' AND merge_of <> '' ORDER BY id DESC LIMIT ?1
SEARCH skill_drafts USING INDEX skill_drafts_status (status=?)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE name = ?1 AND subject = ?2 AND state <> 'superseded' ORDER BY id DESC LIMIT 1
SEARCH skill_eval_runs USING INDEX skill_eval_runs_name (name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, e.evals, e.status, e.created_ms, e.decided_ms, r.state, r.with_mean, r.without_mean, r.note FROM metaskill_edits e LEFT JOIN skill_eval_runs r ON r.id = (SELECT MAX(x.id) FROM skill_eval_runs x WHERE x.subject = 'metaskill' AND x.name = 'metaskill:' || e.id AND x.state <> 'superseded') ORDER BY e.id DESC LIMIT ?1
SCAN e
SEARCH r USING INTEGER PRIMARY KEY (rowid=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH x USING INDEX skill_eval_runs_name (name=?)
```
```text
-- SELECT COUNT(*) FROM skill_trials WHERE started_ms >= ?1
SEARCH skill_trials USING COVERING INDEX skill_trials_started (started_ms>?)
```
```text
-- SELECT value FROM skill_evals_meta WHERE key = ?1
SEARCH skill_evals_meta USING INDEX sqlite_autoindex_skill_evals_meta_1 (key=?)
```
```text
-- SELECT id, source, task_digest, metaskill, text, outcome, model, cost_usd_micros, at_ms FROM task_skills ORDER BY id DESC LIMIT ?1
SCAN task_skills
```
```text
-- SELECT digest FROM skill_merge_declines ORDER BY digest
SCAN skill_merge_declines USING COVERING INDEX sqlite_autoindex_skill_merge_declines_1
```

