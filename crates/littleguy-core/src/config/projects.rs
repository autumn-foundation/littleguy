//! The `[projects]` section: checkouts that the assistant codes in (ADR
//! `coding-in-a-project`).
//!
//! The daemon clones and pushes each project with the account that the
//! owner connected in `[san_mateo]` (ADR `projects-with-your-own-account`).
//! With a git proxy, it goes through the proxy with the token of the proxy,
//! and no token of the owner reaches the host. A push goes only to a branch
//! under `lg/<agent>/`, and the agent opens a PR through San Mateo.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    ConfigError, RawTools, RemoteSanMateo, RemoteToken, SanMateoConfig, SandboxBackend,
    SandboxConfig, ToolsConfig, chat_relay::service_url, is_name, is_repo, is_variable,
};

/// The longest project name.
pub const MAX_PROJECT_NAME: usize = 32;

/// The git host of a connected account.
const GIT_HOST: &str = "https://github.com";

/// The San Mateo providers whose accounts are on [`GIT_HOST`]. The last one
/// is for a catalog of the owner. The token of another host never goes there.
const GIT_HOST_PROVIDERS: [&str; 3] = ["github", "github-app", "github-pat"];

/// The most projects of one config.
pub const MAX_PROJECTS: usize = 32;

/// How the model works on the files of a checkout (ADR
/// `the-harness-fits-the-model`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectTools {
    /// `project_read` and `project_edit`, with their checks.
    #[default]
    Typed,
    /// `run_code` with the checkout as its work folder, and no typed file
    /// tools. So the config needs a `[sandbox]` that reaches the checkout.
    Shell,
}

/// The `[projects]` section as the file holds it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawProjects {
    /// The folder of the checkouts. `~` is the home folder. A relative path
    /// starts at the folder of the config. The default is `projects` beside
    /// the config.
    dir: Option<String>,
    /// The name in the branches, `lg/<agent>/<topic>`: 1 to 32 of `a`-`z`,
    /// `0`-`9` and `-`. Give each lg that works on one repository its own.
    /// The default is `littleguy`, or the name in the token of a git proxy.
    agent: Option<String>,
    /// The base URL of a git proxy, such as `https://proxy.example/git`.
    /// Leave it out to reach GitHub with the account that you connected
    /// with `lg connect`. With `[san_mateo] remote`, the default takes its
    /// URL and puts `/git` in place of its last `/sm`.
    git_url: Option<String>,
    /// The variable that holds the token of the git proxy. Set it with
    /// `git_url`. With `[san_mateo] remote`, the default is its
    /// `bearer_env`. With `token_env` there, set both keys: a grant token
    /// opens no git proxy.
    git_token_env: Option<String>,
    /// How the model works on the files: `typed` (the default) gives
    /// `project_read` and `project_edit`. `shell` hides them and leaves
    /// `run_code` in the checkout, so it needs `[sandbox]` with the backend
    /// `process`, `seatbelt` or `host`.
    tools: Option<ProjectTools>,
    /// The projects.
    #[serde(default)]
    project: Vec<RawProject>,
    /// The mutant gate of a branch that changes tests (ADR
    /// `a-test-proves-its-kills`).
    mutants: Option<RawMutants>,
    /// The review of a branch before its PR (ADR `fresh-eyes-before-a-pr`).
    review: Option<RawReview>,
}

/// The `[projects.review]` section as the file holds it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawReview {
    /// Whether a pushed branch needs a review before `open_pr` opens it.
    /// Four reviewers that did not see the work read the change, each from
    /// its own angle. Off: no `review_change`, and `open_pr` works as
    /// before. It is on by default.
    on: Option<bool>,
    /// Whether the review also runs `eg risk` on the change, and the PR
    /// states the result. It needs `eg` beside `lg` or on the PATH, and the
    /// PR says so when `eg` is missing. It is on by default.
    risk: Option<bool>,
}

