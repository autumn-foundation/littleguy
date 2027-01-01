//! Projects: checkouts that the assistant codes in (ADR
//! `coding-in-a-project`). Feature `projects`.
//!
//! A project is a repository that the account of the owner reaches, or a
//! git proxy ([`login`]). The daemon clones and fetches it into
//! `<dir>/<name>`, with its git folder at `<dir>/.git/<name>`, outside the
//! checkout. The model reads and edits the files of the checkout through the
//! daemon, pushes a branch under `lg/<agent>/` and opens a PR, as a draft
//! unless the owner set `ready_prs` on the project. No tool merges, marks
//! ready, deletes a branch or pushes another one.
//!
//! A tick may change a project only when the owner set `unattended = true`
//! on it ([`crate::ticks::ProjectTicks`]).
//!
//! A project with `sprite = true` keeps its work tree on a project Sprite
//! of its own, which zerg holds ([`sprite`], ADR
//! `a-project-runs-on-its-own-sprite`). Then `lg` keeps only its git
//! folder. The kernel [`littleguy_core::project_sprite::route`] picks where
//! each call runs.

#[cfg(feature = "change-review")]
pub mod change_review;
#[cfg(any(feature = "sandbox", feature = "project-sprite"))]
pub mod code;
pub mod files;
#[cfg(feature = "mutants")]
pub mod gate;
pub mod git;
#[cfg(feature = "house-rules")]
pub mod house_rules;
pub mod issues;
pub mod job_log;
#[cfg(feature = "sandbox")]
pub mod local;
pub mod login;
pub mod no_change;
pub mod reviews;
pub mod secret_scan;
#[cfg(feature = "project-sprite")]
pub mod sprite;
#[cfg(all(feature = "project-sprite", feature = "jobs"))]
pub mod sprite_jobs;
#[cfg(feature = "mutants")]
pub mod sprite_mutants;
#[cfg(feature = "subthreads")]
pub mod threads;
#[cfg(feature = "project-sprite")]
pub mod zerg;

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolEffect};
pub use littleguy_core::branch_topic::{MAX_TOPIC, is_topic};
use littleguy_core::project_sprite::Route;
use littleguy_core::ref_clash::refs_clash;
use littleguy_core::refusal::{answered, as_refusal, as_unsure, unsure};
use littleguy_core::{Project, ProjectsConfig};
use littleguy_tools::api::{ApiAnswer, ApiCall, ProviderApi};
use serde_json::{Value, json};

use self::git::Git;
use self::login::Logins;
use self::secret_scan::SecretScan;
use crate::patches::edit::{self, Edit};

/// The most characters of a diff that a tool returns.
const MAX_DIFF_CHARS: usize = 60_000;

/// The most file names that `propose_branch` returns.
const MAX_LISTED_FILES: usize = 200;

/// The most characters of a file name that a tool returns.
const MAX_NAME_CHARS: usize = 300;

/// The most pages of 100 check runs that `project_checks` reads.
const MAX_CHECK_PAGES: usize = 10;

/// The most failed check runs whose annotations and log `project_checks`
/// reads.
const MAX_FAILED_CHECKS: usize = 8;

/// The most annotations of one failed check run that `project_checks`
/// returns.
const MAX_ANNOTATIONS: usize = 20;

/// The most characters of the tail of one job log that `project_checks`
/// returns. It arrives cut to its last 64 KiB.
const MAX_LOG_CHARS: usize = 12_000;

/// The most characters of one annotation or check summary.
const MAX_NOTE_CHARS: usize = 2_000;

/// The folder of the checkouts, shared with the daemon. The daemon learns
/// the folder of its config file after it builds the tools, so the tools
/// read the folder at each call.
#[derive(Debug, Clone, Default)]
pub struct Dir(Arc<std::sync::RwLock<PathBuf>>);

