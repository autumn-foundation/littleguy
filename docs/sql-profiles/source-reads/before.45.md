# SQL profile: the reads of the fetch log and the gate log after 45 days

`cargo xtask profile sql --logs 45`. Each page is one `GET` over HTTP. The last line is the `fetches` and the `loads` view of the `run_log` tool.

| read | statements | VM steps | full-scan steps | sorts | autoindex rows |
|---|---:|---:|---:|---:|---:|
| `/sources?days=14` | 9 | 28649 | 0 | 3 | 0 |
| `/sources?days=90` | 9 | 89175 | 0 | 3 | 0 |
| `/shelf?days=28` | 6 | 80653 | 0 | 1 | 0 |
| `/shelf?days=90` | 6 | 129354 | 0 | 1 | 0 |
| `run_log` | 4 | 73800 | 0 | 7 | 0 |

## Read `/sources?days=14`

9 statements, 28649 VM steps, 0 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 11.1% | 19573 | 68.3% | 0 | 1 | 0 | `SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log WHERE at_ms >= ?1 GROUP BY host ORDER BY host` |
| stores | 1 | 11.1% | 4753 | 16.6% | 0 | 2 | 0 | `SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIM...` |
| stores | 1 | 11.1% | 4204 | 14.7% | 0 | 0 | 0 | `SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1` |
| stores | 1 | 11.1% | 41 | 0.1% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)` |
| stores | 1 | 11.1% | 29 | 0.1% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 11.1% | 19 | 0.1% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 11.1% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 11.1% | 9 | 0.0% | 0 | 0 | 0 | `SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIM...` |
| stores | 1 | 11.1% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 31 us held
- `stores fetch_log.rs:119`: 1 calls, 992 us held
- `stores fetch_log.rs:144`: 1 calls, 37 us held
- `stores fetch_log.rs:70`: 1 calls, 558 us held
- `stores seen.rs:103`: 1 calls, 23 us held
- `stores seen.rs:94`: 1 calls, 11 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log WHERE at_ms >= ?1 GROUP BY host ORDER BY host
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1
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
-- SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `/sources?days=90`

9 statements, 89175 VM steps, 0 full-scan steps, 3 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 11.1% | 60415 | 67.7% | 0 | 1 | 0 | `SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log WHERE at_ms >= ?1 GROUP BY host ORDER BY host` |
| stores | 1 | 11.1% | 15127 | 17.0% | 0 | 2 | 0 | `SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIM...` |
| stores | 1 | 11.1% | 13514 | 15.2% | 0 | 0 | 0 | `SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1` |
| stores | 1 | 11.1% | 41 | 0.0% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log WHERE id = (SELECT min(id) FROM fetch_log)` |
| stores | 1 | 11.1% | 29 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 11.1% | 19 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 11.1% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 11.1% | 9 | 0.0% | 0 | 0 | 0 | `SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIM...` |
| stores | 1 | 11.1% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 34 us held
- `stores fetch_log.rs:119`: 1 calls, 2001 us held
- `stores fetch_log.rs:144`: 1 calls, 35 us held
- `stores fetch_log.rs:70`: 1 calls, 657 us held
- `stores seen.rs:103`: 1 calls, 28 us held
- `stores seen.rs:94`: 1 calls, 10 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log WHERE at_ms >= ?1 GROUP BY host ORDER BY host
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1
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
-- SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

## Read `/shelf?days=28`

6 statements, 80653 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 80543 | 99.9% | 0 | 1 | 0 | `SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = '...` |
| stores | 1 | 16.7% | 41 | 0.1% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)` |
| stores | 1 | 16.7% | 29 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 24 us held
- `stores gate_log.rs:133`: 1 calls, 1962 us held
- `stores gate_log.rs:184`: 1 calls, 34 us held
- `stores seen.rs:103`: 1 calls, 18 us held
- `stores seen.rs:94`: 1 calls, 6 us held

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

6 statements, 129354 VM steps, 0 full-scan steps, 1 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 16.7% | 129244 | 99.9% | 0 | 1 | 0 | `SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) FROM gate_log WHERE at_ms >= ?1 AND kind = '...` |
| stores | 1 | 16.7% | 41 | 0.0% | 0 | 0 | 0 | `SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log WHERE id = (SELECT min(id) FROM gate_log)` |
| stores | 1 | 16.7% | 29 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 1 | 16.7% | 19 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 1 | 16.7% | 14 | 0.0% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 1 | 16.7% | 7 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 1 calls, 30 us held
- `stores gate_log.rs:133`: 1 calls, 2940 us held
- `stores gate_log.rs:184`: 1 calls, 93 us held
- `stores seen.rs:103`: 1 calls, 25 us held
- `stores seen.rs:94`: 1 calls, 11 us held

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

4 statements, 73800 VM steps, 0 full-scan steps, 7 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 1 | 25.0% | 59731 | 80.9% | 0 | 3 | 0 | `SELECT fingerprint, kind, name, sum(routed), sum(loaded), sum(routed AND loaded), max(at_ms) AS last FROM gate_log WHERE...` |
| stores | 1 | 25.0% | 5103 | 6.9% | 0 | 2 | 0 | `SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIM...` |
| stores | 1 | 25.0% | 4757 | 6.4% | 0 | 2 | 0 | `SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIM...` |
| stores | 1 | 25.0% | 4209 | 5.7% | 0 | 0 | 0 | `SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1` |

Hold per call site (microseconds, context only):

- `stores fetch_log.rs:70`: 1 calls, 373 us held
- `stores gate_log.rs:103`: 1 calls, 1517 us held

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
-- SELECT host, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY host ORDER BY n DESC, host LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL GROUP BY thin ORDER BY n DESC, thin LIMIT ?2
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
USE TEMP B-TREE FOR GROUP BY
USE TEMP B-TREE FOR ORDER BY
```
```text
-- SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1
SEARCH fetch_log USING INDEX fetch_log_at (at_ms>?)
```

