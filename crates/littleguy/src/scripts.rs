//! Saved scripts: programs that the owner blessed, and a tick can run
//! (ADR 0046).
//!
//! A tick cannot call `run_code`, and that is correct. It also could not
//! run a program that the owner already read, so each tick wrote the same
//! walk of a repository again from nothing. Now the assistant proposes a
//! script with `propose_script`. The owner accepts it on the Scripts tab.
//! The daemon writes it to the scripts folder and records its SHA-256 in
//! `memory.db`. `run_script` then runs it in the sandbox, on a tick too.
//!
//! `run_script` is `ReadOnly`, so a tick may call it. So a blessed script
//! keeps its side effects where a `write_file` call loses them. ADR 0021
//! now reads: a tick changes nothing except through a blessed script. The
//! run log on the Scripts tab shows each run with its arguments.
//!
//! Three rules hold the tool:
//!
//! - It runs only a name that the owner accepted.
//! - It hashes the bytes that it sends to the sandbox, and refuses them
//!   when the hash differs from the recorded one. The pin guards drift
//!   between acceptance and a run. It does not guard a hostile tick, since
//!   code in the sandbox can write `memory.db` and the folder.
//! - The arguments reach the program as argv and stdin only. No shell
//!   string is built from them, so web text in an argument stays data.
//!
//! The `scripts` feature builds the module. It needs `sandbox`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Result;
use autumn_harvest::sandbox::{
    ATTEMPT_ENV, IDEMPOTENCY_KEY_ENV, NetworkPolicy, RunOptions, RunStatus, SandboxRequest,
    SandboxRuntime,
};
use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::sandbox::{model_view, tool_error};
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolContext, ToolEffect};
use jiff::Timestamp;
use littleguy_core::refusal::{as_refusal, refused};
use littleguy_core::script_name::{MAX_SCRIPT_NAME, is_script_name};
use littleguy_core::script_usage::{self, Usage};
use littleguy_core::{Config, call_key};
use littleguy_stores::SqliteStores;
use littleguy_stores::scripts::{NewScriptRun, STARTED, Script, ScriptDraft};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::protocol::{Response, ScriptDraftEntry, ScriptEntry, ScriptFault, ScriptRunEntry};

/// The folder that holds retired scripts, inside the scripts folder.
pub const RETIRED: &str = ".retired";

/// The most runs that the Scripts tab shows.
pub const LISTED_RUNS: u32 = 50;

/// The vet subjects of the kept scripts, by name, and the names of the
/// scripts whose file does not read.
#[cfg(feature = "skills")]
pub type KeptSubjects = (Vec<(String, crate::skill_vet::Subject)>, Vec<String>);

/// A kept script, the code in its file, and why it does not run.
type ReadScript = (Script, Option<String>, Option<ScriptFault>);

/// The vets of the drafts that wait, by draft.
type DraftVets = HashMap<i64, crate::protocol::VetEntry>;

/// The vets of the kept scripts, by name.
type KeptVets = HashMap<String, crate::protocol::VetEntry>;

/// The scripts folder of the config that runs. The daemon sets it at each
/// assembly, so a clone in the tools reads the current folder.
#[derive(Debug, Clone, Default)]
pub struct Dir(Arc<Mutex<Option<PathBuf>>>);

impl Dir {
    /// Sets the folder.
    pub fn set(&self, dir: Option<PathBuf>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = dir;
    }