impl Dir {
    /// A folder that holds `path`. The daemon starts from the default and
    /// sets it, so only tests build one this way.
    #[cfg(test)]
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self(Arc::new(std::sync::RwLock::new(path)))
    }

    /// Points the folder at `path`.
    pub fn set(&self, path: PathBuf) {
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = path;
    }

    /// The folder.
    #[must_use]
    pub fn get(&self) -> PathBuf {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// What the project tools share.
#[derive(Clone)]
pub struct Projects {
    /// The section of the config.
    pub config: ProjectsConfig,
    /// The folder of the checkouts.
    pub dir: Dir,
    /// The name of the agent, which names its branches.
    pub agent: String,
    /// How each git call signs in to its remote.
    logins: Logins,
    /// San Mateo, for the PRs.
    pub api: Arc<dyn ProviderApi>,
    /// The values of the house keys. A branch that holds one is refused.
    pub secrets: Arc<Vec<String>>,
    /// The mutant gate of a branch that changes tests, when it is on.
    #[cfg(feature = "mutants")]
    gate: Option<gate::Gate>,
    /// The review of a branch before its PR, when the daemon gave one.
    #[cfg(feature = "change-review")]
    reviews: Option<change_review::Reviews>,
    /// The client of the project Sprites, when a project has one.
    #[cfg(feature = "project-sprite")]
    zerg: Option<Arc<zerg::Zerg>>,
    /// The runs of the ops of a person. A write of another run needs the
    /// switch of its project. `None` takes each run as watched: the tick
    /// rule is then off, and the engine keeps each tick read-only.
    attended: Option<Arc<crate::ticks::Attended>>,
    /// The rules of the repositories, for the results of the tools.
    #[cfg(feature = "house-rules")]
    pub house_rules: Option<Arc<house_rules::HouseRules>>,
    /// The store of the no-change verdicts (ADR `no-change-is-a-pass`).
    /// Without it, `no_change_needed` is not offered.
    verdicts: Option<Arc<littleguy_stores::SqliteStores>>,
    /// The conversation that these tools belong to. Without it, the
    /// assistant has one conversation.
    #[cfg(feature = "subthreads")]
    conversation: Option<threads::Conversation>,
}

impl std::fmt::Debug for Projects {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Projects")
            .field("dir", &self.dir)
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

/// A refusal of a call that changed nothing outside the git folder of `lg`.
/// A failure after an effect is an [`unsure`] one.
fn refuse(message: impl Into<String>) -> AgentError {
    littleguy_core::refusal::refused(message)
}

/// The agent that an MCP token of zerg names: `zmcp.<agent>.<mac>`.
#[must_use]
pub fn agent_of_token(token: &str) -> Option<String> {
    let rest = token.trim().strip_prefix("zmcp.")?;
    let (agent, mac) = rest.split_once('.')?;
    (!mac.is_empty()
        && !agent.is_empty()
        && agent
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then(|| agent.to_owned())
}

impl Projects {
    /// The tools of `config` with the sign-in of `logins`. `None` when
    /// neither names an agent.
    #[must_use]
    pub fn new(
        config: ProjectsConfig,
        dir: Dir,
        logins: impl Into<Logins>,
        api: Arc<dyn ProviderApi>,
        secrets: Vec<String>,
    ) -> Option<Self> {
        let logins = logins.into();
        let agent = logins.agent(&config)?;
        #[cfg(feature = "project-sprite")]
        let zerg = config
            .any_sprite()
            .then(|| match zerg::Zerg::new(&config.git_url, logins.proxy_token().to_owned()) {
                Ok(zerg) => Some(Arc::new(zerg)),
                Err(error) => {
                    tracing::warn!(%error, "no project Sprite answers: the client of zerg did not start");
                    None
                }
            })
            .flatten();
        Some(Self {
            config,
            dir,
            agent,
            logins,
            api,
            secrets: Arc::new(secrets),
            #[cfg(feature = "mutants")]
            gate: None,
            #[cfg(feature = "change-review")]
            reviews: None,
            #[cfg(feature = "project-sprite")]
            zerg,
            attended: None,
            #[cfg(feature = "house-rules")]
            house_rules: None,
            verdicts: None,
            #[cfg(feature = "subthreads")]
            conversation: None,
        })
    }

    /// The tools, with `zerg` as the client of the project Sprites.
    #[cfg(all(test, feature = "project-sprite"))]
    #[must_use]
    pub fn with_zerg(mut self, zerg: zerg::Zerg) -> Self {
        self.zerg = Some(Arc::new(zerg));
        self
    }

    /// The tools, with the runs of the ops of a person. A project write of
    /// another run then needs the switch of its project.
    #[must_use]
    pub fn with_attended(mut self, attended: Arc<crate::ticks::Attended>) -> Self {
        self.attended = Some(attended);
        self
    }

    /// The tools, with the rules of each repository in their results (ADR
    /// `a-repository-brings-its-rules`).
    #[cfg(feature = "house-rules")]
    #[must_use]
    pub fn with_house_rules(mut self, rules: Arc<house_rules::HouseRules>) -> Self {
        self.house_rules = Some(rules);
        self
    }

    /// `text`, the description of a tool where work on a project starts,
    /// with what `lg` says about the rules of a repository.
    #[cfg(feature = "house-rules")]
    fn told_rules(&self, text: String) -> String {
        match self.house_rules {
            Some(_) => format!("{text} {}", house_rules::TOLD),
            None => text,
        }
    }

    /// `text` as it is: this build has no rules of a repository.
    #[cfg(not(feature = "house-rules"))]
    const fn told_rules(&self, text: String) -> String {
        let _ = self;
        text
    }

    /// Whether a person watches the run `run`.
    fn watched(&self, run: &str) -> bool {
        self.attended
            .as_ref()
            .is_none_or(|attended| attended.named(run))
    }

    /// Where a call of a project tool on `project` runs (ADR
    /// `a-project-runs-on-its-own-sprite`). `run` is the run of a write,
    /// or `None` for a read. A tool with `sprite_only` exists only on a
    /// project Sprite.
    fn route(
        &self,
        project: &Project,
        run: Option<&str>,
        sprite_only: bool,
    ) -> Result<Route, AgentError> {
        let sprites: Vec<bool> = self.config.projects.iter().map(|p| p.sprite).collect();
        let on: Vec<bool> = self.config.projects.iter().map(|p| p.unattended).collect();
        let place = self
            .config
            .projects
            .iter()
            .position(|p| p.name == project.name)
            .unwrap_or(usize::MAX);
        let attended = run.is_none_or(|run| self.watched(run));
        match littleguy_core::project_sprite::route(
            &sprites,
            &on,
            place,
            attended,
            run.is_some(),
            sprite_only,
        ) {
            Route::Refuse if !attended && !project.unattended => Err(refuse(format!(
                "{} is off for runs that no person watches. The owner turns it on with \
                 `unattended = true` on the project",
                project.name
            ))),
            Route::Refuse if sprite_only && !project.sprite => Err(refuse(format!(
                "{} has no project Sprite, so this works only in a project with \
                 `sprite = true`. The owner sets it up on the Projects page of zerg",
                project.name
            ))),
            Route::Refuse => Err(refuse(format!("`{}` is not a project", project.name))),
            Route::Sprite(place) => {
                // The conversations share the work tree of a project Sprite.
                #[cfg(feature = "subthreads")]
                if run.is_some() {
                    self.hold(project)?;
                }
                Ok(Route::Sprite(place))
            }
            route @ Route::Local => Ok(route),
        }
    }

    /// Checks that a call on `project` of the run in `ctx` goes to its
    /// project Sprite. `writes` marks a project write.
    #[cfg(feature = "project-sprite")]
    fn sprite_route(
        &self,
        project: &Project,
        ctx: &autumn_harvest_agent::ToolContext,
        writes: bool,
    ) -> Result<(), AgentError> {
        let run = writes.then(|| ctx.run_id.as_str());
        match self.route(project, run, true)? {
            Route::Sprite(_) => Ok(()),
            Route::Local | Route::Refuse => {
                Err(refuse(format!("{} has no project Sprite", project.name)))
            }
        }
    }

    /// Whether a call on `project` goes to its project Sprite. `run` is the
    /// run of a write, or `None` for a read.
    fn on_sprite(&self, project: &Project, run: Option<&str>) -> Result<bool, AgentError> {
        match self.route(project, run, false)? {
            Route::Sprite(_) => Ok(cfg!(feature = "project-sprite")),
            Route::Local | Route::Refuse => Ok(false),
        }
    }

    /// `text` with the value of each house key hidden.
    #[cfg(feature = "mutants")]
    #[must_use]
    pub fn redact_text(&self, text: &str) -> String {
        redact(self, text)
    }

    /// The tools with `config` in place of their own.
    #[cfg(all(test, feature = "mutants"))]
    #[must_use]
    pub fn with_config(mut self, config: ProjectsConfig) -> Self {
        self.config = config;
        self
    }

    /// The tools with the mutant gate (ADR `a-test-proves-its-kills`).
    #[cfg(feature = "mutants")]
    #[must_use]
    pub fn with_gate(mut self, gate: gate::Gate) -> Self {
        self.gate = Some(gate);
        self
    }

    /// The project named `name`.
    fn project(&self, name: &str) -> Result<&Project, AgentError> {
        self.config.project(name).ok_or_else(|| {
            let names: Vec<&str> = self
                .config
                .projects
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            refuse(format!(
                "`{name}` is not a project. The projects: {}",
                names.join(", ")
            ))
        })
    }

    /// The git of the checkout of `project` that this conversation writes.
    fn git(&self, project: &Project) -> Git {
        #[cfg(feature = "subthreads")]
        if !project.sprite || self.owns(project) {
            let (work_tree, meta_dir) = self.place(project);
            let git = self.git_at(project, work_tree, meta_dir);
            #[cfg(feature = "project-sprite")]
            if self.owns(project) {
                return git.of_seat(self.seat());
            }
            return git;
        }
        self.shared_git(project)
    }

    /// The git of the main checkout of `project`. It holds the objects and
    /// the refs of each conversation, and it outlives a side thread.
    fn shared_git(&self, project: &Project) -> Git {
        let dir = self.dir.get();
        // A project Sprite holds the work tree. Each git call runs in an
        // empty folder, which no file of the project reaches.
        let work_tree = if project.sprite {
            dir.join(".sprite").join(&project.name)
        } else {
            dir.join(&project.name)
        };
        self.git_at(project, work_tree, dir.join(".git").join(&project.name))
    }

    /// The git of `project` with these folders.
    fn git_at(&self, project: &Project, work_tree: PathBuf, meta_dir: PathBuf) -> Git {
        Git::new(
            work_tree,
            meta_dir,
            self.config.remote_url(project),
            self.logins.login(project),
            &self.agent,
        )
    }

    /// The branch of `topic`.
    fn branch(&self, topic: &str) -> String {
        format!("lg/{}/{topic}", self.agent)
    }

    /// Whether `texts` hold a house key.
    fn holds_secret(&self, texts: &[&str]) -> bool {
        texts
            .iter()
            .any(|text| self.bytes_hold_secret(text.as_bytes()))
    }

    /// Whether `bytes` hold the value of a house key.
    fn bytes_hold_secret(&self, bytes: &[u8]) -> bool {
        secret_scan::holds(&self.secrets, bytes)
    }
}

/// One file that a tree changes from the fork point.
struct Change {
    /// The path, as git prints it.
    path: Vec<u8>,
    /// The id of the new blob. A deleted file has none.
    blob: Option<String>,
    /// Whether the new entry is a submodule: a commit, not a blob.
    submodule: bool,
}

/// The files that `tree` changes from `fork`. It reads the whole stdout of
/// git, with no cut, so each check sees every file.
async fn tree_changes(git: &Git, fork: &str, tree: &str) -> Result<Vec<Change>, AgentError> {
    let raw = git
        .bytes(&[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            // A `.gitmodules` in the tree must not hide a submodule.
            "--ignore-submodules=none",
            fork,
            tree,
        ])
        .await
        .map_err(refuse)?;
    let mut parts = raw.split(|b| *b == 0).filter(|part| !part.is_empty());
    let mut changes = Vec::new();
    while let Some(meta) = parts.next() {
        let bad = || refuse("git diff-tree printed an unknown line");
        // `:<old mode> <new mode> <old id> <new id> <status>`, then the path.
        let meta = std::str::from_utf8(meta).map_err(|_| bad())?;
        let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [_, new_mode, _, new_id, status] = fields.as_slice() else {
            return Err(bad());
        };
        let path = parts.next().ok_or_else(bad)?.to_vec();
        let blob = (!status.starts_with('D')).then(|| (*new_id).to_owned());
        changes.push(Change {
            path,
            blob,
            submodule: *new_mode == "160000",
        });
    }
    Ok(changes)
}

/// Whether `changes`, or `message`, hold the value of a house key, in a
/// file name or in a file. The scan reads every byte of each blob, by its
/// id, so no cut, no redaction and no odd file name hides a key. It reads
/// a blob in parts, so a large file does not fill the memory.
async fn tree_holds_secret(
    projects: &Projects,
    git: &Git,
    changes: &[Change],
    message: &str,
) -> Result<bool, AgentError> {
    if projects.holds_secret(&[message]) {
        return Ok(true);
    }
    // The names count too: a key in a file name is in the tree.
    if changes
        .iter()
        .any(|change| projects.bytes_hold_secret(&change.path))
    {
        return Ok(true);
    }
    for blob in changes.iter().filter_map(|change| change.blob.as_deref()) {
        if object_holds_secret(projects, git, "blob", blob).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the git object `id` of the type `kind` holds the value of a
/// house key. It reads the object in parts, and stops at the first key.
async fn object_holds_secret(
    projects: &Projects,
    git: &Git,
    kind: &str,
    id: &str,
) -> Result<bool, AgentError> {
    let mut scan = SecretScan::new(&projects.secrets);
    let mut found = false;
    git.parts(&["cat-file", kind, id], &mut |part| {
        found = scan.feed(part);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .await
    .map_err(refuse)?;
    Ok(found)
}

/// The empty tree of git. A commit with no parent changes it.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The first commit past `fork`, up to `head`, that holds the value of a
/// house key in its message, in a file name or in a file. `checked` are
/// the changes that [`tree_holds_secret`] already passed.
///
/// A push sends each of these commits, so a key that a later commit
/// removes still reaches the remote (issue #453). The scan also reads the
/// commits that a tracking ref holds. Such a ref can outlive its branch,
/// and then the push would publish the key again.
async fn commit_with_secret(
    projects: &Projects,
    git: &Git,
    fork: &str,
    head: &str,
    checked: &[Change],
) -> Result<Option<String>, AgentError> {
    let range = format!("{fork}..{head}");
    let commits = git
        .bytes(&["rev-list", "--reverse", "--topo-order", "--parents", &range])
        .await
        .map_err(refuse)?;
    let commits = String::from_utf8_lossy(&commits);
    let mut read: HashSet<String> = checked.iter().filter_map(|c| c.blob.clone()).collect();
    for line in commits.lines() {
        let mut ids = line.split(' ');
        let Some(commit) = ids.next() else { continue };
        // The raw commit holds the message and the names of the people.
        if object_holds_secret(projects, git, "commit", commit).await? {
            return Ok(Some(commit.to_owned()));
        }
        let mut changes = tree_changes(git, ids.next().unwrap_or(EMPTY_TREE), commit).await?;
        // A file that a merge takes from one parent is not new. That
        // parent is in this range too, or the remote has it.
        for parent in ids {
            let other: HashSet<Vec<u8>> = tree_changes(git, parent, commit)
                .await?
                .into_iter()
                .map(|change| change.path)
                .collect();
            changes.retain(|change| other.contains(&change.path));
        }
        // A submodule entry names a commit of another repository, so it
        // has no blob here. Its name still counts.
        for change in &mut changes {
            if change.submodule
                || change
                    .blob
                    .as_ref()
                    .is_some_and(|b| !read.insert(b.clone()))
            {
                change.blob = None;
            }
        }
        if tree_holds_secret(projects, git, &changes, "").await? {
            return Ok(Some(commit.to_owned()));
        }
    }
    Ok(None)
}

/// The description `text` of a project tool. With a project Sprite, it
/// also says where the tool runs there.
fn told(projects: &Projects, text: &str) -> String {
    #[cfg(feature = "project-sprite")]
    if projects.config.any_sprite() {
        return format!("{text} {}", sprite::WHERE);
    }
    let _ = projects;
    text.to_owned()
}

/// The text field `name` of `input`.
fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    littleguy_core::tool_args::text(input, name).map_err(refuse)
}

/// The refusal of `topic`, which is not a topic.
fn not_a_topic(topic: &str) -> AgentError {
    refuse(format!(
        "`{topic}` is not a topic. Use only ASCII letters, digits, `-`, `_`, `.` and `/`, \
         {MAX_TOPIC} characters at most. Do not put a `.` or `/` first, last or next to a \
         `.` or `/`. No part between `/` can end with `.lock`, in any case."
    ))
}

/// The topic of `input`, checked, when it has one.
fn topic_of(input: &Value) -> Result<Option<&str>, AgentError> {
    match input.get("topic").and_then(Value::as_str) {
        None => Ok(None),
        Some(topic) if is_topic(topic) => Ok(Some(topic)),
        Some(topic) => Err(not_a_topic(topic)),
    }
}

/// The topic of `input`, checked, for a tool that needs one. A missing
/// topic says so.
fn needed_topic(input: &Value) -> Result<&str, AgentError> {
    let topic = text(input, "topic")?;
    if is_topic(topic) {
        Ok(topic)
    } else {
        Err(not_a_topic(topic))
    }
}

/// `text` cut to `max` characters, with a note when it was cut.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\n[cut at {max} characters]", &text[..at]),
        None => text.to_owned(),
    }
}

/// What the state of a project Sprite says in place of its changed files.
const SPRITE_CHANGES_NOTE: &str = "the changes live on the project Sprite: call project_status \
     with this project to list them";

/// The ref that records the default branch of the remote.
const DEFAULT_REF: &str = "refs/remotes/origin/HEAD";

/// The base branch of a checkout from an older `lg`, which recorded no
/// default branch. That `lg` took `main` for each project with no `base`.
const OLD_BASE: &str = "main";

/// The base branch of `project`: its `base`, or the default branch that
/// the last sync recorded. `None` when neither names one yet.
async fn base_of(git: &Git, project: &Project) -> Option<String> {
    if project.base.is_some() {
        return project.base.clone();
    }
    let recorded = git
        .ok(&["symbolic-ref", "-q", DEFAULT_REF], false)
        .await
        .ok()
        .and_then(|name| {
            name.trim()
                .strip_prefix("refs/remotes/origin/")
                .map(str::to_owned)
        });
    if recorded.is_some() {
        return recorded;
    }
    let old = format!("refs/remotes/origin/{OLD_BASE}");
    git.ok(&["rev-parse", "--verify", "-q", &old], false)
        .await
        .ok()
        .map(|_| String::from(OLD_BASE))
}

/// [`base_of`], or the refusal of a project whose base is not known.
async fn needed_base(git: &Git, project: &Project) -> Result<String, AgentError> {
    base_of(git, project).await.ok_or_else(|| {
        refuse(format!(
            "the base branch of {} is not known yet. Call project_sync first",
            project.name
        ))
    })
}

/// The branch that HEAD names in `listed`, the output of `git ls-remote
/// --symref <url> HEAD`. Its line reads `ref: refs/heads/<branch>`, a tab
/// and `HEAD`.
fn default_branch(listed: &str) -> Option<&str> {
    listed.lines().find_map(|line| {
        let (target, name) = line.strip_prefix("ref: ")?.split_once('\t')?;
        (name == "HEAD")
            .then(|| target.strip_prefix("refs/heads/"))
            .flatten()
    })
}

/// The base branch for a sync: the `base` of `project`, or the default
/// branch of the remote. It asks at each sync, so a renamed default branch
/// needs no change of the config.
async fn remote_base(git: &Git, project: &Project) -> Result<String, AgentError> {
    if let Some(base) = &project.base {
        return Ok(base.clone());
    }
    let listed = git
        .ok(&["ls-remote", "--symref", &git.url, "HEAD"], true)
        .await
        .map_err(refuse)?;
    let branch = default_branch(&listed).ok_or_else(|| {
        refuse(format!(
            "{} names no default branch. An empty repository has none: push a first commit. \
             Or the owner sets `base` on the project",
            project.repo
        ))
    })?;
    // The name comes from the remote and goes into a refspec next.
    git.ok(
        &["check-ref-format", &format!("refs/heads/{branch}")],
        false,
    )
    .await
    .map_err(|_| {
        refuse(format!(
            "the default branch of {} has a bad name",
            project.repo
        ))
    })?;
    Ok(branch.to_owned())
}

/// The state of one project: whether it is checked out, its head, and the
/// files that changed.
async fn state(projects: &Projects, project: &Project) -> Result<Value, AgentError> {
    let git = projects.git(project);
    if !git.exists() {
        return Ok(json!({
            "project": project.name,
            "repo": project.repo,
            "base": project.base,
            "unattended": project.unattended,
        "ready_prs": project.ready_prs,
            "checked_out": false,
        }));
    }
    let head = git
        .ok(&["rev-parse", "--verify", "-q", "HEAD"], false)
        .await
        .unwrap_or_default();
    // The work tree of a project Sprite is not here. `project_status`
    // asks zerg for its changes.
    let status = if project.sprite {
        String::new()
    } else {
        git.ok(
            &["status", "--porcelain=v1", "--untracked-files=all"],
            false,
        )
        .await
        .map_err(refuse)?
    };
    // The changes of a project Sprite are unknown here, never empty: only
    // `project_status` with `project` asks zerg for them.
    let changed = if project.sprite {
        Value::Null
    } else {
        json!(status.lines().collect::<Vec<&str>>())
    };
    let base = base_of(&git, project).await;
    let ahead = match &base {
        Some(base) => {
            let range = format!("refs/remotes/origin/{base}..HEAD");
            git.ok(&["rev-list", "--count", &range], false)
                .await
                .unwrap_or_default()
        }
        None => String::new(),
    };
    let pushed = git
        .ok(
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=3)",
                &format!("refs/remotes/origin/lg/{}/", projects.agent),
            ],
            false,
        )
        .await
        .unwrap_or_default();
    let mut found = json!({
        "project": project.name,
        "repo": project.repo,
        "base": base,
        "unattended": project.unattended,
        "ready_prs": project.ready_prs,
        "sprite": project.sprite,
        "checked_out": true,
        "head": head.trim(),
        "commits_past_base": ahead.trim().parse::<u64>().unwrap_or(0),
        "changed": changed,
        "branches": pushed.lines().collect::<Vec<_>>(),
    });
    if project.sprite {
        found["changed_note"] = json!(SPRITE_CHANGES_NOTE);
    }
    #[cfg(feature = "subthreads")]
    {
        let threads = projects.threads_on(project);
        if !threads.is_empty() {
            found["side_threads_with_a_checkout"] = json!(threads);
        }
    }
    Ok(found)
}

/// `project_status`: every project, or one with its diff.
fn project_status(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_status",
        told(projects, "List the projects you code in, or show one: whether it is checked out, its head, the \
         files you changed and their diff, the branches you pushed, and the mutant gate of each \
         branch with its survivors, and your newest no-change verdicts. Name `project` for one."),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string", "description": "The project, or leave it out for all."},
            },
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let Some(name) = input.get("project").and_then(Value::as_str) else {
                    let mut all = Vec::new();
                    for project in &projects.config.projects {
                        all.push(state(&projects, project).await?);
                    }
                    return Ok(json!({"projects": all}));
                };
                let project = projects.project(name)?;
                let mut found = state(&projects, project).await?;
                let git = projects.git(project);
                #[cfg(feature = "project-sprite")]
                if git.exists() && projects.on_sprite(project, None)? {
                    match sprite::changed(&projects, project, &git).await {
                        Ok((changed, diff)) => {
                            found["changed"] = json!(changed);
                            found["diff"] = json!(cut(&diff, MAX_DIFF_CHARS));
                            if let Some(fields) = found.as_object_mut() {
                                fields.remove("changed_note");
                            }
                        }
                        // The head and the branches still come from here.
                        Err(error) => found["note"] = json!(error.message()),
                    }
                }
                if git.exists() && !project.sprite {
                    // `add -N` would change the index, so the diff of new
                    // files waits for the branch.
                    let diff = git.ok(&["diff", "HEAD"], false).await.unwrap_or_default();
                    found["diff"] = json!(cut(&diff, MAX_DIFF_CHARS));
                }
                #[cfg(feature = "mutants")]
                if let Some(runs) = projects.gate_status(project) {
                    found["mutant_gate"] = runs;
                }
                if let Some(verdicts) = projects.verdict_status(project) {
                    found["no_change_verdicts"] = verdicts;
                }
                Ok(found)
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    // The diff and the names quote the repository.
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `project_sync`: clone or fetch a project, and move a clean checkout to
/// its base or to a branch of the agent.
fn project_sync(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_sync",
        projects.told_rules(told(projects, "Clone a project, or fetch the newest commits of its base branch. A clean \
         checkout then moves to the head of the base. Name `topic` to go on with a branch that \
         you pushed before (`lg/<you>/<topic>`). A checkout with changes keeps them and only \
         fetches, unless you set `discard` to throw them away.")),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string", "description": "A branch topic that you pushed before."},
                "discard": {"type": "boolean", "description": "Throw away the changes of the checkout."},
            },
            "required": ["project"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let sprite = projects.on_sprite(&project, Some(ctx.run_id.as_str()))?;
                let topic = topic_of(&input)?;
                let discard = input["discard"].as_bool().unwrap_or(false);
                sync(&projects, &project, topic, discard, sprite).await
            }
        },
    )
    .effect(ToolEffect::Write)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// Fetches the base of `project`, and the branch of `topic` when it exists.