/// The review of a branch before its PR (ADR `fresh-eyes-before-a-pr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewConfig {
    /// Whether the file has the section. A build without the feature
    /// `change-review` refuses it.
    pub set: bool,
    /// Whether a branch needs a review before its PR.
    pub on: bool,
    /// Whether the review runs `eg risk`.
    pub risk: bool,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            set: false,
            on: true,
            risk: true,
        }
    }
}

/// Reads `[projects.review]`.
fn review(raw: Option<&RawReview>) -> ReviewConfig {
    let base = ReviewConfig::default();
    raw.map_or(base, |raw| ReviewConfig {
        set: true,
        on: raw.on.unwrap_or(base.on),
        risk: raw.risk.unwrap_or(base.risk),
    })
}

/// The `[projects.mutants]` section as the file holds it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawMutants {
    /// Whether a pushed branch that changes a test path runs the mutant
    /// gate, in the background on the project Sprite. A project with no
    /// Sprite of its own runs none. Off: no run, and `open_pr` works as
    /// before. It is on by default.
    on: Option<bool>,
    /// The mutants of one run, from 10 to 2000. Over the bound, a fixed
    /// sample of the head runs. It is 100 by default.
    #[schemars(range(min = 10, max = 2_000))]
    max_mutants: Option<u32>,
    /// The time of the first build and test of one arm in seconds, from 60
    /// to 21600. The later shards of a run get twice this time together. It
    /// is 3600 by default.
    #[schemars(range(min = 60, max = 21_600))]
    timeout_secs: Option<u64>,
    /// The runs that may start in one day, from 1 to 200. It is 10 by
    /// default.
    #[schemars(range(min = 1, max = 200))]
    daily_runs: Option<u32>,
}

/// The mutant gate of a branch that changes tests (ADR
/// `a-test-proves-its-kills`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutantsConfig {
    /// Whether the file has the section. A build without the feature
    /// `mutants` refuses it.
    pub set: bool,
    /// Whether the gate runs.
    pub on: bool,
    /// The mutants of one run.
    pub max_mutants: u32,
    /// The time of the first step of one arm, in seconds. The later steps
    /// get twice this time together.
    pub timeout_secs: u64,
    /// The runs that may start in one day.
    pub daily_runs: u32,
}

impl Default for MutantsConfig {
    fn default() -> Self {
        Self {
            set: false,
            on: true,
            max_mutants: 100,
            timeout_secs: 3_600,
            daily_runs: 10,
        }
    }
}

/// Checks `[projects.mutants]`: each key in its bounds.
fn mutants(raw: Option<&RawMutants>) -> Result<MutantsConfig, ConfigError> {
    let base = MutantsConfig::default();
    let Some(raw) = raw else {
        return Ok(base);
    };
    let bounded = |key: &str, value: Option<u64>, low: u64, high: u64, default: u64| {
        let value = value.unwrap_or(default);
        if (low..=high).contains(&value) {
            Ok(value)
        } else {
            Err(ConfigError::Projects(format!(
                "[projects.mutants] {key} is from {low} to {high}"
            )))
        }
    };
    let small = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
    Ok(MutantsConfig {
        set: true,
        on: raw.on.unwrap_or(base.on),
        max_mutants: small(bounded(
            "max_mutants",
            raw.max_mutants.map(u64::from),
            10,
            2_000,
            u64::from(base.max_mutants),
        )?),
        timeout_secs: bounded(
            "timeout_secs",
            raw.timeout_secs,
            60,
            21_600,
            base.timeout_secs,
        )?,
        daily_runs: small(bounded(
            "daily_runs",
            raw.daily_runs.map(u64::from),
            1,
            200,
            u64::from(base.daily_runs),
        )?),
    })
}