    /// The folder, if any.
    #[must_use]
    pub fn get(&self) -> Option<PathBuf> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The runtime of the scripts: the backend of `[sandbox]` with the network
/// of `[scripts]` and the toolchains of `toolchains`. `None` without a
/// `[scripts]` section.
///
/// # Errors
///
/// Returns an error when the backend does not start.
pub fn runtime(
    config: &Config,
    toolchains: &crate::sandbox::ToolchainWatch,
) -> Result<Option<Arc<SandboxRuntime>>> {
    match (&config.scripts, &config.sandbox) {
        (Some(scripts), Some(sandbox)) => Ok(Some(crate::sandbox::runtime(
            &scripts.sandbox(sandbox),
            &config.secret_vars(),
            toolchains,
        )?)),
        _ => Ok(None),
    }
}

/// The SHA-256 of `bytes`, in lower-case hex.
#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Whether `read`, a hash that a caller sends, is the lower-case hex
/// `pinned`. A caller can write the hex in upper case (issue 202).
const fn same_hash(read: &str, pinned: &str) -> bool {
    read.eq_ignore_ascii_case(pinned)
}

/// The tag before a purpose with no usage. No part has this length.
const PURPOSE_TAG: u64 = u64::MAX - 1;

/// The tag before the hash of the revised script. No part has this
/// length.
const REVISED_TAG: u64 = u64::MAX;

/// The digest of a draft: the SHA-256 of its name, runtime, description
/// and code, and of its usage and purpose when it has them, each with its
/// length first. `revised` is the hash of the accepted script that the
/// draft revises (issue 202). The owner accepts a draft only with the
/// digest of what the owner read. Code in the sandbox can write
/// `memory.db`, so a draft can change between a read and a press.
#[must_use]
pub fn digest(draft: &ScriptDraft, revised: Option<&str>) -> String {
    let mut hash = Sha256::new();
    for part in [&draft.name, &draft.runtime, &draft.description, &draft.code] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    // An empty usage or purpose adds nothing, so the digest of an older
    // draft stays the same. A purpose with no usage gets a tag first.
    // Else a usage moved into the purpose keeps the digest.
    if !draft.usage.is_empty() {
        hash.update((draft.usage.len() as u64).to_be_bytes());
        hash.update(draft.usage.as_bytes());
    } else if !draft.purpose.is_empty() {
        hash.update(PURPOSE_TAG.to_be_bytes());
    }
    if !draft.purpose.is_empty() {
        hash.update((draft.purpose.len() as u64).to_be_bytes());
        hash.update(draft.purpose.as_bytes());
    }
    // The revised hash comes last, after its tag.
    if let Some(revised) = revised {
        hash.update(REVISED_TAG.to_be_bytes());
        hash.update(revised.as_bytes());
    }
    hex(&hash.finalize())
}

/// The outcome of a run, for the log: `exited 0`, `signal 9` or
/// `timed out`.
fn outcome_of(status: RunStatus) -> String {
    match status {
        RunStatus::Exited { code } => format!("exited {code}"),
        RunStatus::Signaled { signal } => format!("signal {signal}"),
        RunStatus::TimedOut => String::from("timed out"),
    }
}

/// The declared usage in `json`, `None` for a script that declares none,
/// or why it is not valid.
///
/// # Errors
///
/// Returns the reason when the JSON does not read or the usage is refused.
pub fn usage_of(json: &str) -> Result<Option<Usage>, String> {
    if json.is_empty() {
        return Ok(None);
    }
    let usage: Usage = serde_json::from_str(json).map_err(|error| {
        format!(
            "`usage` must be {{\"args\": [{{\"name\", \"pattern\", \"required\"}}], \
             \"exits\": [{{\"code\", \"meaning\"}}]}}: {error}"
        )
    })?;
    script_usage::refusal(&usage).map_or(Ok(Some(usage)), Err)
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// A script that the owner writes with no draft (ADR
/// `the-owner-adds-a-script`).
#[derive(Debug, Clone, Copy)]
pub struct OwnerScript<'a> {
    /// The name that `run_script` takes.
    pub name: &'a str,
    /// The sandbox runtime, such as `python3`.
    pub runtime: &'a str,
    /// What it does, and what its arguments and stdin are.
    pub description: &'a str,
    /// The program. The daemon writes these exact bytes.
    pub code: &'a str,
}

/// The lock of each owner write to the scripts folder: an accept, an add
/// and a retire. A write checks the row, writes the file, then writes the
/// row. Two writes at once could pin one file and leave another. A reload
/// builds a new [`Scripts`], so the lock lives outside it.
fn owner_writes() -> std::sync::MutexGuard<'static, ()> {
    static WRITES: Mutex<()> = Mutex::new(());
    WRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The saved scripts: the store, the sandbox and the folder.
#[derive(Debug)]
pub struct Scripts {
    /// The drafts, the accepted scripts and the run log.
    pub stores: Arc<SqliteStores>,
    /// The sandbox that runs a script.
    pub runtime: Arc<SandboxRuntime>,
    /// The scripts folder.
    pub dir: Dir,
    /// The skills folder, whose `## Script <name>` sections an accept, a
    /// retire and a run with an undeclared exit code write again.
    #[cfg(feature = "skills")]
    pub skills: crate::plans::SkillsDir,
}

impl Scripts {
    /// Writes the `## Script <name>` sections of the skills that mark
    /// `name` again (ADR `skills-consolidate-before-accept`). A failure
    /// shows in the log: the script change stands.
    #[cfg(feature = "skills")]
    fn refresh_docs(&self, name: &str) {
        if let Some(dir) = self.skills.get() {
            match crate::script_docs::refresh(&dir, &self.stores, name) {
                Ok(changed) if !changed.is_empty() => {
                    tracing::info!(script = %name, skills = ?changed, "wrote the script sections of skills");
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(script = %name, "the script sections of skills did not write: {error:#}");
                }
            }
        }
    }

    /// A build with no skills has no sections to write.
    #[cfg(not(feature = "skills"))]
    #[expect(clippy::unused_self, reason = "this build has no skills to write")]
    const fn refresh_docs(&self, _name: &str) {}

    /// The scripts folder, or why there is none.
    fn folder(&self) -> Result<PathBuf, String> {
        self.dir
            .get()
            .ok_or_else(|| ScriptFault::NoFolder.to_string())
    }

    /// Whether a script may use the network.
    #[must_use]
    pub fn network(&self) -> bool {
        self.runtime.policy().network == NetworkPolicy::Allow
    }

    /// The runtimes of the sandbox, by name.
    fn runtimes(&self) -> Vec<String> {
        self.runtime.policy().runtimes.keys().cloned().collect()
    }

    /// The file name of a script `name` on `runtime`: the name and the
    /// extension of the code file of the runtime, such as `walk.py`.
    fn file_name(&self, name: &str, runtime: &str) -> String {
        let extension = self
            .runtime
            .policy()
            .runtimes
            .get(runtime)
            .and_then(|spec| Path::new(&spec.file_name).extension())
            .and_then(|extension| extension.to_str())
            .map(str::to_owned);
        extension.map_or_else(|| name.to_owned(), |ext| format!("{name}.{ext}"))
    }

    /// Stores a draft for the call `key`, after the checks that the store
    /// does not make. Returns its id.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a bad name, an unknown runtime or an
    /// empty description, and the errors of the store.
    pub fn propose(&self, key: &str, draft: &ScriptDraft) -> Result<i64, AgentError> {
        let name = draft.name.trim();
        if !is_script_name(name) {
            return Err(refuse(format!(
                "`{name}` is not a script name: use 1 to {MAX_SCRIPT_NAME} lower-case letters, \
                 digits and `-`, not starting with `-`"
            )));
        }
        let runtimes = self.runtimes();
        if !runtimes.iter().any(|known| known == draft.runtime.trim()) {
            return Err(refuse(format!(
                "`{}` is not a runtime of the sandbox. Use one of: {}",
                draft.runtime.trim(),
                runtimes.join(", ")
            )));
        }
        if draft.description.trim().is_empty() {
            return Err(refuse(
                "say what the script does, and what its arguments and stdin are",
            ));
        }
        let usage = usage_of(&draft.usage).map_err(refuse)?;
        if let Some(reason) = usage.as_ref().and_then(script_usage::name_refusal) {
            return Err(refuse(reason));
        }
        self.stores.add_script_draft(key, draft, now_ms())
    }

