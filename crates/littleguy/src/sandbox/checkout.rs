//! Code in the checkout of a project (ADR
//! `code-runs-in-the-local-checkout`).
//!
//! [`Checkouts`] is the `[sandbox]` of the owner, with a checkout as the
//! work folder of a run. Each backend keeps its own isolation:
//!
//! - `process` binds the checkout read-write in the private root.
//! - `seatbelt` allows writes in the checkout and the scratch space.
//! - `host` runs in the checkout, with no isolation.
//! - `firecracker` shares no folder with the host, so it is refused.
//!
//! The git folder of a project is outside its checkout, so no isolated run
//! reaches it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use autumn_harvest::sandbox::runtime::BoxFuture;
use autumn_harvest::sandbox::{
    IsolationLevel, SandboxBackend as Backend, SandboxError, SandboxJob, SandboxLimits,
    SandboxOutcome, SandboxPolicy,
};
use littleguy_core::{SandboxBackend, SandboxConfig};
use tokio_util::sync::CancellationToken;

use super::{Runtime, ToolchainWatch, limits_of, owner_env, policy_of, runtime_with};

/// The shell that starts code in the checkout. `$1` is the checkout and `$2`
/// the code file, which stays in the scratch folder. Then comes the command.
const ENTER: &str = r#"scratch=$PWD dir=$1 code=$2
shift 2
cd -- "$dir" || exit 126
unset OLDPWD
for arg do
  shift
  if [ "$arg" = "$code" ]; then arg=$scratch/$code; fi
  set -- "$@" "$arg"
done
exec "$@""#;

/// The runtimes that look for a module next to the code file, with the command
/// that reads the code from stdin. From stdin, they look in the work folder,
/// which is the checkout. The code file stays out of it.
const FROM_STDIN: [(&str, &str); 2] = [
    ("python3", r#"exec python3 -B -u - < "$1""#),
    ("node", r#"exec node - < "$1""#),
];

/// The `[sandbox]` of the owner for code in a checkout.
#[derive(Debug, Clone)]
pub struct Checkouts {
    config: SandboxConfig,
    secrets: Vec<String>,
}

impl Checkouts {
    /// The sandbox of `config` for a checkout, with the toolchains that the
    /// host gave at start. The code never gets a variable of `secrets`.
    ///
    /// # Errors
    ///
    /// Returns why `config` cannot run code in a checkout.
    pub fn new(
        config: &SandboxConfig,
        secrets: Vec<String>,
        toolchains: &ToolchainWatch,
    ) -> Result<Self, &'static str> {
        match config.backend {
            SandboxBackend::Firecracker(_) => {
                return Err("the firecracker backend shares no folder with this machine");
            }
            // The engine runs the code of a root `lg` as `nobody`, who
            // cannot write the checkout.
            #[cfg(target_os = "linux")]
            SandboxBackend::Process if rustix::process::geteuid().is_root() => {
                return Err("the process backend needs an lg that does not run as root");
            }
            SandboxBackend::Process
            | SandboxBackend::Host { .. }
            | SandboxBackend::Seatbelt { .. } => {}
        }
        Ok(Self {
            config: toolchains.found(config),
            secrets,
        })
    }

    /// What the code may reach, for the description of the tool.
    #[must_use]
    pub const fn reach(&self) -> &'static str {
        match (&self.config.backend, self.config.network) {
            (SandboxBackend::Host { .. }, _) => {
                "There is no isolation: it runs as the user of the assistant, with the network."
            }
            (_, true) => "It has the network.",
            (_, false) => "It has no network.",
        }
    }

    /// The longest wall clock of a run.
    #[must_use]
    pub fn longest(&self) -> Duration {
        self.policy().max_limits.wall_clock()
    }

    /// The policy of a run. A build in a checkout needs more than a small
    /// script does, so each limit that the call leaves out is its maximum.
    fn policy(&self) -> SandboxPolicy {
        let mut policy = policy_of(&self.config);
        for (name, command) in FROM_STDIN {
            if let Some(runtime) = policy.runtimes.get_mut(name) {
                runtime.argv = ["/bin/sh", "-c", command, "sh"].map(String::from).into();
            }
        }
        let (_, max) = limits_of(&policy, &self.config.limits);
        policy.with_limits(max, max)
    }

    /// The runtime whose code runs in `dir`, and whose changes stay there.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` is not a folder, or when the backend does
    /// not start.
    pub fn runtime(&self, dir: &Path) -> Result<Runtime> {
        // A bind and a Seatbelt rule take a path with no link in it.
        let dir = dir.canonicalize()?;
        let backend: Arc<dyn Backend> = match &self.config.backend {
            SandboxBackend::Process => Arc::new(InFolder {
                inner: super::process_in(&self.config.files, vec![dir.clone()])?,
                dir,
            }),
            SandboxBackend::Host { .. } => super::host_backend_in(dir, &self.secrets)?,
            SandboxBackend::Seatbelt { .. } => {
                super::seatbelt_backend(&dir, &self.config.files, self.config.network)?
            }
            SandboxBackend::Firecracker(_) => {
                anyhow::bail!("the firecracker backend shares no folder with this machine")
            }
        };
        let backend = owner_env::OwnerEnv::wrap(backend, &self.config.env.vars);
        runtime_with(backend, self.policy())
    }
}

/// A backend that starts each command in `dir`. The engine has no work
/// folder for a run: each one starts in its scratch folder.
struct InFolder {
    inner: Arc<dyn Backend>,
    dir: PathBuf,
}

impl Backend for InFolder {
    fn isolation(&self) -> IsolationLevel {
        self.inner.isolation()
    }

    fn supports_network(&self) -> bool {
        self.inner.supports_network()
    }

    fn overhead(&self) -> Duration {
        self.inner.overhead()
    }

    fn memory_capacity(&self) -> Option<u64> {
        self.inner.memory_capacity()
    }

    fn exec_capacity(&self) -> Option<u64> {
        self.inner.exec_capacity()
    }

    fn work_capacity(&self) -> Option<u64> {
        self.inner.work_capacity()
    }

    fn check_limits(&self, max: &SandboxLimits) -> Result<(), SandboxError> {
        self.inner.check_limits(max)
    }

    fn execute(
        &self,
        mut job: SandboxJob,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<SandboxOutcome, SandboxError>> {
        let code = job
            .plan
            .files
            .first()
            .map_or_else(String::new, |file| file.path.clone());
        let mut argv: Vec<String> = ["/bin/sh", "-c", ENTER, "sh"].map(String::from).into();
        argv.push(self.dir.to_string_lossy().into_owned());
        argv.push(code);
        argv.append(&mut job.plan.argv);
        job.plan.argv = argv;
        self.inner.execute(job, cancel)
    }
}

#[cfg(test)]
mod tests;
