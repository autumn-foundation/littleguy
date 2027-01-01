//! The project tools of a project with `sprite = true` (ADR
//! `a-project-runs-on-its-own-sprite`). Feature `project-sprite`.
//!
//! The work tree of such a project lives on its own project Sprite, which
//! zerg holds ([`super::zerg`]). `lg` keeps only the git folder of the
//! project, at `<dir>/.git/<name>`, and stays the only client of the git
//! proxy. The ref [`SYNCED`] in that folder names the commit that the
//! project Sprite last checked out. It is the base of each `changes` call.
//!
//! - `project_sync` fetches into the git folder, bundles the commits that
//!   the project Sprite lacks and sends the bundle. zerg checks the target
//!   out on the project Sprite.
//! - `project_read` and `project_edit` read and write the files through
//!   zerg. The edit kernel and the path rules stay in `lg`.
//! - `project_status` and `propose_branch` ask zerg for the files that
//!   the work tree changes from [`SYNCED`]. `lg` builds the tree from that
//!   commit and those bytes in an index of its own, and runs every check
//!   of a branch on it.
//! - `run_code` with `project` runs on the project Sprite, unasked, with
//!   the effect key of the call as the key of the run.
//! - `project_checkpoint`, `project_checkpoints` and `project_restore`
//!   checkpoint the project Sprite, list its checkpoints and restore one.
//!
//! Every answer of zerg is outside text. `lg` checks each path before it
//! uses it, and the checks of `propose_branch` read each byte.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, BoxFuture, FnTool, Tool, ToolContext, ToolEffect};
use littleguy_core::Project;
use littleguy_core::refusal::{answered, as_refusal, unsure};
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::sync::OwnedMutexGuard;

use super::git::{Git, TempIndex};
use super::zerg::{Put, RunCall, Zerg, ZergError};
use super::{Projects, files, refuse, text};
use crate::patches::edit::{self, Change, Edit};

/// The mark that names the commit the project Sprite last checked out. It is
/// `refs/lg/box`, or `refs/lg/seat/<n>/box` for the Sprite of a side thread
/// ([`Git::mark`]).
pub const SYNCED: &str = "box";

/// The last [`SYNCED`] before a restore of a checkpoint that `lg` did not
/// make. While it has no [`SYNCED`], the work tree holds files that `lg` does
/// not know.
const LOST: &str = "lost-box";

/// The ref that a sync bundle holds (the wire contract of zerg).
const SYNC_REF: &str = "refs/lg/sync";

/// The marks that keep the synced commit of each checkpoint that `lg` made.
/// A restore moves [`SYNCED`] back with it.
const CHECKPOINT_REFS: &str = "checkpoints/";

/// The marks that keep HEAD of the git folder at each checkpoint that `lg`
/// made: the synced commit, or the branch that `lg` pushed since. HEAD is
/// the parent of the next branch, so a restore moves it back too.
const CHECKPOINT_HEADS: &str = "checkpoint-heads/";

/// The longest checkpoint comment that zerg takes.
const MAX_COMMENT: usize = 200;

/// The most bytes of one file that an edit reads from the project Sprite.
const MAX_EDIT_FILE: u64 = 8 * 1024 * 1024;

/// The runtimes of a run on a project Sprite.
pub const RUNTIMES: [&str; 4] = ["bash", "sh", "python3", "node"];

/// The default wall clock of a run on a project Sprite, in seconds.
const DEFAULT_TIMEOUT_SECS: u64 = if cfg!(feature = "jobs") { 240 } else { 600 };

/// The longest wall clock of a run on a project Sprite, in seconds.
///
/// The Sprites API closed the link of two real runs after about 300 seconds,
/// and a run ends with its link. So longer code goes to `start_job`, which
/// needs no link. A build with no jobs keeps the bound of zerg.
const MAX_TIMEOUT_SECS: u64 = if cfg!(feature = "jobs") { 280 } else { 3_600 };

/// What a run past [`MAX_TIMEOUT_SECS`] hears.
const LONGER: &str = if cfg!(feature = "jobs") {
    ". Start longer code, such as a build or a whole test suite, with start_job and the same \
     `project`"
} else {
    ""
};

/// The longest key of a run that zerg takes.
const MAX_KEY: usize = 256;

/// What each tool of a project Sprite says about where it runs.
pub const WHERE: &str = "A project with a project Sprite keeps its files on a Sprite of its \
     own: a full shell, where the files and the installed packages stay between calls. A \
     process that a run starts stops when the Sprite sleeps. Its network reaches the package \
     registries only. Make a checkpoint before a risky change, so you can go back.";