    /// Accepts the waiting draft `id`, when `digest` is its digest. Writes
    /// the code to the folder, moves an older file of the name to the
    /// retired folder, and records the hash. Returns the name.
    ///
    /// # Errors
    ///
    /// Returns a message when the draft does not wait, the digest differs,
    /// or the folder or the store fails.
    pub fn accept(&self, id: i64, digest: &str) -> Result<String, String> {
        let _held = owner_writes();
        let dir = self.folder()?;
        let draft = self
            .stores
            .script_draft(id)
            .map_err(|error| error.message().to_owned())?
            .ok_or_else(|| format!("{id} is not a script draft that waits"))?;
        if !same_hash(digest, &self.draft_digest(&draft)?) {
            return Err(format!(
                "draft {id}, or the script that it replaces, changed since you read it. Read \
                 it again before you accept it"
            ));
        }
        // The store checked neither, and the row may have changed since.
        if !is_script_name(&draft.name) {
            return Err(format!("`{}` is not a script name", draft.name));
        }
        if let Err(reason) = usage_of(&draft.usage) {
            return Err(format!(
                "the usage of `{}` is not valid: {reason}",
                draft.name
            ));
        }
        let file = self.file_name(&draft.name, &draft.runtime);
        let current = self.current(&draft.name)?;
        let fail = |error: std::io::Error| folder_failure(&dir, &error);
        std::fs::create_dir_all(&dir).map_err(fail)?;
        if current.as_ref().is_some_and(|script| script.file == file) {
            retire_file_copy(&dir, &file).map_err(fail)?;
        }
        let path = dir.join(&file);
        let staged = dir.join(format!(".{file}.new"));
        std::fs::write(&staged, draft.code.as_bytes()).map_err(fail)?;
        // The rename replaces a file of the name, so the pinned bytes go from
        // one pair to the other and are never missing in between.
        std::fs::rename(&staged, &path).map_err(fail)?;
        // A file of another extension of the name goes after the rename, not
        // before: a failure here leaves a file that no row names, where a
        // failure before it left a row that no file holds.
        retire_files(&dir, &draft.name, Some(&file)).map_err(fail)?;
        let script = Script {
            name: draft.name.clone(),
            runtime: draft.runtime.clone(),
            description: draft.description.clone(),
            file,
            sha256: sha256(draft.code.as_bytes()),
            accepted_ms: now_ms(),
            usage: draft.usage.clone(),
        };
        let accepted = self
            .stores
            .accept_script_draft(id, &script)
            .map_err(|error| error.message().to_owned())?;
        if !accepted {
            return Err(format!("{id} is not a script draft that waits"));
        }
        tracing::info!(script = %script.name, sha256 = %script.sha256, "the owner accepted a script");
        self.refresh_docs(&script.name);
        Ok(script.name)
    }

    /// Declines the waiting draft `id`.
    ///
    /// # Errors
    ///
    /// Returns a message when the draft does not wait or the store fails.
    pub fn decline(&self, id: i64) -> Result<(), String> {
        match self.stores.decline_script_draft(id) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{id} is not a script draft that waits")),
            Err(error) => Err(error.message().to_owned()),
        }
    }

    /// Retires the accepted script `name`: `run_script` refuses it, and its
    /// file moves to the retired folder. Nothing is deleted. With `sha256`
    /// set, a script with another hash stays.
    ///
    /// # Errors
    ///
    /// Returns a message when no script has the name or the hash, or the
    /// folder or the store fails.
    pub fn retire(&self, name: &str, sha256: Option<&str>) -> Result<(), String> {
        let _held = owner_writes();
        let dir = self.folder()?;
        // Check for a missing name first. A retry after a lost answer then
        // reads "no accepted script is named", not "changed".
        let Some(current) = self.current(name)? else {
            return Err(format!("no accepted script is named {name}"));
        };
        if sha256.is_some_and(|expected| !same_hash(expected, &current.sha256)) {
            return Err(format!(
                "the script {name} changed since you read it. Read it again before you \
                 retire it"
            ));
        }
        if !self
            .stores
            .retire_script(name)
            .map_err(|error| error.message().to_owned())?
        {
            return Err(format!("no accepted script is named {name}"));
        }
        if is_script_name(name) {
            retire_files(&dir, name, None).map_err(|error| folder_failure(&dir, &error))?;
        }
        tracing::info!(script = %name, "the owner retired a script");
        self.refresh_docs(name);
        Ok(())
    }

    /// The digest of `draft` as the listing shows it now.
    ///
    /// # Errors
    ///
    /// Returns a message when the store fails.
    pub fn draft_digest(&self, draft: &ScriptDraft) -> Result<String, String> {
        let revised = self.current(&draft.name)?;
        Ok(digest(
            draft,
            revised.as_ref().map(|script| script.sha256.as_str()),
        ))
    }

    /// The accepted script `name`, if any.
    fn current(&self, name: &str) -> Result<Option<Script>, String> {
        self.stores
            .script(name)
            .map_err(|error| error.message().to_owned())
    }

