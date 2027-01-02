//! Durable SQLite stores for the memory and the episode log of littleguy.
//!
//! autumn-harvest-agent 0.12 ships durable SQLite stores
//! (autumn-harvest#2604). They open the file with the checkpoint on, and the
//! replicator of `[durability]` must be the one checkpointer. No call
//! changes the limit of a block in a stored scope. So [`SqliteStores`]
//! keeps the memory and the episode log in one SQLite file until the
//! engine has these two parts
//! (roadmap entry `the-engine-keeps-the-memory`).
//! The daemon puts it beside `lg.db`, so the runtime stays the one writer of
//! `lg.db` (ADR 0001).
//!
//! The rules of each change live in the engine: `memory::apply_to` for a
//! memory edit, and `EpisodeLog` for the episode log. This crate only keeps
//! their results, one transaction per call. So the rules are the same as in
//! every other store.
//!
//! Each edit carries a key, and a key applies once. A memory edit keeps its
//! failure with its key, as the trait asks. A retried tool call then gets the
//! same answer, even when another run changed the scope in between.
//!
//! The file also keeps the key of each report that a delivery sent. The
//! engine delivers a report at least once, so a delivery that checks the
//! key sends it once.
//!
//! The file also keeps the reply of each camel reply route by message id
//! (`camel_replies`), and the run of each op (`camel_runs`), with the
//! `camel` feature.
//!
//! The file also keeps the engine notice of each tool call that waits for
//! an approval ([`approvals`]), the answers of approvals that did not go out yet
//! ([`kept_answers`]), and the goals and ideas of the assistant (`plans`,
//! with the `plans` feature).
//!
//! `RunLog`, with the `self-debug` feature, is the one reader of `lg.db` itself. It opens the file read
//! only, so the runtime stays its one writer.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::episode::{
    Appended, Cleared, Episode, EpisodeLog, EpisodeStore, PassMark,
};
use autumn_harvest_agent::memory::{
    EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore, MemoryUndo, MemoryUndone, Tracked,
};
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::SubthreadId;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};

use kept_connection::KeptConnection;
use memory_undo::Rule;

#[cfg(feature = "aletheia")]
pub mod aletheia;
pub mod approvals;
#[cfg(feature = "backup-facts")]
pub mod backup_facts;
#[cfg(feature = "batch")]
pub mod batches;
#[cfg(feature = "camel")]
pub mod camel_replies;
#[cfg(feature = "change-reviews")]
pub mod change_reviews;
pub mod conflict;
#[cfg(feature = "history")]
pub mod conversations;
#[cfg(feature = "council")]
pub mod council;
#[cfg(feature = "aletheia")]
mod digest;
#[cfg(feature = "self-debug")]
pub mod fetch_log;
pub mod gate_log;
pub mod held;
pub mod held_lock;
pub mod kept_answers;
mod kept_connection;
pub mod kept_jobs;
pub mod memory_health;
#[cfg(feature = "memory-cleanup")]
pub mod memory_left;
mod memory_undo;
#[cfg(feature = "skills")]
pub mod metaskill_edits;
#[cfg(feature = "mutants")]
pub mod mutant_runs;
#[cfg(feature = "notes")]
pub mod notes;
pub mod off_ledger;
#[cfg(feature = "skills")]
pub mod outside_merges;
#[cfg(feature = "patches")]
pub mod patches;
#[cfg(feature = "plans")]
pub mod plans;
#[cfg(feature = "prompts")]
pub mod prompt_evals;
#[cfg(feature = "reflexes")]
pub mod reflex_log;
#[cfg(feature = "self-debug")]
pub mod runlog;
pub mod runtime_reads;
pub mod runtime_start;
pub mod runtime_state;
#[cfg(feature = "oauth")]
pub mod san_mateo;
#[cfg(feature = "scripts")]
mod script_listing;
#[cfg(feature = "scripts")]
pub mod scripts;
pub mod seen;
#[cfg(feature = "session-cases")]
pub mod session_cases;
#[cfg(feature = "skills")]
pub mod skill_drafts;
#[cfg(feature = "skills")]
pub mod skill_evals;
#[cfg(feature = "skills")]
mod skill_listing;
#[cfg(feature = "skills")]
pub mod skill_vets;
pub mod sql_profile;
#[cfg(feature = "subthreads")]
pub mod subthread_asks;
#[cfg(feature = "subthreads")]
pub mod subthreads;
#[cfg(feature = "skills")]
pub mod task_skills;
pub mod tick_calls;
#[cfg(feature = "self-debug")]
pub mod tick_log;
#[cfg(feature = "verdicts")]
pub mod verdicts;
pub mod waiting;
#[cfg(feature = "followups")]
pub mod wakes;
pub mod wal_steps;
mod whole_entry;

pub use approvals::{ApprovalRecord, Notice, Verdict};
#[cfg(feature = "self-debug")]
pub use runlog::RunLog;

/// The schema version that [`SqliteStores::open`] writes.
///
/// An older build refuses the file after that. So an upgrade only adds to the
/// file (ADR `an-older-build-opens-no-newer-file`).
pub const SCHEMA_VERSION: i64 = 62;

/// The most edit keys that one memory scope keeps. A retry comes soon after
/// its first attempt, so the oldest key is safe to forget. The engine keeps
/// the same bound for the episode log.
pub const MAX_EDIT_KEYS: i64 = 4_096;

#[cfg(feature = "aletheia")]
pub use digest::EMPTY_MEMORY_DIGEST;

