//! The review of a branch before its PR (ADR `fresh-eyes-before-a-pr`).
//!
//! `review_change` reads the pushed head of a branch. Four reviewers with a
//! fresh context read the change, each from its own angle
//! ([`reviewers`]), while `eg risk` ranks it against the past changes of
//! the repository ([`risk`]). The agent checks the findings, fixes what is
//! real, pushes and asks again, for three rounds at most.
//!
//! `open_pr` asks the kernel [`littleguy_core::change_review::pr_step`]
//! whether the branch may open, and code writes the risk and the findings of
//! the last review into the body ([`stamp`]). No model writes that part, so
//! an agent cannot leave it out.
//!
//! A finding never holds a PR back. Only the author has read the whole
//! task, so the author decides, and the PR shows what the reviewers said.
//! A reviewer or an `eg` that fails is a line in the PR, never a dead end.

pub mod reviewers;
pub mod risk;
pub mod stamp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, AgentModel, FnTool, Tool, ToolEffect};
use littleguy_core::Project;
use littleguy_core::change_review::{MAX_ROUNDS, Step, may_review, pr_step};
use littleguy_stores::SqliteStores;
use littleguy_stores::change_reviews::{ChangeReview, NewChangeReview};
use serde_json::{Value, json};

use self::reviewers::{Angle, Reads, Report};
use self::risk::Risk;
use super::{Projects, needed_base, needed_topic, redact, refuse, text};

/// What a review needs: the store of the rounds, the model of the reviewers
/// and the binary of egregore.
#[derive(Clone)]
pub struct Reviews {
    /// The store of the rounds.
    pub stores: Arc<SqliteStores>,
    /// The model of the reviewers.
    pub model: Arc<dyn AgentModel>,
    /// Finds the binary `eg` at each review, because zerg can install it
    /// after `lg` started. `None` leaves the risk unmeasured.
    pub find_eg: fn() -> Option<PathBuf>,
}

impl std::fmt::Debug for Reviews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reviews").finish_non_exhaustive()
    }
}

/// A kept review, with its two parts read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    /// The commit that the review read.
    pub head: String,
    /// The round on its branch, from 1.
    pub round: u32,
    /// The risk of the change. `None` with `risk = false`.
    pub risk: Option<Risk>,
    /// The reports of the reviewers.
    pub reports: Vec<Report>,
}

impl Read {
    /// The review of `row`. A part that this build cannot read is a part
    /// that failed, so a row of another version holds no PR back.
    fn of(row: &ChangeReview) -> Self {
        Self {
            head: row.head.clone(),
            round: row.round,
            risk: serde_json::from_str(&row.risk).unwrap_or_else(|_| {
                Some(Risk::Unmeasured(String::from(
                    "the kept result does not read",
                )))
            }),
            reports: serde_json::from_str(&row.angles).unwrap_or_default(),
        }
    }

    /// Whether each reviewer gave an answer.
    fn whole(&self) -> bool {
        self.reports.len() == Angle::ALL.len()
            && self.reports.iter().all(|report| report.failed.is_none())
    }
}

/// What `open_pr` does on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrReview {
    /// Open it, with this text under the body.
    Open(Option<String>),
    /// Do not open it, for this reason.
    Refuse(String),
}

/// The reviews that count for a PR of a branch, the newest first: its open
/// rounds, or the review of the same head that an earlier PR closed.
fn rounds(
    stores: &SqliteStores,
    project: &Project,
    branch: &str,
    head: &str,
) -> Result<Vec<ChangeReview>, AgentError> {
    let open = stores.open_change_reviews(&project.name, branch)?;
    if !open.is_empty() {
        return Ok(open);
    }
    let last = stores.last_change_review(&project.name, branch)?;
    Ok(last.into_iter().filter(|row| row.head == head).collect())
}

/// The most time that a review may wait for another one of its branch and
/// still start its own. Past it, the ten minutes that the engine gives a
/// tool call would end first.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// A git folder and a branch in it.
type BranchKey = (PathBuf, String);

