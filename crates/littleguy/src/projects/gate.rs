//! The mutant gate of a pushed branch (ADR `a-test-proves-its-kills`).
//!
//! A push of a branch that changes a test path queues a mutant run. The
//! runner of [`crate::mutants`] measures it on the project Sprite, and a
//! wake tells the agent of a run with no gain. Nothing waits for it:
//! `open_pr` opens the PR while the run measures, and says so in the body.
//! It refuses only a branch whose run ended with no gain. `project_status`
//! shows the verdict and the survivors, so the agent can write a test for
//! each one.
//!
//! When a run ends after its PR opened, [`Projects::tell_pr`] writes the
//! verdict over the line of the gate in the PR body. No turn of the model
//! does it.
//!
//! A project with no project Sprite has no run (ADR
//! `mutants-run-in-shards`): a build on the Sprite of the agent slows the
//! agent. The PR body says so.
//!
//! The gate is on only when the daemon gives the tools a [`Gate`]: the
//! build has the feature `mutants`, and `[projects.mutants] on` is true.
//! Without it, a push queues nothing, and `open_pr` works as before.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use littleguy_core::Project;
use littleguy_core::mutant_plan;
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MutantRun, NewMutantRun, Opener, RunState};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::Projects;
use super::git::{Git, TempIndex};
use super::issues::{get_json, write_json};
use autumn_harvest_agent::AgentError;

/// What the gate needs: the store of the runs, and the bell of the runner.
#[derive(Clone)]
pub struct Gate {
    /// The store of the runs.
    pub stores: Arc<SqliteStores>,
    /// Rings the runner when a run waits.
    pub wake: Arc<Notify>,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate").finish_non_exhaustive()
    }
}

impl Gate {
    /// The PR that the agent opened for the branch of `run`. A push after
    /// the PR queues a new run, so an earlier run can hold the PR. `None`
    /// for a PR that the owner opened: its body says why.
    fn pr_of(&self, run: &MutantRun) -> Result<Option<u64>, AgentError> {
        let opened = self.stores.mutant_run_with_pr(run)?;
        Ok(opened
            .filter(|other| other.opened_by == Some(Opener::Agent))
            .and_then(|other| pr_number(other.pr_url.as_deref()?)))
    }
}

/// What `open_pr` does on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrGate {
    /// Open the PR.
    Open {
        /// The run that the PR belongs to.
        run: Option<i64>,
        /// What the PR body says of the gate.
        says: Option<String>,
    },
    /// Do not open it, for this reason.
    Refuse(String),
}

impl PrGate {
    /// Opens the PR with nothing to say.
    const PLAIN: Self = Self::Open {
        run: None,
        says: None,
    };

    /// Opens the PR of `run`, whose body says `says`.
    const fn stating(run: i64, says: String) -> Self {
        Self::Open {
            run: Some(run),
            says: Some(says),
        }
    }
}

/// What a push and a PR say of a project with no project Sprite.
const NO_SPRITE: &str = "not run, because the project has no Sprite of its own";

/// What a push and a PR say of a side thread with a project Sprite of its own.
#[cfg(feature = "subthreads")]
const OWN_SPRITE: &str = "not run, because this thread works on a project Sprite of its own";

/// The counts of `run` in one line.
pub fn counts(run: &MutantRun) -> String {
    format!(
        "{} mutants counted, {} kills gained, {} kills lost, {} missed by the new tests",
        run.counted, run.gained, run.lost, run.missed
    )
}

/// The start of the line of the gate in a PR body.
const LINE: &str = "Mutant gate: ";

/// The line of the gate while the run measures.
pub(super) const MEASURING: &str = "Mutant gate: still measuring when this PR opened. The mutant \
                                    log of the agent holds the verdict when the run ends, and a \
                                    draft PR also gets it here.";