/// Returns the ref where a sync moves the checkout, and a note when the topic
/// has no branch yet.
async fn fetch_target(
    projects: &Projects,
    project: &Project,
    git: &Git,
    topic: Option<&str>,
) -> Result<(String, Option<String>), AgentError> {
    let base = remote_base(git, project).await?;
    let base_spec = format!("+refs/heads/{base}:refs/remotes/origin/{base}");
    git.ok(&["fetch", "-q", "--no-tags", &git.url, &base_spec], true)
        .await
        .map_err(refuse)?;
    let mut target = format!("refs/remotes/origin/{base}");
    if project.base.is_none() {
        git.ok(&["symbolic-ref", DEFAULT_REF, &target], false)
            .await
            .map_err(refuse)?;
    }
    let mut note = None;
    if let Some(topic) = topic {
        let branch = projects.branch(topic);
        let spec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        match git
            .ok(&["fetch", "-q", "--no-tags", &git.url, &spec], true)
            .await
        {
            Ok(_) => target = format!("refs/remotes/origin/{branch}"),
            Err(_) => {
                note = Some(format!(
                    "{branch} does not exist yet, so the checkout starts at {base}"
                ));
            }
        }
    }
    Ok((target, note))
}

/// Clones or fetches `project`, then moves a clean checkout.
async fn sync(
    projects: &Projects,
    project: &Project,
    topic: Option<&str>,
    discard: bool,
    sprite: bool,
) -> Result<Value, AgentError> {
    #[cfg(feature = "subthreads")]
    let refs = projects.refs(project).await;
    let git = projects.shared_git(project);
    std::fs::create_dir_all(&git.work_tree).map_err(|e| refuse(e.to_string()))?;
    if !git.exists() {
        if let Some(parent) = git.meta_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| refuse(e.to_string()))?;
        }
        git.ok(&["init", "-q"], false).await.map_err(refuse)?;
    }
    let (target, note) = fetch_target(projects, project, &git, topic).await?;
    #[cfg(feature = "project-sprite")]
    if sprite {
        // The send of a thread gives the refs back while it runs. This lock
        // keeps the git folder until the marks stand: a drop from the main
        // chat takes it first.
        #[cfg(feature = "subthreads")]
        let _writes = if projects.owns(project) {
            projects.checkout(project).await
        } else {
            None
        };
        #[cfg(feature = "subthreads")]
        let git = if projects.owns(project) {
            let own = projects.git(project);
            projects
                .link(project, &own)
                .map_err(|e| refuse(e.to_string()))?;
            own
        } else {
            git
        };
        #[cfg(feature = "subthreads")]
        let moved = sprite::sync(projects, project, &git, &target, discard, refs).await?;
        #[cfg(not(feature = "subthreads"))]
        let moved = sprite::sync(projects, project, &git, &target, discard, None).await?;
        let found = state(projects, project).await;
        return Ok(moved_to(
            after(moved.is_some(), found)?,
            moved.map(|_| target),
            note,
        ));
    }
    #[cfg(not(feature = "project-sprite"))]
    let _ = sprite;
    // The checkout is this conversation's own, so the others go on.
    let git = projects.git(project);
    #[cfg(feature = "subthreads")]
    let _writes = projects.checkout(project).await;
    #[cfg(feature = "subthreads")]
    {
        projects
            .link(project, &git)
            .map_err(|e| refuse(e.to_string()))?;
        drop(refs);
    }
    let status = git
        .ok(
            &["status", "--porcelain=v1", "--untracked-files=all"],
            false,
        )
        .await;
    let has_head = git
        .ok(&["rev-parse", "--verify", "-q", "HEAD"], false)
        .await
        .is_ok();
    // A status that git cannot read is not a clean checkout: the move
    // below would delete the changes.
    let clean = match status {
        Ok(status) => status.trim().is_empty(),
        Err(_) if discard || !has_head => false,
        Err(e) => return Err(refuse(format!("{e}. The checkout stays as it is"))),
    };
    let moved = if clean || discard || !has_head {
        // From here a command that fails may have changed files.
        git.ok(&["checkout", "-q", "--force", "--detach", &target], false)
            .await
            .map_err(unsure)?;
        git.ok(&["reset", "-q", "--hard", &target], false)
            .await
            .map_err(unsure)?;
        // Ignored files, such as a build cache, stay.
        git.ok(&["clean", "-q", "-f", "-d"], false)
            .await
            .map_err(unsure)?;
        true
    } else {
        false
    };
    let found = state(projects, project).await;
    Ok(moved_to(
        after(moved, found)?,
        moved.then_some(target),
        note,
    ))
}