/// The error of a call that zerg refused or did not answer.
///
/// zerg gives a 4xx before it changes the project Sprite, so that is a
/// refusal. After a 5xx or a lost answer, the call may have run.
pub fn zerg_failed(project: &Project, error: &ZergError) -> AgentError {
    let text = match error.status() {
        Some(404) => format!(
            "zerg has no project Sprite for {}, or it is being removed. Ask the owner to look \
             at the Projects page of zerg",
            project.name
        ),
        Some(401) => format!(
            "zerg refused the token of this agent for {}: {error}",
            project.name
        ),
        _ => format!("{}: {error}", project.name),
    };
    match error {
        ZergError::Client(_) => refuse(text),
        ZergError::Refused { status, .. } => answered(*status, text),
        ZergError::Transport(_) | ZergError::Answer(_) => unsure(text),
    }
}

/// [`zerg_failed`] for a call that only reads, so its failure is a refusal.
fn read_failed(project: &Project, error: &ZergError) -> AgentError {
    as_refusal(zerg_failed(project, error))
}

impl Projects {
    /// The client of zerg, or why there is none.
    pub(super) fn zerg(&self) -> Result<&Zerg, AgentError> {
        self.zerg.as_deref().ok_or_else(|| {
            refuse(
                "the client of zerg did not start, so no project Sprite answers. The log of lg \
                 says why",
            )
        })
    }
}

/// The commit that `name` holds in the git folder, if any.
async fn commit_at(git: &Git, name: &str) -> Option<String> {
    git.ok(&["rev-parse", "--verify", "-q", name], false)
        .await
        .ok()
        .map(|commit| commit.trim().to_owned())
        .filter(|commit| !commit.is_empty())
}

/// The commit that the project Sprite of `git` last checked out, if any.
async fn synced(git: &Git) -> Option<String> {
    commit_at(git, &git.mark(SYNCED)).await
}

/// Points each ref of `refs` at its commit in one transaction, so a failure
/// moves none of them. HEAD itself moves, not a branch that it names.
async fn point_refs(git: &Git, refs: &[(&str, &str)]) -> Result<(), String> {
    let lines: String = refs
        .iter()
        .flat_map(|(name, commit)| ["option no-deref\nupdate ", *name, " ", *commit, "\n"])
        .collect();
    git.bytes_in(&["update-ref", "--stdin"], lines.as_bytes())
        .await
        .map(drop)
}

/// Whether the project Sprite of a side thread holds nothing to lose: zerg
/// has none, or its work tree has no change. `git` is the git of the thread.
/// A job that is `working` there can still write one, so then only a Sprite
/// that is gone counts.
#[cfg(feature = "subthreads")]
pub async fn spent(zerg: &Zerg, project: &str, git: &Git, working: bool) -> bool {
    let synced = synced(git).await;
    let known = synced.is_some();
    let base = match synced {
        Some(base) => Some(base),
        None => commit_at(git, &git.mark(LOST)).await,
    };
    // With neither mark, the thread wrote nothing there.
    let Some(base) = base else {
        return !working;
    };
    match zerg.changes(project, &base).await {
        Ok(changes) => known && !working && changes.files.is_empty() && !changes.cut,
        Err(error) => error.status() == Some(404),
    }
}

/// The refusal of a project whose project Sprite holds no synced commit.
fn not_synced(project: &Project) -> AgentError {
    refuse(format!(
        "{} has no checkout on its project Sprite yet. Call project_sync first",
        project.name
    ))
}

/// The tree of the work tree of a project Sprite, built in the git folder
/// of `lg`.
pub struct Built {
    /// The git with the index of the tree.
    pub git: Git,
    /// The tree.
    pub tree: String,
    /// The index file of this build, which goes when the build goes.
    pub index: TempIndex,
}

