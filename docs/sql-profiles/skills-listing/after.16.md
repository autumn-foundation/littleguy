# SQL profile: the skills listing of 16 kept skills

`cargo xtask profile sql --skills 16`.

## List the skills (16 kept, 8 drafts wait, 30 eval runs shown)

27 statements, 26732 VM steps, 249 full-scan steps, 6 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 2 | 7.4% | 13453 | 50.3% | 0 | 0 | 0 | `SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms, run FROM skill_trials WHERE run IN (SELECT value FRO...` |
| stores | 2 | 7.4% | 3988 | 14.9% | 138 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 3.7% | 3626 | 13.6% | 49 | 2 | 0 | `SELECT prompt, SUM(verdict = 'flag'), SUM(verdict = 'flag' AND COALESCE(owner, '') = 'cleared'), SUM(verdict <> 'flag'),...` |
| stores | 1 | 3.7% | 1154 | 4.3% | 29 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 3 | 11.1% | 849 | 3.2% | 0 | 3 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 3.7% | 661 | 2.5% | 0 | 0 | 0 | `SELECT COALESCE(SUM(state = 'no_gain'), 0), COUNT(*) FROM skill_eval_runs WHERE subject = ?1 AND state IN ('gain', 'no_g...` |
| stores | 2 | 7.4% | 648 | 2.4% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 3.7% | 535 | 2.0% | 0 | 0 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 3.7% | 510 | 1.9% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 3.7% | 476 | 1.8% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 3.7% | 288 | 1.1% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 2 | 7.4% | 160 | 0.6% | 22 | 0 | 0 | `SELECT name, record, trace FROM skill_records ORDER BY name` |
| stores | 1 | 3.7% | 140 | 0.5% | 11 | 0 | 0 | `SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, validated_ms, validated_text FROM skill_...` |
| stores | 1 | 3.7% | 120 | 0.4% | 0 | 0 | 0 | `SELECT name, scope FROM skill_drafts WHERE status = 'accepted' AND scope <> '' ORDER BY name` |
| stores | 1 | 3.7% | 53 | 0.2% | 0 | 1 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 3.7% | 16 | 0.1% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 3.7% | 14 | 0.1% | 0 | 0 | 0 | `SELECT e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, e.evals, e.status, e.created_ms, e.decided_ms, r.stat...` |
| stores | 1 | 3.7% | 12 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM skill_trials WHERE started_ms >= ?1` |
| stores | 1 | 3.7% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 3.7% | 10 | 0.0% | 0 | 0 | 0 | `SELECT id, source, task_digest, metaskill, text, outcome, model, cost_usd_micros, at_ms FROM task_skills ORDER BY id DES...` |
| stores | 1 | 3.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT digest FROM skill_merge_declines ORDER BY digest` |

Hold per call site (microseconds, context only):

- `stores metaskill_edits.rs:260`: 1 calls, 132 us held
- `stores skill_drafts.rs:310`: 1 calls, 60 us held
- `stores skill_drafts.rs:326`: 3 calls, 410 us held
- `stores skill_drafts.rs:364`: 1 calls, 48 us held
- `stores skill_drafts.rs:565`: 2 calls, 40 us held
- `stores skill_drafts.rs:669`: 1 calls, 12 us held
- `stores skill_evals.rs:1010`: 2 calls, 568 us held
- `stores skill_evals.rs:1047`: 1 calls, 122 us held
- `stores skill_evals.rs:1087`: 1 calls, 37 us held
- `stores skill_evals.rs:1119`: 1 calls, 14 us held
- `stores skill_evals.rs:569`: 1 calls, 115 us held
- `stores skill_evals.rs:975`: 1 calls, 19 us held
- `stores skill_evals.rs:991`: 1 calls, 158 us held
- `stores skill_listing.rs:37`: 8 calls, 1788 us held
- `stores skill_vets.rs:395`: 1 calls, 130 us held
- `stores task_skills.rs:198`: 1 calls, 80 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms, run FROM skill_trials WHERE run IN (SELECT value FROM json_each(?1)) ORDER BY run, case_no, arm, id
SEARCH skill_trials USING INDEX skill_trials_run (run=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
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
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE state <> 'superseded' ORDER BY id DESC LIMIT ?1
SCAN skill_eval_runs
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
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
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE id IN (SELECT (SELECT r.id FROM skill_eval_runs AS r WHERE r.draft = j.value AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_eval_runs USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 4
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 3
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
CORRELATED SCALAR SUBQUERY 2
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_of, scope FROM skill_drafts WHERE status = 'accepted' AND name IN (SELECT value FROM json_each(?1)) ORDER BY name, id
SEARCH skill_drafts USING INDEX skill_drafts_status (status=? AND name=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'skill' AND v.name = j.value AND EXISTS (SELECT 1 FROM skill_drafts AS d WHERE d.id = v.draft AND d.status = 'accepted') ORDER BY v.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 3
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 2
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
SEARCH d EXISTS USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'skill' AND v.name = j.value ->> 0 AND v.digest = j.value ->> 1 AND (v.draft IS NULL OR EXISTS (SELECT 1 FROM skill_drafts AS d WHERE d.id = v.draft AND d.status = 'accepted')) ORDER BY v.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 3
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 2
SEARCH v USING INDEX skill_vets_name (subject=? AND name=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH d USING INTEGER PRIMARY KEY (rowid=?)
```
```text
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'skill' AND v.draft = j.value ORDER BY v.id DESC LIMIT 1) FROM json_each(?1) AS j)
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 2
SCAN j VIRTUAL TABLE INDEX 1:
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING COVERING INDEX skill_vets_draft (subject=? AND draft=?)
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