/// The `result` of a step that comes after the effect of the call when
/// `changed`. Its failure then leaves the outcome unknown.
fn after<T>(changed: bool, result: Result<T, AgentError>) -> Result<T, AgentError> {
    result.map_err(|error| if changed { as_unsure(error) } else { error })
}

/// The answer of a sync: `found`, with where the checkout moved, or a note
/// that it stayed.
fn moved_to(mut found: Value, target: Option<String>, note: Option<String>) -> Value {
    let moved = target.is_some();
    found["moved_to"] = target.map_or(Value::Null, Value::String);
    if !moved {
        found["note"] = json!(
            "the checkout has changes, so it stayed where it was. Propose a branch, or sync \
             with `discard`"
        );
    } else if let Some(note) = note {
        found["note"] = json!(note);
    }
    found
}

/// `project_read`: a file or a folder of a checkout.
fn project_read(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_read",
        told(projects, &format!(
            "Read a file of a project checkout, or list a folder. `path` is relative to the \
             checkout; leave it empty for the top. A file returns up to {} KiB from `offset`.",
            files::MAX_READ_BYTES / 1024
        )),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "path": {"type": "string"},
                "offset": {"type": "integer", "minimum": 0},
            },
            "required": ["project"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let git = projects.git(project);
                if !git.exists() {
                    return Err(refuse(format!(
                        "{} is not checked out. Call project_sync first",
                        project.name
                    )));
                }
                let path = input["path"].as_str().unwrap_or_default().trim_matches('/');
                let offset = littleguy_core::tool_args::whole_u64(&input["offset"]).unwrap_or(0);
                #[cfg(feature = "project-sprite")]
                if projects.on_sprite(project, None)? {
                    return sprite::read(&projects, project, path, offset).await;
                }
                match files::read(&git.work_tree, path, offset).map_err(refuse)? {
                    files::Read::File { text, size, more } => {
                        Ok(json!({"path": path, "size": size, "offset": offset, "more": more, "text": text}))
                    }
                    files::Read::Folder { entries, more } => {
                        Ok(json!({"path": path, "entries": entries, "more": more}))
                    }
                }
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The edits of `input`.
fn edits_of(input: &Value) -> Result<Vec<Edit>, AgentError> {
    serde_json::from_value(input["edits"].clone()).map_err(|e| {
        refuse(format!(
            "`edits` is a list of {{path, old, new}}, {{path, create}} or {{path, delete: true}}: {e}"
        ))
    })
}

/// `project_edit`: exact edits of the files of a checkout.
fn project_edit(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_edit",
        told(projects, "Change files of a project checkout. Each edit is an exact replacement {path, old, new}, \
         where `old` occurs exactly once in the file, or a new file {path, create}, or {path, \
         delete: true}. The edits apply in order, all or none. No edit writes under .github/ \
         or .git. Returns the diff."),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "edits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "old": {"type": "string"},
                            "new": {"type": "string"},
                            "create": {"type": "string"},
                            "delete": {"type": "boolean"},
                        },
                        "required": ["path"],
                    },
                },
            },
            "required": ["project", "edits"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let sprite = projects.on_sprite(project, Some(ctx.run_id.as_str()))?;
                #[cfg(feature = "subthreads")]
                let _writes = projects.checkout(project).await;
                let git = projects.git(project);
                if !git.exists() {
                    return Err(refuse(format!(
                        "{} is not checked out. Call project_sync first",
                        project.name
                    )));
                }
                let edits = edits_of(&input)?;
                edit::check(&edits).map_err(|e| refuse(e.to_string()))?;
                #[cfg(feature = "project-sprite")]
                if sprite {
                    let changes = sprite::edit(&projects, project, &edits).await?;
                    return Ok(json!({
                        "files": changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
                        "diff": cut(&edit::diff(&changes), MAX_DIFF_CHARS),
                    }));
                }
                #[cfg(not(feature = "project-sprite"))]
                let _ = sprite;
                let base = files::base_files(&git.work_tree, edits.iter().map(Edit::path))
                    .map_err(refuse)?;
                let changes = edit::apply(&base, &edits).map_err(|e| refuse(e.to_string()))?;
                files::write(&git.work_tree, &changes).map_err(|error| {
                    if error.touched {
                        unsure(error.why)
                    } else {
                        refuse(error.why)
                    }
                })?;
                Ok(json!({
                    "files": changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
                    "diff": cut(&edit::diff(&changes), MAX_DIFF_CHARS),
                }))
            }
        },
    )
    .effect(ToolEffect::Write)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `propose_branch`: commit the checkout and push it to a branch of the
