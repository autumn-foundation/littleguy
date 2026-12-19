//! The variables of `[sandbox.env]` on each run (ADR
//! `sandbox-path-and-env`).
//!
//! The engine checks the env of a call against the env limits of the
//! policy. The owner env is not part of the call, so this backend adds it
//! to the plan of each run, after that check. The process backend checks
//! each name of the plan again, and the config check refuses each name
//! that it refuses.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest::sandbox::policy::MAX_EXEC_TOTAL_BYTES;
use autumn_harvest::sandbox::runtime::BoxFuture;
use autumn_harvest::sandbox::{
    IsolationLevel, SandboxBackend as Backend, SandboxError, SandboxJob, SandboxLimits,
    SandboxOutcome,
};
use tokio_util::sync::CancellationToken;

/// The bytes that one variable takes in an exec on top of its text: the
/// `=`, the NUL and the pointer to it.
const VAR_OVERHEAD: u64 = 1 + 1 + 8;

/// A backend that gives each run the variables of the owner. A variable
/// that the run has already wins.
pub struct OwnerEnv {
    inner: Arc<dyn Backend>,
    vars: BTreeMap<String, String>,
}

impl OwnerEnv {
    /// `inner` with `vars` on each run. With no variable, `inner` as it is.
    #[must_use]
    pub fn wrap(inner: Arc<dyn Backend>, vars: &BTreeMap<String, String>) -> Arc<dyn Backend> {
        if vars.is_empty() {
            return inner;
        }
        Arc::new(Self {
            inner,
            vars: vars.clone(),
        })
    }

    /// The bytes that the variables take in each exec.
    fn exec_bytes(&self) -> u64 {
        self.vars
            .iter()
            .map(|(name, value)| {
                u64::try_from(name.len() + value.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(VAR_OVERHEAD)
            })
            .fold(0, u64::saturating_add)
    }
}

impl Backend for OwnerEnv {
    fn isolation(&self) -> IsolationLevel {
        self.inner.isolation()
    }

    fn image(&self) -> Option<String> {
        self.inner.image()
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

    /// The capacity of `inner` less the owner variables. So the runtime
    /// refuses a policy whose largest call no longer fits with them.
    fn exec_capacity(&self) -> Option<u64> {
        let inner = self
            .inner
            .exec_capacity()
            .unwrap_or_else(|| u64::try_from(MAX_EXEC_TOTAL_BYTES).unwrap_or(u64::MAX));
        Some(inner.saturating_sub(self.exec_bytes()))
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
        for (name, value) in &self.vars {
            job.plan
                .env
                .entry(name.clone())
                .or_insert_with(|| value.clone());
        }
        self.inner.execute(job, cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use autumn_harvest::sandbox::{SandboxPolicy, SandboxRequest, SandboxRuntime};

    use super::*;

    /// A backend that records the env and `PATH` of each plan.
    #[derive(Default)]
    struct Recording {
        seen: Mutex<Vec<(BTreeMap<String, String>, String)>>,
        capacity: Option<u64>,
    }

    impl Backend for Recording {
        fn isolation(&self) -> IsolationLevel {
            IsolationLevel::Process
        }

        fn exec_capacity(&self) -> Option<u64> {
            self.capacity
        }

        fn execute(
            &self,
            job: SandboxJob,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<SandboxOutcome, SandboxError>> {
            let plan = job.plan;
            self.seen.lock().unwrap().push((plan.env, plan.path_env));
            Box::pin(async { Err(SandboxError::Unavailable("recorded".into())) })
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn each_run_gets_the_owner_env_and_a_call_variable_wins() {
        let recording = Arc::new(Recording::default());
        let backend = OwnerEnv::wrap(
            Arc::clone(&recording) as Arc<dyn Backend>,
            &vars(&[("CARGO_HOME", "/opt/cargo"), ("RUSTFLAGS", "-Copt-level=1")]),
        );
        let runtime = SandboxRuntime::new(backend, SandboxPolicy::for_development()).unwrap();
        let request = SandboxRequest::new("sh", "true").with_env("RUSTFLAGS", "-Copt-level=3");
        let _ = runtime.run(&request, &CancellationToken::new()).await;
        let seen = recording.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0["CARGO_HOME"], "/opt/cargo");
        assert_eq!(seen[0].0["RUSTFLAGS"], "-Copt-level=3", "the call wins");
    }

    #[test]
    fn no_owner_env_keeps_the_backend() {
        let inner: Arc<dyn Backend> = Arc::new(Recording::default());
        let wrapped = OwnerEnv::wrap(Arc::clone(&inner), &BTreeMap::new());
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[test]
    fn the_owner_env_takes_its_bytes_off_the_exec_capacity() {
        let pairs = vars(&[("AB", "cdef")]);
        let open = OwnerEnv::wrap(Arc::new(Recording::default()), &pairs);
        let full = u64::try_from(MAX_EXEC_TOTAL_BYTES).unwrap();
        assert_eq!(open.exec_capacity(), Some(full - 6 - VAR_OVERHEAD));
        let bounded = OwnerEnv::wrap(
            Arc::new(Recording {
                capacity: Some(100),
                ..Recording::default()
            }),
            &pairs,
        );
        assert_eq!(bounded.exec_capacity(), Some(100 - 6 - VAR_OVERHEAD));
        // A capacity below the largest call refuses the policy at start.
        let tiny = OwnerEnv::wrap(
            Arc::new(Recording {
                capacity: Some(16),
                ..Recording::default()
            }),
            &pairs,
        );
        assert!(SandboxRuntime::new(tiny, SandboxPolicy::for_development()).is_err());
    }
}
