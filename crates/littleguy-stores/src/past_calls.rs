//! The past tool calls of the assistant, for a try of a reflex (ADR
//! `a-reflex-answers-a-move`).
//!
//! The engine keeps the input of each call as a task row, and its result as
//! an event of the run. Both stay until the purge of the run, so the try
//! needs no store of its own. Each read is read only, as the run log is.
//!
//! A result can be long, and an event has no index on its call. So the walk
//! reads the inputs, and the caller asks for the results that it needs.

use std::collections::HashMap;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::runtime_reads::RuntimeFile;

/// One past tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastCall {
    /// The activity of the call, which names its result.
    pub activity: String,
    /// When it was asked for, in epoch milliseconds.
    pub at_ms: i64,
    /// The tool.
    pub tool: String,
    /// The arguments.
    pub arguments: Value,
}

/// The calls of one task, and a way to their results.
#[derive(Debug)]
pub struct Task<'a> {
    conn: &'a Connection,
    exec: String,
    /// The calls, in their order.
    pub calls: Vec<PastCall>,
}

impl Task<'_> {
    /// The text that the model got for each of `activities`, by activity. A
    /// call that failed or never ended has none.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn results(&self, activities: &[&str]) -> Result<HashMap<String, String>, AgentError> {
        if activities.is_empty() {
            return Ok(HashMap::new());
        }
        // The first test reads only the start of the text. An event of a
        // model turn holds the whole window, and no such row gets parsed.
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT json_extract(event_json, '$.data.activity_id'), \
                        json_extract(event_json, '$.data.output.content') \
                 FROM harvest_events \
                 WHERE exec_id = ?1 \
                   AND CASE WHEN substr(event_json, 1, 40) LIKE '%\"ActivityCompleted\"%' \
                       THEN json_extract(event_json, '$.data.activity_id') \
                            IN (SELECT value FROM json_each(?2)) \
                        AND json_extract(event_json, '$.data.output.is_error') = 0 \
                       ELSE 0 END",
            )
            .map_err(|e| read_error(&e))?;
        let wanted = Value::from(activities.to_vec()).to_string();
        let rows = statement
            .query_map(params![self.exec, wanted], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(|e| read_error(&e))?;
        rows.collect::<Result<_, _>>().map_err(|e| read_error(&e))
    }
}

/// A read error as a store error.
fn read_error(error: &rusqlite::Error) -> AgentError {
    AgentError::new(
        ErrorKind::Tool,
        format!("the past calls cannot be read: {error}"),
    )
}

/// The tool calls of one agent, newest first. `+e.workflow_id` keeps the
/// walk on the order of the tasks, so it can stop at any row.
const WALK: &str = "\
    SELECT t.exec_id, json_extract(t.input_json, '$.run_id'), t.activity_id, t.scheduled_at, \
           json_extract(t.input_json, '$.call.name'), \
           json_extract(t.input_json, '$.call.arguments') \
    FROM harvest_tasks AS t \
    CROSS JOIN harvest_executions AS e ON e.exec_id = t.exec_id \
    WHERE t.name IN ('agent_tool_call', 'agent_tool_effect') AND t.state = 'DONE' \
      AND +e.workflow_name = ?1 AND +e.workflow_id = ?2 \
    ORDER BY t.seq DESC \
    /* scan: the walk stops at the time limit of its caller */";

/// Hands each task of the agent `id` that called a tool to `each`, newest
/// first.
///
/// It stops at `until`, also in the middle of a statement, and leaves out the
/// task that it did not read to its start. Returns whether it read every task that the file keeps. A file
/// with no run has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read, and the error of
/// `each`.
pub fn walk(
    db: &(impl RuntimeFile + ?Sized),
    workflow: &str,
    id: &str,
    until: Instant,
    mut each: impl FnMut(&Task<'_>) -> Result<(), AgentError>,
) -> Result<bool, AgentError> {
    if !db.path().exists() {
        return Ok(true);
    }
    db.read(read_error, |conn| {
        let (read, stopped) =
            until_then(conn, until, || tasks(conn, workflow, id, until, &mut each));
        // A statement that the limit stopped fails, and that is no fault.
        match read {
            Err(_) if stopped => Ok(false),
            read => read,
        }
    })
}

/// Runs `read`, and interrupts the statements of `conn` at `until`. Returns
/// whether it did.
///
/// One step of a statement can pass many rows, and one result can sit in a
/// long run. So a check between two rows holds no limit.
fn until_then<T>(conn: &Connection, until: Instant, read: impl FnOnce() -> T) -> (T, bool) {
    let handle = conn.get_interrupt_handle();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let clock = scope.spawn(move || {
            // An interrupt between two statements stops neither, so it goes
            // again until the read ends.
            let mut left = until.saturating_duration_since(Instant::now());
            let mut stopped = false;
            while wait.recv_timeout(left) == Err(RecvTimeoutError::Timeout) {
                handle.interrupt();
                stopped = true;
                left = Duration::from_millis(5);
            }
            stopped
        });
        let answer = read();
        // The clock ends before the connection goes back, so it never stops
        // the next read.
        drop(done);
        (answer, clock.join().unwrap_or(true))
    })
}

/// Hands each task of [`walk`] to `each`. Returns whether it read them all.
fn tasks(
    conn: &Connection,
    workflow: &str,
    id: &str,
    until: Instant,
    each: &mut impl FnMut(&Task<'_>) -> Result<(), AgentError>,
) -> Result<bool, AgentError> {
    let mut statement = conn.prepare_cached(WALK).map_err(|e| read_error(&e))?;
    let mut rows = statement
        .query(params![workflow, id])
        .map_err(|e| read_error(&e))?;
    let mut now: Option<(String, Task<'_>)> = None;
    while let Some(row) = rows.next().map_err(|e| read_error(&e))? {
        if Instant::now() >= until {
            return Ok(false);
        }
        let (exec, run, call) = read(row).map_err(|e| read_error(&e))?;
        if let Some((of, task)) = &mut now
            && *of == run
            && task.exec == exec
        {
            task.calls.push(call);
            continue;
        }
        if let Some((_, task)) = now.take() {
            each(&in_order(task))?;
        }
        let calls = vec![call];
        now = Some((run, Task { conn, exec, calls }));
    }
    if let Some((_, task)) = now {
        each(&in_order(task))?;
    }
    Ok(true)
}

/// The task with its calls from the first to the last.
fn in_order(mut task: Task<'_>) -> Task<'_> {
    task.calls.reverse();
    task
}

/// The run, the task and the call of `row`.
fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, PastCall)> {
    let arguments: Option<String> = row.get(5)?;
    Ok((
        row.get(0)?,
        row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        PastCall {
            activity: row.get(2)?,
            at_ms: row.get(3)?,
            tool: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            arguments: arguments
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
        },
    ))
}

#[cfg(test)]
mod tests;