/// agent.
fn propose_branch(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "propose_branch",
        told(projects, "Commit every change of a project checkout and push it to your branch \
         `lg/<you>/<topic>`. Push the same topic again to add commits. Nothing merges; open a \
         PR with open_pr. A branch never changes .github/, and never holds a secret. \
         You cannot have the topic `a` and the topic `a/b` at the same time."),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string", "description": "The branch topic, such as `fix-login`."},
                "message": {"type": "string", "description": "The commit message."},
            },
            "required": ["project", "topic", "message"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let sprite = projects.on_sprite(&project, Some(ctx.run_id.as_str()))?;
                let topic = needed_topic(&input)?;
                let message = clean_message(text(&input, "message")?);
                if message.is_empty() {
                    return Err(refuse("`message` is the commit message"));
                }
                // The topic names the branch on the remote, so it is published.
                if projects.holds_secret(&[topic]) {
                    return Err(refuse("the topic holds the value of a house key"));
                }
                let pushed = push_branch(&projects, &project, topic, &message, sprite).await?;
                // A push takes back a no-change verdict of the same run.
                projects.supersede(ctx.run_id.as_str(), &project);
                Ok(pushed)
            }
        },
    )
    .effect(ToolEffect::External)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

impl Projects {
    /// What the agent does after a push.
    #[cfg_attr(
        not(feature = "change-review"),
        expect(clippy::unused_self, reason = "the build with the reviews reads it")
    )]
    const fn after_push(&self) -> &'static str {
        #[cfg(feature = "change-review")]
        if self.reviews.is_some() && self.config.review.on {
            return "when the change is whole, call review_change and then open_pr, or push more \
                    commits to the same topic";
        }
        "open a PR with open_pr, or push more commits to the same topic"
    }
}

/// Commits the checkout and pushes it to the branch of `topic`.
async fn push_branch(
    projects: &Projects,
    project: &Project,
    topic: &str,
    message: &str,
    sprite: bool,
) -> Result<Value, AgentError> {
    let git = projects.git(project);
    if !git.exists() {
        return Err(refuse(format!(
            "{} is not checked out. Call project_sync first",
            project.name
        )));
    }
    let branch = projects.branch(topic);
    // Check before the commit, so that a refused topic leaves the
    // checkout as it was.
    #[cfg(feature = "subthreads")]
    let _refs = projects.refs(project).await;
    refuse_clash(projects, &git, topic, &branch).await?;
    #[cfg(feature = "subthreads")]
    projects.may_push(&git, topic, &branch).await?;
    let base_ref = format!("refs/remotes/origin/{}", needed_base(&git, project).await?);
    // The index of a project Sprite tree lives to the end of the push.
    let (git, _index) = if sprite {
        sprite_tree(projects, project, git).await?
    } else {
        git.ok(&["add", "-A"], false).await.map_err(refuse)?;
        (git, None)
    };
    let Checked {
        head,
        fork,
        tree,
        changes,
    } = match check_tree(projects, &git, &base_ref, message).await {
        Ok(checked) => checked,
        Err(e) => {
            // The changes stay in the checkout, but not in the index.
            git.run(&["reset", "-q"], false).await.ok();
            return Err(e);
        }
    };
    let (commit, committed) = commit_and_push(&git, &branch, &head, &tree, message).await?;
    #[cfg(feature = "subthreads")]
    projects.note_push(&git, topic, &commit).await;
    let stat = git
        .ok(&["diff", "--stat", &fork, &commit], false)
        .await
        .unwrap_or_default();
    let listed: Vec<String> = changes
        .iter()
        .take(MAX_LISTED_FILES)
        .map(|change| shown_name(projects, &change.path))
        .collect();
    let mut answer = json!({
        "branch": branch,
        "commit": commit,
        "files": listed,
        "files_total": changes.len(),
        "files_cut": changes.len() > MAX_LISTED_FILES,
        "stat": cut(&stat, MAX_DIFF_CHARS),
        "next": projects.after_push(),
    });
    if !committed {
        answer["note"] = json!(
            "the checkout has no new change, so the push sent HEAD as it is and did not use \
             `message`"
        );
    }
    #[cfg(feature = "mutants")]
    {
        let changed: Vec<&str> = changes
            .iter()
            .filter_map(|change| std::str::from_utf8(&change.path).ok())
            .collect();
        if let Some(gate) = projects
            .queue_gate(project, &branch, &commit, &fork, &changed)
            .await
        {
            answer["mutant_gate"] = gate;
        }
    }
    Ok(answer)
}

/// The index file of a project Sprite tree.
#[cfg(feature = "project-sprite")]
type SpriteIndex = git::TempIndex;

/// A build without project Sprites never builds a Sprite tree, so it never
/// holds an index file.
#[cfg(not(feature = "project-sprite"))]
type SpriteIndex = std::convert::Infallible;

/// The git of `project` with the tree of its project Sprite in an index
/// of its own, and that index file, which goes when it is dropped.
#[cfg(feature = "project-sprite")]
async fn sprite_tree(
    projects: &Projects,
    project: &Project,
    git: Git,
) -> Result<(Git, Option<SpriteIndex>), AgentError> {
    let built = sprite::build(projects, project, &git).await?;
    Ok((built.git, Some(built.index)))
}

/// The tree of a project Sprite. This build has no project Sprite.
#[cfg(not(feature = "project-sprite"))]
#[expect(
    clippy::unused_async,
    reason = "the function matches the one of a build with project Sprites"
)]
async fn sprite_tree(
    _projects: &Projects,
    project: &Project,
    _git: Git,
) -> Result<(Git, Option<SpriteIndex>), AgentError> {
    Err(refuse(format!(
        "{} has no project Sprite in this build",
        project.name
    )))
}