/// The line of the gate for the PR of `run`, which ended with a verdict.
fn verdict_line(run: &MutantRun) -> Option<String> {
    if run.state != RunState::Done {
        return None;
    }
    let mut says = match run.verdict.as_deref() {
        Some("gain") => format!("gain. {}.", counts(run)),
        Some("no_gain") => format!("no gain. {}.", counts(run)),
        _ => String::from("unmeasured."),
    };
    // The reason can hold the lines of a tool. The line stays one line, so a
    // later verdict replaces all of it.
    for word in run.reason.split_whitespace() {
        says.push(' ');
        says.push_str(word);
    }
    Some(format!("{LINE}{says} Measured at {}.", short(&run.head)))
}

/// `body` with `line` in place of its last line of the gate. `None` when no
/// line of the gate is left, or when it says the same already.
fn with_line(body: &str, line: &str) -> Option<String> {
    let mut start = 0;
    let mut found = None;
    for part in body.split_inclusive('\n') {
        let text = part.trim_end_matches(['\r', '\n']);
        if text.starts_with(LINE) {
            found = Some(start..start + text.len());
        }
        start += part.len();
    }
    let range = found?;
    if &body[range.clone()] == line {
        return None;
    }
    let mut changed = body.to_owned();
    changed.replace_range(range, line);
    Some(changed)
}

/// The number at the end of the URL of a PR.
fn pr_number(url: &str) -> Option<u64> {
    url.rsplit_once("/pull/")?.1.parse().ok()
}