/// Builds the tree of the work tree of `project`: the commit [`SYNCED`],
/// with the changed files that zerg sends in place. Each blob goes into
/// the git folder of `lg`, and the tree into an index of its own. A path
/// that is not a path of the work tree, or an answer with more changes
/// than fit, is refused, so a tree never leaves out a change in silence.
///
/// # Errors
///
/// Returns why zerg or git failed, or why a change is refused.
pub async fn build(projects: &Projects, project: &Project, git: &Git) -> Result<Built, AgentError> {
    let base = synced(git).await.ok_or_else(|| not_synced(project))?;
    let changes = projects
        .zerg()?
        .changes(&project.name, &base)
        .await
        .map_err(|e| read_failed(project, &e))?;
    if changes.cut {
        return Err(refuse(format!(
            "the work tree of {} changes more files than one answer of zerg holds, so lg \
             cannot build the whole tree. Undo the changes that you do not need, such as a \
             build folder that .gitignore leaves out, and try again",
            project.name
        )));
    }
    // An index of its own: status calls of one project may run at once.
    let index = TempIndex::new(&git.meta_dir, "lg-sprite-index");
    let staged = git.with_index(index.path().to_path_buf());
    staged
        .ok(&["read-tree", &base], false)
        .await
        .map_err(refuse)?;
    let mut info = Vec::new();
    for change in &changes.files {
        if change.path.is_empty() || !files::readable(&change.path) {
            return Err(refuse(format!(
                "zerg sent `{}`, which is not a path of the work tree",
                super::shown_name(projects, change.path.as_bytes())
            )));
        }
        let line = match &change.bytes {
            Some(bytes) => {
                let blob = staged
                    .bytes_in(&["hash-object", "-w", "--stdin"], bytes)
                    .await
                    .map_err(refuse)?;
                let blob = String::from_utf8_lossy(&blob).trim().to_owned();
                // The mode of the work tree, so a new script or a change
                // of the bit alone reaches the branch.
                let mode = if change.executable {
                    "100755"
                } else {
                    "100644"
                };
                format!("{mode} {blob}\t{}\0", change.path)
            }
            // Mode 0 removes the path from the index.
            None => format!("0 {}\t{}\0", "0".repeat(40), change.path),
        };
        info.extend_from_slice(line.as_bytes());
    }
    if !info.is_empty() {
        staged
            .bytes_in(&["update-index", "-z", "--index-info"], &info)
            .await
            .map_err(refuse)?;
    }
    let tree = staged.ok(&["write-tree"], false).await.map_err(refuse)?;
    Ok(Built {
        git: staged,
        tree: tree.trim().to_owned(),
        index,
    })
}

/// The changed files of `project` against HEAD, and their diff, for
/// `project_status`. HEAD is the commit that the project Sprite checked
/// out, or the branch that `lg` pushed since.
///
/// # Errors
///
/// Returns why the tree did not build.
pub async fn changed(
    projects: &Projects,
    project: &Project,
    git: &Git,
) -> Result<(Vec<String>, String), AgentError> {
    let built = build(projects, project, git).await?;
    let names = built
        .git
        .ok(
            &["diff", "--name-status", "--no-renames", "HEAD", &built.tree],
            false,
        )
        .await
        .map_err(refuse)?;
    let diff = built
        .git
        .ok(&["diff", "--no-renames", "HEAD", &built.tree], false)
        .await
        .unwrap_or_default();
    Ok((names.lines().map(str::to_owned).collect(), diff))
}

/// Writes the bundle of [`SYNC_REF`] at `commit` to `file`. With `base`,
/// the commit that the project Sprite has, it holds the commits after it
/// only. A pack of the whole history reads every object of the repository,
/// which takes a long time on a slow disk.
async fn bundled(
    git: &Git,
    file: &Path,
    commit: &str,
    base: Option<&str>,
) -> Result<(), AgentError> {
    let path = file.to_string_lossy().into_owned();
    let mut args = vec!["bundle", "create", "-q", &path, SYNC_REF];
    let parents = format!("{commit}^@");
    if let Some(base) = base {
        // Git writes no empty bundle. When the base holds the target, the
        // bundle holds the target commit alone.
        let held = git
            .ok(&["merge-base", "--is-ancestor", commit, base], false)
            .await
            .is_ok();
        args.extend(["--not", if held { &parents } else { base }]);
    }
    git.ok(&args, false).await.map_err(refuse)?;
    Ok(())
}

