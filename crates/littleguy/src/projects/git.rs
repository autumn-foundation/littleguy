//! The git calls of a project (ADR `coding-in-a-project`).
//!
//! Only the daemon runs `git`. Each call reads no system and no global
//! config, runs no hook, no fsmonitor and no credential helper, and
//! reaches only the scheme of the git proxy. The git folder of a project
//! lives outside its checkout, so a file in the checkout cannot add a hook
//! or a filter. The MCP token reaches only the calls that talk to the
//! proxy, in the environment of that one call, never in a file.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Command;

/// The longest that one git call takes.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(600);

/// The most bytes of the output of one git call that the daemon keeps.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// The header that names the side thread of a remote call to zerg.
#[cfg(all(feature = "project-sprite", feature = "subthreads"))]
const THREAD_HEADER: &str = "Zerg-Thread";

/// The most bytes of one part of an output.
const PART: usize = 64 * 1024;

/// Takes each part of an output, and says whether to read on.
type TakePart<'a> = dyn FnMut(&[u8]) -> ControlFlow<()> + Send + 'a;

/// Adds `part` to `kept`, up to `max` bytes in all.
fn keep(kept: &mut Vec<u8>, part: &[u8], max: usize) {
    let room = max.saturating_sub(kept.len());
    kept.extend_from_slice(&part[..part.len().min(room)]);
}

/// Gives each part of `from` to `take`, until the end or a break. Returns
/// whether `take` stopped it. It closes `from` when it returns.
async fn read_parts(
    mut from: impl AsyncRead + Unpin + Send,
    take: &mut TakePart<'_>,
) -> std::io::Result<bool> {
    let mut buffer = vec![0; PART];
    loop {
        let read = from.read(&mut buffer).await?;
        if read == 0 {
            return Ok(false);
        }
        if take(&buffer[..read]).is_break() {
            return Ok(true);
        }
    }
}

/// What a git call printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    /// Whether it ended with status 0.
    pub ok: bool,
    /// What it printed on stdout.
    pub stdout: String,
    /// What it printed on stderr.
    pub stderr: String,
}

/// An index file of one build of a tree, removed when it is dropped.
///
/// Each build takes a file of its own, so two builds of one project at
/// once never share an index or its lock. Only a project Sprite builds a
/// tree this way.
#[cfg(feature = "project-sprite")]
#[derive(Debug)]
#[must_use = "the index file goes when this is dropped"]
pub struct TempIndex {
    path: PathBuf,
}

#[cfg(feature = "project-sprite")]
impl TempIndex {
    /// A new index file in `meta_dir`, with a name no other build of this
    /// process holds.
    pub fn new(meta_dir: &Path, stem: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            path: meta_dir.join(format!("{stem}-{}-{n}", std::process::id())),
        }
    }

    /// The path of the index file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(feature = "project-sprite")]