    /// Writes `script` of the owner as an accepted script, with no draft
    /// (ADR `the-owner-adds-a-script`). The owner read the code already,
    /// such as on another agent. It refuses a name that a script has,
    /// unless `replace` is the hash of that script. So a write never lands
    /// over a script that changed since the owner read the listing.
    /// Returns the name.
    ///
    /// # Errors
    ///
    /// Returns a message for a bad name, an unknown runtime, an empty
    /// description or code, a taken name, a stale `replace`, and a failure
    /// of the folder or the store.
    pub fn add(&self, script: &OwnerScript<'_>, replace: Option<&str>) -> Result<String, String> {
        let _held = owner_writes();
        let dir = self.folder()?;
        let (name, runtime, description) = (
            script.name.trim(),
            script.runtime.trim(),
            script.description.trim(),
        );
        if !is_script_name(name) {
            return Err(format!(
                "`{name}` is not a script name: use 1 to {MAX_SCRIPT_NAME} lower-case letters, \
                 digits and `-`, not starting with `-`"
            ));
        }
        let runtimes = self.runtimes();
        if !runtimes.iter().any(|known| known == runtime) {
            return Err(format!(
                "`{runtime}` is not a runtime of the sandbox of this agent. It has: {}",
                runtimes.join(", ")
            ));
        }
        if description.is_empty() {
            return Err(String::from(
                "say what the script does, and what its arguments and stdin are",
            ));
        }
        if script.code.trim().is_empty() {
            return Err(String::from("the script has no code"));
        }
        let current = self.current(name)?;
        match (current.as_ref(), replace) {
            (Some(_), None) => {
                return Err(format!(
                    "a script is named {name}. Retire it first, or replace it"
                ));
            }
            (Some(held), Some(expected)) if !same_hash(expected, &held.sha256) => {
                return Err(format!(
                    "the script {name} changed since you read it. Read it again before you \
                     replace it"
                ));
            }
            (None, Some(_)) => {
                return Err(format!("no accepted script is named {name} to replace"));
            }
            _ => {}
        }
        let file = self.file_name(name, runtime);
        let fail = |error: std::io::Error| folder_failure(&dir, &error);
        std::fs::create_dir_all(&dir).map_err(fail)?;
        if current.as_ref().is_some_and(|script| script.file == file) {
            retire_file_copy(&dir, &file).map_err(fail)?;
        }
        let path = dir.join(&file);
        let staged = dir.join(format!(".{file}.new"));
        std::fs::write(&staged, script.code.as_bytes()).map_err(fail)?;
        std::fs::rename(&staged, &path).map_err(fail)?;
        retire_files(&dir, name, Some(&file)).map_err(fail)?;
        let row = Script {
            name: name.to_owned(),
            runtime: runtime.to_owned(),
            description: description.to_owned(),
            file,
            sha256: sha256(script.code.as_bytes()),
            accepted_ms: now_ms(),
            usage: String::new(),
        };
        self.stores
            .put_owner_script(&row)
            .map_err(|error| error.message().to_owned())?;
        tracing::info!(script = %row.name, sha256 = %row.sha256, "the owner added a script");
        self.refresh_docs(&row.name);
        Ok(row.name)
    }

    /// The vet of the draft `draft` as it reads now, or `None` when its
    /// text or its use changed since the vet, or no vet ran (ADR
    /// `a-skill-is-vetted-for-its-use`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "skills")]
    pub fn current_vet(
        &self,
        draft: &ScriptDraft,
    ) -> Result<Option<littleguy_stores::skill_vets::Vet>, AgentError> {
        let digest = crate::skill_vet::Subject::of_script_draft(draft).digest();
        Ok(self
            .stores
            .draft_vet(littleguy_stores::skill_vets::SCRIPT, draft.id)?
            .filter(|vet| vet.digest == digest))
    }

    /// The listing entry of the vet of each draft of `drafts` as it reads
    /// now, by draft.
    #[cfg(feature = "skills")]
    fn draft_vet_entries(&self, drafts: &[ScriptDraft]) -> Result<DraftVets, AgentError> {
        let mut vets = self.stores.waiting_script_vets()?;
        Ok(drafts
            .iter()
            .filter_map(|draft| {
                let digest = crate::skill_vet::Subject::of_script_draft(draft).digest();
                let vet = vets.remove(&draft.id).filter(|vet| vet.digest == digest)?;
                Some((draft.id, crate::skill_vet::vet_entry(vet)))
            })
            .collect())
    }