/// Fetches `project` into the git folder, then moves its project Sprite to
/// `target` with a bundle. Without `discard`, a work tree with changes
/// stays as it is. Returns where it moved, or `None` when it stayed.
///
/// The bundle holds the commits after the last sync only. When the Sprite
/// refuses it, the whole history follows.
///
/// `refs` is the turn at the refs of the project. Each bundle needs it. The
/// send of a whole history does not, when the Sprite belongs to one thread:
/// it can take minutes, and another thread can sync in that time.
///
/// # Errors
///
/// Returns why git or zerg failed.
pub async fn sync(
    projects: &Projects,
    project: &Project,
    git: &Git,
    target: &str,
    discard: bool,
    refs: Option<OwnedMutexGuard<()>>,
) -> Result<Option<String>, AgentError> {
    let commit = git
        .ok(
            &["rev-parse", "--verify", &format!("{target}^{{commit}}")],
            false,
        )
        .await
        .map_err(refuse)?;
    let commit = commit.trim().to_owned();
    git.ok(&["update-ref", SYNC_REF, &commit], false)
        .await
        .map_err(refuse)?;
    let bundle = git.meta_dir.join("lg-sync.bundle");
    let base = synced(git).await;
    bundled(git, &bundle, &commit, base.as_deref()).await?;
    // A send of the new commits is short, and a second bundle may follow it.
    // So the turn at the refs ends here for a whole history only.
    #[cfg(feature = "subthreads")]
    let mut refs = refs.filter(|_| base.is_some() || !projects.owns(project));
    let zerg = projects.zerg()?;
    let mut sent = zerg.sync(&project.name, &commit, discard, &bundle).await;
    // A Sprite that lost the base, as after a restore or a new Sprite,
    // refuses the new commits alone. zerg answers 400 and checks nothing
    // out, so the whole history can follow.
    if base.is_some() && matches!(&sent, Err(ZergError::Refused { status: 400, .. })) {
        tracing::info!(
            project = %project.name,
            "the project Sprite refused the new commits alone, so the whole history follows"
        );
        bundled(git, &bundle, &commit, None).await?;
        #[cfg(feature = "subthreads")]
        {
            refs = refs.filter(|_| !projects.owns(project));
        }
        sent = zerg.sync(&project.name, &commit, discard, &bundle).await;
    }
    std::fs::remove_file(&bundle).ok();
    match sent {
        Ok(head) => {
            if head != commit {
                return Err(unsure(format!(
                    "zerg checked out {head} on the project Sprite of {}, not {commit}",
                    project.name
                )));
            }
            point_refs(git, &[(&git.mark(SYNCED), &commit), ("HEAD", &commit)])
                .await
                .map_err(unsure)?;
            drop(refs);
            Ok(Some(commit))
        }
        Err(ZergError::Refused {
            status: 409,
            dirty: true,
            ..
        }) => Ok(None),
        Err(error) => Err(zerg_failed(project, &error)),
    }
}

/// Reads the whole file `path` of the project Sprite, page by page, up to
/// [`MAX_EDIT_FILE`] bytes. `None` when the file does not exist.
async fn whole_file(
    zerg: &Zerg,
    project: &Project,
    path: &str,
) -> Result<Option<Vec<u8>>, AgentError> {
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let window = match zerg.read(&project.name, path, offset).await {
            Ok(window) => window,
            Err(error) => {
                // A path that its folder does not list is a new file. A
                // list that fails proves nothing, so the edit stops.
                if offset == 0 {
                    match exists(zerg, project, path).await {
                        Ok(false) => return Ok(None),
                        Ok(true) => {}
                        Err(listed) => return Err(read_failed(project, &listed)),
                    }
                }
                return Err(read_failed(project, &error));
            }
        };
        if window.size > MAX_EDIT_FILE {
            return Err(refuse(format!(
                "`{path}` holds {} bytes, more than an edit reads ({MAX_EDIT_FILE})",
                window.size
            )));
        }
        let got = window.bytes.len() as u64;
        bytes.extend_from_slice(&window.bytes);
        offset = offset.saturating_add(got);
        if !window.more || got == 0 {
            return Ok(Some(bytes));
        }
    }
}

/// Whether the folder of `path` lists it as a file.
///
/// zerg answers 400 for a folder that does not exist, and then the file is
/// missing too. Any other failure, such as a Sprite that does not answer,
/// is an error: it proves nothing about the file, and an edit that took
/// it as missing could overwrite the file with a create.
async fn exists(zerg: &Zerg, project: &Project, path: &str) -> Result<bool, ZergError> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let listing = match zerg.list(&project.name, folder).await {
        Ok(listing) => listing,
        Err(error) if error.status() == Some(400) => return Ok(false),
        Err(error) => return Err(error),
    };
    // A long folder lists only its first page. Then the file may exist.
    Ok(listing.more || listing.entries.iter().any(|entry| entry == name))
}

