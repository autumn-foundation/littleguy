# SQL profile: the reads of the fetch log and the gate log after 90 days

`cargo xtask profile sql --logs 90`. Each page is one `GET` over HTTP. The last line is the `fetches` and the `loads` view of the `run_log` tool.

| read | statements | VM steps | full-scan steps | sorts | autoindex rows |
|---|---:|---:|---:|---:|---:|
| `/sources?days=14` | 6 | 5148 | 0 | 0 | 0 |
| `/sources?days=90` | 6 | 30120 | 0 | 0 | 0 |
| `/shelf?days=28` | 6 | 80659 | 0 | 1 | 0 |
| `/shelf?days=90` | 6 | 239045 | 0 | 1 | 0 |
| `run_log` | 2 | 64668 | 0 | 3 | 0 |

## Read `/sources?days=14`

6 statements, 5148 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 5038 | 97.9% | 0 | 0 | 0 | `SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1` |
| stores | 1 | 16.7% | 41 | 0.8% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)` |
| stores | 1 | 16.7% | 29 | 0.6% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.4% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.3% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.1% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 24 us held
- `stores fetch_log.rs:122`: 1 calls, 272 us held
- `stores fetch_log.rs:144`: 1 calls, 41 us held
- `stores seen.rs:103`: 1 calls, 18 us held
- `stores seen.rs:94`: 1 calls, 8 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
```
```text
-- SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)
SEARCH fetch_log USING INTEGER PRIMARY KEY (rowid=?)
SCALAR SUBQUERY 2
SEARCH fetch_log
SCALAR SUBQUERY 1
SEARCH fetch_log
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
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `/sources?days=90`

6 statements, 30120 VM steps, 0 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 30010 | 99.6% | 0 | 0 | 0 | `SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1` |
| stores | 1 | 16.7% | 41 | 0.1% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)` |
| stores | 1 | 16.7% | 29 | 0.1% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.1% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 38 us held
- `stores fetch_log.rs:122`: 1 calls, 2069 us held
- `stores fetch_log.rs:144`: 1 calls, 102 us held
- `stores seen.rs:103`: 1 calls, 28 us held
- `stores seen.rs:94`: 1 calls, 11 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
```
```text
-- SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)
SEARCH fetch_log USING INTEGER PRIMARY KEY (rowid=?)
SCALAR SUBQUERY 2
SEARCH fetch_log
SCALAR SUBQUERY 1
SEARCH fetch_log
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
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `/shelf?days=28`

6 statements, 80659 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 80549 | 99.9% | 0 | 1 | 0 | `SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = '...` |
| stores | 1 | 16.7% | 41 | 0.1% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)` |
| stores | 1 | 16.7% | 29 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 95 us held
- `stores gate_log.rs:133`: 1 calls, 2963 us held
- `stores gate_log.rs:184`: 1 calls, 58 us held
- `stores seen.rs:103`: 1 calls, 30 us held
- `stores seen.rs:94`: 1 calls, 21 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = 'skill' GROUP BY name ORDER BY name
SEARCH gate_log USING INDEX gate_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)
SEARCH gate_log USING INTEGER PRIMARY KEY (rowid=?)
SCALAR SUBQUERY 2
SEARCH gate_log
SCALAR SUBQUERY 1
SEARCH gate_log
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
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `/shelf?days=90`

6 statements, 239045 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 238935 | 100.0% | 0 | 1 | 0 | `SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = '...` |
| stores | 1 | 16.7% | 41 | 0.0% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)` |
| stores | 1 | 16.7% | 29 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 25 us held
- `stores gate_log.rs:133`: 1 calls, 4169 us held
- `stores gate_log.rs:184`: 1 calls, 62 us held
- `stores seen.rs:103`: 1 calls, 36 us held
- `stores seen.rs:94`: 1 calls, 9 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = 'skill' GROUP BY name ORDER BY name
SEARCH gate_log USING INDEX gate_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)
SEARCH gate_log USING INTEGER PRIMARY KEY (rowid=?)
SCALAR SUBQUERY 2
SEARCH gate_log
SCALAR SUBQUERY 1
SEARCH gate_log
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
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowid DESC LIMIT 1
SEARCH harvest_executions USING INDEX idx_harvest_executions_type_state (workflow_name=? AND state=?)
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `run_log`

2 statements, 64668 VM steps, 0 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 50.0% | 59624 | 92.2% | 0 | 3 | 0 | `SELECT fingerprint, kind, name, sum(routed), sum(loaded), sum(routed AND loaded), max(at_ms) AS last FROM gate_log WHERE...` |
| stores | 1 | 50.0% | 5044 | 7.8% | 0 | 0 | 0 | `SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1` |

Hold per call site (microseconds, context only):

- `stores fetch_log.rs:122`: 1 calls, 268 us held
- `stores gate_log.rs:103`: 1 calls, 1413 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT fingerprint, kind, name, sum(routed), sum(loaded), sum(routed AND loaded), max(at_ms) AS last FROM gate_log WHERE at_ms >= ?1 GROUP BY fingerprint, kind, name ORDER BY max(max(at_ms)) OVER (PARTITION BY fingerprint) DESC, fingerprint, sum(loaded) DESC, sum(routed) DESC, kind, name LIMIT ?2
CO-ROUTINE (subquery-2)
SEARCH gate_log USING INDEX gate_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
SCAN (subquery-2)
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
```