/// The survivors of `run` as a list.
fn survivors(run: &MutantRun) -> String {
    run.survivors
        .iter()
        .map(|name| format!("- {name}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `open_pr` does with `run`, the newest run of the branch, when the
/// branch holds `head`. A run of another head does not bind the branch.
#[must_use]
pub fn pr_gate(run: Option<&MutantRun>, head: &str) -> PrGate {
    let Some(run) = run.filter(|run| run.head == head) else {
        return PrGate::PLAIN;
    };
    match run.state {
        RunState::Superseded => PrGate::PLAIN,
        RunState::Queued | RunState::Running => PrGate::stating(run.id, String::from(MEASURING)),
        RunState::Done => match run.verdict.as_deref() {
            Some("no_gain") => PrGate::Refuse(format!(
                "the mutant gate found no gain: {}. It ran only the tests that the branch adds or \
                 edits. The new ones must catch at least one mutant, and an edited one must \
                 lose no kill. Write a test that catches a \
                 survivor, and push again. The owner may open the branch anyway from the \
                 no-gain log. Survivors:\n{}",
                counts(run),
                survivors(run)
            )),
            _ => PrGate::Open {
                run: Some(run.id),
                says: verdict_line(run),
            },
        },
    }
}

/// The first 12 characters of a commit id.
fn short(head: &str) -> &str {
    head.get(..12).unwrap_or(head)
}

/// The state of `run` for a tool or the owner.
#[must_use]
pub fn run_json(run: &MutantRun) -> Value {
    json!({
        "id": run.id,
        "project": run.project,
        "branch": run.branch,
        "head": run.head,
        "state": run.state.label(),
        "verdict": run.verdict,
        "reason": run.reason,
        "counted": run.counted,
        "lost": run.lost,
        "gained": run.gained,
        "missed": run.missed,
        "survivors": run.survivors,
        "files": run.files,
        "tests": run.tests,
        "note": run.note,
        "queued_ms": run.queued_ms,
        "started_ms": run.started_ms,
        "ended_ms": run.ended_ms,
        "pr_url": run.pr_url,
        "opened_by": run.opened_by.map(Opener::label),
    })
}

/// The files of the tree of `head`, by path. A path that is not UTF-8 is
/// left out.
pub(super) async fn tree_files(git: &Git, head: &str) -> Result<BTreeSet<String>, String> {
    let raw = git
        .bytes(&["ls-tree", "-r", "-z", "--name-only", head])
        .await?;
    Ok(raw
        .split(|b| *b == 0)
        .filter_map(|part| std::str::from_utf8(part).ok())
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

impl Projects {
    /// Whether the daemon gave these tools a gate.
    #[must_use]
    pub const fn has_gate(&self) -> bool {
        self.gate.is_some()
    }

    /// The gate, when the gate is on.
    fn live_gate(&self) -> Option<&Gate> {
        self.gate.as_ref().filter(|_| self.config.mutants.on)
    }

    /// Why no Sprite measures the branches that this conversation pushes to
    /// `project`, or `None` when the shared project Sprite does.
    ///
    /// The runner knows only the shared Sprite. A thread with a Sprite of
    /// its own can live where no shared one exists, and its Sprite goes when
    /// the thread ends.
    #[cfg_attr(
        not(feature = "subthreads"),
        expect(clippy::unused_self, reason = "the build with side threads reads it")
    )]
    fn unmeasured(&self, project: &Project) -> Option<&'static str> {
        #[cfg(feature = "subthreads")]
        if self.owns(project) {
            return Some(OWN_SPRITE);
        }
        (!project.sprite).then_some(NO_SPRITE)
    }

    /// Queues a mutant run of `head` on `branch` when the range from `fork`
    /// changes a test path. `changed` holds the paths of the range. It
    /// returns what the push answer says of the gate, or `None` with no
    /// gate or no changed test.
    pub(super) async fn queue_gate(
        &self,
        project: &Project,
        branch: &str,
        head: &str,
        fork: &str,
        changed: &[&str],
    ) -> Option<Value> {
        let gate = self.live_gate()?;
        let tests: Vec<String> = changed
            .iter()
            .filter(|path| mutant_plan::is_test_path(path))
            .map(|path| (*path).to_owned())
            .collect();
        if tests.is_empty() {
            return None;
        }
        if let Some(why) = self.unmeasured(project) {
            return Some(json!({"state": "off", "note": why}));
        }
        let git = self.shared_git(project);
        let files = match tree_files(&git, head).await {
            Ok(tree) => mutant_plan::mutate_set(changed, &tree),
            Err(why) => {
                tracing::warn!(%why, "the mutant gate did not read the tree of the head");
                Vec::new()
            }
        };
        let run = NewMutantRun {
            project: project.name.clone(),
            branch: branch.to_owned(),
            head: head.to_owned(),
            fork: fork.to_owned(),
            files,
            tests,
        };
        match gate.stores.queue_mutant_run(&run, now_ms()) {
            Ok(id) => {
                gate.wake.notify_one();
                Some(json!({
                    "run": id,
                    "state": "measuring",
                    "note": "the branch changes tests, so the mutant gate measures them in the \
                             background. Do not wait for it: open the PR and go on. You wake \
                             only when the tests show no gain",
                }))
            }
            Err(error) => {
                tracing::warn!(%error, "the mutant gate did not queue a run");
                None
            }
        }
    }

    /// What `open_pr` does on `branch` at `head`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) async fn pr_gate_of(
        &self,
        project: &Project,
        branch: &str,
        head: &str,
    ) -> Result<PrGate, AgentError> {
        let Some(gate) = self.live_gate() else {
            return Ok(PrGate::PLAIN);
        };
        if let Some(why) = self.unmeasured(project) {
            let says = self
                .range_changes_tests(project, head)
                .await
                .then(|| format!("Mutant gate: {why}."));
            return Ok(PrGate::Open { run: None, says });
        }
        let run = gate.stores.latest_mutant_run(&project.name, branch)?;
        if let Some(run) = run.as_ref().filter(|run| run.head != head)
            && self.range_changes_tests(project, head).await
        {
            return Ok(PrGate::Refuse(format!(
                "{branch} moved after the mutant gate measured {}, and it changes tests. Push it \
                 with propose_branch, so the gate measures its head",
                short(&run.head)
            )));
        }
        Ok(pr_gate(run.as_ref(), head))
    }

    /// Whether the range from the fork point of `head` with the base to
    /// `head` changes a test path. A git error gives `true`, so the gate
    /// does not open on a fault.
    async fn range_changes_tests(&self, project: &Project, head: &str) -> bool {
        let git = self.shared_git(project);
        let Some(base) = super::base_of(&git, project).await else {
            return true;
        };
        let base = format!("refs/remotes/origin/{base}");
        let Ok(fork) = git.ok(&["merge-base", &base, head], false).await else {
            return true;
        };
        git.bytes(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            fork.trim(),
            head,
        ])
        .await
        .map_or(true, |raw| {
            raw.split(|b| *b == 0)
                .filter_map(|part| std::str::from_utf8(part).ok())
                .any(mutant_plan::is_test_path)
        })
    }

    /// Records that the agent opened the PR of the run `id` at `url`.
    pub(super) fn gate_opened(&self, id: i64, url: &str) {
        if let Some(gate) = &self.gate
            && let Err(error) = gate.stores.mark_mutant_run_opened(id, url, Opener::Agent)
        {
            tracing::warn!(%error, "the mutant gate did not record the PR");
        }
    }

    /// Writes the verdict of the run `id` over the line of the gate in the
    /// open PR of its branch. It calls no model. Only a draft that the agent
    /// opened changes, and only while the line is there. A failure is a line
    /// in the log: the mutant log holds the verdict anyway.
    pub async fn tell_pr(&self, id: i64) {
        match self.try_tell_pr(id).await {
            Ok(true) => tracing::info!(run = id, "the PR states the mutant verdict"),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(run = id, %error, "the PR does not state the mutant verdict");
            }
        }
    }

    /// Whether the PR of the run `id` got a new line.
    async fn try_tell_pr(&self, id: i64) -> Result<bool, AgentError> {
        let Some(gate) = &self.gate else {
            return Ok(false);
        };
        let Some(run) = gate.stores.mutant_run(id)? else {
            return Ok(false);
        };
        let Some(line) = verdict_line(&run) else {
            return Ok(false);
        };
        let Some(number) = gate.pr_of(&run)? else {
            return Ok(false);
        };
        let project = self.project(&run.project)?;
        let path = format!("/repos/{}/pulls/{number}", project.repo);
        let pull = get_json(self, project, path.clone(), &[]).await?;
        // zerg refuses the write to any other PR.
        if pull["state"] != "open" || pull["draft"] != true {
            return Ok(false);
        }
        let body = pull["body"].as_str().unwrap_or_default();
        let Some(body) = with_line(body, &super::redact(self, &line)) else {
            return Ok(false);
        };
        write_json(self, project, "PATCH", path, &json!({"body": body})).await?;
        Ok(true)
    }

    /// The newest run of each branch of `project`, for `project_status`.
    pub(super) fn gate_status(&self, project: &Project) -> Option<Value> {
        let gate = self.live_gate()?;
        let runs = match gate.stores.mutant_runs(Some(&project.name), 200) {
            Ok(runs) => runs,
            Err(error) => return Some(json!({"error": error.to_string()})),
        };
        let mut seen = BTreeSet::new();
        let latest: Vec<Value> = runs
            .iter()
            .filter(|run| seen.insert(run.branch.clone()))
            .map(run_json)
            .collect();
        Some(json!(latest))
    }

    /// Opens the branch of the run `id` as a PR for the owner, though the
    /// gate found no gain. Only the newest run of the branch opens, and
    /// only when it ended `no_gain` at the head that the branch holds. The
    /// title is the subject of the head commit. The body states the
    /// verdict. Returns the URL of the PR.
    ///
    /// # Errors
    ///
    /// Returns why the run does not open.
    pub async fn open_anyway(&self, id: i64) -> Result<String, String> {
        let gate = self
            .gate
            .as_ref()
            .ok_or_else(|| String::from("the mutant gate is off"))?;
        let error = |e: AgentError| e.to_string();
        let run = gate
            .stores
            .mutant_run(id)
            .map_err(error)?
            .ok_or_else(|| format!("there is no mutant run {id}"))?;
        if let Some(url) = &run.pr_url {
            return Err(format!("run {id} opened {url} already"));
        }
        let latest = gate
            .stores
            .latest_mutant_run(&run.project, &run.branch)
            .map_err(error)?;
        if latest.as_ref().is_some_and(|latest| latest.id != run.id) {
            return Err(format!(
                "a newer run of {} replaces run {id}. Open the branch from its run",
                run.branch
            ));
        }
        if run.state != RunState::Done || run.verdict.as_deref() != Some("no_gain") {
            return Err(format!("run {id} is not a no-gain run"));
        }
        let project = self.project(&run.project).map_err(error)?.clone();
        let git = self.shared_git(&project);
        let pushed = git
            .ok(
                &[
                    "rev-parse",
                    "--verify",
                    "-q",
                    &format!("refs/remotes/origin/{}", run.branch),
                ],
                false,
            )
            .await?;
        if pushed.trim() != run.head {
            return Err(format!("{} moved after run {id}", run.branch));
        }
        let title = git
            .ok(&["log", "-1", "--format=%s", &run.head], false)
            .await?;
        let message = git
            .ok(&["log", "-1", "--format=%b", &run.head], false)
            .await?;
        let body = format!(
            "{}\n\nMutant gate: no gain. {}. The owner opened it anyway.\n\nSurvivors:\n{}",
            message.trim(),
            counts(&run),
            survivors(&run)
        );
        #[cfg(feature = "change-review")]
        let body = match self.stamp_of(&project, &run.branch, &run.head) {
            Some(says) => format!("{body}\n\n{says}"),
            None => body,
        };
        let opened = super::post_pr(
            self,
            &project,
            &run.branch,
            &super::redact(self, title.trim()),
            &super::redact(self, body.trim()),
        )
        .await
        .map_err(error)?;
        let url = opened["url"]
            .as_str()
            .ok_or_else(|| String::from("GitHub sent no PR URL"))?
            .to_owned();
        gate.stores
            .mark_mutant_run_opened(id, &url, Opener::Owner)
            .map_err(error)?;
        #[cfg(feature = "change-review")]
        self.reviews_opened(&project, &run.branch, &url);
        Ok(url)
    }
}