/// One lock per branch under review. It is static, because a config reload
/// builds new [`Projects`] while a review runs.
static RUNNING: LazyLock<Mutex<HashMap<BranchKey, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

/// The turn of one review on `branch`. Conversations share the branches, and
/// two reviews at once would read the same rounds, pay twice and pass the
/// last round.
async fn turn(meta_dir: &Path, branch: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(
            running
                .entry((meta_dir.to_owned(), branch.to_owned()))
                .or_default(),
        )
    };
    lock.lock_owned().await
}

fn count(rows: &[ChangeReview]) -> u32 {
    u32::try_from(rows.len()).unwrap_or(u32::MAX)
}

impl Projects {
    /// The tools with the review of a branch before its PR.
    #[must_use]
    pub fn with_reviews(mut self, reviews: Reviews) -> Self {
        self.reviews = Some(reviews);
        self
    }

    /// The reviews, when `[projects.review]` is on.
    fn live_reviews(&self) -> Option<&Reviews> {
        self.reviews.as_ref().filter(|_| self.config.review.on)
    }

    /// What `open_pr` does on `branch` at `head`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn pr_review_of(
        &self,
        project: &Project,
        branch: &str,
        head: &str,
    ) -> Result<PrReview, AgentError> {
        let Some(reviews) = self.live_reviews() else {
            return Ok(PrReview::Open(None));
        };
        let rows = rounds(&reviews.stores, project, branch, head)?;
        let reviewed = rows.iter().find(|row| row.head == head);
        let step = pr_step(count(&rows), reviewed.is_some());
        Ok(match (step, reviewed.or_else(|| rows.first())) {
            (Step::Open | Step::OpenStale, Some(row)) => {
                PrReview::Open(Some(redact(self, &stamp::text(&Read::of(row), head))))
            }
            (Step::ReviewAgain, _) => PrReview::Refuse(format!(
                "{branch} moved after its last review. Call review_change again, so the \
                 reviewers read the head that you want to open"
            )),
            _ => PrReview::Refuse(format!(
                "no reviewer read {branch}. Call review_change first, check each finding, and \
                 push what you fix"
            )),
        })
    }

    /// The risk and the findings of the last review of `branch`, for a PR
    /// that the owner opens. It never refuses.
    #[cfg(feature = "mutants")]
    pub(super) fn stamp_of(&self, project: &Project, branch: &str, head: &str) -> Option<String> {
        let reviews = self.live_reviews()?;
        let row = reviews
            .stores
            .last_change_review(&project.name, branch)
            .ok()??;
        Some(redact(self, &stamp::text(&Read::of(&row), head)))
    }

    /// Closes the rounds of `branch`: the PR at `url` holds them now.
    pub(super) fn reviews_opened(&self, project: &Project, branch: &str, url: &str) {
        if let Some(reviews) = &self.reviews
            && let Err(error) = reviews
                .stores
                .close_change_reviews(&project.name, branch, url)
        {
            tracing::warn!(%error, "the reviews of the branch did not record its PR");
        }
    }

    /// Reviews the pushed head of the branch of `topic`.
    async fn review_change(&self, project: &Project, topic: &str) -> Result<Value, AgentError> {
        let reviews = self
            .live_reviews()
            .ok_or_else(|| refuse("the owner turned the review off. Open the PR with open_pr"))?;
        let git = self.shared_git(project);
        let branch = self.branch(topic);
        let asked = tokio::time::Instant::now();
        let _turn = turn(&git.meta_dir, &branch).await;
        let waited = asked.elapsed();
        let head = self.pushed_head(&git, &branch).await?;
        let rows = rounds(&reviews.stores, project, &branch, &head)?;
        // The same head gets the same review back. Only a reviewer that
        // failed brings a new round.
        if let Some(row) = rows.iter().find(|row| row.head == head) {
            let kept = Read::of(row);
            if kept.whole() || !may_review(count(&rows)) {
                return Ok(answer(&branch, &kept));
            }
        }
        if !may_review(count(&rows)) {
            return Err(refuse(format!(
                "{branch} had {MAX_ROUNDS} rounds of review. Open the PR now. When a big bug is \
                 left, file it as an issue"
            )));
        }
        if waited > MAX_WAIT {
            return Err(refuse(format!(
                "this call waited for another review of {branch}, which does not cover its \
                 head. Call review_change again"
            )));
        }
        let base = format!("refs/remotes/origin/{}", needed_base(&git, project).await?);
        let fork = git
            .ok(&["merge-base", &base, &head], false)
            .await
            .map_err(|_| refuse(format!("{branch} shares no commit with its base")))?;
        let fork = fork.trim();
        let reads = Reads {
            git: &git,
            secrets: &self.secrets,
            fork,
            head: &head,
        };
        let brief = reads.brief().await.map_err(refuse)?;
        let model = reviews.model.as_ref();
        let measure = async {
            if self.config.review.risk {
                Some(
                    risk::measure((reviews.find_eg)().as_deref(), &git.meta_dir, fork, &head).await,
                )
            } else {
                None
            }
        };
        let read = |angle| reads.review(model, angle, &brief);
        let (risk, a, b, c, d) = tokio::join!(
            measure,
            read(Angle::Correctness),
            read(Angle::Tests),
            read(Angle::Safety),
            read(Angle::Fit),
        );
        let reports = [a, b, c, d];
        let json = |value: serde_json::Result<String>| value.map_err(|e| refuse(e.to_string()));
        let row = reviews.stores.add_change_review(&NewChangeReview {
            project: &project.name,
            branch: &branch,
            head: &head,
            fork,
            risk: &json(serde_json::to_string(&risk))?,
            angles: &json(serde_json::to_string(&reports))?,
            at_ms: jiff::Timestamp::now().as_millisecond(),
        })?;
        Ok(answer(&branch, &Read::of(&row)))
    }
}