    /// A build without skills has no vet.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the skills build reads the store, and both builds share one call"
    )]
    fn draft_vet_entries(&self, _drafts: &[ScriptDraft]) -> Result<DraftVets, AgentError> {
        Ok(DraftVets::new())
    }

    /// The vet subject of each kept script, or of the kept script `name`
    /// alone, with its name: its purpose, when it came from a draft, its
    /// description and the code in its file. A script whose file does not
    /// read has no subject, and comes back by name in the second list.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "skills")]
    pub fn kept_subjects(&self, name: Option<&str>) -> Result<KeptSubjects, AgentError> {
        let dir = self.dir.get();
        let mut subjects = Vec::new();
        let mut unread = Vec::new();
        for script in self.stores.scripts()? {
            if name.is_some_and(|name| name != script.name) {
                continue;
            }
            let code = dir
                .as_ref()
                .and_then(|dir| std::fs::read_to_string(dir.join(&script.file)).ok());
            let Some(code) = code else {
                unread.push(script.name);
                continue;
            };
            let purpose = self
                .stores
                .kept_script_purpose(&script.name)?
                .unwrap_or_default();
            let subject = crate::skill_vet::Subject::of_script(
                &script.name,
                &purpose,
                &script.description,
                &code,
            );
            subjects.push((script.name, subject));
        }
        Ok((subjects, unread))
    }

    /// The listing entry of the vet of the kept text of each script of
    /// `read`, by name. A script from a draft takes the vet of that draft.
    /// An add takes the vet of its own text, read from its file, so an
    /// unread file shows no vet.
    #[cfg(feature = "skills")]
    fn kept_vet_entries(&self, read: &[ReadScript]) -> Result<KeptVets, AgentError> {
        let drafted = self.stores.drafted_script_vets()?;
        let adds: Vec<(&str, String)> = read
            .iter()
            .filter(|(script, _, _)| !drafted.contains_key(&script.name))
            .filter_map(|(script, code, _)| {
                let (name, description) = (script.name.as_str(), &script.description);
                let code = code.as_deref()?;
                let subject = crate::skill_vet::Subject::of_script(name, "", description, code);
                Some((name, subject.digest()))
            })
            .collect();
        let added = self.stores.added_script_vets(&adds)?;
        Ok(drafted
            .into_iter()
            .filter_map(|(name, vet)| Some((name, vet?)))
            .chain(added)
            .map(|(name, vet)| (name, crate::skill_vet::vet_entry(vet)))
            .collect())
    }

    /// A build without skills has no vet.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the skills build reads the store, and both builds share one call"
    )]
    fn kept_vet_entries(&self, _read: &[ReadScript]) -> Result<KeptVets, AgentError> {
        Ok(KeptVets::new())
    }

    /// The owner's listing: the drafts, the accepted scripts with their
    /// faults, and the newest runs.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn listing(&self) -> Result<Response, AgentError> {
        let dir = self.dir.get();
        let scripts = self.stores.scripts()?;
        let drafts = self.stores.script_drafts()?;
        let mut draft_vets = self.draft_vet_entries(&drafts)?;
        let drafts = drafts
            .into_iter()
            .map(|draft| {
                let revised = scripts.iter().find(|script| script.name == draft.name);
                ScriptDraftEntry {
                    digest: digest(&draft, revised.map(|script| script.sha256.as_str())),
                    revises: revised.is_some(),
                    usage: usage_of(&draft.usage).ok().flatten(),
                    vet: draft_vets.remove(&draft.id),
                    id: draft.id,
                    name: draft.name,
                    runtime: draft.runtime,
                    description: draft.description,
                    code: draft.code,
                    created_ms: draft.created_ms,
                    purpose: draft.purpose,
                }
            })
            .collect();
        let read: Vec<ReadScript> = scripts
            .into_iter()
            .map(|script| {
                // The tab shows a changed file too, so read it apart from the pin.
                let (code, fault) = match &dir {
                    Some(dir) => {
                        let read = std::fs::read(dir.join(&script.file));
                        let code = read
                            .as_ref()
                            .ok()
                            .and_then(|bytes| std::str::from_utf8(bytes).ok())
                            .map(str::to_owned);
                        (code, pin(read, dir, &script.sha256).err())
                    }
                    None => (None, Some(ScriptFault::NoFolder)),
                };
                (script, code, fault)
            })
            .collect();
        let mut vets = self.kept_vet_entries(&read)?;
        // A store that fails shows none: the codes are a help, not a gate.
        let mut exits = self.stores.kept_script_exit_codes().unwrap_or_default();
        let scripts = read
            .into_iter()
            .map(|(script, code, fault)| {
                let path = dir.as_ref().map(|dir| dir.join(&script.file));
                let usage = usage_of(&script.usage).ok().flatten();
                let codes = exits.remove(&script.name).unwrap_or_default();
                let unnamed_exits = unnamed_exits(codes, usage.as_ref());
                ScriptEntry {
                    vet: vets.remove(&script.name),
                    usage,
                    unnamed_exits,
                    drifted: fault.is_some(),
                    fault,
                    path: path.map_or_else(|| script.file.clone(), |p| p.display().to_string()),
                    code,
                    name: script.name,
                    runtime: script.runtime,
                    description: script.description,
                    sha256: script.sha256,
                    accepted_ms: script.accepted_ms,
                }
            })
            .collect();
        let runs = self
            .stores
            .script_runs(LISTED_RUNS)?
            .into_iter()
            .map(|run| ScriptRunEntry {
                name: run.name,
                args: run.args,
                stdin: run.stdin,
                outcome: run.outcome,
                duration_ms: run.duration_ms,
                at_ms: run.at_ms,
                runs: run.runs,
            })
            .collect();
        Ok(Response::Scripts {
            dir: dir.map(|dir| dir.display().to_string()).unwrap_or_default(),
            network: self.network(),
            drafts,
            scripts,
            runs,
        })
    }

    /// Runs the accepted script `name` with `args` as argv and `stdin`.
    /// Each run, and each refusal of an accepted name, goes in the log.
    /// The start goes in the log before the code runs. So a retry that
    /// runs again counts, and a run with no end shows (issue 120).
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a name that was not accepted, a file
    /// that differs from its hash, and the errors of the sandbox.
    pub async fn run(
        &self,
        ctx: &ToolContext,
        name: &str,
        args: Vec<String>,
        stdin: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Result<Value, AgentError> {
        let Some(script) = self.stores.script(name)? else {
            return Err(self.not_accepted(name)?);
        };
        let key = call_key(ctx);
        let start = NewScriptRun {
            key: &key,
            name,
            args: &args,
            stdin: stdin.as_deref(),
            run_id: ctx.run_id.as_str(),
            outcome: STARTED,
            duration_ms: 0,
            at_ms: now_ms(),
        };
        let log = |outcome: &str, duration_ms: i64| {
            self.stores.record_script_run(&NewScriptRun {
                outcome,
                duration_ms,
                ..start
            })
        };
        // A call that does not fit the declared usage never reaches the
        // sandbox (ADR `skills-consolidate-before-accept`).
        let declared = match usage_of(&script.usage) {
            Ok(declared) => declared,
            Err(reason) => {
                log("refused: usage does not read", 0)?;
                return Err(refuse(format!(
                    "`{name}` has a usage that does not read: {reason}. Ask the owner to accept \
                     it again."
                )));
            }
        };
        if let Some(usage) = &declared
            && let Err(reason) = script_usage::check(usage, &args)
        {
            log(&format!("refused: {reason}"), 0)?;
            return Err(refuse(reason));
        }
        let code = match self.pinned_code(&script) {
            Ok(code) => code,
            Err(fault) => {
                log(&format!("refused: {fault}"), 0)?;
                // The owner, not the model, moves a file or fixes the config.
                let next = match fault {
                    ScriptFault::Missing { .. } | ScriptFault::NoFolder => {
                        "Ask the owner to fix this."
                    }
                    ScriptFault::Changed | ScriptFault::Unreadable { .. } => {
                        "Ask the owner to accept it again."
                    }
                };
                return Err(refuse(format!("`{name}` does not run: {fault}. {next}")));
            }
        };
        let mut request = SandboxRequest::new(&script.runtime, code);
        request.args.clone_from(&args);
        request.stdin.clone_from(&stdin);
        request.limits.timeout_ms = timeout_ms;
        let runs = self.stores.start_script_run(&start)?;
        let mut engine_env = BTreeMap::new();
        engine_env.insert(IDEMPOTENCY_KEY_ENV.to_owned(), key.clone());
        // The start count of the call: 2 for a retry that runs again.
        engine_env.insert(ATTEMPT_ENV.to_owned(), runs.to_string());
        let options = RunOptions {
            engine_env,
            time_left: None,
        };
        let ran = self
            .runtime
            .run_with(
                &request,
                options,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await;
        match ran {
            Ok(outcome) => {
                let duration = i64::try_from(outcome.duration_ms).unwrap_or(i64::MAX);
                log(&outcome_of(outcome.status), duration)?;
                // A code that the usage does not name gets a warning in
                // the sections of the skills that mark the script.
                if let (Some(usage), RunStatus::Exited { code }) = (&declared, outcome.status)
                    && !script_usage::names_exit(usage, code)
                {
                    self.refresh_docs(name);
                }
                let mut view = model_view(&outcome);
                view["script"] = json!(name);
                Ok(view)
            }
            Err(error) => {
                log(&format!("failed: {}", error.message()), 0)?;
                Err(tool_error(&error))
            }
        }
    }

    /// The refusal of `name`, which the owner did not accept. It names
    /// the accepted scripts.
    fn not_accepted(&self, name: &str) -> Result<AgentError, AgentError> {
        let accepted: Vec<String> = self
            .stores
            .scripts()?
            .into_iter()
            .map(|script| script.name)
            .collect();
        Ok(refuse(format!(
            "`{name}` is not a script that the owner accepted. Accepted: {}. Propose one with \
             propose_script",
            if accepted.is_empty() {
                String::from("none")
            } else {
                accepted.join(", ")
            }
        )))
    }

    /// The code of `script`, when its file has the recorded hash. The hash
    /// covers the very bytes that go to the sandbox, so no change can land
    /// between the check and the run.
    fn pinned_code(&self, script: &Script) -> Result<String, ScriptFault> {
        let dir = self.dir.get().ok_or(ScriptFault::NoFolder)?;
        pin(std::fs::read(dir.join(&script.file)), &dir, &script.sha256)
    }
}

/// The codes of `codes`, the exit codes of the runs of a script since its
/// accept, that `usage` does not name. A script with no usage names none.
fn unnamed_exits(codes: BTreeSet<i32>, usage: Option<&Usage>) -> Vec<i32> {
    usage.map_or_else(Vec::new, |usage| {
        codes
            .into_iter()
            .filter(|code| !script_usage::names_exit(usage, *code))
            .collect()
    })
}

/// Checks `read`, the bytes of a script file in `dir`, against the hash
/// `pinned`. Returns the code, or why it does not run. A file that is not
/// there is `Missing`, not `Changed` (issue 118).
fn pin(read: std::io::Result<Vec<u8>>, dir: &Path, pinned: &str) -> Result<String, ScriptFault> {
    let bytes = read.map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ScriptFault::Missing {
            dir: dir.display().to_string(),
        },
        _ => ScriptFault::Unreadable {
            error: error.to_string(),
        },
    })?;
    if sha256(&bytes) != pinned {
        return Err(ScriptFault::Changed);
    }
    // Code in the sandbox can write a hash of bytes that are not text.
    String::from_utf8(bytes).map_err(|_| ScriptFault::Unreadable {
        error: String::from("not UTF-8 text"),
    })
}