/// `project_read` on a project Sprite: a file from `offset`, or a folder.
///
/// # Errors
///
/// Returns why zerg failed, or why the path is refused.
pub async fn read(
    projects: &Projects,
    project: &Project,
    path: &str,
    offset: u64,
) -> Result<Value, AgentError> {
    if !files::readable(path) {
        return Err(refuse(format!(
            "`{path}` is not a path of the checkout: relative, with `/`, and no `..` or `.git`"
        )));
    }
    let zerg = projects.zerg()?;
    let folder = |listing: super::zerg::Listing| json!({"path": path, "entries": listing.entries, "more": listing.more});
    if path.is_empty() {
        let listing = zerg
            .list(&project.name, path)
            .await
            .map_err(|e| zerg_failed(project, &e))?;
        return Ok(folder(listing));
    }
    let window = match zerg.read(&project.name, path, offset).await {
        Ok(window) => window,
        Err(error) => {
            // A folder does not read as a file, so it lists.
            return zerg.list(&project.name, path).await.map_or_else(
                |_| Err(zerg_failed(project, &error)),
                |listing| Ok(folder(listing)),
            );
        }
    };
    let mut slice = window.bytes.as_slice();
    let end = window.offset.saturating_add(slice.len() as u64);
    // A cut in the middle of a character ends the text before it.
    let text = loop {
        match std::str::from_utf8(slice) {
            Ok(text) => break text.to_owned(),
            Err(error) if error.error_len().is_none() && end < window.size => {
                slice = &slice[..error.valid_up_to()];
            }
            Err(_) => return Err(refuse(format!("`{path}` is not UTF-8 text"))),
        }
    };
    let more = window.offset.saturating_add(text.len() as u64) < window.size;
    Ok(json!({
        "path": path,
        "size": window.size,
        "offset": window.offset,
        "more": more,
        "text": text,
    }))
}

/// `project_edit` on a project Sprite: reads each file, applies the edits
/// with the kernel of `lg`, and writes the results in one call.
///
/// # Errors
///
/// Returns why an edit does not apply, or why zerg failed.
pub async fn edit(
    projects: &Projects,
    project: &Project,
    edits: &[Edit],
) -> Result<Vec<Change>, AgentError> {
    let zerg = projects.zerg()?;
    let mut base: BTreeMap<String, edit::BaseFile> = BTreeMap::new();
    for path in edits.iter().map(Edit::path) {
        if base.contains_key(path) {
            continue;
        }
        let file = whole_file(zerg, project, path)
            .await?
            .map(|bytes| String::from_utf8(bytes).map_err(|_| ()));
        base.insert(path.to_owned(), file);
    }
    let changes = edit::apply(&base, edits).map_err(|e| refuse(e.to_string()))?;
    let puts: Vec<Put> = changes
        .iter()
        .map(|change| Put {
            path: change.path.clone(),
            bytes: change.after.as_ref().map(|after| after.as_bytes().to_vec()),
        })
        .collect();
    zerg.write(&project.name, &puts)
        .await
        .map_err(|e| zerg_failed(project, &e))?;
    Ok(changes)
}

/// The place of `name` in the projects, or the refusal of a name that is
/// not a project.
fn named<'a>(projects: &'a Projects, input: &Value) -> Result<&'a Project, AgentError> {
    projects.project(text(input, "project")?)
}

/// `project_checkpoint`: a checkpoint of the project Sprite.
fn project_checkpoint(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_checkpoint",
        format!(
            "Make a checkpoint of the project Sprite of a project: its files, its packages \
             and its caches, so project_restore can go back to it. Make one before a risky \
             change. Projects with a project Sprite only. {WHERE}"
        ),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "comment": {"type": "string", "description": "What the checkpoint holds, 200 bytes at most."},
            },
            "required": ["project"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = named(&projects, &input)?;
                projects.sprite_route(project, &ctx, true)?;
                // No cleanup takes the checkout before its marks are right.
                #[cfg(feature = "subthreads")]
                let _writes = projects.checkout(project).await;
                let comment = input["comment"].as_str().unwrap_or_default();
                if comment.len() > MAX_COMMENT {
                    return Err(refuse(format!(
                        "`comment` is {MAX_COMMENT} bytes at most"
                    )));
                }
                let id = projects
                    .zerg()?
                    .checkpoint(&project.name, comment)
                    .await
                    .map_err(|e| zerg_failed(project, &e))?;
                let git = projects.git(project);
                // The synced commit and HEAD of the checkpoint, so a restore
                // moves the base of each change and the parent of the next
                // branch back with it.
                if is_checkpoint_id(&id)
                    && let Some(base) = synced(&git).await
                {
                    let head = commit_at(&git, "HEAD").await.unwrap_or_else(|| base.clone());
                    point_refs(
                        &git,
                        &[
                            (&git.mark(&format!("{CHECKPOINT_REFS}{id}")), &base),
                            (&git.mark(&format!("{CHECKPOINT_HEADS}{id}")), &head),
                        ],
                    )
                    .await
                    .ok();
                }
                Ok(json!({"project": project.name, "checkpoint": id}))
            }
        },
    )
    .effect(ToolEffect::Write)
    .shared()
}

/// Whether zerg named a checkpoint with an id that can name a ref.
fn is_checkpoint_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && !id.contains("..")
        && !matches!(id.rsplit_once('.'), Some((_, "lock")))
}