/// One project as the file holds it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RawProject {
    /// The name of the project: 1 to 32 of `a`-`z`, `0`-`9` and `-`.
    name: String,
    /// The `[[san_mateo.integration]]` that reaches the repository.
    integration: String,
    /// The repository, `owner/name`.
    repo: String,
    /// The branch that work starts from and each PR targets. With no
    /// `base`, it is the default branch of the repository, which each
    /// `project_sync` reads again.
    base: Option<String>,
    /// Whether a heartbeat, a wake or another run that no person watches
    /// may code in the project: sync, edit, run code, push a branch and
    /// open a PR. The default is false. The owner turns it on (ADR
    /// `one-permission-model`).
    unattended: Option<bool>,
    /// Whether `open_pr` opens each PR of the project ready for review.
    /// The default is false: a PR opens as a draft, and the owner marks it
    /// ready. A review bot that skips drafts, such as Codex, starts by
    /// itself on a PR that is ready.
    ready_prs: Option<bool>,
    /// Whether the work tree of the project lives on its own project
    /// Sprite, which zerg holds (ADR `a-project-runs-on-its-own-sprite`).
    /// lg keeps only the git folder then. zerg writes the key once the
    /// project Sprite answers. The default is false. A build without the
    /// feature `project-sprite` refuses true.
    sprite: Option<bool>,
    /// A retired key: `unattended` now. lg still reads it, with a note.
    /// The schema leaves it out.
    #[schemars(skip)]
    ticks: Option<bool>,
}

/// The checkouts that the assistant codes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectsConfig {
    /// The folder of the checkouts. [`super::Config::expand_folders`]
    /// expands `~` and joins a relative path to the config folder.
    pub dir: Option<PathBuf>,
    /// The name in the branches, when the file sets it.
    pub agent: Option<String>,
    /// The base URL of the git host or of the git proxy, with no trailing
    /// `/`.
    pub git_url: String,
    /// The variable that holds the token of the git proxy. `None` is the
    /// git host itself, with the account of the owner.
    pub git_token_env: Option<String>,
    /// How the model works on the files of a checkout.
    pub tools: ProjectTools,
    /// The projects, in the order of the file.
    pub projects: Vec<Project>,
    /// `[projects.mutants]`.
    pub mutants: MutantsConfig,
    /// `[projects.review]`.
    pub review: ReviewConfig,
}

impl ProjectsConfig {
    /// Whether a project of the section lives on a project Sprite.
    #[must_use]
    pub fn any_sprite(&self) -> bool {
        self.projects.iter().any(|project| project.sprite)
    }

    /// The URL of the repository of `project`. A git proxy takes the
    /// integration in its path, and a git host takes none.
    #[must_use]
    pub fn remote_url(&self, project: &Project) -> String {
        let Project {
            integration, repo, ..
        } = project;
        if self.git_token_env.is_some() {
            format!("{}/{integration}/{repo}.git", self.git_url)
        } else {
            format!("{}/{repo}.git", self.git_url)
        }
    }

    /// The project named `name`.
    #[must_use]
    pub fn project(&self, name: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.name == name)
    }
}

/// One project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The name of the project.
    pub name: String,
    /// The `[[san_mateo.integration]]` that reaches the repository.
    pub integration: String,
    /// The repository, `owner/name`.
    pub repo: String,
    /// The branch that work starts from and each PR targets. `None` is
    /// the default branch of the repository.
    pub base: Option<String>,
    /// Whether a run that no person watches may code in the project.
    pub unattended: bool,
    /// Whether a PR of the project opens ready for review, and not as a
    /// draft.
    pub ready_prs: bool,
    /// Whether the work tree lives on the project Sprite of the project.
    pub sprite: bool,
}