/// `message` as `git commit` keeps it: no space at the end of a line, no
/// blank line first or last, and no two blank lines next to each other.
fn clean_message(message: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in message.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    while lines.last().is_some_and(|last| last.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Commits the checked `tree` on `old` with `message` and pushes the
/// result to `branch`. When `tree` is the tree of `old`, it pushes `old`
/// as it is. It returns the pushed commit, and whether it made a new
/// commit.
///
/// The commit holds the checked tree, and the push sends that commit, so
/// a change to the checkout after the check reaches neither. HEAD moves
/// to the new commit only after the push succeeds (issue 214). So a
/// failed push adds no commit to HEAD, and the next call uses its own
/// message.
async fn commit_and_push(
    git: &Git,
    branch: &str,
    old: &str,
    tree: &str,
    message: &str,
) -> Result<(String, bool), AgentError> {
    let old_tree = git
        .ok(&["log", "-1", "--format=%T", old], false)
        .await
        .map_err(refuse)?;
    let staged = old_tree.trim() != tree;
    let head = if staged {
        let head = git
            .ok(&["commit-tree", tree, "-p", old, "-m", message], false)
            .await
            .map_err(refuse)?;
        head.trim().to_owned()
    } else {
        old.to_owned()
    };
    let spec = format!("+{head}:refs/heads/{branch}");
    if let Err(why) = git
        .ok(&["push", "-q", "--no-verify", &git.url, &spec], true)
        .await
    {
        git.run(&["reset", "-q"], false).await.ok();
        // A push that timed out can still land, so the text does not say
        // that the remote is unchanged.
        return Err(unsure(format!(
            "{why}\nThe push did not succeed, so HEAD did not move. The changes stay in the \
             checkout. A push to the same topic replaces the branch"
        )));
    }
    drop_stale_clashes(git, branch).await;
    git.ok(
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &head,
        ],
        false,
    )
    .await
    .map_err(unsure)?;
    if staged {
        // The old value guards against a move of HEAD during the push.
        git.ok(
            &["update-ref", "-m", "propose_branch", "HEAD", &head, old],
            false,
        )
        .await
        .map_err(|why| {
            unsure(format!(
                "{branch} holds {head} now, but HEAD moved during the push, so it stays: {why}"
            ))
        })?;
    }
    Ok((head, staged))
}

/// Refuses `topic` when a branch of the remote clashes with its branch.
async fn refuse_clash(
    projects: &Projects,
    git: &Git,
    topic: &str,
    branch: &str,
) -> Result<(), AgentError> {
    let Some(other) = clashing_branch(git, branch).await? else {
        return Ok(());
    };
    // Another topic cannot help when the branch is not one of the agent.
    let next = if other.starts_with(&projects.branch("")) {
        "Choose another topic"
    } else {
        "The branch is not yours, so ask the owner to delete it"
    };
    // The name comes from the remote, so it is outside text.
    let other = cut(&redact(projects, &other), MAX_NOTE_CHARS);
    Err(refuse(format!(
        "the topic `{topic}` clashes with the branch `{other}`. Git cannot keep `{branch}` and \
         `{other}` at the same time, because the shorter name would also be a folder of the \
         longer name. {next}"
    )))
}

/// A branch of the remote that clashes with `branch`, if one exists.
/// The patterns limit the output to the names that can clash. The kernel
/// makes the decision.
async fn clashing_branch(git: &Git, branch: &str) -> Result<Option<String>, AgentError> {
    let mut patterns: Vec<String> = branch
        .match_indices('/')
        .map(|(at, _)| format!("refs/heads/{}", &branch[..at]))
        .collect();
    patterns.push(format!("refs/heads/{branch}/*"));
    let mut args = vec!["ls-remote", "--heads", git.url.as_str()];
    args.extend(patterns.iter().map(String::as_str));
    let heads = git.ok(&args, true).await.map_err(refuse)?;
    Ok(heads
        .lines()
        .filter_map(|line| line.split_once('\t')?.1.strip_prefix("refs/heads/"))
        .find(|name| refs_clash(name, branch))
        .map(str::to_owned))
}

/// Removes each local tracking ref that clashes with `branch`. Call it
/// after a push of `branch` that the remote accepted. Then the remote has
/// no branch that clashes. Thus each such ref is old. For example, GitHub
/// deleted its branch after a merge. A failure here does not stop the
/// tool, because the push is done. The `update-ref` after it reports a
/// ref that stays.
async fn drop_stale_clashes(git: &Git, branch: &str) {
    let Ok(refs) = git
        .ok(
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/remotes/origin/",
            ],
            false,
        )
        .await
    else {
        return;
    };
    for name in refs.lines() {
        if name
            .strip_prefix("refs/remotes/origin/")
            .is_some_and(|tracked| refs_clash(tracked, branch))
        {
            git.run(&["update-ref", "-d", name], false).await.ok();
        }
    }
}

/// A tree that may be pushed.
struct Checked {
    /// The commit that the checkout is on.
    head: String,
    /// The fork point of `head` and the base.
    fork: String,
    /// The tree of the index.
    tree: String,
    /// The files that `tree` changes from `fork`.
    changes: Vec<Change>,
}

/// Writes the index as a tree and checks it against the fork point with
/// `base_ref`: the earlier commits and the new changes together. Then it
/// checks each earlier commit for a house key, since the push sends them
/// too. It returns the checked tree, or why the tree may not be pushed.
async fn check_tree(
    projects: &Projects,
    git: &Git,
    base_ref: &str,
    message: &str,
) -> Result<Checked, AgentError> {
    let head = git
        .ok(&["rev-parse", "HEAD"], false)
        .await
        .map_err(refuse)?;
    let head = head.trim().to_owned();
    let fork = git
        .ok(&["merge-base", &head, base_ref], false)
        .await
        .map_err(refuse)?;
    let fork = fork.trim().to_owned();
    let tree = git.ok(&["write-tree"], false).await.map_err(refuse)?;
    let tree = tree.trim().to_owned();
    let changes = tree_changes(git, &fork, &tree).await?;
    let base = base_ref.trim_start_matches("refs/remotes/origin/");
    if changes.is_empty() {
        return Err(refuse(format!(
            "the checkout does not differ from {base}, so there is nothing to push"
        )));
    }
    if let Some(bad) = changes
        .iter()
        .find(|change| !littleguy_core::patch_path::is_patch_path_bytes(&change.path))
    {
        // The shell mode has no project_edit: the model restores the file
        // with run_code there.
        let tool = if projects.config.tools == littleguy_core::ProjectTools::Typed {
            "project_edit"
        } else {
            "run_code"
        };
        return Err(refuse(format!(
            "the branch would change `{}`. A branch never changes .github/ or .git, or a \
             name that Windows reads as one of them. Restore it \
             with {tool}, or sync with `discard`",
            shown_name(projects, &bad.path)
        )));
    }
    if let Some(sub) = changes.iter().find(|change| change.submodule) {
        return Err(refuse(format!(
            "the branch would add the submodule `{}`. A branch never holds a submodule. Remove \
             it, or sync with `discard`",
            shown_name(projects, &sub.path)
        )));
    }
    if tree_holds_secret(projects, git, &changes, message).await? {
        return Err(refuse(
            "the branch holds the value of a house key. Take it out before you push",
        ));
    }
    if let Some(commit) = commit_with_secret(projects, git, &fork, &head, &changes).await? {
        return Err(refuse(format!(
            "the earlier commit {commit} holds the value of a house key, and a push sends each \
             commit, so a later commit cannot take it out. Call project_sync with `discard` and \
             no `topic` to start again from {base}, then make the changes again without the key"
        )));
    }
    Ok(Checked {
        head,
        fork,
        tree,
        changes,
    })
}

/// `open_pr`: a PR from a branch of the agent.
fn open_pr(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "open_pr",
        "Open a PR from a branch that you pushed with propose_branch into the base branch \
         of the project. The PR opens as a draft, or ready for review when project_status \
         shows `ready_prs` for the project. A coding session has a pick of its own, so go by \
         `draft` in the answer. The owner chooses which, and only the owner merges. A rule of \
         the repository on drafts does not hold the PR back: open it as it comes, and say so. \
         Open one PR per branch.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string"},
                "title": {"type": "string", "description": "The PR title, one line."},
                "body": {"type": "string", "description": "Why, what changes, and how you tested it."},
            },
            "required": ["project", "topic", "title", "body"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let topic = needed_topic(&input)?;
                let title = text(&input, "title")?.trim();
                if title.is_empty() || title.contains('\n') {
                    return Err(refuse("`title` is one line of text"));
                }
                let body = text(&input, "body")?;
                if projects.holds_secret(&[topic, title, body]) {
                    return Err(refuse("the PR text holds the value of a house key"));
                }
                gated_pr(&projects, &project, topic, title, body).await
            }
        },
    )
    .effect(ToolEffect::External)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