impl Drop for TempIndex {
    fn drop(&mut self) {
        // A file that was never written is not there to remove.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The git of one project: its checkout, its git folder and the proxy.
#[derive(Clone)]
pub struct Git {
    /// The checkout.
    pub work_tree: PathBuf,
    /// The git folder, outside the checkout.
    pub meta_dir: PathBuf,
    /// The URL of the repository at the proxy.
    pub url: String,
    /// The MCP token of the agent.
    token: String,
    /// The name and the mail of each commit.
    author: String,
    /// The index file of the calls, or `None` for the index of the git
    /// folder.
    index: Option<PathBuf>,
    /// The prefix of the refs that `lg` keeps for one work tree of a project
    /// Sprite.
    #[cfg(feature = "project-sprite")]
    marks: String,
    /// The side thread that has a project Sprite of its own. Each remote call
    /// names it, so zerg knows which thread pushed a branch.
    #[cfg(all(feature = "project-sprite", feature = "subthreads"))]
    seat: Option<u64>,
}

impl std::fmt::Debug for Git {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Git")
            .field("work_tree", &self.work_tree)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// The scheme of `url`, such as `https`.
fn scheme(url: &str) -> &str {
    url.split_once("://").map_or("file", |(scheme, _)| scheme)
}

impl Git {
    /// The git of a project. `author` names each commit.
    #[must_use]
    pub fn new(
        work_tree: PathBuf,
        meta_dir: PathBuf,
        url: String,
        token: String,
        author: &str,
    ) -> Self {
        // git runs inside the checkout, so a relative path would start
        // there. Both paths start at the folder of the daemon instead.
        let absolute = |path: PathBuf| std::path::absolute(&path).unwrap_or(path);
        Self {
            work_tree: absolute(work_tree),
            meta_dir: absolute(meta_dir),
            url,
            token,
            author: author.to_owned(),
            index: None,
            #[cfg(feature = "project-sprite")]
            marks: String::from("refs/lg/"),
            #[cfg(all(feature = "project-sprite", feature = "subthreads"))]
            seat: None,
        }
    }

    /// The same git, whose marks are those of the project Sprite of the side
    /// thread at `seat`. They live beside the others and not in the worktree,
    /// because a prune in another worktree does not count its refs.
    #[cfg(all(feature = "project-sprite", feature = "subthreads"))]
    #[must_use]
    pub fn of_seat(mut self, seat: u64) -> Self {
        self.marks = format!("refs/lg/seat/{seat}/");
        self.seat = Some(seat);
        self
    }

    /// The ref `name` of the marks of this work tree.
    #[cfg(feature = "project-sprite")]
    #[must_use]
    pub fn mark(&self, name: &str) -> String {
        format!("{}{name}", self.marks)
    }

    /// The same git with `work_tree` as the checkout and `index` as the
    /// index file. A mutant arm uses it, so the checkout and its index stay
    /// as they are.
    #[cfg(feature = "mutants")]
    #[must_use]
    pub fn in_tree(&self, work_tree: PathBuf, index: PathBuf) -> Self {
        Self {
            work_tree,
            index: Some(index),
            ..self.clone()
        }
    }

    /// The same git with `index` as the index file. The tree of a project
    /// Sprite builds in its own index, so the index of the git folder stays
    /// as it is.
    #[cfg(feature = "project-sprite")]
    #[must_use]
    pub fn with_index(&self, index: PathBuf) -> Self {
        Self {
            index: Some(index),
            ..self.clone()
        }
    }

    /// The whole stdout of a local `git` call that reads `input` on stdin.
    ///
    /// # Errors
    ///
    /// Returns why git did not run, or its stderr when it failed.
    #[cfg(feature = "project-sprite")]
    pub async fn bytes_in(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
        use tokio::io::AsyncWriteExt as _;
        let mut command = self.command(args, false);
        command.stdin(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("git did not start: {e}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| String::from("git has no stdin"))?;
        let feed = async move {
            let wrote = stdin.write_all(input).await;
            // The end of stdin ends the input of git.
            drop(stdin);
            wrote
        };
        let (wrote, output) = tokio::time::timeout(GIT_TIMEOUT, async {
            tokio::join!(feed, child.wait_with_output())
        })
        .await
        .map_err(|_| format!("git {} took longer than {GIT_TIMEOUT:?}", args.join(" ")))?;
        let output = output.map_err(|e| format!("git did not run: {e}"))?;
        wrote.map_err(|e| format!("git did not read its input: {e}"))?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            let kept = &output.stderr[..output.stderr.len().min(MAX_OUTPUT)];
            Err(format!(
                "git {} failed: {}",
                args.first().copied().unwrap_or_default(),
                String::from_utf8_lossy(kept).trim()
            ))
        }
    }

    /// Whether the git folder is there, with or without a checkout of its
    /// own. It can hold the commits of a side thread.
    #[cfg(feature = "mutants")]
    #[must_use]
    pub fn is_made(&self) -> bool {
        self.meta_dir.join("HEAD").is_file()
    }

    /// Whether the project is checked out. A sync puts HEAD at a commit. A
    /// git folder whose HEAD still names a branch is new: its first sync did
    /// not end, or only a side thread has a checkout.
    #[must_use]
    pub fn exists(&self) -> bool {
        std::fs::read_to_string(self.meta_dir.join("HEAD"))
            .is_ok_and(|head| !head.starts_with("ref:"))
    }

    /// Runs `git` with `args`. With `remote`, the call carries the token
    /// and may reach the proxy. It keeps at most [`MAX_OUTPUT`] bytes of
    /// each stream, replaces the token and changes bad UTF-8. Do not use
    /// its output for a check. Use [`Git::bytes`].
    ///
    /// # Errors
    ///
    /// Returns why git did not run or did not end in time.
    pub async fn run(&self, args: &[&str], remote: bool) -> Result<GitOutput, String> {
        let mut stdout = Vec::new();
        let (ok, stderr) = self
            .spawn(args, remote, &mut |part| {
                // Read on past the cut, so that git ends with its status.
                keep(&mut stdout, part, MAX_OUTPUT);
                ControlFlow::Continue(())
            })
            .await?;
        let text = |bytes: &[u8]| self.without_token(&String::from_utf8_lossy(bytes));
        Ok(GitOutput {
            ok,
            stdout: text(&stdout),
            stderr: text(&stderr),
        })
    }

    /// `text` with no token in it. A git that only reads its own folder has
    /// none, and an empty pattern matches between all letters.
    fn without_token(&self, text: &str) -> String {
        if self.token.is_empty() {
            return text.to_owned();
        }
        text.replace(&self.token, "<token>")
    }

    /// The current remote branch heads, or none if the listing is unavailable
    /// or incomplete. Cleanup must not rely on a truncated response.
    #[cfg(feature = "subthreads")]
    pub(super) async fn remote_heads(&self) -> Option<String> {
        let mut stdout = Vec::new();
        let mut cut = false;
        let (ok, _) = self
            .spawn(&["ls-remote", "--heads", &self.url], true, &mut |part| {
                cut |= part.len() > MAX_OUTPUT.saturating_sub(stdout.len());
                keep(&mut stdout, part, MAX_OUTPUT);
                ControlFlow::Continue(())
            })
            .await
            .ok()?;
        if !ok || cut {
            return None;
        }
        String::from_utf8(stdout).ok()
    }

    /// The whole stdout of a local `git` call, as bytes: no cut and no
    /// redaction. Each check reads it, so it must see every byte.
    ///
    /// # Errors
    ///
    /// Returns why git did not run, or its stderr when it failed.
    pub async fn bytes(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let mut stdout = Vec::new();
        self.parts(args, &mut |part| {
            stdout.extend_from_slice(part);
            ControlFlow::Continue(())
        })
        .await?;
        Ok(stdout)
    }

    /// Gives the stdout of a local `git` call to `take`, in parts of at
    /// most [`PART`] bytes: no cut and no redaction. Nothing here keeps the
    /// stdout, so its size does not matter. When `take` breaks, git stops
    /// and the call succeeds.
    ///
    /// # Errors
    ///
    /// Returns why git did not run, or its stderr when it failed.
    pub async fn parts(&self, args: &[&str], take: &mut TakePart<'_>) -> Result<(), String> {
        let (ok, stderr) = self.spawn(args, false, take).await?;
        if ok {
            Ok(())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.first().copied().unwrap_or_default(),
                self.without_token(&String::from_utf8_lossy(&stderr)).trim()
            ))
        }
    }

    /// Runs `git` with `args`, and gives each part of its stdout to `take`.
    /// Returns whether it ended well or `take` stopped it, and at most
    /// [`MAX_OUTPUT`] bytes of its stderr.
    async fn spawn(
        &self,
        args: &[&str],
        remote: bool,
        take: &mut TakePart<'_>,
    ) -> Result<(bool, Vec<u8>), String> {
        let mut child = self
            .command(args, remote)
            .spawn()
            .map_err(|e| format!("git did not start: {e}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| String::from("git has no stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| String::from("git has no stderr"))?;
        let mut errors = Vec::new();
        let mut take_error = |part: &[u8]| {
            keep(&mut errors, part, MAX_OUTPUT);
            ControlFlow::Continue(())
        };
        // Read both at once: git waits while either pipe is full. After a
        // break, stdout is closed, and the next write of git ends it.
        let (stopped, status) = tokio::time::timeout(GIT_TIMEOUT, async {
            let (stopped, _) = tokio::try_join!(
                read_parts(stdout, take),
                read_parts(stderr, &mut take_error)
            )?;
            Ok::<_, std::io::Error>((stopped, child.wait().await?))
        })
        .await
        .map_err(|_| format!("git {} took longer than {GIT_TIMEOUT:?}", args.join(" ")))?
        .map_err(|e| format!("git did not run: {e}"))?;
        Ok((stopped || status.success(), errors))
    }

    /// The `git` command of `args`. With `remote`, it carries the token.
    fn command(&self, args: &[&str], remote: bool) -> Command {
        let mut command = Command::new("git");
        let path = std::env::var_os("PATH").unwrap_or_default();
        command
            .env_clear()
            .env("PATH", path)
            .env("HOME", home_of(&self.meta_dir))
            .env("LC_ALL", "C")
            .env("GIT_DIR", &self.meta_dir)
            .env("GIT_WORK_TREE", &self.work_tree)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("GIT_AUTHOR_NAME", &self.author)
            .env(
                "GIT_AUTHOR_EMAIL",
                format!("{}@littleguy.invalid", self.author),
            )
            .env("GIT_COMMITTER_NAME", &self.author)
            .env(
                "GIT_COMMITTER_EMAIL",
                format!("{}@littleguy.invalid", self.author),
            )
            .current_dir(&self.work_tree)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Windows opens no socket in a process that has no `SystemRoot`, so
        // git would reach no host.
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            // A link in the checkout is a plain file, so no read follows it.
            "core.symlinks=false",
            "credential.helper=",
            "protocol.allow=never",
            "submodule.recurse=false",
            "commit.gpgSign=false",
            "init.defaultBranch=main",
        ] {
            command.arg("-c").arg(setting);
        }
        command
            .arg("-c")
            .arg(format!("protocol.{}.allow=always", scheme(&self.url)));
        if remote {
            // The token goes in the environment of this call only.
            command
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.extraHeader")
                .env(
                    "GIT_CONFIG_VALUE_0",
                    format!("Authorization: Bearer {}", self.token),
                );
            #[cfg(all(feature = "project-sprite", feature = "subthreads"))]
            if let Some(seat) = self.seat {
                command
                    .env("GIT_CONFIG_COUNT", "2")
                    .env("GIT_CONFIG_KEY_1", "http.extraHeader")
                    .env("GIT_CONFIG_VALUE_1", format!("{THREAD_HEADER}: {seat}"));
            }
        }
        if let Some(index) = &self.index {
            command.env("GIT_INDEX_FILE", index);
        }
        command.args(args);
        command
    }

    /// Runs `git` with `args`, and returns its stdout, or its stderr as the
    /// error. The stdout is the cut text of [`Git::run`], so do not use it
    /// for a check.
    ///
    /// # Errors
    ///
    /// Returns why git failed.
    pub async fn ok(&self, args: &[&str], remote: bool) -> Result<String, String> {
        let output = self.run(args, remote).await?;
        if output.ok {
            Ok(output.stdout)
        } else {
            Err(format!(
                "git {} failed: {}",
                args.first().copied().unwrap_or_default(),
                output.stderr.trim()
            ))
        }
    }
}

/// The home folder of git calls: the folder of the git folders, which
/// holds no config.
fn home_of(meta_dir: &Path) -> PathBuf {
    meta_dir
        .parent()
        .map_or_else(|| meta_dir.to_path_buf(), Path::to_path_buf)
}

#[cfg(test)]
mod tests;