/// `project_checkpoints`: the checkpoints of a project Sprite.
fn project_checkpoints(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_checkpoints",
        format!(
            "List the checkpoints of the project Sprite of a project, newest first, with the \
             time and the comment of each. Projects with a project Sprite only. {WHERE}"
        ),
        json!({
            "type": "object",
            "properties": {"project": {"type": "string"}},
            "required": ["project"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = named(&projects, &input)?;
                projects.sprite_route(project, &ctx, false)?;
                let checkpoints = projects
                    .zerg()?
                    .checkpoints(&project.name)
                    .await
                    .map_err(|e| zerg_failed(project, &e))?;
                Ok(json!({"project": project.name, "checkpoints": checkpoints}))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    // A comment may come from a run of the repository.
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `project_restore`: a restore of a checkpoint of a project Sprite.
fn project_restore(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::with_context(
        "project_restore",
        format!(
            "Restore a checkpoint of the project Sprite of a project. Each file, package and \
             cache goes back to the checkpoint, and each change since is lost. It touches no \
             other project and nothing of you. Projects with a project Sprite only. {WHERE}"
        ),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "checkpoint": {"type": "string", "description": "The id of the checkpoint, such as `v3`."},
            },
            "required": ["project", "checkpoint"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move {
                let project = named(&projects, &input)?;
                projects.sprite_route(project, &ctx, true)?;
                // No cleanup takes the checkout before its marks are right.
                #[cfg(feature = "subthreads")]
                let _writes = projects.checkout(project).await;
                let id = text(&input, "checkpoint")?;
                let restored = projects
                    .zerg()?
                    .restore(&project.name, id)
                    .await
                    .map_err(|e| zerg_failed(project, &e))?;
                let git = projects.git(project);
                let kept = if is_checkpoint_id(&restored) {
                    commit_at(&git, &git.mark(&format!("{CHECKPOINT_REFS}{restored}"))).await
                } else {
                    None
                };
                let note = if let Some(base) = kept {
                    // An older lg kept no HEAD. The synced commit is then
                    // the parent: the branch holds each edit, and no
                    // revert of a later sync.
                    let head = commit_at(&git, &git.mark(&format!("{CHECKPOINT_HEADS}{restored}")))
                        .await
                        .unwrap_or_else(|| base.clone());
                    point_refs(&git, &[(&git.mark(SYNCED), &base), ("HEAD", &head)])
                        .await
                        .map_err(unsure)?;
                    format!("the changes now count from {base}, the checkout of the checkpoint")
                } else {
                    // lg does not know which commit the checkpoint holds,
                    // so no tree builds until a sync.
                    if let Some(base) = synced(&git).await {
                        point_refs(&git, &[(&git.mark(LOST), &base)])
                            .await
                            .map_err(unsure)?;
                    }
                    git.ok(&["update-ref", "-d", &git.mark(SYNCED)], false).await.ok();
                    String::from(
                        "lg did not make this checkpoint, so it does not know its commit. Call \
                         project_sync with `discard` before you push",
                    )
                };
                Ok(json!({"project": project.name, "restored": restored, "note": note}))
            }
        },
    )
    .effect(ToolEffect::Write)
    .shared()
}

/// The checkpoint tools, for a config with a project Sprite.
#[must_use]
pub fn tools(projects: &Arc<Projects>) -> Vec<Arc<dyn Tool>> {
    vec![
        project_checkpoint(projects),
        project_checkpoints(projects),
        project_restore(projects),
    ]
}

/// The key of a run: the effect key of the call when zerg takes it, or
/// its SHA-256 in hex.
pub(super) fn run_key(ctx: &ToolContext) -> String {
    let key = ctx.effect_key();
    if (1..=MAX_KEY).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()) {
        key
    } else {
        sha2::Sha256::digest(key.as_bytes())
            .iter()
            .fold(String::new(), |mut hex, byte| {
                use std::fmt::Write as _;
                let _ = write!(hex, "{byte:02x}");
                hex
            })
    }
}

/// The wall clock that a run asks for, in seconds: `timeout_secs`, or the
/// wall clock of the engine limits rounded up.
pub(super) fn asked_secs(input: &Value) -> Option<u64> {
    littleguy_core::tool_args::whole_u64(&input["timeout_secs"]).or_else(|| {
        littleguy_core::tool_args::whole_u64(&input["limits"]["wall_clock_ms"])
            .map(|ms| ms.div_ceil(1_000))
    })
}

/// The wall clock of a run in seconds: the one that it asks for, or the
/// default.
fn timeout_of(input: &Value) -> Result<u64, AgentError> {
    match asked_secs(input) {
        None => Ok(DEFAULT_TIMEOUT_SECS),
        Some(secs) if (1..=MAX_TIMEOUT_SECS).contains(&secs) => Ok(secs),
        Some(_) => Err(refuse(format!(
            "`timeout_secs` is from 1 to {MAX_TIMEOUT_SECS} on a project Sprite{LONGER}"
        ))),
    }
}

/// Refuses `input` when it has a field of the sandbox that a project Sprite
/// does not take.
pub(super) fn refuse_fields(projects: &Projects, input: &Value) -> Result<(), AgentError> {
    for field in ["args", "stdin", "files", "env", "outputs", "workspace"] {
        let given = match &input[field] {
            Value::Null => false,
            Value::Array(items) => !items.is_empty(),
            Value::Object(items) => !items.is_empty(),
            Value::String(text) => !text.is_empty(),
            _ => true,
        };
        if given {
            // The shell mode has no project_edit, so the hint names it only
            // where it is.
            let write = if projects.config.tools == littleguy_core::ProjectTools::Typed {
                "write files with project_edit or with the code"
            } else {
                "write files with the code"
            };
            return Err(refuse(format!(
                "`{field}` does not go to a project Sprite. With `project`, send `runtime`, \
                 `code` and `timeout_secs`, and {write}"
            )));
        }
    }
    Ok(())
}

/// Checks that `runtime` is one of a project Sprite.
pub(super) fn check_runtime(runtime: &str) -> Result<(), AgentError> {
    if RUNTIMES.contains(&runtime) {
        return Ok(());
    }
    Err(refuse(format!(
        "the runtimes of a project Sprite: {}",
        RUNTIMES.join(", ")
    )))
}

/// Runs the code of `input` on the project Sprite of `project`.
async fn run(
    projects: &Projects,
    project: &Project,
    input: &Value,
    ctx: &ToolContext,
) -> Result<Value, AgentError> {
    refuse_fields(projects, input)?;
    let runtime = text(input, "runtime")?;
    check_runtime(runtime)?;
    let code = text(input, "code")?;
    let key = run_key(ctx);
    let call = RunCall {
        key: &key,
        runtime,
        code,
        timeout_secs: timeout_of(input)?,
    };
    let zerg = projects.zerg()?;
    // A cancel drops the call, which closes the link, and zerg then ends
    // the run on the project Sprite.
    let outcome = tokio::select! {
        outcome = zerg.run(&project.name, &call) => outcome,
        () = ctx.cancel.cancelled() => {
            return Err(unsure("the run was cancelled, so zerg ended it"));
        }
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) if error.status() == Some(409) => {
            // That run is an earlier try of this call.
            return Err(unsure(format!(
                "a run with the key {key} still runs on the project Sprite of {}. Wait, then \
                 call again",
                project.name
            )));
        }
        Err(error) => return Err(zerg_failed(project, &error)),
    };
    let mut answer = json!({
        "project": project.name,
        "exit_code": outcome.exit,
        "timed_out": outcome.exit == 124,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "log": format!("/home/sprite/.lg-runs/{}.log", outcome.log),
    });
    if outcome.cut {
        answer["note"] = json!(format!(
            "a stream lost its start: each keeps its last {} KiB. The log on the project \
             Sprite holds the whole output; read it with `cat` in a later run",
            super::zerg::MAX_RUN_STREAM / 1024
        ));
    }
    if outcome.replayed {
        answer["replayed"] = json!(true);
    }
    Ok(answer)
}

/// The `run_code` tool when a project has a project Sprite.
///
/// It keeps the name `run_code`, so each gate holds it as it holds the
/// engine tool. A call with `project` runs on the project Sprite of that
/// project. A call without `project` goes to `inner`, the tool of
/// `[sandbox]`, exactly as before. With no `[sandbox]`, such a call is
/// refused.
pub struct SpriteCode {
    inner: Option<Arc<dyn Tool>>,
    projects: Arc<Projects>,
    /// Where a long run goes.
    #[cfg(feature = "jobs")]
    background: Option<super::sprite_jobs::Background>,
    description: String,
}

impl std::fmt::Debug for SpriteCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpriteCode")
            .field("local", &self.inner.is_some())
            .finish_non_exhaustive()
    }
}