/// The tables of the stores, and the indexes that the SQL profile asked
/// for (ADR sql-profiling). An index serves a lookup by status, by owner
/// row or by time. Each `IF NOT EXISTS` runs at each open, so an older
/// file gets the indexes with no new version.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS memory_scopes (
    scope  TEXT PRIMARY KEY,
    blocks TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS memory_edits (
    seq   INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL,
    key   TEXT NOT NULL,
    error TEXT,
    outcome TEXT,
    UNIQUE (scope, key)
);
CREATE TABLE IF NOT EXISTS episode_logs (
    scope TEXT PRIMARY KEY,
    log   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sent_reports (
    key TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS episode_clears (
    scope   TEXT PRIMARY KEY,
    key     TEXT NOT NULL,
    cleared TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS approvals (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    notice    TEXT,
    execution TEXT,
    tool      TEXT NOT NULL,
    arguments TEXT NOT NULL,
    truncated INTEGER NOT NULL DEFAULT 0,
    reason    TEXT NOT NULL,
    signal    TEXT UNIQUE,
    requester TEXT,
    verdict   TEXT,
    closed    INTEGER NOT NULL DEFAULT 0,
    goal      TEXT,
    subthread INTEGER
);
CREATE TABLE IF NOT EXISTS subthreads (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    key        TEXT NOT NULL UNIQUE,
    title      TEXT,
    opener     TEXT NOT NULL,
    phase      TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    active_ms  INTEGER NOT NULL,
    outside    INTEGER NOT NULL DEFAULT 0,
    colleague  INTEGER NOT NULL DEFAULT 0,
    attended   INTEGER NOT NULL DEFAULT 1,
    owes       INTEGER NOT NULL DEFAULT 0,
    stopping   INTEGER NOT NULL DEFAULT 0,
    base       TEXT,
    project    TEXT,
    model      TEXT,
    failures_before INTEGER,
    segments_before INTEGER,
    last_turn_failed INTEGER NOT NULL DEFAULT 0,
    turn_key   TEXT,
    early_stop TEXT,
    goes_on    INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS subthread_asks (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    key      TEXT NOT NULL UNIQUE,
    thread   INTEGER NOT NULL,
    text     TEXT NOT NULL,
    attended INTEGER NOT NULL,
    at_ms    INTEGER NOT NULL,
    state    TEXT NOT NULL DEFAULT 'waits',
    error    TEXT
);
CREATE TABLE IF NOT EXISTS kept_answers (
    approval INTEGER PRIMARY KEY,
    service  TEXT NOT NULL,
    channel  TEXT NOT NULL,
    text     TEXT NOT NULL,
    tries    INTEGER NOT NULL DEFAULT 0,
    next_ms  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mirror_changes (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL,
    kind  TEXT NOT NULL,
    name  TEXT NOT NULL,
    text  TEXT,
    at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS mirror_changes_kind ON mirror_changes(scope, kind, id);
CREATE TABLE IF NOT EXISTS ideas (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'open',
    created_ms INTEGER NOT NULL,
    key        TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS idea_notes (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    idea  INTEGER NOT NULL,
    text  TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    key   TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS goals (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    title            TEXT NOT NULL,
    why              TEXT NOT NULL,
    status           TEXT NOT NULL DEFAULT 'proposed',
    check_every_secs INTEGER,
    next_check_ms    INTEGER,
    idea             INTEGER,
    created_ms       INTEGER NOT NULL,
    key              TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS goal_notes (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    goal  INTEGER NOT NULL,
    text  TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    key   TEXT UNIQUE,
    before_ms INTEGER
);
CREATE TABLE IF NOT EXISTS skill_drafts (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    description TEXT NOT NULL,
    body        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'draft',
    created_ms  INTEGER NOT NULL,
    key         TEXT UNIQUE,
    null_hypothesis TEXT NOT NULL DEFAULT '',
    evals       TEXT NOT NULL DEFAULT '[]',
    record      TEXT NOT NULL DEFAULT '',
    trace       TEXT NOT NULL DEFAULT '[]',
    variant_of  TEXT NOT NULL DEFAULT '',
    proposed_name TEXT NOT NULL DEFAULT '',
    merge_of    TEXT NOT NULL DEFAULT '',
    scope       TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS skill_eval_runs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    subject      TEXT NOT NULL,
    draft        INTEGER,
    name         TEXT NOT NULL,
    reason       TEXT NOT NULL,
    evals        TEXT NOT NULL,
    state        TEXT NOT NULL DEFAULT 'queued',
    trials       INTEGER NOT NULL DEFAULT 0,
    margin       INTEGER NOT NULL DEFAULT 0,
    with_mean    INTEGER,
    without_mean INTEGER,
    note         TEXT,
    created_ms   INTEGER NOT NULL,
    finished_ms  INTEGER,
    basis        TEXT,
    model        TEXT,
    text_digest  TEXT,
    trial_meta   TEXT,
    session_evals TEXT,
    evidence     TEXT
);
CREATE TABLE IF NOT EXISTS skill_trials (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run        INTEGER NOT NULL,
    case_no    INTEGER NOT NULL,
    arm        TEXT NOT NULL,
    score      INTEGER NOT NULL,
    status     INTEGER NOT NULL,
    rounds     INTEGER,
    tokens     INTEGER,
    ms         INTEGER NOT NULL,
    started_ms INTEGER NOT NULL,
    skill_load TEXT
);
CREATE TABLE IF NOT EXISTS skill_trial_usage (
    trial           INTEGER NOT NULL,
    model           TEXT NOT NULL,
    calls           INTEGER NOT NULL,
    input_tokens    INTEGER NOT NULL,
    output_tokens   INTEGER NOT NULL,
    cost_usd_micros INTEGER NOT NULL,
    unpriced        INTEGER NOT NULL,
    at_ms           INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_evals (
    name            TEXT PRIMARY KEY,
    null_hypothesis TEXT NOT NULL,
    evals           TEXT NOT NULL,
    kept_ms         INTEGER NOT NULL,
    validated_model TEXT NOT NULL DEFAULT '',
    validated_evals TEXT NOT NULL DEFAULT '',
    validated_ms    INTEGER,
    validated_text  TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS session_cases (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    skill      TEXT NOT NULL,
    draft      INTEGER NOT NULL,
    message    TEXT NOT NULL,
    next       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    task       TEXT NOT NULL,
    checks     TEXT NOT NULL,
    quote      TEXT,
    side       TEXT NOT NULL,
    dropped    INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    UNIQUE (skill, draft, message)
);
CREATE TABLE IF NOT EXISTS session_looks (
    skill TEXT NOT NULL,
    draft INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (skill, draft)
);
CREATE TABLE IF NOT EXISTS skill_records (
    name        TEXT PRIMARY KEY,
    record      TEXT NOT NULL,
    trace       TEXT NOT NULL,
    kept_ms     INTEGER NOT NULL,
    description TEXT,
    body        TEXT
);
CREATE TABLE IF NOT EXISTS skill_vets (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    subject         TEXT NOT NULL,
    name            TEXT NOT NULL,
    draft           INTEGER,
    digest          TEXT NOT NULL,
    verdict         TEXT NOT NULL,
    ops             TEXT NOT NULL,
    note            TEXT,
    prompt          TEXT NOT NULL,
    model           TEXT NOT NULL,
    input_tokens    INTEGER,
    output_tokens   INTEGER,
    cost_usd_micros INTEGER,
    at_ms           INTEGER NOT NULL,
    owner           TEXT
);
CREATE TABLE IF NOT EXISTS task_skills (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    source          TEXT NOT NULL,
    task_digest     TEXT NOT NULL,
    metaskill       TEXT NOT NULL,
    text            TEXT NOT NULL,
    outcome         TEXT,
    model           TEXT NOT NULL,
    input_tokens    INTEGER,
    output_tokens   INTEGER,
    cost_usd_micros INTEGER,
    at_ms           INTEGER NOT NULL,
    key             TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS metaskill_edits (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    key             TEXT NOT NULL,
    section         TEXT NOT NULL,
    body            TEXT NOT NULL,
    text            TEXT NOT NULL,
    base            TEXT NOT NULL,
    null_hypothesis TEXT NOT NULL,
    evals           TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'draft',
    created_ms      INTEGER NOT NULL,
    decided_ms      INTEGER
);
CREATE TABLE IF NOT EXISTS vet_queue (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    subject   TEXT NOT NULL,
    name      TEXT NOT NULL,
    use_text  TEXT NOT NULL,
    text      TEXT NOT NULL,
    queued_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_merge_declines (
    digest      TEXT PRIMARY KEY,
    members     TEXT NOT NULL,
    declined_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS outside_merges (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    key        TEXT NOT NULL UNIQUE,
    sources    TEXT NOT NULL,
    digest     TEXT NOT NULL,
    state      TEXT NOT NULL DEFAULT 'open',
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_evals_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS prompt_cases (
    id         TEXT PRIMARY KEY,
    task       TEXT NOT NULL,
    checks     TEXT NOT NULL,
    side       TEXT NOT NULL,
    source     TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS prompt_runs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT NOT NULL,
    reason      TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'queued',
    trials      INTEGER NOT NULL,
    margin      INTEGER NOT NULL,
    k           INTEGER NOT NULL,
    note        TEXT,
    report      TEXT NOT NULL DEFAULT '{}',
    version     INTEGER,
    created_ms  INTEGER NOT NULL,
    finished_ms INTEGER,
    key         TEXT,
    skill       TEXT
);
CREATE TABLE IF NOT EXISTS prompt_trials (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run        INTEGER NOT NULL,
    case_id    TEXT NOT NULL,
    arm        TEXT NOT NULL,
    side       TEXT NOT NULL,
    round      INTEGER NOT NULL,
    score      INTEGER NOT NULL,
    status     INTEGER NOT NULL,
    rounds     INTEGER,
    tokens     INTEGER,
    ms         INTEGER NOT NULL,
    started_ms INTEGER NOT NULL,
    answer     TEXT,
    trajectory TEXT,
    skill_load TEXT
);
CREATE TABLE IF NOT EXISTS prompt_trial_usage (
    trial           INTEGER NOT NULL,
    model           TEXT NOT NULL,
    calls           INTEGER NOT NULL,
    input_tokens    INTEGER NOT NULL,
    output_tokens   INTEGER NOT NULL,
    cost_usd_micros INTEGER NOT NULL,
    unpriced        INTEGER NOT NULL,
    at_ms           INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS prompt_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tick_log (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    kind    TEXT NOT NULL,
    due_ms  INTEGER NOT NULL,
    seen_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS tick_log_kind ON tick_log (kind);
CREATE TABLE IF NOT EXISTS fetch_log (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    host  TEXT NOT NULL,
    thin  TEXT
);
CREATE INDEX IF NOT EXISTS fetch_log_at ON fetch_log (at_ms);
CREATE TABLE IF NOT EXISTS gate_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms       INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    kind        TEXT NOT NULL,
    name        TEXT NOT NULL,
    p           INTEGER,
    routed      INTEGER NOT NULL,
    loaded      INTEGER NOT NULL,
    message     TEXT
);
CREATE INDEX IF NOT EXISTS gate_log_at ON gate_log (at_ms);
CREATE TABLE IF NOT EXISTS tick_calls (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    tool  TEXT NOT NULL,
    at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS tick_calls_tool_at ON tick_calls (tool, at_ms);
CREATE TABLE IF NOT EXISTS council_marks (
    kind    TEXT NOT NULL,
    item    INTEGER NOT NULL,
    tainted INTEGER NOT NULL,
    decided INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, item)
);
CREATE TABLE IF NOT EXISTS council_log (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    kind     TEXT NOT NULL,
    item     INTEGER NOT NULL,
    accepted INTEGER NOT NULL,
    votes    TEXT NOT NULL,
    at_ms    INTEGER NOT NULL,
    outcome  TEXT
);
CREATE TABLE IF NOT EXISTS notes (
    name       TEXT PRIMARY KEY,
    text       TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS note_marks (
    name    TEXT PRIMARY KEY,
    version INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS note_priors (
    key      TEXT PRIMARY KEY,
    name     TEXT NOT NULL,
    text     TEXT,
    until_ms INTEGER NOT NULL,
    undone   INTEGER,
    before   INTEGER
);
CREATE TABLE IF NOT EXISTS patches (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    base       TEXT NOT NULL,
    edits      TEXT NOT NULL,
    diff       TEXT NOT NULL,
    digest     TEXT NOT NULL,
    revises    INTEGER,
    for_goal   INTEGER,
    for_idea   INTEGER,
    status     TEXT NOT NULL DEFAULT 'waiting',
    reason     TEXT,
    branch     TEXT,
    commit_sha TEXT,
    pr         INTEGER,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    key        TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS mutant_runs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    project    TEXT NOT NULL,
    branch     TEXT NOT NULL,
    head       TEXT NOT NULL,
    fork       TEXT NOT NULL,
    state      TEXT NOT NULL,
    verdict    TEXT,
    reason     TEXT NOT NULL DEFAULT '',
    counted    INTEGER NOT NULL DEFAULT 0,
    lost       INTEGER NOT NULL DEFAULT 0,
    gained     INTEGER NOT NULL DEFAULT 0,
    missed     INTEGER NOT NULL DEFAULT 0,
    survivors  TEXT NOT NULL DEFAULT '[]',
    files      TEXT NOT NULL DEFAULT '[]',
    tests      TEXT NOT NULL DEFAULT '[]',
    note       TEXT NOT NULL DEFAULT '',
    queued_ms  INTEGER NOT NULL,
    started_ms INTEGER,
    ended_ms   INTEGER,
    pr_url     TEXT,
    opened_by  TEXT,
    tries      INTEGER NOT NULL DEFAULT 0
);
-- Version 50 (ADR `background-jobs`): the running jobs on project Sprites.
CREATE TABLE IF NOT EXISTS kept_jobs (
    id         TEXT PRIMARY KEY,
    call       TEXT NOT NULL,
    run        TEXT NOT NULL,
    project    TEXT NOT NULL,
    runtime    TEXT NOT NULL,
    seat       INTEGER NOT NULL,
    started_ms INTEGER NOT NULL
);
-- Version 59 (ADR `background-jobs`): the results that wakes can read.
CREATE TABLE IF NOT EXISTS job_results (
    id INTEGER PRIMARY KEY,
    job TEXT NOT NULL UNIQUE,
    wake_key TEXT NOT NULL,
    result TEXT NOT NULL
);
-- Version 55 (ADR `fresh-eyes-before-a-pr`): the reviews of the pushed
-- branches, with what `eg risk` measured.
CREATE TABLE IF NOT EXISTS change_reviews (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL,
    branch  TEXT NOT NULL,
    head    TEXT NOT NULL,
    fork    TEXT NOT NULL,
    round   INTEGER NOT NULL,
    risk    TEXT NOT NULL,
    angles  TEXT NOT NULL,
    at_ms   INTEGER NOT NULL,
    pr_url  TEXT
);
-- Version 57 (ADR `a-reflex-answers-a-move`): the ops that a reflex met,
-- and the switches of the owner. `texts` counts what it said in the op, or
-- would have said when it was held back. `later` counts the times that the
-- thing came which the text should make needless.
CREATE TABLE IF NOT EXISTS reflex_log (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms   INTEGER NOT NULL,
    reflex  TEXT NOT NULL,
    version INTEGER NOT NULL,
    run     TEXT NOT NULL,
    held    INTEGER NOT NULL,
    chars   INTEGER NOT NULL,
    texts   INTEGER NOT NULL,
    later   INTEGER NOT NULL DEFAULT 0,
    UNIQUE (run, reflex, version)
);
CREATE TABLE IF NOT EXISTS reflex_switches (
    reflex   TEXT PRIMARY KEY,
    position TEXT NOT NULL
);
-- Version 35 (ADR `no-change-is-a-pass`): the no-change verdicts.
CREATE TABLE IF NOT EXISTS verdicts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    project      TEXT NOT NULL,
    subject_kind TEXT NOT NULL,
    subject_id   TEXT NOT NULL,
    reason       TEXT NOT NULL,
    evidence     TEXT NOT NULL,
    head         TEXT NOT NULL,
    summary      TEXT NOT NULL,
    run_id       TEXT NOT NULL,
    at_ms        INTEGER NOT NULL,
    superseded   INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS mutant_gate_fired (
    project    TEXT PRIMARY KEY,
    fired      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS mutant_run_starts (
    started_ms INTEGER NOT NULL
);
-- Version 50 (ADR `mutants-run-in-shards`): where a mutant run is.
CREATE TABLE IF NOT EXISTS mutant_progress (
    run_id     INTEGER PRIMARY KEY,
    progress   TEXT NOT NULL
);
-- Version 60 (ADR `mutants-run-in-shards`): the build that fits in the
-- memory of the machine that builds the project.
CREATE TABLE IF NOT EXISTS mutant_builds (
    project    TEXT PRIMARY KEY,
    frugal     INTEGER NOT NULL,
    small      INTEGER NOT NULL,
    learned_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS script_drafts (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    runtime     TEXT NOT NULL,
    description TEXT NOT NULL,
    code        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'draft',
    created_ms  INTEGER NOT NULL,
    key         TEXT UNIQUE,
    usage       TEXT NOT NULL DEFAULT '',
    purpose     TEXT NOT NULL DEFAULT '',
    vet_verdict TEXT
);
CREATE TABLE IF NOT EXISTS scripts (
    name        TEXT PRIMARY KEY,
    runtime     TEXT NOT NULL,
    description TEXT NOT NULL,
    file        TEXT NOT NULL,
    sha256      TEXT NOT NULL,
    accepted_ms INTEGER NOT NULL,
    draft       INTEGER NOT NULL,
    usage       TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS script_runs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    args        TEXT NOT NULL,
    stdin       TEXT,
    run_id      TEXT NOT NULL,
    outcome     TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    at_ms       INTEGER NOT NULL,
    key         TEXT UNIQUE,
    runs        INTEGER NOT NULL DEFAULT 0
);
-- The exit codes of each script (issue 341). `script_runs` keeps few rows,
-- so a code would age out of it. `at_ms` is the start of the newest run
-- that returned the code.
CREATE TABLE IF NOT EXISTS script_exits (
    name  TEXT NOT NULL,
    code  INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (name, code)
);
CREATE TABLE IF NOT EXISTS wakes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms      INTEGER NOT NULL,
    about      TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'pending',
    created_ms INTEGER NOT NULL,
    key        TEXT UNIQUE,
    cancelled_by TEXT
);
CREATE TABLE IF NOT EXISTS wake_chain (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    last_wake INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS calendar_ids (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    calendar TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS seen_marks (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    turns INTEGER NOT NULL,
    tail  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kept_news (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    turns INTEGER NOT NULL,
    tail  TEXT NOT NULL,
    text  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS camel_replies (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL UNIQUE,
    ok         INTEGER NOT NULL,
    text       TEXT NOT NULL,
    at_ms      INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS memory_samples (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms    INTEGER NOT NULL,
    nodes    INTEGER NOT NULL,
    edges    INTEGER NOT NULL,
    vectors  INTEGER NOT NULL,
    versions INTEGER NOT NULL,
    bytes    INTEGER NOT NULL,
    entities  INTEGER NOT NULL DEFAULT 0,
    relations INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS model_batches (
    key      TEXT PRIMARY KEY,
    batch_id TEXT NOT NULL,
    at_ms    INTEGER NOT NULL,
    outcome  TEXT NOT NULL DEFAULT 'waiting'
);
CREATE INDEX IF NOT EXISTS model_batches_at ON model_batches (at_ms);
CREATE TABLE IF NOT EXISTS camel_runs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id     TEXT NOT NULL UNIQUE,
    message_id TEXT NOT NULL,
    held       INTEGER NOT NULL,
    at_ms      INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS memory_left (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    scope       TEXT NOT NULL,
    block       TEXT NOT NULL,
    entry       TEXT NOT NULL,
    labels      TEXT NOT NULL,
    replaced_by TEXT,
    edit_key    TEXT NOT NULL,
    at_ms       INTEGER NOT NULL,
    UNIQUE (scope, edit_key)
);
CREATE TABLE IF NOT EXISTS episode_marks (
    episode TEXT PRIMARY KEY NOT NULL,
    outside INTEGER NOT NULL,
    at_ms   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS held_entries (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    scope      TEXT NOT NULL,
    block      TEXT NOT NULL,
    op         TEXT NOT NULL,
    old        TEXT,
    text       TEXT NOT NULL,
    labels     TEXT NOT NULL,
    source     TEXT NOT NULL,
    edit_key   TEXT NOT NULL,
    at_ms      INTEGER NOT NULL,
    state      TEXT NOT NULL,
    decided_ms INTEGER,
    attempt    INTEGER,
    UNIQUE (scope, edit_key)
);
CREATE TABLE IF NOT EXISTS fact_checks (
    id     INTEGER PRIMARY KEY AUTOINCREMENT,
    scope  TEXT NOT NULL,
    block  TEXT NOT NULL,
    fact   TEXT NOT NULL,
    at_ms  INTEGER NOT NULL,
    errors INTEGER NOT NULL DEFAULT 0,
    UNIQUE (scope, block, fact)
);
CREATE TABLE IF NOT EXISTS fact_ends (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    scope       TEXT NOT NULL,
    block       TEXT NOT NULL,
    entry       TEXT NOT NULL,
    ended_by    TEXT NOT NULL,
    at_ms       INTEGER NOT NULL,
    restored_ms INTEGER,
    attempt     INTEGER,
    displaced   TEXT
);
CREATE INDEX IF NOT EXISTS approvals_open ON approvals (closed, id);
CREATE UNIQUE INDEX IF NOT EXISTS approvals_notice ON approvals (notice);
CREATE INDEX IF NOT EXISTS subthreads_active ON subthreads (active_ms, id);
CREATE INDEX IF NOT EXISTS subthread_asks_thread ON subthread_asks (thread, state, id);
CREATE INDEX IF NOT EXISTS subthread_asks_state ON subthread_asks (state, thread);
CREATE INDEX IF NOT EXISTS ideas_status ON ideas (status, id);
CREATE INDEX IF NOT EXISTS idea_notes_idea ON idea_notes (idea, id);
CREATE INDEX IF NOT EXISTS goals_status ON goals (status, next_check_ms);
CREATE INDEX IF NOT EXISTS goal_notes_goal ON goal_notes (goal, id);
CREATE INDEX IF NOT EXISTS note_priors_until ON note_priors (until_ms);
CREATE INDEX IF NOT EXISTS skill_drafts_status ON skill_drafts (status, name);
CREATE INDEX IF NOT EXISTS skill_eval_runs_state ON skill_eval_runs (state, id);
CREATE INDEX IF NOT EXISTS skill_eval_runs_draft ON skill_eval_runs (draft, id);
CREATE INDEX IF NOT EXISTS skill_eval_runs_name ON skill_eval_runs (name, id);
CREATE INDEX IF NOT EXISTS skill_trials_run ON skill_trials (run, case_no, arm);
CREATE INDEX IF NOT EXISTS skill_trials_started ON skill_trials (started_ms);
CREATE INDEX IF NOT EXISTS skill_trial_usage_at ON skill_trial_usage (at_ms);
CREATE INDEX IF NOT EXISTS skill_vets_draft ON skill_vets (subject, draft, id);
CREATE INDEX IF NOT EXISTS skill_vets_at ON skill_vets (at_ms);
CREATE INDEX IF NOT EXISTS skill_vets_name ON skill_vets (subject, name, id);
CREATE INDEX IF NOT EXISTS vet_queue_name ON vet_queue (subject, name);
CREATE INDEX IF NOT EXISTS task_skills_at ON task_skills (at_ms);
CREATE INDEX IF NOT EXISTS task_skills_key ON task_skills (key);
CREATE INDEX IF NOT EXISTS metaskill_edits_key ON metaskill_edits (key);
CREATE INDEX IF NOT EXISTS prompt_runs_state ON prompt_runs (state, id);
CREATE UNIQUE INDEX IF NOT EXISTS prompt_runs_key ON prompt_runs (key);
CREATE INDEX IF NOT EXISTS prompt_trials_run ON prompt_trials (run, id);
CREATE INDEX IF NOT EXISTS prompt_trials_started ON prompt_trials (started_ms);
CREATE INDEX IF NOT EXISTS prompt_trial_usage_at ON prompt_trial_usage (at_ms);
CREATE INDEX IF NOT EXISTS prompt_trial_usage_trial ON prompt_trial_usage (trial);
CREATE INDEX IF NOT EXISTS script_drafts_status ON script_drafts (status, name);
-- Version 38 reads the exit codes from `script_exits`, so this index
-- serves no read.
DROP INDEX IF EXISTS script_runs_name;
CREATE INDEX IF NOT EXISTS patches_status ON patches (status, id);
CREATE INDEX IF NOT EXISTS patches_pr ON patches (pr, status);
CREATE INDEX IF NOT EXISTS patches_updated ON patches (updated_ms, id);
CREATE INDEX IF NOT EXISTS tick_calls_at ON tick_calls (at_ms);
CREATE INDEX IF NOT EXISTS mutant_runs_state ON mutant_runs (state, id);
CREATE INDEX IF NOT EXISTS mutant_runs_branch ON mutant_runs (project, branch, id);
CREATE INDEX IF NOT EXISTS mutant_run_starts_at ON mutant_run_starts (started_ms);
CREATE INDEX IF NOT EXISTS change_reviews_branch ON change_reviews (project, branch, id);
CREATE INDEX IF NOT EXISTS reflex_log_reflex ON reflex_log (reflex, version, at_ms);
CREATE INDEX IF NOT EXISTS verdicts_run ON verdicts (run_id, project);
CREATE INDEX IF NOT EXISTS verdicts_project ON verdicts (project, id);
CREATE INDEX IF NOT EXISTS wakes_status ON wakes (status, at_ms);
-- Version 29 counts a wake chain by id, so this index serves no read.
DROP INDEX IF EXISTS wakes_created;
CREATE INDEX IF NOT EXISTS camel_runs_message ON camel_runs (message_id, id);
CREATE INDEX IF NOT EXISTS camel_runs_held ON camel_runs (held, id);
CREATE INDEX IF NOT EXISTS held_entries_state ON held_entries (state, at_ms);
CREATE INDEX IF NOT EXISTS held_entries_at ON held_entries (at_ms);
CREATE INDEX IF NOT EXISTS episode_marks_at ON episode_marks (at_ms);
CREATE INDEX IF NOT EXISTS fact_ends_at ON fact_ends (at_ms);
";

/// An error that opens no store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite failed.
    #[error("the memory store failed: {0}")]
    Sqlite(rusqlite::Error),
    /// The file holds a newer schema than this build knows.
    #[error("the memory store has schema {found}, and this build knows {SCHEMA_VERSION} only")]
    Schema {
        /// The version in the file.
        found: i64,
    },
}

// The message prints the cause. So the cause is not the `source` of the
// error, and a `{:#}` chain prints it once (issue 130).
impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// The tables of the stores, in the order an import copies them.
///
/// Some rows change after a copy, such as the one row of `seen_marks` or
/// of `wake_chain`, and the rows of `kept_news` and `script_exits`.
/// Then [`holds_rows`] is false, and the daemon keeps the old file.
///
/// `fetch_log` is not copied. It only counts pages, and a fetch after the
/// copy adds a row, so the old file would never go (ADR 0063).
/// `gate_log` is not copied for the same reason (ADR
/// `a-gate-picks-the-context`).
/// `model_batches` is not copied either. A row only matters for the 25
/// minutes that a call waits.
/// `tick_calls` is not copied for the same reason. A cap then starts again
/// at the move, once.
/// `kept_answers` is not copied. Each send changes or deletes a row after
/// the copy, so [`holds_rows`] would be false. A move drops a kept answer.
/// `kept_jobs` and `job_results` stay behind for that reason too. A move
/// loses the alert of a running job and the results of ended jobs.
/// `reflex_log` and `reflex_switches` are not copied. Each search changes a
/// row after the copy. A reflex is then measured again from zero.
/// `note_marks` and `note_priors` are not copied. A prior only serves the
/// undo of a write in the op that runs it (ADR
/// `a-note-takes-back-its-own-write`), and a move runs before any op. The
/// version of each moved note starts again at 0.
const TABLES: &[&str] = &[
    "memory_scopes",
    "memory_edits",
    "mirror_changes",
    "episode_logs",
    "sent_reports",
    "episode_clears",
    "approvals",
    "subthreads",
    "subthread_asks",
    "ideas",
    "idea_notes",
    "goals",
    "goal_notes",
    "wakes",
    "wake_chain",
    "calendar_ids",
    "skill_drafts",
    "skill_eval_runs",
    "skill_trials",
    "skill_evals",
    "session_cases",
    "session_looks",
    "skill_records",
    "skill_merge_declines",
    "outside_merges",
    "skill_vets",
    "vet_queue",
    "task_skills",
    "metaskill_edits",
    "tick_log",
    "council_marks",
    "council_log",
    "notes",
    "patches",
    "script_drafts",
    "scripts",
    "script_runs",
    "script_exits",
    "seen_marks",
    "kept_news",
    "camel_replies",
    "camel_runs",
    "memory_left",
    "episode_marks",
    "held_entries",
    "fact_checks",
    "fact_ends",
    "verdicts",
    "change_reviews",
];

/// Where the stores get a connection.
enum Source {
    /// One connection for the life of the stores. The lock lets one call
    /// use it at a time.
    Held(Mutex<Connection>),
    /// A file that another part keeps open and checkpoints. One connection
    /// stays between two calls, and a call that finds it taken opens its
    /// own. So the calls do not wait for each other: the locks of the file
    /// in WAL mode keep them apart. A read runs beside a write, and a write
    /// waits for the lock of the file ([`BUSY_TIMEOUT`]).
    Shared {
        /// The file.
        path: PathBuf,
        /// The connection between two calls (ADR
        /// `the-stores-keep-a-connection`).
        kept: KeptConnection,
    },
}

/// The memory and the episode log of every agent, in one SQLite file.
///
/// Its `Debug` output shows no entry and no episode, because both can hold
/// personal data.
pub struct SqliteStores {
    #[cfg(feature = "aletheia")]
    mirror_scopes: Arc<std::sync::Mutex<Option<(String, String)>>>,
    source: Arc<Source>,
    /// The side thread that uses these stores, or none for the main chat.
    /// It only scopes the approvals ([`approvals`]).
    seat: Option<SubthreadId>,
    /// The blocks of a new scope. [`SqliteStores::set_limits`] sizes them.
    template: Mutex<Vec<MemoryBlock>>,
    /// The last keyed settle of the kept news that changed nothing
    /// ([`SqliteStores::settle_news_keyed`]).
    news: Mutex<Option<seen::Settled>>,
    /// The kept news rows of the last read, served again while the rows
    /// stay the same ([`SqliteStores::kept_news`]).
    kept: Mutex<Option<seen::Read>>,
}

impl std::fmt::Debug for SqliteStores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStores").finish_non_exhaustive()
    }
}

impl SqliteStores {
    /// Opens the stores in the file at `path`, and creates the tables.
    ///
    /// A new memory scope starts with [`MemoryBlock::defaults`].
    ///
    /// # Errors
    ///
    /// Returns an error when the file does not open, or holds a newer schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::with_connection(Connection::open(path)?)
    }

    /// Opens stores that live in process memory, for tests.
    ///
    /// # Errors
    ///
    /// Returns an error when SQLite cannot open a memory database.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    /// Opens the stores in the file at `path`, which another part keeps
    /// open in WAL mode. The fleet of autumn-web does that for the tenant
    /// database (ADR 0017).
    ///
    /// The fleet replicates the file, so only the fleet replication may
    /// checkpoint the WAL. The stores keep one connection with the
    /// checkpoint off, also at its close. It holds no transaction between
    /// two calls, so it never blocks a checkpoint. Call
    /// [`close_kept`](Self::close_kept) before the fleet closes the file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file does not exist or does not open, or
    /// holds a newer schema.
    pub fn open_shared(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        prepare(&connect_shared(&path)?)?;
        Ok(Self {
            source: Arc::new(Source::Shared {
                path,
                kept: KeptConnection::default(),
            }),
            #[cfg(feature = "aletheia")]
            mirror_scopes: Arc::default(),
            seat: None,
            template: Mutex::new(MemoryBlock::defaults()),
            news: Mutex::new(None),
            kept: Mutex::new(None),
        })
    }

    /// Creates the shared file at `path` in WAL mode with the tables, when
    /// it does not exist. A file that exists keeps its journal mode.
    ///
    /// # Errors
    ///
    /// Returns an error when the file does not open, or holds a newer
    /// schema.
    pub fn create_shared(path: impl AsRef<Path>) -> Result<(), StoreError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "wal_autocheckpoint", 0)?;
        let mode: String = conn.query_row("PRAGMA journal_mode = wal", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::Sqlite(rusqlite::Error::InvalidQuery));
        }
        prepare(&conn)
    }

    /// Closes the connection that the stores keep on a shared file, for
    /// good. The fleet must be the last to close its file. A later call
    /// opens its own connection and closes it. Stores with a file of their
    /// own keep their connection.
    ///
    /// The stores of a side thread share the connection of the main chat,
    /// which goes on after the thread closes. So their close does nothing.
    pub fn close_kept(&self) {
        if self.seat.is_some() {
            return;
        }
        if let Source::Shared { kept, .. } = &*self.source {
            kept.close();
        }
    }

    fn with_connection(mut conn: Connection) -> Result<Self, StoreError> {
        sql_profile::global().attach(&mut conn, sql_profile::DbName::Stores)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // A rollback journal creates and deletes a file at each write. On a
        // Sprite one such file operation once stalled an INSERT for 180 s,
        // and every call behind it waited. The WAL appends to one file. A
        // memory database answers `memory` and stays as it is.
        conn.query_row("PRAGMA journal_mode = wal", [], |_| Ok(()))?;
        // In WAL mode NORMAL syncs at each checkpoint, not at each commit.
        // A crash of the process loses no commit.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        prepare(&conn)?;
        Ok(Self {
            source: Arc::new(Source::Held(Mutex::new(conn))),
            #[cfg(feature = "aletheia")]
            mirror_scopes: Arc::default(),
            seat: None,
            template: Mutex::new(MemoryBlock::defaults()),
            news: Mutex::new(None),
            kept: Mutex::new(None),
        })
    }

    /// Copies each row of the stores in the file at `old` into these
    /// stores, when these hold no row yet. Returns whether it copied.
    ///
    /// The daemon calls it once, when the memory moves from `memory.db`
    /// into a tenant database. The copy runs in one transaction, so a crash
    /// leaves the stores empty, and the next start copies again.
    ///
    /// # Errors
    ///
    /// Returns an error when `old` does not open, holds a newer schema, or
    /// the copy fails.
    pub fn import(&self, old: &Path) -> Result<bool, StoreError> {
        // A store with rows takes nothing, so it does not open `old`.
        if !self.connected(|conn| tables_empty(conn, TABLES))? {
            return Ok(false);
        }
        // The open brings an older file up to the current schema.
        drop(Self::open(old)?);
        self.connected(|conn| import_tables(conn, old, TABLES))
    }

    /// Whether these stores hold each row of the stores in the file at
    /// `old`. It finds an import that a crash stopped before the rename of
    /// `old`.
    ///
    /// # Errors
    ///
    /// Returns an error when `old` does not open, holds a newer schema, or
    /// the compare fails.
    pub fn holds(&self, old: &Path) -> Result<bool, StoreError> {
        // The open brings an older file up to the current schema.
        drop(Self::open(old)?);
        self.connected(|conn| holds_rows(conn, old, TABLES))
    }

    /// The memory rows of the file: the blocks, the edit keys, the episode
    /// logs and the episode clears. The move to AletheiaDB copies them
    /// (ADR 0047).
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or a value does not
    /// decode.
    #[cfg(feature = "aletheia")]
    pub fn memory_rows(&self) -> Result<aletheia::MemoryRows, AgentError> {
        self.read(|conn| {
            let pairs = |sql: &str| -> Result<Vec<(String, String)>, Failure> {
                let mut statement = conn.prepare(sql)?;
                let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            };
            let mut rows = aletheia::MemoryRows::default();
            for (scope, blocks) in pairs("SELECT scope, blocks FROM memory_scopes ORDER BY scope")?
            {
                rows.scopes.push((scope, decode(&blocks)?));
            }
            for (scope, log) in pairs("SELECT scope, log FROM episode_logs ORDER BY scope")? {
                rows.logs.push((scope, decode(&log)?));
            }
            {
                let mut statement = conn.prepare(
                    "SELECT scope, key, error FROM memory_edits ORDER BY seq \
                     /* scan: the move to AletheiaDB copies each row */",
                )?;
                let edits =
                    statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                rows.edits = edits.collect::<rusqlite::Result<_>>()?;
            }
            {
                let mut statement =
                    conn.prepare("SELECT scope, key, cleared FROM episode_clears ORDER BY scope")?;
                let clears = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for clear in clears {
                    let (scope, key, cleared) = clear?;
                    rows.clears.push((scope, key, decode(&cleared)?));
                }
            }
            Ok(rows)
        })
    }

    /// The digest of the rows that [`memory_rows`](Self::memory_rows)
    /// reads. A row of another table does not change it. The move to
    /// AletheiaDB keeps it, so a later start sees an edit made after the
    /// move (issue 130).
    ///
    /// Of each block, the digest reads what the owner wrote: the label, the
    /// entries and their flow labels. It does not read the size or the
    /// description. Each start sets the sizes in this file, also on
    /// AletheiaDB, so a new size is no edit.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read, or a block does not
    /// decode.
    #[cfg(feature = "aletheia")]
    pub fn memory_digest(&self) -> Result<String, AgentError> {
        // Each query has three columns, so each row frames the same way.
        const QUERIES: [(&str, &str); 3] = [
            (
                "memory_edits",
                "SELECT scope, key, error FROM memory_edits ORDER BY scope, key \
                 /* scan: the digest reads each row */",
            ),
            (
                "episode_logs",
                "SELECT scope, log, NULL FROM episode_logs ORDER BY scope \
                 /* scan: the digest reads each row */",
            ),
            (
                "episode_clears",
                "SELECT scope, key, cleared FROM episode_clears ORDER BY scope \
                 /* scan: the digest reads each row */",
            ),
        ];
        self.read(|conn| {
            let mut digest = digest::Digest::default();
            let mut statement = conn.prepare(
                "SELECT scope, blocks FROM memory_scopes ORDER BY scope \
                 /* scan: the digest reads each row */",
            )?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                digest.frame(Some("memory_scopes"));
                digest.frame(Some(&row.get::<_, String>(0)?));
                let blocks: Vec<MemoryBlock> = decode(&row.get::<_, String>(1)?)?;
                digest.frame(Some(&blocks.len().to_string()));
                for block in &blocks {
                    digest.frame(Some(&block.label));
                    digest.frame(Some(&block.entries.len().to_string()));
                    for entry in &block.entries {
                        digest.frame(Some(entry));
                    }
                    digest.frame(Some(&encode(&block.labels)?));
                }
            }
            for (table, sql) in QUERIES {
                let mut statement = conn.prepare(sql)?;
                let mut rows = statement.query([])?;
                while let Some(row) = rows.next()? {
                    digest.frame(Some(table));
                    for column in 0..3 {
                        digest.frame(row.get::<_, Option<String>>(column)?.as_deref());
                    }
                }
            }
            Ok(digest.to_string())
        })
    }

    /// Runs `f` on a connection of the stores. The SQL profile records the
    /// call under the file and line of its caller (ADR sql-profiling).
    ///
    /// The call waits for the connection: for the lock of the held one, or
    /// for an open on the shared file when none is kept. The profile counts that
    /// time as the wait of the call.
    #[track_caller]
    fn connected<T, E: From<rusqlite::Error>>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let site = std::panic::Location::caller();
        let profiler = sql_profile::global();
        let db = sql_profile::DbName::Stores;
        let asked = std::time::Instant::now();
        match &*self.source {
            Source::Held(conn) => {
                let mut conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
                profiler.run(db, site, asked.elapsed(), &mut conn, f)
            }
            Source::Shared { path, kept } => {
                let mut conn = if let Some(conn) = kept.take() {
                    conn
                } else {
                    let mut conn = connect_shared(path)?;
                    profiler.attach(&mut conn, db)?;
                    conn
                };
                let answer = profiler.run(db, site, asked.elapsed(), &mut conn, f);
                // A call that failed may leave a state that the next call
                // must not see, such as an attached file. So its connection
                // closes.
                if answer.is_ok() {
                    kept.give_back(conn);
                }
                answer
            }
        }
    }

    /// Runs `f` in one immediate transaction, and commits when it succeeds.
    #[track_caller]
    fn write<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, Failure>,
    ) -> Result<T, AgentError> {
        self.connected(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .map_err(Failure::into_agent)
    }

    /// Runs `f` on the connection, for a read. Each statement of `f` reads
    /// one snapshot, so a write that commits in the middle of `f` stays out
    /// of it. The lock of a held connection keeps every other call out. A
    /// call on the shared file runs beside other calls, so it reads in one
    /// deferred transaction. In WAL mode that read takes no lock that a
    /// write waits for.
    #[track_caller]
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T, Failure>) -> Result<T, AgentError> {
        let shared = matches!(*self.source, Source::Shared { .. });
        self.connected(|conn| {
            if !shared {
                return f(conn);
            }
            let tx = conn.transaction()?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .map_err(Failure::into_agent)
    }

    /// Sets the size of each block that `limits` names, in characters: for
    /// a new scope, and for every scope that the file holds. A stored block
    /// never shrinks below what its entries use, so no entry is lost. A
    /// block that `limits` does not name keeps its size.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write or a scope does not
    /// decode.
    pub fn set_limits(&self, limits: &[(&str, usize)]) -> Result<(), AgentError> {
        let resize = |blocks: &mut Vec<MemoryBlock>, keep_used: bool| {
            for block in blocks {
                if let Some((_, limit)) = limits.iter().find(|(label, _)| *label == block.label) {
                    block.limit_chars = if keep_used {
                        (*limit).max(block.used_chars())
                    } else {
                        *limit
                    };
                }
            }
        };
        resize(
            &mut self.template.lock().unwrap_or_else(PoisonError::into_inner),
            false,
        );
        self.write(|tx| {
            let scopes: Vec<(String, String)> = {
                let mut statement = tx.prepare("SELECT scope, blocks FROM memory_scopes")?;
                let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (scope, text) in scopes {
                let mut blocks: Vec<MemoryBlock> = decode(&text)?;
                resize(&mut blocks, true);
                tx.execute(
                    "UPDATE memory_scopes SET blocks = ?2 WHERE scope = ?1",
                    params![scope, encode(&blocks)?],
                )?;
            }
            Ok(())
        })
    }

    /// Whether a delivery sent the report with `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn was_sent(&self, key: &str) -> Result<bool, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT 1 FROM sent_reports WHERE key = ?1",
                    params![key],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
    }

    /// Records that a delivery sent the report with `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_sent(&self, key: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO sent_reports (key) VALUES (?1) ON CONFLICT (key) DO NOTHING",
                params![key],
            )?;
            Ok(())
        })
    }

    /// Removes the entry of `block` that is equal to `text`, once for
    /// `key`. A longer entry that contains `text` stays.
    ///
    /// # Errors
    ///
    /// Returns a refusal when no entry is equal to `text`, or an error when
    /// the store cannot write.
    pub fn remove_whole(
        &self,
        scope: &MemoryScope,
        block: &str,
        text: &str,
        key: &EditKey,
    ) -> Result<MemoryBlock, AgentError> {
        let op = MemoryOp::Remove {
            block: block.to_owned(),
            old: text.to_owned(),
        };
        self.apply_now(scope, &op, key, &BTreeSet::new(), Rule::WholeEntry)
            .map(|tracked| tracked.block)
    }

    /// Applies one memory edit by `rule`, once for its key.
    fn apply_now(
        &self,
        scope: &MemoryScope,
        op: &MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
        rule: Rule,
    ) -> Result<Tracked, AgentError> {
        self.write(|tx| {
            let mut blocks = self.blocks(tx, scope)?;
            if let Some(stored) = stored_edit(tx, scope, key)? {
                // An edit fails only by the rules of `apply_op`, so each stored
                // error is a refusal. Engine 0.12 gives a refusal the kind
                // `Refused` (autumn-harvest #3012). A row of an older build holds
                // a refusal too, so it replays as `Refused` as well.
                return Ok(match stored.error {
                    Some(message) => Err(AgentError::refused(message)),
                    None => current(&blocks, op).map(|block| {
                        Tracked::new(block, memory_undo::rerun(op, stored.outcome.as_deref()))
                    }),
                });
            }
            let result = rule.apply(&mut blocks, op, labels, key);
            let outcome = result
                .as_ref()
                .ok()
                .and_then(|(_, change)| memory_undo::outcome_of(change.as_ref()?));
            let error = result.as_ref().err().map(AgentError::message);
            save_edit(tx, scope, key, error, outcome)?;
            if result.is_ok() {
                save_blocks(tx, scope, &blocks)?;
            }
            Ok(result.map(|(block, change)| {
                Tracked::new(block, change.map(|change| memory_undo::undo_of(op, change)))
            }))
        })?
    }

    /// Takes the tracked edit `undo` of the call `writer` back, once for
    /// the undo key `key`.
    fn undo_now(
        &self,
        scope: &MemoryScope,
        undo: &MemoryUndo,
        writer: &EditKey,
        key: &EditKey,
    ) -> Result<MemoryUndone, AgentError> {
        self.write(|tx| {
            let stored = stored_edit(tx, scope, key)?;
            if let Some(stored) = stored {
                return Ok(memory_undo::undone_of(stored.outcome.as_deref())
                    .unwrap_or(MemoryUndone::Conflict));
            }
            let mut blocks = self.blocks(tx, scope)?;
            let held = stored_edit(tx, scope, writer)?.is_some();
            let undone = memory_undo::run(&mut blocks, undo, writer, held);
            save_edit(tx, scope, key, None, Some(memory_undo::word(undone)))?;
            if undone == MemoryUndone::Restored {
                save_blocks(tx, scope, &blocks)?;
            }
            Ok(undone)
        })
    }

    /// The blocks of `scope`, or the template for a new scope.
    fn blocks(&self, conn: &Connection, scope: &MemoryScope) -> Result<Vec<MemoryBlock>, Failure> {
        let stored: Option<String> = conn
            .query_row(
                "SELECT blocks FROM memory_scopes WHERE scope = ?1",
                params![scope.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        stored.map_or_else(
            || {
                Ok(self
                    .template
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone())
            },
            |text| decode(&text),
        )
    }

    /// Changes the episode log of `scope` with `f`, in one transaction.
    fn change_log<T>(
        &self,
        scope: &MemoryScope,
        f: impl FnOnce(&mut EpisodeLog) -> T,
    ) -> Result<T, AgentError> {
        self.write(|tx| {
            let mut log = load_log(tx, scope)?;
            let value = f(&mut log);
            save_log(tx, scope, &log)?;
            Ok(value)
        })
    }
}

impl MemoryStore for SqliteStores {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        Box::pin(std::future::ready(
            self.read(|conn| self.blocks(conn, scope)),
        ))
    }

    fn apply<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(std::future::ready(
            self.apply_now(scope, &op, key, &BTreeSet::new(), Rule::Engine)
                .map(|tracked| tracked.block),
        ))
    }

    fn apply_labelled<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(std::future::ready(
            self.apply_now(scope, &op, key, labels, Rule::Engine)
                .map(|tracked| tracked.block),
        ))
    }

    fn compensates(&self) -> bool {
        true
    }

    fn apply_tracked<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<Tracked, AgentError>> {
        Box::pin(std::future::ready(self.apply_now(
            scope,
            &op,
            key,
            labels,
            Rule::Tracked,
        )))
    }

    fn undo_edit<'a>(
        &'a self,
        scope: &'a MemoryScope,
        undo: &'a MemoryUndo,
        writer: &'a EditKey,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryUndone, AgentError>> {
        Box::pin(std::future::ready(self.undo_now(scope, undo, writer, key)))
    }

    fn clear<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(std::future::ready(self.write(|tx| {
            tx.execute(
                "DELETE FROM memory_scopes WHERE scope = ?1",
                params![scope.as_str()],
            )?;
            tx.execute(
                "DELETE FROM memory_edits WHERE scope = ?1",
                params![scope.as_str()],
            )?;
            Ok(())
        })))
    }
}

impl EpisodeStore for SqliteStores {
    fn load<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<EpisodeLog, AgentError>> {
        Box::pin(std::future::ready(self.read(|conn| load_log(conn, scope))))
    }

    fn append<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
        episode: Episode,
        max_episodes: u32,
    ) -> BoxFuture<'a, Result<Appended, AgentError>> {
        Box::pin(std::future::ready(
            self.change_log(scope, |log| log.append(key, episode, max_episodes)),
        ))
    }

    fn mark<'a>(
        &'a self,
        scope: &'a MemoryScope,
        mark: PassMark,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        Box::pin(std::future::ready(
            self.change_log(scope, |log| log.mark(&mark)),
        ))
    }

    fn clear<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<Cleared, AgentError>> {
        Box::pin(std::future::ready(self.write(|tx| {
            let last: Option<(String, String)> = tx
                .query_row(
                    "SELECT key, cleared FROM episode_clears WHERE scope = ?1",
                    params![scope.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((last, cleared)) = last
                && last == key.as_str()
            {
                return decode(&cleared);
            }
            let mut log = load_log(tx, scope)?;
            let cleared = log.clear();
            save_log(tx, scope, &log)?;
            tx.execute(
                "INSERT INTO episode_clears (scope, key, cleared) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (scope) DO UPDATE SET key = excluded.key, cleared = excluded.cleared",
                params![scope.as_str(), key.as_str(), encode(&cleared)?],
            )?;
            Ok(cleared)
        })))
    }
}

/// What a scope keeps with one edit key.
struct StoredEdit {
    /// The refusal of a failed edit.
    error: Option<String>,
    /// What a tracked add changed, or what an undo did.
    outcome: Option<String>,
}

/// What `scope` keeps with `key`, or `None` when it does not hold the key.
fn stored_edit(
    conn: &Connection,
    scope: &MemoryScope,
    key: &EditKey,
) -> Result<Option<StoredEdit>, Failure> {
    Ok(conn
        .query_row(
            "SELECT error, outcome FROM memory_edits WHERE scope = ?1 AND key = ?2",
            params![scope.as_str(), key.as_str()],
            |row| {
                Ok(StoredEdit {
                    error: row.get(0)?,
                    outcome: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// Keeps `key` with its result, and forgets the oldest keys of `scope`.
fn save_edit(
    tx: &Transaction<'_>,
    scope: &MemoryScope,
    key: &EditKey,
    error: Option<&str>,
    outcome: Option<&str>,
) -> Result<(), Failure> {
    tx.execute(
        "INSERT INTO memory_edits (scope, key, error, outcome) VALUES (?1, ?2, ?3, ?4)",
        params![scope.as_str(), key.as_str(), error, outcome],
    )?;
    tx.execute(
        "DELETE FROM memory_edits WHERE scope = ?1 AND seq <= \
         (SELECT MAX(seq) FROM memory_edits WHERE scope = ?1) - ?2",
        params![scope.as_str(), MAX_EDIT_KEYS],
    )?;
    Ok(())
}

/// Keeps `blocks` as the blocks of `scope`.
fn save_blocks(
    tx: &Transaction<'_>,
    scope: &MemoryScope,
    blocks: &[MemoryBlock],
) -> Result<(), Failure> {
    tx.execute(
        "INSERT INTO memory_scopes (scope, blocks) VALUES (?1, ?2) \
         ON CONFLICT (scope) DO UPDATE SET blocks = excluded.blocks",
        params![scope.as_str(), encode(&blocks)?],
    )?;
    Ok(())
}

/// The block that `op` names, unchanged.
fn current(blocks: &[MemoryBlock], op: &MemoryOp) -> Result<MemoryBlock, AgentError> {
    blocks
        .iter()
        .find(|block| block.label == op.block())
        .cloned()
        .ok_or_else(|| AgentError::refused(format!("no memory block {:?}", op.block())))
}

fn load_log(conn: &Connection, scope: &MemoryScope) -> Result<EpisodeLog, Failure> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT log FROM episode_logs WHERE scope = ?1",
            params![scope.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    stored.map_or_else(|| Ok(EpisodeLog::default()), |text| decode(&text))
}

fn save_log(tx: &Transaction<'_>, scope: &MemoryScope, log: &EpisodeLog) -> Result<(), Failure> {
    tx.execute(
        "INSERT INTO episode_logs (scope, log) VALUES (?1, ?2) \
         ON CONFLICT (scope) DO UPDATE SET log = excluded.log",
        params![scope.as_str(), encode(log)?],
    )?;
    Ok(())
}

fn encode(value: &impl serde::Serialize) -> Result<String, Failure> {
    serde_json::to_string(value).map_err(Failure::Json)
}

fn decode<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Failure> {
    serde_json::from_str(text).map_err(Failure::Json)
}

/// How long a call waits for the lock of another writer.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether `error` is a busy file: a lock of the file did not come within
/// the busy timeout of the connection. A later try can succeed (ADR
/// `a-busy-runtime-drives-again`).
#[must_use]
pub fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::DatabaseBusy
    )
}

/// Opens one connection to the file at `path`. Another connection of the
/// app keeps the file open in WAL mode and checkpoints it. The tenant
/// database of a fleet is such a file (ADR 0017).
///
/// The file must exist: the part that keeps it open creates it. The
/// connection does not checkpoint after a commit
/// (`wal_autocheckpoint = 0`) or at its close, and it waits up to 5 s for a
/// lock. Close it before that part closes the file.
///
/// # Errors
///
/// Returns an error when the file does not exist or does not open.
pub fn connect_shared(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "wal_autocheckpoint", 0)?;
    // A connection that closes last does not checkpoint either.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    // The default FULL syncs the WAL at each commit. On a Sprite one sync
    // took 50 ms to 1.5 s, and every store call waited behind it. In WAL
    // mode NORMAL syncs at the checkpoint, which the replication runs. A
    // crash of the process loses no commit, as in `memory.db`.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

/// Checks the schema version of `conn`, and creates the tables.
fn prepare(conn: &Connection) -> Result<(), StoreError> {
    let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(StoreError::Schema { found });
    }
    add_missing_columns(conn)?;
    conn.execute_batch(SCHEMA)?;
    if found < 29 {
        // Version 29 (issue 120): an old row that is not a refusal ran
        // once. So a retry of its call counts 2, not 1.
        conn.execute(
            "UPDATE script_runs SET runs = 1 WHERE runs = 0 AND outcome NOT LIKE 'refused%'",
            [],
        )?;
    }
    if found < 34 {
        drop_policy_records(conn)?;
    }
    if found < 38 {
        // Version 38 (issue 341): the codes that the run log still holds.
        // The compare skips an outcome that is no code.
        conn.execute(
            "INSERT OR IGNORE INTO script_exits (name, code, at_ms) \
             SELECT name, CAST(substr(outcome, 8) AS INTEGER) AS code, MAX(at_ms) \
             FROM script_runs WHERE outcome = 'exited ' || CAST(substr(outcome, 8) AS INTEGER) \
             GROUP BY name, code /* scan: the upgrade reads the run log once */",
            [],
        )?;
    }
    if found < 41 {
        // Version 41 (issue 566): the record of an accepted draft describes
        // the text of that draft. A derived record names no text, so it
        // stays without one, and its skill is due again.
        conn.execute(
            "UPDATE skill_records SET (description, body) = \
             (SELECT d.description, d.body FROM skill_drafts d \
              WHERE d.name = skill_records.name AND d.status = 'accepted' \
              AND d.record = skill_records.record AND d.trace = skill_records.trace \
              ORDER BY d.id DESC LIMIT 1) \
             WHERE body IS NULL /* scan: the upgrade reads the kept records once */",
            [],
        )?;
    }
    #[cfg(feature = "plans")]
    plans::repair_goals(conn, sql_profile::now_ms())?;
    // A current file takes no write, so a start does not wait for a lock.
    if found != SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

/// Version 34: the engine notice replaces the record that the policy
/// wrote before each wait. A record that no wait claimed has no signal, so
/// nobody can decide it, and it goes. The call id column goes too.
fn drop_policy_records(conn: &Connection) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM approvals WHERE signal IS NULL AND closed = 0",
        [],
    )?;
    let mut statement = conn.prepare("PRAGMA table_info(approvals)")?;
    let has_call_id = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|name| name == "call_id");
    if has_call_id {
        conn.execute_batch("ALTER TABLE approvals DROP COLUMN call_id")?;
    }
    Ok(())
}

/// The columns that a version added to a table that an older file has.
/// `CREATE TABLE IF NOT EXISTS` leaves an old table as it is, so each one
/// is added here. A file without the table gets it whole from the schema.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    // Version 14 (ADR 0057): what came of a council vote.
    ("council_log", "outcome", "TEXT"),
    // Version 18 (ADR `a-skill-proves-its-gain`): the evals of a draft.
    (
        "skill_drafts",
        "null_hypothesis",
        "TEXT NOT NULL DEFAULT ''",
    ),
    ("skill_drafts", "evals", "TEXT NOT NULL DEFAULT '[]'"),
    // Version 19 (ADR `a-skill-proves-its-gain`): what a run measures.
    ("skill_eval_runs", "basis", "TEXT"),
    // Version 20 (ADR `skills-consolidate-before-accept`): the structure of
    // a draft, and the kept skill that it is a variant of.
    ("skill_drafts", "record", "TEXT NOT NULL DEFAULT ''"),
    ("skill_drafts", "trace", "TEXT NOT NULL DEFAULT '[]'"),
    ("skill_drafts", "variant_of", "TEXT NOT NULL DEFAULT ''"),
    ("skill_drafts", "proposed_name", "TEXT NOT NULL DEFAULT ''"),
    // Version 22 (ADR `skills-consolidate-before-accept`): the kept skills
    // that a draft merges.
    ("skill_drafts", "merge_of", "TEXT NOT NULL DEFAULT ''"),
    // Version 29 (ADR `a-metaskill-writes-the-skill`): whether a draft is a
    // rule for every task or the steps of a kind of task.
    ("skill_drafts", "scope", "TEXT NOT NULL DEFAULT ''"),
    // Version 23 (ADR `skills-consolidate-before-accept`): the declared
    // interface of a script.
    ("script_drafts", "usage", "TEXT NOT NULL DEFAULT ''"),
    ("scripts", "usage", "TEXT NOT NULL DEFAULT ''"),
    // Version 24 (ADR `skills-consolidate-before-accept`): the model that a
    // run measured on, and the model, the cases and the digest of the text
    // that last showed the gain of a kept skill.
    ("skill_eval_runs", "model", "TEXT"),
    ("skill_evals", "validated_model", "TEXT NOT NULL DEFAULT ''"),
    ("skill_evals", "validated_evals", "TEXT NOT NULL DEFAULT ''"),
    ("skill_evals", "validated_ms", "INTEGER"),
    ("skill_eval_runs", "text_digest", "TEXT"),
    ("skill_evals", "validated_text", "TEXT NOT NULL DEFAULT ''"),
    // Version 26 (ADR `a-skill-is-vetted-for-its-use`): the task that a
    // script draft serves.
    ("script_drafts", "purpose", "TEXT NOT NULL DEFAULT ''"),
    ("script_drafts", "vet_verdict", "TEXT"),
    // Version 29 (issue 120): how many times a call started the sandbox.
    ("script_runs", "runs", "INTEGER NOT NULL DEFAULT 0"),
    // Version 31 (ADR `memory-is-an-entity-graph`): the entities and the
    // relations of the memory.
    ("memory_samples", "entities", "INTEGER NOT NULL DEFAULT 0"),
    ("memory_samples", "relations", "INTEGER NOT NULL DEFAULT 0"),
    // Version 32 (issue 313): the key of the request that queued a prompt
    // run.
    ("prompt_runs", "key", "TEXT"),
    // Version 33 (issue 315): the block state of the last attempt of a
    // keep or a restore, so a retry replays its edit key.
    ("held_entries", "attempt", "INTEGER"),
    ("fact_ends", "attempt", "INTEGER"),
    // Version 34: the engine notice of each wait, its run, and whether it
    // cut the arguments.
    ("approvals", "notice", "TEXT"),
    ("approvals", "execution", "TEXT"),
    ("approvals", "truncated", "INTEGER NOT NULL DEFAULT 0"),
    // Version 35 (ADR `lessons-prove-their-gain`): the null hypothesis
    // and the `_meta` fields of each arm of a lesson run, as JSON.
    ("skill_eval_runs", "trial_meta", "TEXT"),
    // Version 40 (ADR `a-trial-says-whether-it-loaded-the-skill`): whether
    // a trial loaded the measured skill. An old trial makes no claim.
    ("skill_trials", "skill_load", "TEXT"),
    // Version 37 (issue 331): the newer fact that a restore replaces, so
    // it gets an end of its own after a crash too.
    ("fact_ends", "displaced", "TEXT"),
    // Version 39 (ADR `the-owner-undoes-a-step`): the version before each
    // guarded write, so an undo of two writes of one note reaches both.
    ("note_priors", "before", "INTEGER"),
    // Version 41 (issue 566): the text that a record describes. None says
    // that a file from before this version does not know it.
    ("skill_records", "description", "TEXT"),
    ("skill_records", "body", "TEXT"),
    // Version 42 (ADR `a-provider-call-says-why`): the goal of the run
    // that waits, so its approved call still says it after a restart.
    ("approvals", "goal", "TEXT"),
    // Version 43 (ADR `a-booked-wake-takes-back-its-own-write`): the key of
    // the call that cancelled a wake, so only its undo books it again.
    ("wakes", "cancelled_by", "TEXT"),
    // Version 44 (ADR `a-memory-edit-takes-back-its-own-write`): what a
    // tracked add changed, or what an undo did, so a retry answers the same.
    ("memory_edits", "outcome", "TEXT"),
    // Version 45 (ADR `a-plan-write-takes-back-itself`): the next check of
    // the goal before a progress note, so an undo of the note restores it.
    ("goal_notes", "before_ms", "INTEGER"),
    // Version 46 (ADR `a-littleguy-has-side-threads`): the side thread that
    // asks. None is the main chat, so each old row is one of the main chat.
    ("approvals", "subthread", "INTEGER"),
    // Version 47 (ADR `a-littleguy-has-side-threads`): the marks that a
    // thread started with, who watches its turn, whether the turn owes the
    // main chat a report, whether it stops, and the files of the last merge.
    ("subthreads", "outside", "INTEGER NOT NULL DEFAULT 0"),
    ("subthreads", "colleague", "INTEGER NOT NULL DEFAULT 0"),
    ("subthreads", "attended", "INTEGER NOT NULL DEFAULT 1"),
    ("subthreads", "owes", "INTEGER NOT NULL DEFAULT 0"),
    ("subthreads", "stopping", "INTEGER NOT NULL DEFAULT 0"),
    ("subthreads", "base", "TEXT"),
    // Version 48 (ADR `skill-cases-come-from-real-work`): the message of the
    // op, so a skill finds the messages that loaded it. An old row has none.
    ("gate_log", "message", "TEXT"),
    // The cases from real messages of a run, and which cases show its gain.
    ("skill_eval_runs", "session_evals", "TEXT"),
    ("skill_eval_runs", "evidence", "TEXT"),
    // Version 49 (ADR `a-kept-skill-improves`): the skill that a run
    // improves, and whether a trial loaded it. A run on the prompt has none.
    ("prompt_runs", "skill", "TEXT"),
    ("prompt_trials", "skill_load", "TEXT"),
    // Version 53 (ADR `a-thread-with-its-own-sprite`): the project where the
    // thread has a project Sprite of its own. An old thread has none.
    ("subthreads", "project", "TEXT"),
    // Version 54 (ADR `a-thread-picks-its-model`): the model that the thread
    // asked for, as JSON. A thread on the model of the main chat has none.
    ("subthreads", "model", "TEXT"),
    // Version 56: the failure count at the start of a side thread turn.
    // Older turns have no baseline.
    ("subthreads", "failures_before", "INTEGER"),
    // Version 58: show the last turn outcome without opening the runtime.
    ("subthreads", "segments_before", "INTEGER"),
    (
        "subthreads",
        "last_turn_failed",
        "INTEGER NOT NULL DEFAULT 0",
    ),
    // Version 61 (ADR `a-side-thread-keeps-an-unanswered-message`): the
    // message of the last turn, and why a message got no answer.
    ("subthreads", "turn_key", "TEXT"),
    ("subthread_asks", "error", "TEXT"),
    // Version 62 (ADR `a-side-thread-goes-on-after-an-early-stop`): why the
    // last turn gave no whole answer, and whether the same work can go on.
    ("subthreads", "early_stop", "TEXT"),
    ("subthreads", "goes_on", "INTEGER NOT NULL DEFAULT 0"),
];

/// Adds each column of [`ADDED_COLUMNS`] that an old table of `conn` lacks.
fn add_missing_columns(conn: &Connection) -> Result<(), StoreError> {
    for (table, column, kind) in ADDED_COLUMNS {
        let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        if !names.is_empty() && !names.iter().any(|name| name == column) {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    Ok(())
}

/// Copies the rows of `tables` from the file at `old` into `conn`, when
/// each of these tables in `conn` is empty. Returns whether it copied.
///
/// - Both files must have each table. The names come from the code, never
///   from input.
/// - The copy goes by the column names, in the order of `tables`. So put a
///   parent table before its children.
/// - One `IMMEDIATE` transaction checks that the tables are empty and
///   copies them. A failure copies no row.
///
/// The memory of `memory.db`, the overlay log of `overlays.db` and the
/// OAuth connections of `san-mateo.db` move into a tenant database this
/// way.
///
/// # Errors
///
/// Returns an error when a file does not open, a table is missing, or a
/// row does not fit its new table.
pub fn import_tables(
    conn: &mut Connection,
    old: &Path,
    tables: &[&str],
) -> Result<bool, StoreError> {
    conn.execute("ATTACH DATABASE ?1 AS old", params![old.to_string_lossy()])?;
    let copied = copy_tables(conn, tables);
    conn.execute("DETACH DATABASE old", [])?;
    Ok(copied?)
}

/// Whether each of `tables` in `conn` is empty.
///
/// # Errors
///
/// Returns an error when a table is missing.
pub fn tables_empty(conn: &Connection, tables: &[&str]) -> Result<bool, StoreError> {
    Ok(tables_are_empty(conn, tables)?)
}

fn tables_are_empty(conn: &Connection, tables: &[&str]) -> rusqlite::Result<bool> {
    tables.iter().try_fold(true, |empty, table| {
        // One row answers, so the read never counts the whole table.
        let any: bool = conn.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM main.{table} LIMIT 1)"),
            [],
            |row| row.get(0),
        )?;
        Ok(empty && !any)
    })
}

/// Whether `conn` holds each row of `tables` of the file at `old`, with the
/// same values in each column of `old`.
///
/// A crash after [`import_tables`] and before the rename of `old` leaves
/// `old` in place. Then the next start finds the rows of `old` in `conn`,
/// and it can rename `old`. Name only the tables that keep their rows. A
/// table whose rows change after the copy never matches.
///
/// # Errors
///
/// Returns an error when a file does not open, or a table is missing.
pub fn holds_rows(conn: &Connection, old: &Path, tables: &[&str]) -> Result<bool, StoreError> {
    conn.execute("ATTACH DATABASE ?1 AS old", params![old.to_string_lossy()])?;
    let held = tables.iter().try_fold(true, |held, table| {
        if !held {
            return Ok(false);
        }
        let columns = old_columns(conn, table)?;
        let missing: bool = conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT {columns} FROM old.{table} \
                 EXCEPT SELECT {columns} FROM main.{table})"
            ),
            [],
            |row| row.get(0),
        )?;
        Ok::<_, rusqlite::Error>(!missing)
    });
    conn.execute("DETACH DATABASE old", [])?;
    Ok(held?)
}

/// The column names of `table` in the attached database `old`, joined
/// with commas.
fn old_columns(conn: &Connection, table: &str) -> rusqlite::Result<String> {
    let mut statement = conn.prepare(&format!("PRAGMA old.table_info({table})"))?;
    let names = statement.query_map([], |row| row.get::<_, String>(1))?;
    Ok(names.collect::<rusqlite::Result<Vec<_>>>()?.join(", "))
}

/// Copies each of `tables` of the attached database `old` into `main`, by
/// the column names. An older file gained its columns at the end, so the
/// column order of the two files can differ.
fn copy_tables(conn: &mut Connection, tables: &[&str]) -> rusqlite::Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !tables_are_empty(&tx, tables)? {
        return Ok(false);
    }
    for table in tables {
        let columns = old_columns(&tx, table)?;
        tx.execute(
            &format!("INSERT INTO main.{table} ({columns}) SELECT {columns} FROM old.{table}"),
            [],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

/// A failure inside one store call.
#[derive(Debug)]
enum Failure {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl Failure {
    /// The error that the engine sees. A SQLite failure can pass, so a
    /// retry may help. A value that does not decode stays broken.
    fn into_agent(self) -> AgentError {
        match self {
            Self::Sqlite(error) => AgentError::new(
                ErrorKind::Unavailable,
                format!("the memory store failed: {error}"),
            ),
            Self::Json(error) => AgentError::new(
                ErrorKind::Decode,
                format!("the memory store holds a value that does not decode: {error}"),
            ),
        }
    }
}

#[cfg(test)]
mod tests;
