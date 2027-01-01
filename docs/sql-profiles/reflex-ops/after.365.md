# SQL profile: an assistant that searches the code, after 365 days

`cargo xtask profile reflexes --days 365`. Each op makes 16 calls. Two reflexes meet them. The reflex log holds:

- index, newest version: 6581 rows
- index, older version: 720 rows
- notes-first, newest version: 1317 rows
- notes-first, older version: 144 rows

## Run 5 ops

770 statements, 4004325 VM steps, 0 full-scan steps, 30 sorts, 0 automatic-index rows.

| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| stores | 30 | 3.9% | 3990100 | 99.6% | 0 | 30 | 0 | `SELECT held, at_ms <= ?3 AS settled, count(*), sum(later = 0), sum(chars) FROM reflex_log WHERE reflex = ?1 AND version ...` |
| stores | 185 | 24.0% | 6275 | 0.2% | 0 | 0 | 0 | `SELECT coalesce(sum(texts) FILTER (WHERE reflex = ?2 AND version = ?3), 0), coalesce(sum(texts), 0) FROM reflex_log WHER...` |
| stores | 60 | 7.8% | 1980 | 0.0% | 0 | 0 | 0 | `UPDATE reflex_log SET later = later + 1 WHERE run = ?1 AND reflex = ?2` |
| stores | 185 | 24.0% | 1850 | 0.0% | 0 | 0 | 0 | `SELECT position FROM reflex_switches WHERE reflex = ?1` |
| stores | 10 | 1.3% | 630 | 0.0% | 0 | 0 | 0 | `INSERT INTO reflex_log (at_ms, reflex, version, run, held, chars, texts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)` |
| stores | 10 | 1.3% | 540 | 0.0% | 0 | 0 | 0 | `INSERT INTO gate_log (at_ms, fingerprint, kind, name, p, routed, loaded, message) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8...` |
| runtime | 15 | 1.9% | 540 | 0.0% | 0 | 0 | 0 | `SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state...` |
| stores | 100 | 13.0% | 500 | 0.0% | 0 | 0 | 0 | `BEGIN IMMEDIATE` |
| stores | 15 | 1.9% | 370 | 0.0% | 0 | 0 | 0 | `UPDATE reflex_log SET chars = chars + ?4, texts = texts + 1 WHERE run = ?1 AND reflex = ?2 AND version = ?3` |
| stores | 10 | 1.3% | 320 | 0.0% | 0 | 0 | 0 | `DELETE FROM reflex_log WHERE id <= (SELECT MAX(id) FROM reflex_log) - ?1` |
| stores | 100 | 13.0% | 300 | 0.0% | 0 | 0 | 0 | `COMMIT` |
| stores | 10 | 1.3% | 290 | 0.0% | 0 | 0 | 0 | `SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)` |
| stores | 5 | 0.6% | 185 | 0.0% | 0 | 0 | 0 | `INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE S...` |
| stores | 5 | 0.6% | 155 | 0.0% | 0 | 0 | 0 | `DELETE FROM gate_log WHERE id <= (SELECT MAX(id) FROM gate_log) - ?1` |
| stores | 5 | 0.6% | 130 | 0.0% | 0 | 0 | 0 | `INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (episode) DO UPDATE SET outside = MA...` |
| runtime | 15 | 1.9% | 90 | 0.0% | 0 | 0 | 0 | `PRAGMA data_version` |
| stores | 10 | 1.3% | 70 | 0.0% | 0 | 0 | 0 | `SELECT turns, tail FROM seen_marks WHERE id = 1` |

Hold per call site (microseconds, context only):

- `runtime daemon/reads.rs:1022`: 15 calls, 619 us held
- `stores gate_log.rs:72`: 5 calls, 884 us held
- `stores held.rs:293`: 5 calls, 807 us held
- `stores reflex_log.rs:116`: 30 calls, 58931 us held
- `stores reflex_log.rs:128`: 15 calls, 2018 us held
- `stores reflex_log.rs:168`: 60 calls, 5514 us held
- `stores reflex_log.rs:95`: 155 calls, 4371 us held
- `stores seen.rs:160`: 10 calls, 576 us held
- `stores wakes.rs:237`: 5 calls, 580 us held

Plans (EXPLAIN QUERY PLAN, each parameter bound as NULL):

```text
-- SELECT held, at_ms <= ?3 AS settled, count(*), sum(later = 0), sum(chars) FROM reflex_log WHERE reflex = ?1 AND version = ?2 GROUP BY held, settled
SEARCH reflex_log USING INDEX reflex_log_reflex (reflex=? AND version=?)
USE TEMP B-TREE FOR GROUP BY
```
```text
-- SELECT coalesce(sum(texts) FILTER (WHERE reflex = ?2 AND version = ?3), 0), coalesce(sum(texts), 0) FROM reflex_log WHERE run = ?1
SEARCH reflex_log USING INDEX sqlite_autoindex_reflex_log_1 (run=?)
```
```text
-- UPDATE reflex_log SET later = later + 1 WHERE run = ?1 AND reflex = ?2
SEARCH reflex_log USING INDEX sqlite_autoindex_reflex_log_1 (run=? AND reflex=?)
```
```text
-- SELECT position FROM reflex_switches WHERE reflex = ?1
SEARCH reflex_switches USING INDEX sqlite_autoindex_reflex_switches_1 (reflex=?)
```
```text
-- SELECT s.exec_id, s.seq, CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END FROM harvest_entity_state s JOIN harvest_executions x ON x.exec_id = s.exec_id WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'
SEARCH s USING INDEX sqlite_autoindex_harvest_entity_state_1 (workflow_name=? AND workflow_id=?)
SEARCH x USING INDEX sqlite_autoindex_harvest_executions_1 (exec_id=?)
```
```text
-- UPDATE reflex_log SET chars = chars + ?4, texts = texts + 1 WHERE run = ?1 AND reflex = ?2 AND version = ?3
SEARCH reflex_log USING INDEX sqlite_autoindex_reflex_log_1 (run=? AND reflex=? AND version=?)
```
```text
-- DELETE FROM reflex_log WHERE id <= (SELECT MAX(id) FROM reflex_log) - ?1
SEARCH reflex_log USING INTEGER PRIMARY KEY (rowid<?)
SCALAR SUBQUERY 1
SEARCH reflex_log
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
-- INSERT INTO wake_chain (id, last_wake) VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake
SCALAR SUBQUERY 1
SEARCH wakes
```
```text
-- DELETE FROM gate_log WHERE id <= (SELECT MAX(id) FROM gate_log) - ?1
SEARCH gate_log USING INTEGER PRIMARY KEY (rowid<?)
SCALAR SUBQUERY 1
SEARCH gate_log
```
```text
-- SELECT turns, tail FROM seen_marks WHERE id = 1
SEARCH seen_marks USING INTEGER PRIMARY KEY (rowid=?)
```