impl SpriteCode {
    /// The tool, with `inner` for a call without `project`.
    #[must_use]
    pub fn new(inner: Option<Arc<dyn Tool>>, projects: Arc<Projects>) -> Self {
        let names: Vec<&str> = projects
            .config
            .projects
            .iter()
            .filter(|project| project.sprite)
            .map(|project| project.name.as_str())
            .collect();
        let own = format!(
            "With `project`, the code runs in the work tree of that project on its project \
             Sprite ({}), as the user `sprite`, with `runtime` ({}), `code` and \
             `timeout_secs` (1 to {MAX_TIMEOUT_SECS}, {DEFAULT_TIMEOUT_SECS} by default){LONGER}. It \
             runs at once, with no approval wait. Its output is outside text. The whole \
             output goes to a log on the project Sprite, outside the work tree. {WHERE}",
            names.join(", "),
            RUNTIMES.join(", "),
        );
        let description = inner.as_ref().map_or_else(
            || format!("Run code on the project Sprite of a project. {own}"),
            |inner| {
                format!(
                    "{} Without `project`, the call runs as described here. {own}",
                    inner.description()
                )
            },
        );
        let description = projects.told_rules(description);
        Self {
            inner,
            projects,
            #[cfg(feature = "jobs")]
            background: None,
            description,
        }
    }

