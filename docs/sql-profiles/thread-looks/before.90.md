# SQL profile: one minute of a side thread page beside 90 threads

`cargo xtask profile sql --threads 90`. The turn of the thread works for the whole minute. Each request is one `GET` over HTTP.

| request | in a minute | statements | VM steps | share of VM steps | full-scan steps |
|---|---:|---:|---:|---:|---:|
| the page | 1 | 8 | 2536 | 7.9% | 267 |
| a look at the turn | 30 | 30 | 24540 | 76.6% | 2670 |
| the list | 6 | 6 | 4908 | 15.3% | 534 |
| the unread count | 1 | 4 | 69 | 0.2% | 0 |

## The whole minute

48 statements, 32053 VM steps, 3471 full-scan steps, 0 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 39 | 81.2% | 31902 | 99.5% | 3471 | 0 | 0 | `SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads ORDER BY active_ms DESC, id DESC` |
| stores | 2 | 4.2% | 58 | 0.2% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| runtime | 2 | 4.2% | 38 | 0.1% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| runtime | 2 | 4.2% | 28 | 0.1% | 0 | 0 | 0 | `SELECT exec_id FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' ORDER BY rowi...` |
| stores | 2 | 4.2% | 14 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |
| stores | 1 | 2.1% | 13 | 0.0% | 0 | 0 | 0 | `SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads WHERE id = ?1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:996`: 2 calls, 63 us held
- `stores seen.rs:103`: 2 calls, 152 us held
- `stores seen.rs:94`: 2 calls, 27 us held
- `stores subthreads.rs:195`: 39 calls, 4012 us held
- `stores subthreads.rs:210`: 1 calls, 18 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads ORDER BY active_ms DESC, id DESC
SCAN subthreads USING INDEX subthreads_active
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
```text
-- SELECT id, title, opener, phase, created_ms, active_ms FROM subthreads WHERE id = ?1
SEARCH subthreads USING INTEGER PRIMARY KEY (rowid=?)
```

