-- The tables and indexes of a store file of version 49, the baseline of
-- `an_older_build_keeps_its_file.rs`. It stands for a file on the disk of an
-- owner. Do not edit it when the schema grows: the test upgrades it.
-- Replace it only in a PR that says that no older build opens the file
-- (ADR `an-older-build-opens-no-newer-file`).
CREATE TABLE approvals (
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
CREATE TABLE calendar_ids (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    calendar TEXT NOT NULL
);
CREATE TABLE camel_replies (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL UNIQUE,
    ok         INTEGER NOT NULL,
    text       TEXT NOT NULL,
    at_ms      INTEGER NOT NULL
);
CREATE TABLE camel_runs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id     TEXT NOT NULL UNIQUE,
    message_id TEXT NOT NULL,
    held       INTEGER NOT NULL,
    at_ms      INTEGER NOT NULL
);
CREATE TABLE council_log (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    kind     TEXT NOT NULL,
    item     INTEGER NOT NULL,
    accepted INTEGER NOT NULL,
    votes    TEXT NOT NULL,
    at_ms    INTEGER NOT NULL,
    outcome  TEXT
);
CREATE TABLE council_marks (
    kind    TEXT NOT NULL,
    item    INTEGER NOT NULL,
    tainted INTEGER NOT NULL,
    decided INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, item)
);
CREATE TABLE episode_clears (
    scope   TEXT PRIMARY KEY,
    key     TEXT NOT NULL,
    cleared TEXT NOT NULL
);
CREATE TABLE episode_logs (
    scope TEXT PRIMARY KEY,
    log   TEXT NOT NULL
);
CREATE TABLE episode_marks (
    episode TEXT PRIMARY KEY NOT NULL,
    outside INTEGER NOT NULL,
    at_ms   INTEGER NOT NULL
);
CREATE TABLE fact_checks (
    id     INTEGER PRIMARY KEY AUTOINCREMENT,
    scope  TEXT NOT NULL,
    block  TEXT NOT NULL,
    fact   TEXT NOT NULL,
    at_ms  INTEGER NOT NULL,
    errors INTEGER NOT NULL DEFAULT 0,
    UNIQUE (scope, block, fact)
);
CREATE TABLE fact_ends (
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
CREATE TABLE fetch_log (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    host  TEXT NOT NULL,
    thin  TEXT
);
CREATE TABLE gate_log (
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
CREATE TABLE goal_notes (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    goal  INTEGER NOT NULL,
    text  TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    key   TEXT UNIQUE,
    before_ms INTEGER
);
CREATE TABLE goals (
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
CREATE TABLE held_entries (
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
CREATE TABLE idea_notes (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    idea  INTEGER NOT NULL,
    text  TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    key   TEXT UNIQUE
);
CREATE TABLE ideas (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'open',
    created_ms INTEGER NOT NULL,
    key        TEXT UNIQUE
);
CREATE TABLE kept_answers (
    approval INTEGER PRIMARY KEY,
    service  TEXT NOT NULL,
    channel  TEXT NOT NULL,
    text     TEXT NOT NULL,
    tries    INTEGER NOT NULL DEFAULT 0,
    next_ms  INTEGER NOT NULL
);
CREATE TABLE kept_news (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    turns INTEGER NOT NULL,
    tail  TEXT NOT NULL,
    text  TEXT NOT NULL
);
CREATE TABLE memory_edits (
    seq   INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL,
    key   TEXT NOT NULL,
    error TEXT,
    outcome TEXT,
    UNIQUE (scope, key)
);
CREATE TABLE memory_left (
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
CREATE TABLE memory_samples (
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
CREATE TABLE memory_scopes (
    scope  TEXT PRIMARY KEY,
    blocks TEXT NOT NULL
);
CREATE TABLE metaskill_edits (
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
CREATE TABLE model_batches (
    key      TEXT PRIMARY KEY,
    batch_id TEXT NOT NULL,
    at_ms    INTEGER NOT NULL,
    outcome  TEXT NOT NULL DEFAULT 'waiting'
);
CREATE TABLE mutant_gate_fired (
    project    TEXT PRIMARY KEY,
    fired      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE mutant_run_starts (
    started_ms INTEGER NOT NULL
);
CREATE TABLE mutant_runs (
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
CREATE TABLE note_marks (
    name    TEXT PRIMARY KEY,
    version INTEGER NOT NULL
);
CREATE TABLE note_priors (
    key      TEXT PRIMARY KEY,
    name     TEXT NOT NULL,
    text     TEXT,
    until_ms INTEGER NOT NULL,
    undone   INTEGER,
    before   INTEGER
);
CREATE TABLE notes (
    name       TEXT PRIMARY KEY,
    text       TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE outside_merges (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    key        TEXT NOT NULL UNIQUE,
    sources    TEXT NOT NULL,
    digest     TEXT NOT NULL,
    state      TEXT NOT NULL DEFAULT 'open',
    created_ms INTEGER NOT NULL
);
CREATE TABLE patches (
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
CREATE TABLE prompt_cases (
    id         TEXT PRIMARY KEY,
    task       TEXT NOT NULL,
    checks     TEXT NOT NULL,
    side       TEXT NOT NULL,
    source     TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE prompt_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE prompt_runs (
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
CREATE TABLE prompt_trial_usage (
    trial           INTEGER NOT NULL,
    model           TEXT NOT NULL,
    calls           INTEGER NOT NULL,
    input_tokens    INTEGER NOT NULL,
    output_tokens   INTEGER NOT NULL,
    cost_usd_micros INTEGER NOT NULL,
    unpriced        INTEGER NOT NULL,
    at_ms           INTEGER NOT NULL
);
CREATE TABLE prompt_trials (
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
CREATE TABLE script_drafts (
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
CREATE TABLE script_exits (
    name  TEXT NOT NULL,
    code  INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (name, code)
);
CREATE TABLE script_runs (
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
CREATE TABLE scripts (
    name        TEXT PRIMARY KEY,
    runtime     TEXT NOT NULL,
    description TEXT NOT NULL,
    file        TEXT NOT NULL,
    sha256      TEXT NOT NULL,
    accepted_ms INTEGER NOT NULL,
    draft       INTEGER NOT NULL,
    usage       TEXT NOT NULL DEFAULT ''
);
CREATE TABLE seen_marks (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    turns INTEGER NOT NULL,
    tail  TEXT NOT NULL
);
CREATE TABLE sent_reports (
    key TEXT PRIMARY KEY
);
CREATE TABLE session_cases (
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
CREATE TABLE session_looks (
    skill TEXT NOT NULL,
    draft INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (skill, draft)
);
CREATE TABLE skill_drafts (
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
CREATE TABLE skill_eval_runs (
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
CREATE TABLE skill_evals (
    name            TEXT PRIMARY KEY,
    null_hypothesis TEXT NOT NULL,
    evals           TEXT NOT NULL,
    kept_ms         INTEGER NOT NULL,
    validated_model TEXT NOT NULL DEFAULT '',
    validated_evals TEXT NOT NULL DEFAULT '',
    validated_ms    INTEGER,
    validated_text  TEXT NOT NULL DEFAULT ''
);
CREATE TABLE skill_evals_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE skill_merge_declines (
    digest      TEXT PRIMARY KEY,
    members     TEXT NOT NULL,
    declined_ms INTEGER NOT NULL
);
CREATE TABLE skill_records (
    name        TEXT PRIMARY KEY,
    record      TEXT NOT NULL,
    trace       TEXT NOT NULL,
    kept_ms     INTEGER NOT NULL,
    description TEXT,
    body        TEXT
);
CREATE TABLE skill_trial_usage (
    trial           INTEGER NOT NULL,
    model           TEXT NOT NULL,
    calls           INTEGER NOT NULL,
    input_tokens    INTEGER NOT NULL,
    output_tokens   INTEGER NOT NULL,
    cost_usd_micros INTEGER NOT NULL,
    unpriced        INTEGER NOT NULL,
    at_ms           INTEGER NOT NULL
);
CREATE TABLE skill_trials (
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
CREATE TABLE skill_vets (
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
CREATE TABLE subthread_asks (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    key      TEXT NOT NULL UNIQUE,
    thread   INTEGER NOT NULL,
    text     TEXT NOT NULL,
    attended INTEGER NOT NULL,
    at_ms    INTEGER NOT NULL,
    state    TEXT NOT NULL DEFAULT 'waits'
);
CREATE TABLE subthreads (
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
    base       TEXT
);
CREATE TABLE task_skills (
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
CREATE TABLE tick_calls (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    tool  TEXT NOT NULL,
    at_ms INTEGER NOT NULL
);
CREATE TABLE tick_log (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    kind    TEXT NOT NULL,
    due_ms  INTEGER NOT NULL,
    seen_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL
);
CREATE TABLE verdicts (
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
CREATE TABLE vet_queue (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    subject   TEXT NOT NULL,
    name      TEXT NOT NULL,
    use_text  TEXT NOT NULL,
    text      TEXT NOT NULL,
    queued_ms INTEGER NOT NULL
);
CREATE TABLE wake_chain (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    last_wake INTEGER NOT NULL
);
CREATE TABLE wakes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms      INTEGER NOT NULL,
    about      TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'pending',
    created_ms INTEGER NOT NULL,
    key        TEXT UNIQUE,
    cancelled_by TEXT
);
CREATE UNIQUE INDEX approvals_notice ON approvals (notice);
CREATE INDEX approvals_open ON approvals (closed, id);
CREATE INDEX camel_runs_held ON camel_runs (held, id);
CREATE INDEX camel_runs_message ON camel_runs (message_id, id);
CREATE INDEX episode_marks_at ON episode_marks (at_ms);
CREATE INDEX fact_ends_at ON fact_ends (at_ms);
CREATE INDEX fetch_log_at ON fetch_log (at_ms);
CREATE INDEX gate_log_at ON gate_log (at_ms);
CREATE INDEX goal_notes_goal ON goal_notes (goal, id);
CREATE INDEX goals_status ON goals (status, next_check_ms);
CREATE INDEX held_entries_at ON held_entries (at_ms);
CREATE INDEX held_entries_state ON held_entries (state, at_ms);
CREATE INDEX idea_notes_idea ON idea_notes (idea, id);
CREATE INDEX ideas_status ON ideas (status, id);
CREATE INDEX metaskill_edits_key ON metaskill_edits (key);
CREATE INDEX model_batches_at ON model_batches (at_ms);
CREATE INDEX mutant_run_starts_at ON mutant_run_starts (started_ms);
CREATE INDEX mutant_runs_branch ON mutant_runs (project, branch, id);
CREATE INDEX mutant_runs_state ON mutant_runs (state, id);
CREATE INDEX note_priors_until ON note_priors (until_ms);
CREATE INDEX patches_pr ON patches (pr, status);
CREATE INDEX patches_status ON patches (status, id);
CREATE INDEX patches_updated ON patches (updated_ms, id);
CREATE UNIQUE INDEX prompt_runs_key ON prompt_runs (key);
CREATE INDEX prompt_runs_state ON prompt_runs (state, id);
CREATE INDEX prompt_trial_usage_at ON prompt_trial_usage (at_ms);
CREATE INDEX prompt_trial_usage_trial ON prompt_trial_usage (trial);
CREATE INDEX prompt_trials_run ON prompt_trials (run, id);
CREATE INDEX prompt_trials_started ON prompt_trials (started_ms);
CREATE INDEX script_drafts_status ON script_drafts (status, name);
CREATE INDEX skill_drafts_status ON skill_drafts (status, name);
CREATE INDEX skill_eval_runs_draft ON skill_eval_runs (draft, id);
CREATE INDEX skill_eval_runs_name ON skill_eval_runs (name, id);
CREATE INDEX skill_eval_runs_state ON skill_eval_runs (state, id);
CREATE INDEX skill_trial_usage_at ON skill_trial_usage (at_ms);
CREATE INDEX skill_trials_run ON skill_trials (run, case_no, arm);
CREATE INDEX skill_trials_started ON skill_trials (started_ms);
CREATE INDEX skill_vets_at ON skill_vets (at_ms);
CREATE INDEX skill_vets_draft ON skill_vets (subject, draft, id);
CREATE INDEX skill_vets_name ON skill_vets (subject, name, id);
CREATE INDEX subthread_asks_state ON subthread_asks (state, thread);
CREATE INDEX subthread_asks_thread ON subthread_asks (thread, state, id);
CREATE INDEX subthreads_active ON subthreads (active_ms, id);
CREATE INDEX task_skills_at ON task_skills (at_ms);
CREATE INDEX task_skills_key ON task_skills (key);
CREATE INDEX tick_calls_at ON tick_calls (at_ms);
CREATE INDEX tick_calls_tool_at ON tick_calls (tool, at_ms);
CREATE INDEX tick_log_kind ON tick_log (kind);
CREATE INDEX verdicts_project ON verdicts (project, id);
CREATE INDEX verdicts_run ON verdicts (run_id, project);
CREATE INDEX vet_queue_name ON vet_queue (subject, name);
CREATE INDEX wakes_status ON wakes (status, at_ms);
PRAGMA user_version = 49;
