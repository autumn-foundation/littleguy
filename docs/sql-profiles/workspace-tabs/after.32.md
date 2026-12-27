# SQL profile: the workspace page of 32 kept skills and 32 kept scripts

`cargo xtask profile sql --workspace 32`. Each view is one `GET /workspace` over HTTP.

| tab | statements | VM steps | full-scan steps | sorts | autoindex rows |
|---|---:|---:|---:|---:|---:|
| files | 12 | 1022 | 0 | 0 | 0 |
| goals | 16 | 4623 | 0 | 2 | 0 |
| ideas | 16 | 4623 | 0 | 2 | 0 |
| notes | 12 | 1016 | 0 | 0 | 0 |
| memory | 12 | 1018 | 0 | 0 | 0 |
| skills | 48 | 55830 | 729 | 9 | 0 |
| scripts | 18 | 4762 | 142 | 1 | 0 |

## View the files tab

12 statements, 1022 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 8.3% | 610 | 59.7% | 0 | 0 | 0 | `SELECT COUNT(*) FROM ( SELECT d.id, m.item, m.tainted, m.decided, (SELECT r.state FROM skill_eval_runs r WHERE r.draft =...` |
| stores | 1 | 8.3% | 256 | 25.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM script_drafts d LEFT JOIN council_marks m ON m.kind = 'script' AND m.item = d.id WHERE d.status = '...` |
| stores | 1 | 8.3% | 29 | 2.8% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 1 | 8.3% | 28 | 2.7% | 0 | 0 | 0 | `SELECT COUNT(*) FROM goals g LEFT JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE g.status = 'proposed' ...` |
| runtime | 2 | 16.7% | 28 | 2.7% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 8.3% | 18 | 1.8% | 0 | 0 | 0 | `SELECT COUNT(*) FROM ( SELECT id, kind, state FROM prompt_runs WHERE state NOT IN ('queued', 'running', 'superseded') AN...` |
| stores | 1 | 8.3% | 15 | 1.5% | 0 | 0 | 0 | `SELECT COUNT(*) FROM metaskill_edits e WHERE e.status IN ('draft', 'no_gain') AND NOT EXISTS (SELECT 1 FROM skill_eval_r...` |
| stores | 1 | 8.3% | 11 | 1.1% | 0 | 0 | 0 | `SELECT COUNT(*) FROM approvals WHERE signal IS NOT NULL AND closed = 0 AND verdict IS NULL` |
| stores | 1 | 8.3% | 10 | 1.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'` |
| stores | 1 | 8.3% | 10 | 1.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM patches WHERE status = 'waiting'` |
| stores | 1 | 8.3% | 7 | 0.7% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:949`: 2 calls, 47 us held
- `stores seen.rs:103`: 1 calls, 74 us held
- `stores seen.rs:94`: 1 calls, 14 us held
- `stores waiting.rs:197`: 1 calls, 267 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT COUNT(*) FROM ( SELECT d.id, m.item, m.tainted, m.decided, (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) AS state FROM skill_drafts d LEFT JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id WHERE d.status = 'draft') WHERE COALESCE(state, '') NOT IN ('queued', 'running') AND NOT (?1 AND COALESCE(state, '') IN ('gain', 'off') AND (item IS NULL OR (tainted = 0 AND decided = 0)))
SEARCH d USING COVERING INDEX skill_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
```
```text
-- SELECT COUNT(*) FROM script_drafts d LEFT JOIN council_marks m ON m.kind = 'script' AND m.item = d.id WHERE d.status = 'draft' AND NOT (?1 AND (m.item IS NULL OR (m.tainted = 0 AND m.decided = 0)) AND NOT (?2 AND COALESCE(d.vet_verdict, '') = 'flag'))
SEARCH d USING INDEX script_drafts_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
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
-- SELECT COUNT(*) FROM goals g LEFT JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE g.status = 'proposed' AND NOT (?1 AND (m.item IS NULL OR (m.decided = 0 AND (m.tainted = 0 OR ?2))))
SEARCH g USING COVERING INDEX goals_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT COUNT(*) FROM ( SELECT id, kind, state FROM prompt_runs WHERE state NOT IN ('queued', 'running', 'superseded') AND kind <> 'measure' ORDER BY id DESC LIMIT 1) r WHERE r.kind = 'check' AND r.state = 'no_gain' AND r.id > COALESCE((SELECT CAST(value AS INTEGER) FROM prompt_meta WHERE key = ?1), 0) /* scan: the newest ended run, in id order, past the open ones and the measures */
CO-ROUTINE r
SCAN prompt_runs
SCAN r
SCALAR SUBQUERY 2
SEARCH prompt_meta USING INDEX sqlite_autoindex_prompt_meta_1 (key=?)
```
```text
-- SELECT COUNT(*) FROM metaskill_edits e WHERE e.status IN ('draft', 'no_gain') AND NOT EXISTS (SELECT 1 FROM skill_eval_runs r WHERE r.subject = 'metaskill' AND r.name = 'metaskill:' || e.id AND r.state IN ('queued', 'running'))
SCAN e
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_name (name=?)
```
```text
-- SELECT COUNT(*) FROM approvals WHERE signal IS NOT NULL AND closed = 0 AND verdict IS NULL
SEARCH approvals USING INDEX approvals_open (closed=?)
```
```text
-- SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'
SEARCH held_entries USING COVERING INDEX held_entries_state (state=?)
```
```text
-- SELECT COUNT(*) FROM patches WHERE status = 'waiting'
SEARCH patches USING COVERING INDEX patches_status (status=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## View the skills tab

48 statements, 55830 VM steps, 729 full-scan steps, 9 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 2 | 4.2% | 18371 | 32.9% | 0 | 0 | 0 | `SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms, skill_load, run FROM skill_trials WHERE run IN (SELE...` |
| stores | 1 | 2.1% | 13740 | 24.6% | 203 | 2 | 0 | `SELECT prompt, SUM(verdict = 'flag'), SUM(verdict = 'flag' AND COALESCE(owner, '') = 'cleared'), SUM(verdict <> 'flag'),...` |
| stores | 2 | 4.2% | 8140 | 14.6% | 286 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 4 | 8.3% | 2220 | 4.0% | 0 | 4 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 2.1% | 1323 | 2.4% | 0 | 0 | 0 | `SELECT COALESCE(SUM(state = 'no_gain'), 0), COUNT(*) FROM skill_eval_runs WHERE subject = ?1 AND state IN ('gain', 'no_g...` |
| stores | 2 | 4.2% | 1258 | 2.3% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 2.1% | 1186 | 2.1% | 29 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 2.1% | 1123 | 2.0% | 0 | 0 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 2.1% | 1002 | 1.8% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 2.1% | 992 | 1.8% | 31 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS ...` |
| stores | 1 | 2.1% | 958 | 1.7% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 2.1% | 610 | 1.1% | 0 | 0 | 0 | `SELECT COUNT(*) FROM ( SELECT d.id, m.item, m.tainted, m.decided, (SELECT r.state FROM skill_eval_runs r WHERE r.draft =...` |
| stores | 1 | 2.1% | 609 | 1.1% | 49 | 0 | 0 | `SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1` |
| stores | 1 | 2.1% | 560 | 1.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 2.1% | 541 | 1.0% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 2.1% | 527 | 0.9% | 31 | 0 | 0 | `SELECT e.name, e.code FROM scripts AS s CROSS JOIN script_exits AS e WHERE s.usage <> '' AND e.name = s.name AND e.at_ms...` |
| stores | 2 | 4.2% | 400 | 0.7% | 46 | 0 | 0 | `SELECT name, record, trace, description, body FROM skill_records ORDER BY name` |
| stores | 1 | 2.1% | 394 | 0.7% | 0 | 1 | 0 | `SELECT id, name, runtime, description, code, created_ms, usage, purpose FROM script_drafts WHERE status = 'draft' ORDER ...` |
| stores | 1 | 2.1% | 363 | 0.7% | 0 | 0 | 0 | `SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SE...` |
| stores | 1 | 2.1% | 328 | 0.6% | 31 | 0 | 0 | `SELECT name, runtime, description, file, sha256, accepted_ms, usage FROM scripts ORDER BY name` |
| stores | 1 | 2.1% | 272 | 0.5% | 23 | 0 | 0 | `SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, validated_ms, validated_text FROM skill_...` |
| stores | 1 | 2.1% | 256 | 0.5% | 0 | 0 | 0 | `SELECT COUNT(*) FROM script_drafts d LEFT JOIN council_marks m ON m.kind = 'script' AND m.item = d.id WHERE d.status = '...` |
| stores | 1 | 2.1% | 250 | 0.4% | 0 | 0 | 0 | `SELECT name, scope FROM skill_drafts WHERE status = 'accepted' AND scope <> '' ORDER BY name` |
| stores | 2 | 4.2% | 186 | 0.3% | 0 | 2 | 0 | `SELECT id, name, description, body, created_ms, null_hypothesis, evals, record, trace, variant_of, proposed_name, merge_...` |
| stores | 1 | 2.1% | 29 | 0.1% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 1 | 2.1% | 28 | 0.1% | 0 | 0 | 0 | `SELECT COUNT(*) FROM goals g LEFT JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE g.status = 'proposed' ...` |
| stores | 1 | 2.1% | 18 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM ( SELECT id, kind, state FROM prompt_runs WHERE state NOT IN ('queued', 'running', 'superseded') AN...` |
| stores | 1 | 2.1% | 16 | 0.0% | 0 | 0 | 0 | `SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finish...` |
| stores | 1 | 2.1% | 15 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM metaskill_edits e WHERE e.status IN ('draft', 'no_gain') AND NOT EXISTS (SELECT 1 FROM skill_eval_r...` |
| stores | 1 | 2.1% | 14 | 0.0% | 0 | 0 | 0 | `SELECT e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, e.evals, e.status, e.created_ms, e.decided_ms, r.stat...` |
| runtime | 1 | 2.1% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 2.1% | 12 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM skill_trials WHERE started_ms >= ?1` |
| stores | 1 | 2.1% | 12 | 0.0% | 0 | 0 | 0 | `SELECT value FROM skill_evals_meta WHERE key = ?1` |
| stores | 1 | 2.1% | 11 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM approvals WHERE signal IS NOT NULL AND closed = 0 AND verdict IS NULL` |
| stores | 1 | 2.1% | 10 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'` |
| stores | 1 | 2.1% | 10 | 0.0% | 0 | 0 | 0 | `SELECT COUNT(*) FROM patches WHERE status = 'waiting'` |
| stores | 1 | 2.1% | 10 | 0.0% | 0 | 0 | 0 | `SELECT id, source, task_digest, metaskill, text, outcome, model, cost_usd_micros, at_ms FROM task_skills ORDER BY id DES...` |
| stores | 1 | 2.1% | 8 | 0.0% | 0 | 0 | 0 | `SELECT id, key, sources, digest, state, created_ms FROM outside_merges WHERE state = 'open' ORDER BY id` |
| stores | 1 | 2.1% | 7 | 0.0% | 0 | 0 | 0 | `SELECT digest FROM skill_merge_declines ORDER BY digest` |
| stores | 1 | 2.1% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:949`: 1 calls, 10 us held
- `stores metaskill_edits.rs:260`: 1 calls, 46 us held
- `stores outside_merges.rs:176`: 1 calls, 16 us held
- `stores script_listing.rs:114`: 1 calls, 44 us held
- `stores script_listing.rs:31`: 1 calls, 31 us held
- `stores script_listing.rs:53`: 1 calls, 86 us held
- `stores script_listing.rs:78`: 1 calls, 62 us held
- `stores scripts.rs:285`: 1 calls, 115 us held
- `stores scripts.rs:403`: 1 calls, 39 us held
- `stores scripts.rs:577`: 1 calls, 62 us held
- `stores seen.rs:103`: 1 calls, 36 us held
- `stores seen.rs:94`: 1 calls, 9 us held
- `stores skill_drafts.rs:314`: 1 calls, 24 us held
- `stores skill_drafts.rs:330`: 4 calls, 365 us held
- `stores skill_drafts.rs:368`: 2 calls, 120 us held
- `stores skill_drafts.rs:589`: 2 calls, 111 us held
- `stores skill_drafts.rs:713`: 1 calls, 14 us held
- `stores skill_evals.rs:1004`: 1 calls, 14 us held
- `stores skill_evals.rs:1020`: 1 calls, 94 us held
- `stores skill_evals.rs:1039`: 2 calls, 606 us held
- `stores skill_evals.rs:1076`: 1 calls, 71 us held
- `stores skill_evals.rs:1116`: 1 calls, 125 us held
- `stores skill_evals.rs:1148`: 1 calls, 9 us held
- `stores skill_evals.rs:596`: 1 calls, 44 us held
- `stores skill_listing.rs:37`: 8 calls, 1690 us held
- `stores skill_vets.rs:394`: 1 calls, 233 us held
- `stores task_skills.rs:197`: 1 calls, 24 us held
- `stores waiting.rs:197`: 1 calls, 219 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT case_no, arm, score, status, rounds, tokens, ms, started_ms, skill_load, run FROM skill_trials WHERE run IN (SELECT value FROM json_each(?1)) ORDER BY run, case_no, arm, id
SEARCH skill_trials USING INDEX skill_trials_run (run=?)
LIST SUBQUERY 1
SCAN json_each VIRTUAL TABLE INDEX 1:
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
-- SELECT id, subject, draft, name, reason, evals, state, trials, margin, with_mean, without_mean, note, created_ms, finished_ms, (SELECT d.status FROM skill_drafts d WHERE d.id = skill_eval_runs.draft), (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), model, trial_meta FROM skill_eval_runs WHERE state <> 'superseded' ORDER BY id DESC LIMIT ?1
SCAN skill_eval_runs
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
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner, s.kept FROM (SELECT k.name AS kept, (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = k.draft AND v.name = k.name ORDER BY v.id DESC LIMIT 1) AS newest FROM scripts AS k WHERE k.draft <> 0) AS s LEFT JOIN skill_vets ON id = s.newest
SCAN k
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING INDEX skill_vets_draft (subject=? AND draft=?)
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
-- SELECT COUNT(*) FROM ( SELECT d.id, m.item, m.tainted, m.decided, (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) AS state FROM skill_drafts d LEFT JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id WHERE d.status = 'draft') WHERE COALESCE(state, '') NOT IN ('queued', 'running') AND NOT (?1 AND COALESCE(state, '') IN ('gain', 'off') AND (item IS NULL OR (tainted = 0 AND decided = 0)))
SEARCH d USING COVERING INDEX skill_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_draft (draft=?)
```
```text
-- SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs FROM script_runs ORDER BY id DESC LIMIT ?1
SCAN script_runs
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
-- SELECT id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner FROM skill_vets WHERE id IN (SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = 'script' AND v.draft = d.id ORDER BY v.id DESC LIMIT 1) FROM script_drafts AS d WHERE d.status = 'draft')
SEARCH skill_vets USING INTEGER PRIMARY KEY (rowid=?)
LIST SUBQUERY 2
SEARCH d USING COVERING INDEX script_drafts_status (status=?)
CORRELATED SCALAR SUBQUERY 1
SEARCH v USING COVERING INDEX skill_vets_draft (subject=? AND draft=?)
```
```text
-- SELECT e.name, e.code FROM scripts AS s CROSS JOIN script_exits AS e WHERE s.usage <> '' AND e.name = s.name AND e.at_ms >= s.accepted_ms
SCAN s
SEARCH e USING INDEX sqlite_autoindex_script_exits_1 (name=?)
```
```text
-- SELECT name, record, trace, description, body FROM skill_records ORDER BY name
SCAN skill_records USING INDEX sqlite_autoindex_skill_records_1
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
-- SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, validated_ms, validated_text FROM skill_evals ORDER BY name
SCAN skill_evals USING INDEX sqlite_autoindex_skill_evals_1
```
```text
-- SELECT COUNT(*) FROM script_drafts d LEFT JOIN council_marks m ON m.kind = 'script' AND m.item = d.id WHERE d.status = 'draft' AND NOT (?1 AND (m.item IS NULL OR (m.tainted = 0 AND m.decided = 0)) AND NOT (?2 AND COALESCE(d.vet_verdict, '') = 'flag'))
SEARCH d USING INDEX script_drafts_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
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
-- SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)
SCAN CONSTANT ROW
SCALAR SUBQUERY 1
SCAN kept_news
SCALAR SUBQUERY 2
SEARCH kept_news
```
```text
-- SELECT COUNT(*) FROM goals g LEFT JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id WHERE g.status = 'proposed' AND NOT (?1 AND (m.item IS NULL OR (m.decided = 0 AND (m.tainted = 0 OR ?2))))
SEARCH g USING COVERING INDEX goals_status (status=?)
SEARCH m USING INDEX sqlite_autoindex_council_marks_1 (kind=? AND item=?) LEFT-JOIN
```
```text
-- SELECT COUNT(*) FROM ( SELECT id, kind, state FROM prompt_runs WHERE state NOT IN ('queued', 'running', 'superseded') AND kind <> 'measure' ORDER BY id DESC LIMIT 1) r WHERE r.kind = 'check' AND r.state = 'no_gain' AND r.id > COALESCE((SELECT CAST(value AS INTEGER) FROM prompt_meta WHERE key = ?1), 0) /* scan: the newest ended run, in id order, past the open ones and the measures */
CO-ROUTINE r
SCAN prompt_runs
SCAN r
SCALAR SUBQUERY 2
SEARCH prompt_meta USING INDEX sqlite_autoindex_prompt_meta_1 (key=?)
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
-- SELECT COUNT(*) FROM metaskill_edits e WHERE e.status IN ('draft', 'no_gain') AND NOT EXISTS (SELECT 1 FROM skill_eval_runs r WHERE r.subject = 'metaskill' AND r.name = 'metaskill:' || e.id AND r.state IN ('queued', 'running'))
SCAN e
CORRELATED SCALAR SUBQUERY 1
SEARCH r USING INDEX skill_eval_runs_name (name=?)
```
```text
-- SELECT e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, e.evals, e.status, e.created_ms, e.decided_ms, r.state, r.with_mean, r.without_mean, r.note FROM metaskill_edits e LEFT JOIN skill_eval_runs r ON r.id = (SELECT MAX(x.id) FROM skill_eval_runs x WHERE x.subject = 'metaskill' AND x.name = 'metaskill:' || e.id AND x.state <> 'superseded') ORDER BY e.id DESC LIMIT ?1
SCAN e
SEARCH r USING INTEGER PRIMARY KEY (rowid=?) LEFT-JOIN
CORRELATED SCALAR SUBQUERY 1
SEARCH x USING INDEX skill_eval_runs_name (name=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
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
-- SELECT COUNT(*) FROM approvals WHERE signal IS NOT NULL AND closed = 0 AND verdict IS NULL
SEARCH approvals USING INDEX approvals_open (closed=?)
```
```text
-- SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'
SEARCH held_entries USING COVERING INDEX held_entries_state (state=?)
```
```text
-- SELECT COUNT(*) FROM patches WHERE status = 'waiting'
SEARCH patches USING COVERING INDEX patches_status (status=?)
```
```text
-- SELECT id, source, task_digest, metaskill, text, outcome, model, cost_usd_micros, at_ms FROM task_skills ORDER BY id DESC LIMIT ?1
SCAN task_skills
```
```text
-- SELECT id, key, sources, digest, state, created_ms FROM outside_merges WHERE state = 'open' ORDER BY id
SCAN outside_merges
```
```text
-- SELECT digest FROM skill_merge_declines ORDER BY digest
SCAN skill_merge_declines USING COVERING INDEX sqlite_autoindex_skill_merge_declines_1
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

