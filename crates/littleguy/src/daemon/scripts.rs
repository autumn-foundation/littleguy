//! The owner's side of saved scripts (ADR 0046): list them with the run
//! log, accept or decline a draft, add a script of the owner (ADR
//! `the-owner-adds-a-script`), or retire a script.
//!
//! Each request touches only `memory.db` and the scripts folder. So it
//! answers at once, and the listing also answers beside the loop.

use anyhow::Result;

use super::Daemon;
use crate::protocol::{Request, Response};

/// Why scripts are off in this daemon: the build or the config lacks them.
fn off_reason() -> String {
    if crate::features::has("scripts") {
        String::from("scripts need a [scripts] section and a [sandbox] section")
    } else {
        crate::features::missing("scripts", "scripts")
    }
}

/// The answer to `request` when scripts are off: a listing is off, and an
/// action fails.
pub(super) fn off(request: &Request) -> Response {
    let message = off_reason();
    if matches!(request, Request::Scripts) {
        Response::Off { message }
    } else {
        Response::Error { message }
    }
}

/// The owner's listing, beside the loop, so a page never waits for a run.
#[cfg(feature = "scripts")]
pub(super) fn listing_of(scripts: Option<&crate::scripts::Scripts>) -> Result<Response> {
    scripts.map_or_else(
        || Ok(off(&Request::Scripts)),
        |scripts| Ok(scripts.listing()?),
    )
}

/// Handles one scripts request of the owner with `scripts`. Each change
/// answers with the listing after it.
#[cfg(feature = "scripts")]
fn answer(scripts: &crate::scripts::Scripts, request: Request) -> Result<Response> {
    let done = match request {
        Request::AcceptScript {
            id,
            digest,
            clear_flags,
        } => accept(scripts, id, &digest, &clear_flags)?,
        Request::DeclineScript { id } => decline(scripts, id)?,
        Request::RetireScript { name, sha256 } => scripts.retire(&name, sha256.as_deref()),
        Request::AddScript {
            name,
            runtime,
            description,
            code,
            replace,
        } => {
            let script = crate::scripts::OwnerScript {
                name: &name,
                runtime: &runtime,
                description: &description,
                code: &code,
            };
            let added = scripts.add(&script, replace.as_deref()).map(|_| ());
            if added.is_ok() {
                queue_vet(scripts, &name, &description, &code)?;
            }
            added
        }
        _ => Ok(()),
    };
    match done {
        Ok(()) => Ok(scripts.listing()?),
        Err(message) => Ok(Response::Error { message }),
    }
}

/// Accepts the draft `id` that the owner read as `digest`. A draft whose
/// vet flags needs each flag in `cleared`, and its vet is labelled
/// `cleared` (ADR `a-skill-is-vetted-for-its-use`).
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(all(feature = "scripts", feature = "skills"))]
fn accept(
    scripts: &crate::scripts::Scripts,
    id: i64,
    digest: &str,
    cleared: &[String],
) -> Result<Result<(), String>> {
    let flagged = match scripts.stores.script_draft(id)? {
        Some(draft) => scripts
            .current_vet(&draft)?
            .filter(|vet| vet.verdict == littleguy_stores::skill_vets::FLAG),
        None => None,
    };
    if let Some(vet) = &flagged
        && let Some(reason) = crate::skill_vet::flag_refusal(
            &format!("script draft {id}"),
            &crate::skill_vet::flag_labels(vet),
            cleared,
        )
    {
        return Ok(Err(reason));
    }
    let accepted = scripts.accept(id, digest).map(|_| ());
    if let (Ok(()), Some(vet)) = (&accepted, flagged) {
        scripts
            .stores
            .label_vet(vet.id, crate::skill_vet::OWNER_CLEARED)?;
    }
    Ok(accepted)
}

/// A build without skills has no vet, so an accept names no flag.
#[cfg(all(feature = "scripts", not(feature = "skills")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the skills build reads the store, and both builds share one call"
)]
fn accept(
    scripts: &crate::scripts::Scripts,
    id: i64,
    digest: &str,
    _cleared: &[String],
) -> Result<Result<(), String>> {
    Ok(scripts.accept(id, digest).map(|_| ()))
}

/// Declines the draft `id`. A decline after a clear or a note is the
/// label of a possible miss.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(all(feature = "scripts", feature = "skills"))]
fn decline(scripts: &crate::scripts::Scripts, id: i64) -> Result<Result<(), String>> {
    let vet = match scripts.stores.script_draft(id)? {
        Some(draft) => scripts
            .current_vet(&draft)?
            .filter(|vet| vet.verdict != littleguy_stores::skill_vets::FLAG),
        None => None,
    };
    let declined = scripts.decline(id);
    if let (Ok(()), Some(vet)) = (&declined, vet) {
        scripts
            .stores
            .label_vet(vet.id, crate::skill_vet::OWNER_DECLINED)?;
    }
    Ok(declined)
}

/// A build without skills has no vet to label.
#[cfg(all(feature = "scripts", not(feature = "skills")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the skills build reads the store, and both builds share one call"
)]
fn decline(scripts: &crate::scripts::Scripts, id: i64) -> Result<Result<(), String>> {
    Ok(scripts.decline(id))
}

/// Puts a script that the owner or zerg added in the vet queue. The vet
/// never refuses it. It keeps a verdict to show.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(all(feature = "scripts", feature = "skills"))]
fn queue_vet(
    scripts: &crate::scripts::Scripts,
    name: &str,
    description: &str,
    code: &str,
) -> Result<()> {
    let subject = crate::skill_vet::Subject::of_script(name.trim(), "", description, code);
    scripts.stores.queue_vet(
        littleguy_stores::skill_vets::SCRIPT,
        name.trim(),
        &subject.declared_use,
        &subject.text,
        jiff::Timestamp::now().as_millisecond(),
    )?;
    Ok(())
}

/// A build without skills has no vet.
#[cfg(all(feature = "scripts", not(feature = "skills")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the skills build writes the store, and both builds share one call"
)]
const fn queue_vet(
    _scripts: &crate::scripts::Scripts,
    _name: &str,
    _description: &str,
    _code: &str,
) -> Result<()> {
    Ok(())
}

impl Daemon {
    /// Handles one scripts request of the owner.
    #[cfg(feature = "scripts")]
    pub(super) fn scripts_request(&self, request: Request) -> Result<Response> {
        match self.kit.scripts.as_deref() {
            Some(scripts) => answer(scripts, request),
            None => Ok(off(&request)),
        }
    }

    /// A build without scripts: the listing is off, and an action fails.
    #[cfg(not(feature = "scripts"))]
    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_value,
        clippy::unnecessary_wraps,
        reason = "the scripts build reads the daemon, takes the request and can fail"
    )]
    pub(super) fn scripts_request(&self, request: Request) -> Result<Response> {
        Ok(off(&request))
    }

    /// Sets the scripts folder that a config with no `[scripts] dir` uses:
    /// `scripts/` next to the config file.
    #[cfg(feature = "scripts")]
    #[must_use]
    pub fn with_scripts_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.kit.scripts_default = Some(dir);
        self.kit.set_scripts_dir();
        self.publish();
        self
    }

    /// Sets the folder where a relative `[projects] dir` starts: the
    /// folder of the config file (ADR `coding-in-a-project`).
    #[cfg(feature = "projects")]
    #[must_use]
    pub fn with_projects_base(mut self, dir: std::path::PathBuf) -> Self {
        self.kit.projects_base = Some(dir);
        // The tools exist already. They read the folder at each call.
        let config = self.kit.config.clone();
        self.kit.set_projects_dir(&config);
        self
    }
}