    /// The tool that runs `cargo` and each long run as a job of
    /// `background`.
    #[cfg(feature = "jobs")]
    #[must_use]
    pub fn with_jobs(mut self, background: Option<super::sprite_jobs::Background>) -> Self {
        if background.is_some() {
            let _ = std::fmt::Write::write_fmt(
                &mut self.description,
                format_args!(
                    " With `project`, a cargo build, test or lint, and a run with a \
                     `timeout_secs` of more than {MAX_TIMEOUT_SECS}, becomes a background job: {} \
                     seconds at most, an hour by default. When it does not end within seconds, \
                     the answer is its job id, and job_status shows its output. Cargo inside \
                     a script or `bash -c` may go undetected. Editor Stop ends the turn, not the \
                     job. Use job_status to list jobs and job_cancel to stop one.",
                    super::sprite_jobs::MAX_SECS
                ),
            );
        }
        self.background = background;
        self
    }

    /// The longest `timeout_secs` of a run on a project Sprite.
    const fn most_secs(&self) -> u64 {
        #[cfg(feature = "jobs")]
        if self.background.is_some() {
            return super::sprite_jobs::MAX_SECS;
        }
        #[cfg(not(feature = "jobs"))]
        let _ = self;
        MAX_TIMEOUT_SECS
    }

    /// Wraps the tool in an `Arc` for a harness.
    #[must_use]
    pub fn shared(self) -> Arc<dyn Tool> {
        Arc::new(self)
    }
}

impl Tool for SpriteCode {
    fn name(&self) -> &str {
        crate::sandbox::TOOL
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        let mut schema = self.inner.as_ref().map_or_else(
            || {
                json!({
                    "type": "object",
                    "properties": {
                        "runtime": {"type": "string", "enum": RUNTIMES},
                        "code": {"type": "string"},
                    },
                    "required": ["project", "runtime", "code"],
                })
            },
            |inner| inner.input_schema(),
        );
        if let Some(properties) = schema["properties"].as_object_mut() {
            properties.insert(
                String::from("project"),
                json!({"type": "string", "description": "A project with a project Sprite: the code runs there."}),
            );
            properties.insert(
                String::from("timeout_secs"),
                json!({"type": "integer", "minimum": 1, "maximum": self.most_secs(),
                       "description": "The wall clock of a run on a project Sprite."}),
            );
        }
        schema
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            let Some(name) = input.get("project").and_then(Value::as_str) else {
                let Some(inner) = &self.inner else {
                    return Err(refuse(
                        "name `project`: without [sandbox], run_code runs only on a project \
                         Sprite",
                    ));
                };
                return inner.execute(input, ctx).await;
            };
            let project = self.projects.project(name)?;
            #[cfg(feature = "jobs")]
            if let Some(background) = &self.background
                && super::sprite_jobs::takes(&input, MAX_TIMEOUT_SECS)
            {
                return super::sprite_jobs::run_code(background, &self.projects, &input, ctx).await;
            }
            self.projects.sprite_route(project, ctx, true)?;
            #[cfg(feature = "subthreads")]
            let _work_tree = self.projects.pin(project).await;
            run(&self.projects, project, &input, ctx).await
        })
    }

    fn uses_workspace(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.uses_workspace())
    }

    /// A run on a project Sprite reaches the package registries.
    fn effect(&self) -> ToolEffect {
        ToolEffect::External
    }

    /// The output of a run comes from code of the repository.
    fn labels(&self) -> &[String] {
        static LABELS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        LABELS.get_or_init(|| vec![String::from(labels::UNTRUSTED_INPUT)])
    }
}

#[cfg(test)]
#[path = "sprite_tests.rs"]
pub mod tests;