/// The message of a failed write to the scripts folder `dir`. It names the
/// folder. A denied write gets the fix too: the daemon user must own the
/// folder. Docker seeds a volume from the image only while it is empty, so
/// a volume made before saved scripts has no folder that `lg` owns, and
/// `lg` cannot make one in the config folder of root (ADR 0032).
fn folder_failure(dir: &Path, error: &std::io::Error) -> String {
    let mut message = format!("the scripts folder {} fails: {error}", dir.display());
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        message.push_str(
            ". The user of the daemon must own that folder. In the container, \
             `docker compose up -d` gives it to lg",
        );
    }
    message
}

/// Moves each file of the script `name` in `dir` to the retired folder,
/// with a time in its name. A file of the name is `name` or `name.<ext>`.
/// The file `keep`, which was just written, stays.
fn retire_files(dir: &Path, name: &str, keep: Option<&str>) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%S%3f").to_string();
    for entry in entries {
        let entry = entry?;
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        if keep == Some(file) {
            continue;
        }
        let of_name = file == name
            || file
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|ext| !ext.is_empty() && !ext.contains('.'));
        if !of_name || !entry.file_type()?.is_file() {
            continue;
        }
        let retired = dir.join(RETIRED);
        std::fs::create_dir_all(&retired)?;
        let base = format!("{stamp}-{file}");
        let target = std::iter::once(base.clone())
            .chain((2..=u32::MAX).map(|n| format!("{n}-{base}")))
            .map(|name| retired.join(name))
            .find(|target| !target.exists())
            .unwrap_or_else(|| retired.join(base));
        std::fs::rename(entry.path(), target)?;
    }
    Ok(())
}