impl Projects {
    /// The commit that `branch` holds on the remote, after the last push or
    /// sync.
    async fn pushed_head(&self, git: &Git, branch: &str) -> Result<String, AgentError> {
        let name = format!("refs/remotes/origin/{branch}");
        git.ok(&["rev-parse", "--verify", "-q", &name], false)
            .await
            .map(|head| head.trim().to_owned())
            .map_err(|_| {
                refuse(format!(
                    "{branch} was not pushed. Push it with propose_branch first"
                ))
            })
    }
}

/// Opens the PR of `topic`, unless its head needs a review or the mutant
/// gate found no gain.
async fn gated_pr(
    projects: &Projects,
    project: &Project,
    topic: &str,
    title: &str,
    body: &str,
) -> Result<Value, AgentError> {
    // The conversations share the branches, so the one that pushed is not
    // always the one that opens the PR.
    let git = projects.shared_git(project);
    let branch = projects.branch(topic);
    let head = projects.pushed_head(&git, &branch).await?;
    #[cfg(feature = "mutants")]
    let gate = match projects.pr_gate_of(project, &branch, &head).await? {
        gate::PrGate::Refuse(why) => return Err(refuse(redact(projects, &why))),
        gate::PrGate::Open { run, says } => (run, says),
    };
    let body = body.to_owned();
    #[cfg(feature = "mutants")]
    let body = match &gate.1 {
        Some(says) => format!("{body}\n\n{}", redact(projects, says)),
        None => body,
    };
    #[cfg(feature = "change-review")]
    let body = match projects.pr_review_of(project, &branch, &head)? {
        change_review::PrReview::Refuse(why) => return Err(refuse(redact(projects, &why))),
        change_review::PrReview::Open(Some(says)) => format!("{body}\n\n{says}"),
        change_review::PrReview::Open(None) => body,
    };
    #[cfg(not(any(feature = "mutants", feature = "change-review")))]
    let _ = head;
    let opened = post_pr(projects, project, &branch, title, &body).await?;
    #[cfg(feature = "change-review")]
    if let Some(url) = opened["url"].as_str() {
        projects.reviews_opened(project, &branch, url);
    }
    #[cfg(feature = "mutants")]
    if let ((Some(id), says), Some(url)) = (gate, opened["url"].as_str()) {
        projects.gate_opened(id, url);
        // The run can end before the store knows its PR. The runner then
        // found no PR to tell.
        if says.as_deref() == Some(gate::MEASURING) {
            projects.tell_pr(id).await;
        }
    }
    Ok(opened)
}

/// The most characters of one refusal of GitHub that a tool shows.
const MAX_WHY_CHARS: usize = 600;

/// Why GitHub refused a call: the status, the message and each entry of
/// `errors`. A 422 says only `Validation Failed` in its message. The
/// reason, such as a pull request that exists already, is in `errors`. It
/// takes the house keys out before the cut, because a key that straddles
/// the cut would leave a part.
fn github_why(projects: &Projects, status: u16, body: &[u8]) -> String {
    let why = cut(&redact(projects, &refusal_text(body)), MAX_WHY_CHARS);
    format!("status {status}: {why}")
}