/// Whether `name` is a project name.
#[must_use]
pub fn is_project_name(name: &str) -> bool {
    (1..=MAX_PROJECT_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `branch` is a branch name of the config: parts split by `/`,
/// each a name.
fn is_branch(branch: &str) -> bool {
    branch.split('/').all(is_name)
}

/// The git proxy of a San Mateo remote at `url`: its last `/sm` becomes
/// `/git`.
fn git_url_of(url: &str) -> Option<String> {
    url.trim_end_matches('/')
        .strip_suffix("/sm")
        .map(|base| format!("{base}/git"))
}

/// Checks the `[tools]` section, then the `[projects]` section against it
/// and the San Mateo remote.
///
/// # Errors
///
/// Returns the error of either section.
pub(super) fn with_tools(
    raw_tools: &RawTools,
    raw: Option<RawProjects>,
    san_mateo: Option<&SanMateoConfig>,
    sandbox: Option<&SandboxConfig>,
    retired: &mut Vec<String>,
) -> Result<(ToolsConfig, Option<ProjectsConfig>), ConfigError> {
    let tools = super::tools(raw_tools)?;
    let section = raw
        .map(|raw| projects(raw, san_mateo, sandbox, retired))
        .transpose()?;
    Ok((tools, section))
}

/// The URL of the git remote, and the variable of the token of a proxy.
/// With no `remote` and no key, it is the git host and no token: the
/// account of the owner signs in. Both follow from a `remote` with a bearer
/// token. A grant remote needs both keys.
///
/// # Errors
///
/// Returns [`ConfigError::Projects`] with the reason.
fn git_proxy(
    git_url: Option<String>,
    git_token_env: Option<String>,
    remote: Option<&RemoteSanMateo>,
) -> Result<(String, Option<String>), ConfigError> {
    let bad = |why: String| ConfigError::Projects(why);
    let git_url = match (git_url, remote) {
        (None, None) if git_token_env.is_none() => {
            return Ok((GIT_HOST.to_owned(), None));
        }
        (Some(url), _) => url.trim_end_matches('/').to_owned(),
        (None, None) => {
            return Err(bad(String::from(
                "set git_url, the git proxy that takes the token of git_token_env. With neither \
                 key, git uses your connected account",
            )));
        }
        (None, Some(remote)) => git_url_of(&remote.url).ok_or_else(|| {
            bad(format!(
                "set git_url: the remote `{}` does not end in /sm",
                remote.url
            ))
        })?,
    };
    if !service_url(&git_url) {
        return Err(bad(format!(
            "git_url `{git_url}` is not an https URL, or http on a loopback host"
        )));
    }
    let git_token_env = match (git_token_env, remote.map(|remote| &remote.token)) {
        (Some(name), _) => name,
        (None, Some(RemoteToken::Bearer(name))) => name.clone(),
        (None, None) => {
            return Err(bad(String::from(
                "set git_token_env, the token of the git proxy at git_url. With neither key, git \
                 uses your connected account",
            )));
        }
        (None, Some(RemoteToken::Grant(_))) => {
            return Err(bad(String::from(
                "set git_token_env: the grant token of [san_mateo] remote opens no git proxy",
            )));
        }
    };
    if !is_variable(&git_token_env) {
        return Err(bad(format!(
            "git_token_env `{git_token_env}` is not an environment variable name"
        )));
    }
    Ok((git_url, Some(git_token_env)))
}

/// Checks that an integration of `san_mateo` reaches `project`, through a git
/// proxy with `proxied`.
///
/// # Errors
///
/// Returns why none does.
fn reachable(
    project: &RawProject,
    san_mateo: &SanMateoConfig,
    proxied: bool,
) -> Result<(), String> {
    let key = &project.integration;
    // The PR goes through San Mateo, which knows only the integrations of the
    // config.
    let known = san_mateo
        .integrations
        .iter()
        .find(|known| known.key == *key && is_name(key))
        .ok_or_else(|| format!("integration `{key}` is not a [[san_mateo.integration]]"))?;
    if proxied {
        return Ok(());
    }
    // git sends the token of this account to GitHub, so it must be an account
    // there.
    if !GIT_HOST_PROVIDERS.contains(&known.provider.as_str()) {
        return Err(format!(
            "integration `{key}` is an account of `{}`, and git needs one of GitHub",
            known.provider
        ));
    }
    if project.sprite == Some(true) {
        return Err(String::from(
            "`sprite = true` needs git_url and git_token_env",
        ));
    }
    Ok(())
}

/// Checks the `[projects]` section against `[san_mateo]` and `[sandbox]`. A
/// retired key adds a note to `retired`.
///
/// # Errors
///
/// Returns [`ConfigError::Projects`] with the reason.
fn projects(
    raw: RawProjects,
    san_mateo: Option<&SanMateoConfig>,
    sandbox: Option<&SandboxConfig>,
    retired: &mut Vec<String>,
) -> Result<ProjectsConfig, ConfigError> {
    let bad = |why: String| ConfigError::Projects(why);
    let mutants = mutants(raw.mutants.as_ref())?;
    let review = review(raw.review.as_ref());
    let tools = raw.tools.unwrap_or_default();
    let san_mateo = san_mateo.ok_or_else(|| {
        bad(String::from(
            "it needs [san_mateo], which keeps your GitHub account for the clones, the pushes and \
             the PRs",
        ))
    })?;
    let remote = san_mateo.remote.as_ref();
    if let Some(agent) = &raw.agent
        && !is_project_name(agent)
    {
        return Err(bad(format!(
            "agent `{agent}` is not 1 to {MAX_PROJECT_NAME} of a-z, 0-9 and -"
        )));
    }
    let (git_url, git_token_env) = git_proxy(raw.git_url, raw.git_token_env, remote)?;
    if raw.project.len() > MAX_PROJECTS {
        return Err(bad(format!("it has more than {MAX_PROJECTS} projects")));
    }
    let mut projects: Vec<Project> = Vec::new();
    for project in raw.project {
        if !is_project_name(&project.name) {
            return Err(bad(format!(
                "`{}` is not a project name: 1 to {MAX_PROJECT_NAME} of a-z, 0-9 and -",
                project.name
            )));
        }
        if projects.iter().any(|p| p.name == project.name) {
            return Err(bad(format!("two projects are named `{}`", project.name)));
        }
        let sprite = project.sprite.unwrap_or(false);
        reachable(&project, san_mateo, git_token_env.is_some())
            .map_err(|why| bad(format!("project `{}`: {why}", project.name)))?;
        if !is_repo(&project.repo) {
            return Err(bad(format!(
                "project `{}`: repo `{}` does not read `owner/name`",
                project.name, project.repo
            )));
        }
        if let Some(base) = &project.base
            && !is_branch(base)
        {
            return Err(bad(format!(
                "project `{}`: base `{base}` is not a branch name",
                project.name
            )));
        }
        if project.ticks.is_some() {
            retired.push(format!(
                "project `{}` sets ticks, which is retired: write unattended \
                 (ADR one-permission-model)",
                project.name
            ));
        }
        // The new key wins over the old one.
        let unattended = project.unattended.or(project.ticks).unwrap_or(false);
        projects.push(Project {
            name: project.name,
            integration: project.integration,
            repo: project.repo.to_ascii_lowercase(),
            base: project.base,
            unattended,
            ready_prs: project.ready_prs.unwrap_or(false),
            sprite,
        });
    }
    // The shell mode hides the typed file tools, so `run_code` must reach
    // each checkout.
    let code_is_local =
        sandbox.is_some_and(|sandbox| !matches!(sandbox.backend, SandboxBackend::Firecracker(_)));
    if tools == ProjectTools::Shell
        && !code_is_local
        && let Some(local) = projects.iter().find(|project| !project.sprite)
    {
        return Err(bad(format!(
            "tools = \"shell\" needs run_code in the checkout of project `{}`: add [sandbox] with \
             the backend process, seatbelt or host",
            local.name
        )));
    }
    Ok(ProjectsConfig {
        dir: raw.dir.map(PathBuf::from),
        agent: raw.agent,
        git_url,
        git_token_env,
        tools,
        projects,
        mutants,
        review,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_name_is_short_lower_case_text() {
        assert!(is_project_name("app"));
        assert!(is_project_name("my-app-2"));
        assert!(!is_project_name(""));
        assert!(!is_project_name("App"));
        assert!(!is_project_name("a/b"));
        assert!(!is_project_name(".."));
        assert!(!is_project_name(&"a".repeat(33)));
    }

    #[test]
    fn the_git_proxy_follows_the_san_mateo_remote() {
        assert_eq!(
            git_url_of("https://zerg.example/sm").as_deref(),
            Some("https://zerg.example/git")
        );
        assert_eq!(
            git_url_of("https://zerg.example/sm/").as_deref(),
            Some("https://zerg.example/git")
        );
        assert_eq!(git_url_of("https://zerg.example/proxy"), None);
    }
}
