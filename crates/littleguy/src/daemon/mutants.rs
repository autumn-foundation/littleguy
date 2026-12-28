//! The owner's side of the mutant gate (ADR `a-test-proves-its-kills`):
//! the no-gain log, and an open of a branch that the gate holds back.

#[cfg(feature = "mutants")]
use anyhow::Result;

#[cfg(feature = "mutants")]
use super::Daemon;
use crate::protocol::{Request, Response};

/// The most runs that the log shows.
#[cfg(feature = "mutants")]
const LISTED_RUNS: u32 = 100;

/// Why the mutant gate is off in this daemon: the build or the config
/// lacks it.
fn off_reason() -> String {
    if crate::features::has("mutants") {
        String::from(
            "the mutant gate needs [projects] with [projects.mutants] on, and a [sandbox] on the \
             host backend",
        )
    } else {
        crate::features::missing("the mutant gate", "mutants")
    }
}

/// The answer to `request` when the gate is off: a listing is off, and an
/// open fails.
pub(super) fn off(request: &Request) -> Response {
    let message = off_reason();
    if matches!(request, Request::MutantRuns { .. }) {
        Response::Off { message }
    } else {
        Response::Error { message }
    }
}

/// The log entry of `run`.
#[cfg(feature = "mutants")]
fn entry(run: littleguy_stores::mutant_runs::MutantRun) -> crate::protocol::MutantRunEntry {
    crate::protocol::MutantRunEntry {
        id: run.id,
        project: run.project,
        branch: run.branch,
        head: run.head,
        state: run.state.label().to_owned(),
        verdict: run.verdict,
        reason: run.reason,
        counted: run.counted,
        lost: run.lost,
        gained: run.gained,
        missed: run.missed,
        survivors: run.survivors,
        tests: run.tests,
        queued_ms: run.queued_ms,
        ended_ms: run.ended_ms,
        pr_url: run.pr_url,
        opened_by: run.opened_by.map(|by| by.label().to_owned()),
    }
}

/// The log of the runs in `stores`, of `project` or of each project.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "mutants")]
pub(super) fn listing(
    stores: &littleguy_stores::SqliteStores,
    project: Option<&str>,
) -> Result<Response> {
    let runs = stores.mutant_runs(project, LISTED_RUNS)?;
    Ok(Response::MutantRuns {
        runs: runs.into_iter().map(entry).collect(),
        fired: stores.mutant_gate_fired(project)?,
    })
}

#[cfg(feature = "mutants")]
impl Daemon {
    /// Holds the mutant runner until `copied` is true: the first copy of
    /// the runtime file shipped.
    #[cfg(feature = "durability")]
    pub fn hold_mutants(&self, copied: tokio::sync::watch::Receiver<bool>) {
        self.kit.mutants.hold(copied);
    }

    /// Starts the mutant runner beside the loop. A daemon whose memory
    /// store does not open starts none.
    pub(super) fn start_mutants(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let stores = match self.kit.stores() {
            Ok(stores) => stores,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the mutant gate does not run");
                return None;
            }
        };
        self.kit.mutants.start(stores)
    }

    /// Handles one mutant gate request of the owner.
    ///
    /// The future owns its handles, so it holds no borrow of the daemon
    /// across an await.
    pub(super) fn mutants_request(
        &mut self,
        request: Request,
    ) -> impl Future<Output = Result<Response>> + use<> {
        let stores = self.kit.stores();
        let projects = self.kit.projects.clone();
        async move {
            match request {
                Request::MutantRuns { project } => listing(&*stores?, project.as_deref()),
                Request::OpenMutantBranch { id } => {
                    let Some(projects) = projects.filter(|projects| projects.has_gate()) else {
                        return Ok(off(&request));
                    };
                    Ok(match projects.open_anyway(id).await {
                        Ok(url) => Response::MutantBranchOpened { id, url },
                        Err(message) => Response::Error { message },
                    })
                }
                other => Ok(off(&other)),
            }
        }
    }
}