/// Copies `file` in `dir` to the retired folder, with a time in its name.
fn retire_file_copy(dir: &Path, file: &str) -> std::io::Result<()> {
    let path = dir.join(file);
    if !path.is_file() {
        return Ok(());
    }
    let retired = dir.join(RETIRED);
    std::fs::create_dir_all(&retired)?;
    let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%S%3f").to_string();
    let base = format!("{stamp}-{file}");
    let target = std::iter::once(base.clone())
        .chain((2..=u32::MAX).map(|n| format!("{n}-{base}")))
        .map(|name| retired.join(name))
        .find(|target| !target.exists())
        .unwrap_or_else(|| retired.join(base));
    std::fs::copy(path, target).map(|_| ())
}

/// The text field `field` of `input`.
fn text<'a>(input: &'a Value, field: &str) -> Result<&'a str, AgentError> {
    littleguy_core::tool_args::text(input, field).map_err(refuse)
}

/// The arguments of a `run_script` call: a list of strings.
fn args_of(input: &Value) -> Result<Vec<String>, AgentError> {
    match &input["args"] {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| refuse("each item of `args` must be text"))
            })
            .collect(),
        _ => Err(refuse("`args` must be a list of text")),
    }
}

/// The tools of the saved scripts over `scripts`.
#[must_use]
pub fn tools(scripts: &Arc<Scripts>) -> Vec<Arc<dyn Tool>> {
    vec![
        propose_script(scripts),
        list_scripts(scripts),
        read_script(scripts),
        run_script(scripts),
    ]
}

/// `propose_script`: a draft that the owner accepts or declines.
fn propose_script(scripts: &Arc<Scripts>) -> Arc<dyn Tool> {
    let propose = Arc::clone(scripts);
    let runtimes = scripts.runtimes();
    FnTool::with_context(
        "propose_script",
        format!(
            "Propose a script: a program that you will run again with run_script, on a \
             heartbeat too, where run_code is refused. Propose one when you do the same work on \
             many ticks, such as a walk of a remote repository. It does nothing until the owner \
             accepts it on the Scripts tab; tell them that it waits. A draft with the name of a \
             waiting draft or of an accepted script revises it. The script gets its arguments \
             as argv and its input as stdin. Never build a shell command from an argument. A \
             retry of a call can run the script again. Each run of one call gets the same \
             `{IDEMPOTENCY_KEY_ENV}` and its run number in `{ATTEMPT_ENV}`. A script with a side \
             effect uses the key to do it once. Declare its `usage`: each argument in argv \
             order with a pattern that the whole argument matches, the required ones first, \
             and each exit code with its meaning. run_script refuses a call that does not fit, \
             and the docs of the script come from it."
        ),
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Lower-case letters, digits and -, such as walk-repo."},
                "purpose": {"type": "string", "description": "The task that it serves, in one sentence, such as: list the biggest files of the owner's repositories for the weekly brief. The owner reads each secret, network call or write of the code against it."},
                "runtime": {"type": "string", "enum": runtimes, "description": "The sandbox runtime."},
                "description": {"type": "string", "description": "What it does, its arguments and its stdin, and what it prints."},
                "code": {"type": "string", "description": "The whole program."},
                "usage": usage_schema(),
            },
            "required": ["name", "purpose", "runtime", "description", "code", "usage"],
        }),
        move |input, ctx| {
            let scripts = Arc::clone(&propose);
            async move {
                // The store writes the draft in one last step.
                drafted(&scripts, &input, &ctx).map_err(as_refusal)
            }
        },
    )
    .effect(ToolEffect::Internal)
    // Not idempotent: a later draft of the same name takes over the row
    // and its key. A call that a restart starts again would then miss its
    // key and write over the later draft, so the engine refuses it.
    .shared()
}

/// The draft of one `propose_script` call.
fn drafted(scripts: &Scripts, input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
    let draft = ScriptDraft {
        id: 0,
        name: text(input, "name")?.to_owned(),
        runtime: text(input, "runtime")?.to_owned(),
        description: text(input, "description")?.to_owned(),
        code: text(input, "code")?.to_owned(),
        created_ms: 0,
        usage: usage_json(&input["usage"])?,
        purpose: text(input, "purpose")?.to_owned(),
    };
    let id = scripts.propose(&call_key(ctx), &draft)?;
    Ok(json!({
        "script_draft": id,
        "name": draft.name.trim(),
        "waits": "for the owner, on the Scripts tab",
    }))
}

/// The schema of the `usage` of `propose_script`.
fn usage_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "args": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "pattern": {"type": "string", "description": "A regular expression that the whole argument matches, such as [a-z0-9-]+/[a-z0-9-]+. Write [0-9] for a digit: \\d also matches the digits of other scripts, such as Arabic."},
                        "required": {"type": "boolean"},
                    },
                    "required": ["name", "pattern"],
                },
            },
            "exits": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "code": {"type": "integer", "minimum": 0, "maximum": 255},
                        "meaning": {"type": "string"},
                    },
                    "required": ["code", "meaning"],
                },
            },
        },
        "required": ["args", "exits"],
    })
}

/// The `usage` of a `propose_script` call as stored JSON, after its checks.
fn usage_json(usage: &Value) -> Result<String, AgentError> {
    if usage.is_null() {
        return Err(refuse(
            "declare `usage`: the arguments with their patterns, and the exit codes",
        ));
    }
    let text = usage.to_string();
    let read = usage_of(&text).map_err(refuse)?.unwrap_or_default();
    serde_json::to_string(&read)
        .map_err(|error| refuse(format!("`usage` does not encode: {error}")))
}