/// What the agent hears of a review.
fn answer(branch: &str, read: &Read) -> Value {
    let found: usize = read.reports.iter().map(|r| r.findings.len()).sum();
    let left = MAX_ROUNDS.saturating_sub(read.round);
    let next = if read.reports.iter().all(|report| report.failed.is_some()) {
        "no reviewer answered. Call review_change again, or open the PR: it says that nobody \
         reviewed the change"
    } else if found == 0 {
        "open the PR with open_pr. The risk and this review go into its body"
    } else if left == 0 {
        "this was the last round. Check each finding, fix what is real, push, and open the PR. \
         File a big bug that you leave as an issue"
    } else {
        "a reviewer can be wrong: check each finding in the code. Fix what is real, push with \
         propose_branch and call review_change again. For a finding that you leave, say why in \
         the body of the PR. With nothing to fix, open the PR"
    };
    json!({
        "branch": branch,
        "head": read.head,
        "round": read.round,
        "rounds_left": left,
        "risk": read.risk,
        "reviewers": read.reports,
        "next": next,
    })
}

/// `review_change`, when the reviews are on.
#[must_use]
pub fn review_change(projects: &Arc<Projects>) -> Option<Arc<dyn Tool>> {
    projects.live_reviews()?;
    let shared = Arc::clone(projects);
    Some(
        FnTool::new(
            "review_change",
            "Review a branch that you pushed with propose_branch, before open_pr. Four reviewers \
             that did not see your work read the change, for correctness, tests, safety and fit \
             with the repository, and `eg risk` ranks it against past changes. It takes a few \
             minutes. open_pr refuses a branch whose head has no review, for three rounds at \
             most, and writes the risk and the open findings into the PR body itself.",
            json!({
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "topic": {"type": "string", "description": "The topic of the pushed branch."},
                },
                "required": ["project", "topic"],
            }),
            move |input| {
                let projects = Arc::clone(&shared);
                async move {
                    let project = projects.project(text(&input, "project")?)?.clone();
                    let topic = needed_topic(&input)?;
                    projects.review_change(&project, topic).await
                }
            },
        )
        .effect(ToolEffect::ReadOnly)
        .idempotent()
        .label(labels::UNTRUSTED_INPUT)
        .shared(),
    )
}

#[cfg(test)]
mod tests;