/// The commit of the old arm of `run`: the head, with each changed test path
/// as the fork point has it. The checkout and its index stay as they are.
///
/// # Errors
///
/// Returns why git did not build it.
pub(super) async fn old_commit(git: &Git, run: &MutantRun) -> Result<String, String> {
    let index = TempIndex::new(&git.meta_dir, "lg-mutants.index");
    let arm = git.with_index(index.path().to_path_buf());
    arm.ok(&["read-tree", &run.head], false).await?;
    for path in &run.tests {
        put_back(&arm, &run.fork, path).await?;
    }
    let tree = arm.ok(&["write-tree"], false).await?;
    let commit = arm
        .ok(
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                &run.head,
                "-m",
                "The old tests",
            ],
            false,
        )
        .await?;
    Ok(commit.trim().to_owned())
}

/// One arm of a mutant run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    /// The tests of the branch.
    New,
    /// The tests of the fork point.
    Old,
}

impl Arm {
    /// The name of the arm in its folders.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Old => "old",
        }
    }
}

/// Puts `path` in the index of `arm` as `fork` has it. When `fork` has no
/// such file, an added Rust file becomes empty, so a `mod` line of the
/// branch still finds its file and the old arm builds. A bench file goes,
/// because an empty bench with its own `main` does not build.
async fn put_back(arm: &Git, fork: &str, path: &str) -> Result<(), String> {
    let entry = arm.bytes(&["ls-tree", "-z", fork, "--", path]).await?;
    let entry = String::from_utf8_lossy(&entry);
    // `<mode> <type> <id>\t<path>`.
    let meta = entry.split('\t').next().unwrap_or_default();
    match meta.split(' ').collect::<Vec<_>>().as_slice() {
        [mode, "blob", id] => {
            arm.ok(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("{mode},{id},{path}"),
                ],
                false,
            )
            .await?;
        }
        _ if Path::new(path).extension().is_some_and(|ext| ext == "rs")
            && !path.split('/').any(|part| part == "benches") =>
        {
            let empty = arm.ok(&["hash-object", "-w", "/dev/null"], false).await?;
            arm.ok(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{},{path}", empty.trim()),
                ],
                false,
            )
            .await?;
        }
        _ => {
            arm.ok(&["update-index", "--force-remove", "--", path], false)
                .await?;
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[cfg(test)]
pub mod tests;