/// `list_scripts`: the accepted scripts and the drafts, without code.
fn list_scripts(scripts: &Arc<Scripts>) -> Arc<dyn Tool> {
    let list = Arc::clone(scripts);
    FnTool::new(
        "list_scripts",
        "List the scripts that you can run with run_script, with what each one does, and your \
         drafts that wait for the owner.",
        json!({"type": "object", "properties": {}}),
        move |_input| {
            let scripts = Arc::clone(&list);
            async move {
                let accepted: Vec<Value> = scripts
                    .stores
                    .scripts()?
                    .into_iter()
                    .map(|script| {
                        let usage = usage_of(&script.usage).ok().flatten();
                        json!({
                            "name": script.name,
                            "runtime": script.runtime,
                            "description": script.description,
                            "usage": usage.as_ref().map_or_else(
                                || String::from("not declared"),
                                script_usage::line,
                            ),
                            "args": usage.as_ref().map(|usage| usage.args.clone()).unwrap_or_default(),
                            "exits": usage.map(|usage| usage.exits).unwrap_or_default(),
                        })
                    })
                    .collect();
                let drafts: Vec<Value> = scripts
                    .stores
                    .script_drafts()?
                    .into_iter()
                    .map(|draft| json!({"id": draft.id, "name": draft.name}))
                    .collect();
                Ok(json!({
                    "scripts": accepted,
                    "script_drafts": drafts,
                    "network": scripts.network(),
                }))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `read_script`: the code of an accepted script or of a waiting draft.
fn read_script(scripts: &Arc<Scripts>) -> Arc<dyn Tool> {
    let read = Arc::clone(scripts);
    FnTool::new(
        "read_script",
        "Read the code of a script by name: the accepted one, and your draft of that name if \
         one waits. Read it, and its `usage`, before you revise it, since a draft replaces the whole script and its usage.",
        json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        }),
        move |input| {
            let scripts = Arc::clone(&read);
            async move {
                let name = text(&input, "name").map_err(as_refusal)?.trim();
                let accepted = scripts.stores.script(name)?;
                let draft = scripts
                    .stores
                    .script_drafts()?
                    .into_iter()
                    .find(|draft| draft.name == name);
                if accepted.is_none() && draft.is_none() {
                    return Err(refused(format!("no script or draft is named `{name}`")));
                }
                let accepted = accepted.map(|script| {
                    json!({
                        "runtime": script.runtime,
                        "description": script.description,
                        "code": scripts.pinned_code(&script).unwrap_or_else(|fault| format!("<{fault}>")),
                        "usage": usage_of(&script.usage).ok().flatten(),
                    })
                });
                let draft = draft.map(|draft| {
                    json!({
                        "id": draft.id,
                        "runtime": draft.runtime,
                        "description": draft.description,
                        "code": draft.code,
                        "usage": usage_of(&draft.usage).ok().flatten(),
                    })
                });
                Ok(json!({"name": name, "accepted": accepted, "draft": draft}))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `run_script`: runs an accepted script in the sandbox. It is `ReadOnly`
/// so that a tick may call it (ADR 0046). Its output may hold outside
/// text, so it carries `untrusted_input`.
fn run_script(scripts: &Arc<Scripts>) -> Arc<dyn Tool> {
    let run = Arc::clone(scripts);
    let network = if scripts.network() {
        "Scripts have network access."
    } else {
        "Scripts have no network."
    };
    FnTool::with_context(
        "run_script",
        format!(
            "Run a script that the owner accepted, by name, and get its exit status, stdout and \
             stderr. It works on a heartbeat too. Give its arguments in `args`: each one reaches \
             the program as one argv entry, never through a shell. Give input in `stdin`. \
             list_scripts names the scripts. {network}"
        ),
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "An accepted script."},
                "args": {"type": "array", "items": {"type": "string"}, "description": "The argv after the program, one entry each."},
                "stdin": {"type": "string", "description": "Text for stdin."},
                "timeout_ms": {"type": "integer", "minimum": 1, "description": "A wall clock limit, up to the sandbox maximum."},
            },
            "required": ["name"],
        }),
        move |input, ctx| {
            let scripts = Arc::clone(&run);
            async move {
                let name = text(&input, "name")?.trim().to_owned();
                let args = args_of(&input)?;
                let stdin = match &input["stdin"] {
                    Value::Null => None,
                    Value::String(stdin) => Some(stdin.clone()),
                    _ => return Err(refuse("`stdin` must be text")),
                };
                let timeout_ms = littleguy_core::tool_args::whole_u64(&input["timeout_ms"]);
                scripts.run(&ctx, &name, args, stdin, timeout_ms).await
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod retire_tests {
    use super::retire_files;

    /// A fresh folder under the system temp folder.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lg-retire-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_file_that_was_just_written_stays() {
        // A rename replaces the file of the name, so the retire that follows
        // it must not carry that file away.
        let dir = scratch("keep");
        std::fs::write(dir.join("walk.py"), "new").unwrap();
        std::fs::write(dir.join("walk.ts"), "old").unwrap();
        retire_files(&dir, "walk", Some("walk.py")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("walk.py")).unwrap(),
            "new",
            "the file that was just written stays"
        );
        assert!(!dir.join("walk.ts").exists(), "the other file retires");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_retire_moves_every_file_of_the_name() {
        let dir = scratch("all");
        std::fs::write(dir.join("walk.py"), "x").unwrap();
        retire_files(&dir, "walk", None).unwrap();
        assert!(!dir.join("walk.py").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_of_another_name_stays() {
        let dir = scratch("other");
        std::fs::write(dir.join("walk.py"), "x").unwrap();
        std::fs::write(dir.join("walk-repo.py"), "y").unwrap();
        retire_files(&dir, "walk", None).unwrap();
        assert!(!dir.join("walk.py").exists());
        assert!(dir.join("walk-repo.py").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