/// The message and the errors in the `body` of a refusal of GitHub. A body
/// with no message shows as it is.
fn refusal_text(body: &[u8]) -> String {
    let doc: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = doc["message"]
        .as_str()
        .map_or_else(|| String::from_utf8_lossy(body).into_owned(), str::to_owned);
    let details: Vec<String> = doc["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(error_detail)
        .collect();
    if details.is_empty() {
        message
    } else {
        format!("{message}: {}", details.join("; "))
    }
}

/// One entry of `errors`: its message, or its field and code. GitHub also
/// sends a plain text for some routes.
fn error_detail(error: &Value) -> Option<String> {
    if let Some(text) = error.as_str().or_else(|| error["message"].as_str()) {
        return Some(text.to_owned());
    }
    let parts: Vec<&str> = ["resource", "field", "code"]
        .iter()
        .filter_map(|key| error[*key].as_str())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Sends `POST /pulls` for a PR of `branch` into the base, as a draft
/// unless the project has `ready_prs`. zerg can open the PR of a coding
/// session the other way, so the answer takes `draft` from GitHub.
async fn post_pr(
    projects: &Projects,
    project: &Project,
    branch: &str,
    title: &str,
    body: &str,
) -> Result<Value, AgentError> {
    let base = needed_base(&projects.shared_git(project), project).await?;
    let request = json!({
        "title": title,
        "body": body,
        "head": branch,
        "base": base,
        "draft": !project.ready_prs,
    });
    let answer = projects
        .api
        .send(ApiCall {
            integration: project.integration.clone(),
            method: String::from("POST"),
            path: format!("/repos/{}/pulls", project.repo),
            params: Vec::new(),
            headers: vec![
                (
                    String::from("accept"),
                    String::from("application/vnd.github+json"),
                ),
                (
                    String::from("content-type"),
                    String::from("application/json"),
                ),
            ],
            body: serde_json::to_vec(&request).map_err(|e| refuse(e.to_string()))?,
        })
        .await?;
    let doc: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    if !(200..300).contains(&answer.status) {
        return Err(answered(
            answer.status,
            format!(
                "the PR was not opened ({})",
                github_why(projects, answer.status, &answer.body)
            ),
        ));
    }
    Ok(json!({
        "number": doc["number"],
        "url": doc["html_url"],
        "branch": branch,
        "draft": doc["draft"].as_bool().unwrap_or(!project.ready_prs),
    }))
}

/// `project_checks`: the CI of a branch of the agent, read through zerg
/// (ADR `ci-wakes-its-agent`).
fn project_checks(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_checks",
        "Read the CI of a branch that you pushed (`lg/<you>/<topic>`): each check run of its \
         head, and for each failed one its error annotations and the tail of its GitHub Actions \
         job log. Use it when CI is red, then fix the branch with project_sync on the same topic, \
         your edits, and propose_branch on the same topic. The PR updates itself.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string", "description": "The topic of the branch."},
            },
            "required": ["project", "topic"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let topic = needed_topic(&input)?;
                checks(&projects, &project, topic).await
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    // Check names, annotations and logs quote the repository and its CI.
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The head SHA of `branch` on the remote, read with `git ls-remote`.
async fn remote_head(git: &Git, branch: &str) -> Result<String, AgentError> {
    if !git.work_tree.is_dir() {
        return Err(refuse(
            "the project is not checked out. Run project_sync with the topic first",
        ));
    }
    let listed = git
        .ok(
            &["ls-remote", &git.url, &format!("refs/heads/{branch}")],
            true,
        )
        .await
        .map_err(refuse)?;
    listed
        .split_whitespace()
        .next()
        .filter(|sha| sha.len() >= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .ok_or_else(|| {
            refuse(format!(
                "{branch} was not pushed. Push it with propose_branch first"
            ))
        })
}

/// One GET of the GitHub API of `project`, with its whole answer.
async fn github_answer(
    projects: &Projects,
    project: &Project,
    path: String,
    params: &[(&str, &str)],
) -> Result<ApiAnswer, AgentError> {
    projects
        .api
        .send(ApiCall {
            integration: project.integration.clone(),
            method: String::from("GET"),
            path,
            params: params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            headers: vec![(
                String::from("accept"),
                String::from("application/vnd.github+json"),
            )],
            body: Vec::new(),
        })
        .await
        // A read changes nothing, so its failure is a refusal.
        .map_err(as_refusal)
}

/// The status and the body of one GET of the GitHub API of `project`.
async fn github_get(
    projects: &Projects,
    project: &Project,
    path: String,
    params: &[(&str, &str)],
) -> Result<(u16, Vec<u8>), AgentError> {
    let answer = github_answer(projects, project, path, params).await?;
    Ok((answer.status, answer.body))
}

/// `text` with the value of each house key taken out.
fn redact(projects: &Projects, text: &str) -> String {
    hide(text, projects.secrets.iter().map(String::as_str))
}

/// `text` with each part that a value of `values` covers changed to
/// `<secret>`. It marks each match first, so values that overlap leave no
/// part of either.
fn hide<'a>(text: &str, values: impl IntoIterator<Item = &'a str>) -> String {
    let mut hidden = vec![false; text.len()];
    for value in values.into_iter().filter(|value| !value.is_empty()) {
        let mut from = 0;
        while let Some(found) = text[from..].find(value) {
            let at = from + found;
            hidden[at..at + value.len()].fill(true);
            // The next search starts one character on, so a match that
            // overlaps this one is found too.
            from = at + text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut in_mark = false;
    for (at, ch) in text.char_indices() {
        if hidden[at] {
            if !in_mark {
                out.push_str("<secret>");
            }
            in_mark = true;
        } else {
            out.push(ch);
            in_mark = false;
        }
    }
    out
}

/// The file name `name` as text for the model: no house key, no token,
/// and at most [`MAX_NAME_CHARS`] characters and a `…`.
fn shown_name(projects: &Projects, name: &[u8]) -> String {
    let values = projects
        .secrets
        .iter()
        .map(String::as_str)
        .chain([projects.logins.proxy_token()]);
    let name = hide(&String::from_utf8_lossy(name), values);
    match name.char_indices().nth(MAX_NAME_CHARS) {
        Some((at, _)) => format!("{}…", &name[..at]),
        None => name,
    }
}

/// The last `max` characters of `text`, with a note when it was cut.
fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - max).collect();
    format!("[the first {} characters are cut]\n{kept}", count - max)
}

/// The CI of the branch of `topic`.
async fn checks(projects: &Projects, project: &Project, topic: &str) -> Result<Value, AgentError> {
    let git = projects.shared_git(project);
    let branch = projects.branch(topic);
    let sha = remote_head(&git, &branch).await?;
    let (runs, complete) = check_runs(projects, project, &sha, &branch).await?;
    let mut out = Vec::new();
    let mut failed = 0_usize;
    let (mut red, mut running) = (false, false);
    for run in &runs {
        let conclusion = run["conclusion"].as_str();
        let fail = matches!(
            conclusion,
            Some("failure" | "timed_out" | "action_required" | "startup_failure" | "cancelled")
        );
        red |= fail;
        // GitHub ends a check that ran for 14 days as `stale`. It never
        // passed, so the head is not green.
        running |= matches!(conclusion, None | Some("stale"));
        let mut entry = json!({
            "name": redact(projects, run["name"].as_str().unwrap_or("check")),
            "status": run["status"],
            "conclusion": run["conclusion"],
            "app": run.pointer("/app/slug"),
        });
        if fail && failed < MAX_FAILED_CHECKS {
            failed += 1;
            if let Some(title) = run.pointer("/output/title").and_then(Value::as_str) {
                entry["title"] = json!(cut(&redact(projects, title), MAX_NOTE_CHARS));
            }
            if let Some(summary) = run.pointer("/output/summary").and_then(Value::as_str) {
                entry["summary"] = json!(cut(&redact(projects, summary), MAX_NOTE_CHARS));
            }
            if let Some(id) = run["id"].as_u64() {
                entry["annotations"] = json!(annotations(projects, project, id).await);
                // An Actions check run has the id of its job.
                if run.pointer("/app/slug").and_then(Value::as_str) == Some("github-actions") {
                    entry["log_tail"] = json!(job_log(projects, project, id).await);
                }
            }
        }
        out.push(entry);
    }
    // A head with more runs than zerg read may hide a failure, so it is
    // never green.
    let state = if red {
        "red"
    } else if !complete {
        "incomplete"
    } else if running || runs.is_empty() {
        "running"
    } else {
        "green"
    };
    Ok(json!({
        "project": project.name,
        "branch": branch,
        "sha": sha,
        "state": state,
        "checks": out,
    }))
}

/// The check runs of `sha`, page by page, and whether they are all of
/// them. zerg reads at most [`MAX_CHECK_PAGES`] pages of 100.
async fn check_runs(
    projects: &Projects,
    project: &Project,
    sha: &str,
    branch: &str,
) -> Result<(Vec<Value>, bool), AgentError> {
    let path = format!("/repos/{}/commits/{sha}/check-runs", project.repo);
    let mut runs = Vec::new();
    for page in 1..=MAX_CHECK_PAGES {
        let page_text = page.to_string();
        let (status, body) = github_get(
            projects,
            project,
            path.clone(),
            &[
                ("filter", "latest"),
                ("per_page", "100"),
                ("page", &page_text),
            ],
        )
        .await?;
        let doc: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(refuse(format!(
                "the checks of {branch} were not read ({})",
                github_why(projects, status, &body)
            )));
        }
        let listed = doc["check_runs"].as_array().cloned().unwrap_or_default();
        let empty = listed.is_empty();
        runs.extend(listed);
        let total = doc["total_count"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(runs.len());
        if empty || runs.len() >= total {
            return Ok((runs, true));
        }
    }
    Ok((runs, false))
}

/// The error and warning annotations of the check run `id`, each as
/// `path:line: message`. An empty list when zerg cannot read them.
async fn annotations(projects: &Projects, project: &Project, id: u64) -> Vec<String> {
    let path = format!("/repos/{}/check-runs/{id}/annotations", project.repo);
    let Ok((200..=299, body)) = github_get(projects, project, path, &[("per_page", "50")]).await
    else {
        return Vec::new();
    };
    let notes: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    notes
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .filter(|n| matches!(n["annotation_level"].as_str(), Some("failure" | "warning")))
                .take(MAX_ANNOTATIONS)
                .map(|n| {
                    let line = format!(
                        "{}:{}: {}",
                        n["path"].as_str().unwrap_or("?"),
                        n["start_line"].as_u64().unwrap_or(0),
                        n["message"].as_str().unwrap_or("")
                    );
                    cut(&redact(projects, &line), MAX_NOTE_CHARS)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The tail of the log of the Actions job `id`, or why it is missing.
async fn job_log(projects: &Projects, project: &Project, id: u64) -> String {
    let path = format!("/repos/{}/actions/jobs/{id}/logs", project.repo);
    let read = match github_answer(projects, project, path, &[]).await {
        Ok(answer) if (200..300).contains(&answer.status) => Ok(answer.body),
        // GitHub keeps the log on a storage host, and answers with a link.
        // A proxy can read it on the way.
        Ok(answer) => {
            let link = answer
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("location"));
            match link {
                Some((_, link)) if answer.status == 302 => job_log::read(link).await,
                _ => Err(format!("status {}", answer.status)),
            }
        }
        Err(error) => Err(error.to_string()),
    };
    match read {
        Ok(body) => tail(
            &redact(projects, &String::from_utf8_lossy(&body)),
            MAX_LOG_CHARS,
        ),
        Err(why) => format!("[the log was not read: {why}]"),
    }
}

/// `project_drop`: remove a checkout and its git folder.
fn project_drop(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_drop",
        "Remove the checkout of a project from this machine, with its changes that you did not \
         push. The project stays in the config, and project_sync clones it again. For a project \
         with a project Sprite, it removes only the git folder here: the project Sprite and its \
         files stay until the owner removes it on the Projects page of zerg.",
        json!({
            "type": "object",
            "properties": {"project": {"type": "string"}},
            "required": ["project"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let sprite = projects.on_sprite(project, Some(ctx.run_id.as_str()))?;
                let git = projects.git(project);
                #[cfg(feature = "subthreads")]
                let _refs = projects.refs(project).await;
                #[cfg(feature = "subthreads")]
                let _writes = projects.drop_threads(project).await?;
                for folder in [&git.work_tree, &git.meta_dir] {
                    match std::fs::remove_dir_all(folder) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        // A folder can lose files before its removal fails.
                        Err(error) => return Err(unsure(error.to_string())),
                    }
                }
                let mut answer = json!({"project": project.name, "dropped": true});
                if sprite {
                    answer["note"] = json!(
                        "only the git folder here went. The project Sprite keeps its files, \
                         including each change that you did not push, until the owner removes \
                         it on the Projects page of zerg. project_sync fetches again"
                    );
                }
                Ok(answer)
            }
        },
    )
    .effect(ToolEffect::Write)
    .shared()
}

/// The project tools.
///
/// `[projects] tools = "shell"` leaves out `project_read` and
/// `project_edit`: the model works on the files with `run_code` (ADR
/// `the-harness-fits-the-model`). Git, the branch, the PR and the issue
/// tools stay, because no run reaches the git folder or the account.
#[must_use]
pub fn tools(projects: &Arc<Projects>) -> Vec<Arc<dyn Tool>> {
    let typed = projects.config.tools == littleguy_core::ProjectTools::Typed;
    let mut out = vec![project_status(projects), project_sync(projects)];
    if typed {
        out.push(project_read(projects));
        out.push(project_edit(projects));
    }
    out.push(propose_branch(projects));
    #[cfg(feature = "change-review")]
    out.extend(change_review::review_change(projects));
    out.extend([
        open_pr(projects),
        project_checks(projects),
        reviews::project_reviews(projects),
        reviews::answer_reviews(projects),
        project_drop(projects),
        issues::read_issues(projects),
        issues::issues(projects),
    ]);
    out.extend(no_change::no_change_needed(projects));
    #[cfg(feature = "project-sprite")]
    if projects.config.any_sprite() {
        out.extend(sprite::tools(projects));
    }
    #[cfg(feature = "house-rules")]
    let out = out
        .into_iter()
        .map(|tool| match tool.name() {
            "project_sync" | "project_read" | "project_edit" => house_rules::ruled(tool, projects),
            _ => tool,
        })
        .collect();
    out
}

#[cfg(test)]
pub mod tests;
