//! The owner's side of skills, and the sync of the skills folder (ADR 0024).
//!
//! The `SKILL.md` files of the skills folder are the skills. The daemon puts
//! them in the profile overlay whenever the folder changes, so the running
//! assistant lists them in its prompt and loads them with `load_skill`. The
//! engine reads the overlay at each op, so no restart and no profile reload
//! is necessary. The assistant drafts skills, and only the owner turns a
//! draft into a file.
//!
//! The module comes with the `skills` feature, which needs `refine`.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result};

use littleguy_core::config::SkillsConfig;

use super::Daemon;
use crate::protocol::{
    InvalidSkill, Request, Response, SkillDraftEntry, SkillEntry, SkillValidation,
};
use crate::skill_vet::{OWNER_CLEARED, OWNER_DECLINED, flag_labels, flag_refusal, vet_entry};
use crate::skills;

/// The author of a skill that the assistant drafted.
const ASSISTANT_AUTHOR: &str = "littleguy";

/// The author of a skill that the council accepted.
pub(super) const COUNCIL_AUTHOR: &str = "council";

/// The author of a skill that the owner wrote (ADR 0067).
const OWNER_AUTHOR: &str = "owner";

/// Why the owner may not add the skill `name` to `shelf`, or `None`.
/// A name that a skill has needs `replace`, and so does a folder of that
/// name (`taken`) whose file loads under another name or not at all. A new
/// name needs room under the engine's limit, so that the add never pushes
/// a skill out.
fn add_refusal(shelf: &skills::Shelf, name: &str, taken: bool, replace: bool) -> Option<String> {
    let exists = shelf.skills.iter().any(|skill| skill.name == name);
    let limit = autumn_harvest_agent::skill::MAX_SKILLS;
    if exists && !replace {
        Some(format!(
            "a skill is named {name}: send replace to write over it"
        ))
    } else if taken && !replace {
        Some(format!(
            "the folder {name} holds a SKILL.md of another name or one that does not load: send replace to write over it"
        ))
    } else if !exists && shelf.skills.len() >= limit {
        Some(format!(
            "the engine takes at most {limit} skills: retire one first"
        ))
    } else {
        None
    }
}

/// Why `request` is off in this daemon, or `None` when it works.
fn off_reason(daemon: &Daemon, request: &Request) -> Option<String> {
    let (has_dir, has_refine) = (daemon.skills_dir().is_some(), daemon.refine.is_some());
    match request {
        Request::Skills
        | Request::Metaskill
        | Request::SetMetaskill { .. }
        | Request::DecideMetaskillEdit { .. } => {
            metaskill_off_for(has_dir, has_refine, daemon.kit.config.skills.mode)
        }
        _ => off_for(has_dir, has_refine),
    }
}

/// Why skills are off with or without a folder and a refine section.
pub(super) fn off_for(has_dir: bool, has_refine: bool) -> Option<String> {
    if !has_dir {
        return Some(String::from(
            "skills need a folder: set `dir` under [skills]",
        ));
    }
    (!has_refine).then(|| {
        String::from(
            "skills need a [refine] section: they reach the assistant through its profile overlay",
        )
    })
}

/// Why the listing is off, or `None` when it answers. The count of the
/// skills tab is off with it.
pub(super) fn listing_off_for(
    has_dir: bool,
    has_refine: bool,
    config: &SkillsConfig,
) -> Option<String> {
    metaskill_off_for(has_dir, has_refine, config.mode)
}

/// Why the metaskill is off, or `None` when it works. A task skill goes
/// into the turn, not into the overlay. So with `mode = "metaskill"` the
/// metaskill works with no `[refine]` section (issue #383). In shelf mode
/// it is off with the skills.
fn metaskill_off_for(
    has_dir: bool,
    has_refine: bool,
    mode: littleguy_core::config::SkillMode,
) -> Option<String> {
    let writes = mode == littleguy_core::config::SkillMode::Metaskill;
    off_for(has_dir, has_refine || writes)
}

/// The answer to a listing of the skills: off, or the skills of `dir`
/// and the drafts of `stores`. In metaskill mode with no `[refine]`
/// section, the listing carries the metaskill and says that no kept skill
/// loads.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub(super) fn listing_of(
    dir: Option<&std::path::Path>,
    has_refine: bool,
    stores: Option<&littleguy_stores::SqliteStores>,
    config: &SkillsConfig,
    consolidation_only: bool,
) -> Result<Response> {
    let off = if consolidation_only {
        off_for(dir.is_some(), has_refine)
    } else {
        listing_off_for(dir.is_some(), has_refine, config)
    };
    if let Some(message) = off {
        return Ok(Response::Off { message });
    }
    let listed = listing(dir, stores, config)?;
    Ok(if consolidation_only {
        only_consolidation(listed)
    } else {
        listed
    })
}

/// The clusters of the kept skills of `found` and the waiting drafts, and
/// the categories over their cap.
///
/// # Errors
///
/// Returns an error when the store fails.
fn consolidation_of(
    found: &skills::Shelf,
    stores: &littleguy_stores::SqliteStores,
    config: &SkillsConfig,
) -> Result<Box<crate::protocol::SkillConsolidation>> {
    Ok(Box::new(crate::skill_merge::standing(
        stores,
        &found.skills,
        config.consolidate,
    )?))
}

/// The consolidation of a listing alone. Any other answer, such as off,
/// stays as it is.
fn only_consolidation(listed: Response) -> Response {
    match listed {
        Response::Skills {
            consolidation: Some(consolidation),
            ..
        } => Response::SkillConsolidation { consolidation },
        Response::Skills { .. } => Response::Off {
            message: String::from("the consolidation needs the memory store"),
        },
        other => other,
    }
}

/// Why the owner may not accept a draft whose newest eval run is `run`
/// without `anyway`, or `None` (ADR `a-skill-proves-its-gain`). A draft
/// with a gain, or with the evals off, needs nothing more.
fn accept_refusal(
    draft: i64,
    status: &str,
    run: Option<&littleguy_stores::skill_evals::EvalRun>,
) -> Option<String> {
    let state = run.map_or("unmeasured", |run| run.state.as_str());
    if status == "draft" && matches!(state, "gain" | "off") {
        return None;
    }
    let why = match state {
        "queued" | "running" => "its evals still run",
        "no_gain" => "its evals found no gain over the agent without it",
        _ => "its evals could not measure it",
    };
    Some(format!(
        "draft {draft} is not accepted: {why}. Send anyway to accept it all the same"
    ))
}

impl Daemon {
    /// Sets the skills folder that a config with no `[skills] dir` uses:
    /// `skills/` next to the config file.
    #[must_use]
    pub fn with_skills_dir(mut self, dir: PathBuf) -> Self {
        self.skills_default = Some(dir);
        self.skills_stamp = None;
        self
    }

    /// Gives the daemon its eval task of skill drafts (ADR
    /// `a-skill-proves-its-gain`). The loop starts it.
    #[must_use]
    pub fn with_skill_evals(mut self, link: crate::skill_evals::Link) -> Self {
        self.skill_evals = Some(link);
        self
    }

    /// Starts the eval task beside the loop, with the settings of the
    /// config. A daemon with no link or no store starts none.
    pub(super) fn start_skill_evals(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        self.send_eval_settings();
        let stores = match self.kit.stores() {
            Ok(stores) => stores,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the skill evals do not run");
                return None;
            }
        };
        self.skill_evals.as_mut()?.start(stores)
    }

    /// Starts the prompt optimizer beside the loop (ADR
    /// `a-prompt-edit-proves-itself`). It runs its trials through the link
    /// of the skill evals.
    #[cfg(feature = "prompt-optimizer")]
    pub(super) fn start_prompt_evals(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        self.send_eval_settings();
        let stores = match self.kit.stores() {
            Ok(stores) => stores,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the prompt optimizer does not run");
                return None;
            }
        };
        self.skill_evals.as_mut()?.start_prompts(stores)
    }

    /// Sends the eval task the settings of the config that runs now.
    pub(super) fn send_eval_settings(&self) {
        #[cfg(feature = "prompt-optimizer")]
        if let Some(link) = &self.skill_evals {
            link.set_brain(
                self.refine
                    .clone()
                    .map(|refine| refine as std::sync::Arc<dyn crate::prompt_evals::Brain>),
            );
        }
        #[cfg(feature = "session-cases")]
        if let Some(link) = &self.skill_evals {
            link.set_work(self.past_work());
        }
        if let Some(link) = &self.skill_evals {
            link.update(
                &self.kit.config,
                self.config_text.as_deref(),
                self.skills_dir(),
                Some(std::sync::Arc::clone(&self.kit.vet)),
            );
        }
    }

    /// The past work that gives the cases from real messages. With no
    /// `[refine]` section, no skill loads, and there is none.
    #[cfg(feature = "session-cases")]
    pub(super) fn past_work(&self) -> crate::session_cases::Source {
        let secrets = crate::house_keys::scannable(crate::house_keys::values(
            &self.kit.keys,
            &self.kit.config,
        ));
        crate::session_cases::Source::new(self.refine.clone().map(|refine| {
            std::sync::Arc::new(super::session_cases::PastWork {
                runtime: std::sync::Arc::clone(&self.owner_reads),
                assistant: self.assistant().clone(),
                refine,
                secrets,
                reads: self.kit.read_tools.clone(),
            }) as std::sync::Arc<dyn crate::session_cases::Work>
        }))
    }

    /// The skills folder of this daemon.
    pub(super) fn skills_dir(&self) -> Option<PathBuf> {
        self.kit
            .config
            .skills
            .dir
            .clone()
            .or_else(|| self.skills_default.clone())
    }

    /// Why the skills of `dir` load nothing with no `[refine]` section, or
    /// `None` when the folder has no skill or did not change since the last
    /// note.
    pub(super) fn unused_skills(&mut self, dir: &std::path::Path) -> Option<String> {
        let stamp = skills::stamp(dir);
        if self.skills_unused == stamp {
            return None;
        }
        self.skills_unused = stamp;
        (!self.skills_unused.is_empty())
            .then(|| off_for(true, false))
            .flatten()
    }

    /// Reads the reflexes of the skills again, when the folder changed or
    /// the skills began or stopped to load. A side thread reads them too,
    /// since its tools are its own.
    #[cfg(feature = "reflexes")]
    fn sync_reflexes(&mut self) {
        let loads = self.kit.config.refine.is_some();
        let dir = self.skills_dir().filter(|_| loads);
        let stamp = (loads, dir.as_deref().map(skills::stamp).unwrap_or_default());
        if self.reflexes_stamp.as_ref() == Some(&stamp) {
            return;
        }
        let found = dir.map_or_else(|| Ok(skills::Shelf::default()), |dir| skills::load(&dir));
        match found {
            Ok(held) => {
                let rules = held.reflexes();
                if !rules.is_empty() {
                    tracing::info!(reflexes = rules.len(), "the skills bring reflexes");
                }
                self.kit.skills_dir.reflexes().set(&rules);
            }
            // The sync of the skills logs the reason.
            Err(_) => return,
        }
        self.reflexes_stamp = Some(stamp);
    }

    /// Puts the skills of the folder in the overlay, when the folder changed
    /// since the last sync. A failure goes to the log once: the next change
    /// of the folder tries again. The failure also stays in the skills
    /// listing until a sync succeeds. A log line alone hid a failed sync
    /// for weeks (autumn-harvest issue #3163). With no `[refine]` section,
    /// no skill loads, and the log says so once for each change.
    pub(super) async fn sync_skills(&mut self) {
        // The skill tools read the folder of the config that runs now.
        self.kit.skills_dir.set(self.skills_dir());
        self.kit
            .skills_dir
            .set_consolidate(self.kit.config.skills.consolidate);
        self.kit.skills_dir.set_mode(self.kit.config.skills.mode);
        #[cfg(feature = "reflexes")]
        {
            self.sync_reflexes();
            let past = crate::reflexes::past::Past::new(
                &self.owner_reads,
                self.assistant(),
                &self.kit.config,
            );
            self.kit.skills_dir.set_past(past);
        }
        // The main chat keeps the overlay, and a side thread reads it.
        if self.kit.is_seated() {
            return;
        }
        {
            let Some(dir) = self.skills_dir() else {
                return;
            };
            let Some(refine) = self.refine.as_deref() else {
                if let Some(reason) = self.unused_skills(&dir) {
                    tracing::warn!(
                        dir = %dir.display(),
                        skills = self.skills_unused.len(),
                        reason,
                        "no skill of the folder loads"
                    );
                }
                return;
            };
            self.skills_unused.clear();
            let stamp = skills::stamp(&dir);
            if self.skills_stamp.as_ref() == Some(&stamp) {
                return;
            }
            match skills::load(&dir) {
                Ok(found) => {
                    crate::telemetry::metrics::keep_skills(
                        found
                            .skills
                            .iter()
                            .map(|skill| skill.name.clone())
                            .collect(),
                    );
                    for file in &found.invalid {
                        tracing::warn!(path = %file.path.display(), reason = %file.reason, "a skill does not load");
                    }
                    // A typo in `[skills] catalog_keep` keeps no skill in
                    // the listing (ADR `skills-behind-a-catalog`).
                    #[cfg(feature = "skill-catalog")]
                    {
                        let missing = unkept(&found.skills, &self.kit.config.skills.catalog_keep);
                        if self.kit.config.skills.catalog_on() && !missing.is_empty() {
                            tracing::warn!(names = ?missing, "[skills] catalog_keep names no skill");
                        }
                    }
                    match refine.set_skills(found.texts()).await {
                        Ok(Some(version)) => {
                            tracing::info!(
                                version,
                                skills = found.skills.len(),
                                "the skills changed"
                            );
                            self.skills_sync_failure = None;
                        }
                        Ok(None) => self.skills_sync_failure = None,
                        Err(error) => {
                            let error = format!("{error:#}");
                            tracing::warn!(error = %error, "the skills did not reach the overlay");
                            self.skills_sync_failure =
                                Some(format!("the skills did not reach the assistant: {error}"));
                        }
                    }
                }
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error = %error, "the skills folder does not read");
                    self.skills_sync_failure =
                        Some(format!("the skills folder does not read: {error}"));
                }
            }
            self.skills_stamp = Some(stamp);
        }
    }

    /// The listing of the skills and the drafts, with the chains of the
    /// kept skills and scripts.
    fn skills_listing(&self) -> Result<Response> {
        let listed = listing(
            self.skills_dir().as_deref(),
            self.kit.stores.as_deref(),
            &self.kit.config.skills,
        )?;
        let scripts = self.scripts_request(Request::Scripts)?;
        Ok(with_sync_failure(
            with_chains(listed, Some(&scripts)),
            unloaded(self.refine.is_some(), self.skills_sync_failure.as_deref()),
        ))
    }

    /// Gathers the kept library of the daemon for a dry run of the vet.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or the store fails.
    fn kept_to_vet(
        &self,
        dir: &std::path::Path,
        name: Option<&str>,
    ) -> Result<std::result::Result<DryRun, Response>> {
        gather_kept(
            &KeptLibrary {
                dir,
                stores: self.kit.stores.clone(),
                #[cfg(feature = "scripts")]
                scripts: self.kit.scripts.as_deref(),
                model: std::sync::Arc::clone(&self.kit.vet),
            },
            name,
        )
    }

    /// The answer to a metaskill request of the owner, or `None` for
    /// another request or a written text.
    fn metaskill_of(&self, dir: &std::path::Path, request: &Request) -> Result<Option<Response>> {
        if matches!(request, Request::CompareSkillModes) {
            return compare_modes(self.kit.stores.as_deref(), self.kit.config.skills.evals.on);
        }
        metaskill_request(
            dir,
            self.kit.stores.as_deref(),
            self.kit.config.skills.mode,
            request,
        )
    }

    /// Handles one skills request of the owner. Each change answers with the
    /// listing after it, and syncs the overlay at once.
    pub(super) async fn skills_request(&mut self, request: Request) -> Result<Response> {
        if let Some(message) = off_reason(self, &request) {
            return Ok(
                if matches!(request, Request::Skills | Request::SkillConsolidation) {
                    Response::Off { message }
                } else {
                    Response::Error { message }
                },
            );
        }
        if matches!(request, Request::SkillConsolidation) {
            return self.skills_listing().map(only_consolidation);
        }
        let Some(dir) = self.skills_dir() else {
            return self.skills_listing();
        };
        let refused = |message: String| Ok(Response::Error { message });
        if let Request::VetKept { name } = request {
            return vet_dry_run(self.kept_to_vet(&dir, name.as_deref())?).await;
        }
        if let Some(answer) = self.metaskill_of(&dir, &request)? {
            return Ok(answer);
        }
        match request {
            Request::AcceptSkill {
                draft,
                anyway,
                clear_flags,
            } => {
                let taps = Taps {
                    anyway,
                    clear_flags: &clear_flags,
                };
                if let Some(reason) = accept_draft(self.kit.stores.as_deref(), &dir, draft, taps)? {
                    return refused(reason);
                }
            }
            Request::RerunSkillEvals { skill, reason } => {
                let Some(stores) = self.kit.stores.as_ref() else {
                    return refused(String::from("the evals need the memory store"));
                };
                if let Some(reason) = rerun_evals(stores, skill.as_deref(), &reason)? {
                    return refused(reason);
                }
            }
            Request::RerunDraftEvals { draft, reason } => {
                let Some(stores) = self.kit.stores.as_ref() else {
                    return refused(String::from("the evals need the memory store"));
                };
                if let Some(reason) = rerun_draft(stores, draft, &reason)? {
                    return refused(reason);
                }
            }
            Request::KeepSkillApart { draft } => {
                if let Some(reason) = keep_apart(self.kit.stores.as_deref(), &dir, draft)? {
                    return refused(reason);
                }
            }
            Request::DeclineSkill { draft } => {
                let closed = match self.kit.stores.as_ref() {
                    Some(stores) => owner_decline(stores, draft)?,
                    None => false,
                };
                if !closed {
                    return refused(format!("{draft} is not a draft that waits"));
                }
            }
            request @ (Request::DeclineSkillMerge { .. } | Request::ProposeMerge { .. }) => {
                let consolidate = self.kit.config.skills.consolidate;
                if let Some(reason) =
                    merge_request(self.kit.stores.as_deref(), &dir, consolidate, &request)?
                {
                    return refused(reason);
                }
            }
            Request::AddSkill {
                name,
                description,
                body,
                replace,
            } => {
                let stores = self.kit.stores.as_deref();
                if let Some(reason) =
                    add_owner_skill(stores, &dir, &name, &description, &body, replace)?
                {
                    return refused(reason);
                }
            }
            Request::RetireSkill { name } => {
                if let Some(reason) = retire_owner_skill(self.kit.stores.as_deref(), &dir, &name)? {
                    return refused(reason);
                }
            }
            _ => {}
        }
        self.sync_skills().await;
        self.skills_listing()
    }
}

/// Accepts the draft `draft` for the owner, into `dir`. Returns the reason
/// when it cannot.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
fn accept_draft(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    draft: i64,
    taps: Taps<'_>,
) -> Result<Option<String>> {
    let waits = || Ok(Some(format!("{draft} is not a draft that waits")));
    let Some(stores) = stores else {
        return waits();
    };
    let Some((found, status)) = stores.skill_draft_any(draft)? else {
        return waits();
    };
    let flagged =
        current_vet(stores, draft)?.filter(|vet| vet.verdict == littleguy_stores::skill_vets::FLAG);
    if let Some(vet) = &flagged {
        // A flagged draft never ran its evals. Naming each flag is the
        // owner's whole tap: it stands for anyway too.
        if let Some(reason) = flag_refusal(
            &format!("draft {draft}"),
            &flag_labels(vet),
            taps.clear_flags,
        ) {
            return Ok(Some(reason));
        }
    } else if !taps.anyway
        && let Some(reason) = accept_refusal(draft, &status, stores.draft_eval_run(draft)?.as_ref())
    {
        return Ok(Some(reason));
    }
    if let Some(reason) = write_draft(dir, stores, &found, ASSISTANT_AUTHOR)? {
        return Ok(Some(reason));
    }
    if let Some(vet) = flagged {
        stores.label_vet(vet.id, OWNER_CLEARED)?;
    }
    tracing::info!(skill = %found.name, anyway = taps.anyway, "the owner accepted a skill");
    Ok(None)
}

/// Declines the draft `draft` for the owner. A decline after a clear or a
/// note is the label of a possible miss (ADR
/// `a-skill-is-vetted-for-its-use`). Returns whether it closed.
fn owner_decline(stores: &littleguy_stores::SqliteStores, draft: i64) -> Result<bool> {
    let vet =
        current_vet(stores, draft)?.filter(|vet| vet.verdict != littleguy_stores::skill_vets::FLAG);
    let closed = decline_draft(stores, draft)?;
    if let (true, Some(vet)) = (closed, vet) {
        stores.label_vet(vet.id, OWNER_DECLINED)?;
    }
    Ok(closed)
}

/// What the owner tapped to accept a draft.
#[derive(Debug, Clone, Copy)]
struct Taps<'a> {
    /// Accept it without a gain.
    anyway: bool,
    /// The flags of the vet that the owner clears.
    clear_flags: &'a [String],
}

/// The vet of the draft `draft` as it reads now, or `None` when its text
/// or its use changed since the vet, or no vet ran.
fn current_vet(
    stores: &littleguy_stores::SqliteStores,
    draft: i64,
) -> Result<Option<littleguy_stores::skill_vets::Vet>> {
    let Some((found, _)) = stores.skill_draft_any(draft)? else {
        return Ok(None);
    };
    Ok(stores
        .draft_vet(littleguy_stores::skill_vets::SKILL, draft)?
        .filter(|vet| vets_text(vet, &found)))
}

/// Whether `vet` holds for the text of `draft` now. The vet of an older
/// revision does not.
fn vets_text(
    vet: &littleguy_stores::skill_vets::Vet,
    draft: &littleguy_stores::skill_drafts::SkillDraft,
) -> bool {
    vet.digest == crate::skill_vet::Subject::of_draft(draft).digest()
}

/// Writes the draft `found` into `dir` as the skill of `author`, and
/// keeps its evals and its record. A merge first retires every skill that
/// it absorbs (ADR `skills-consolidate-before-accept`). A merge whose
/// sources changed since it was drafted is refused, with the reason, and
/// nothing is written.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub(super) fn write_draft(
    dir: &std::path::Path,
    stores: &littleguy_stores::SqliteStores,
    found: &littleguy_stores::skill_drafts::SkillDraft,
    author: &str,
) -> Result<Option<String>> {
    let body = final_body(dir, stores, found);
    // The draft body passed the engine at the proposal, but check the body
    // that lands before a merge retires its sources: a refused write after
    // the retire would leave the cluster with no skill.
    if let Err(reason) = skills::check(&skills::Skill {
        name: found.name.clone(),
        description: found.description.clone(),
        body: body.clone(),
        author: Some(author.to_owned()),
        category: None,
        path: dir.join(&found.name).join(skills::SKILL_FILE),
    }) {
        return Ok(Some(reason));
    }
    if let Some(merge) = crate::skill_merge::of(found) {
        if let Some(reason) = crate::skill_merge::changed_since(stores, dir, &merge)? {
            return Ok(Some(reason));
        }
        crate::skill_merge::absorb(dir, stores, &merge, &found.name)?;
    }
    #[cfg(feature = "aletheia")]
    let _guard = crate::mirror::lock_shelf();
    #[cfg(feature = "aletheia")]
    let before = skills::load(dir)?;
    skills::write(dir, &found.name, &found.description, &body, author)?;
    #[cfg(feature = "aletheia")]
    crate::mirror::record_shelf(stores, &before, dir);
    stores.accept_skill_draft(found.id, jiff::Timestamp::now().as_millisecond())?;
    Ok(None)
}

/// The body that an accept of `found` writes. A script may have changed
/// since the draft, so its sections are filled again to say what
/// `run_script` enforces now. When the filled body would not pass the
/// engine, such as over its body limit, the body as drafted lands: it
/// passed at the proposal, and its sections are only older.
pub(super) fn final_body(
    dir: &std::path::Path,
    stores: &littleguy_stores::SqliteStores,
    found: &littleguy_stores::skill_drafts::SkillDraft,
) -> String {
    #[cfg(feature = "scripts")]
    {
        let filled = crate::script_docs::fill(&found.body, &|name| {
            crate::script_docs::doc_of(stores, name)
        });
        let fits = skills::check(&skills::Skill {
            name: found.name.clone(),
            description: found.description.clone(),
            body: filled.clone(),
            author: None,
            category: None,
            path: dir.join(&found.name).join(skills::SKILL_FILE),
        })
        .is_ok();
        if fits {
            return filled;
        }
    }
    #[cfg(not(feature = "scripts"))]
    let _ = (dir, stores);
    found.body.clone()
}

/// Keeps the kept skills of the cluster `digest` apart, so no merge of
/// them is due until one changes. Returns the reason when it cannot.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
fn decline_merge(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    config: littleguy_core::config::SkillConsolidateConfig,
    digest: &str,
) -> Result<Option<String>> {
    let Some(stores) = stores else {
        return Ok(Some(String::from(
            "the consolidation needs the memory store",
        )));
    };
    // An ask of the owner for a merge across agents that no draft answers
    // yet closes the same way.
    if crate::skill_merge::outside::decline(stores, digest)? {
        tracing::info!("the owner kept the skills of a merge across agents apart");
        return Ok(None);
    }
    let kept = skills::load(dir)?.skills;
    let standing = crate::skill_merge::standing(stores, &kept, config)?;
    let Some(cluster) = standing
        .clusters
        .iter()
        .find(|cluster| cluster.digest == digest)
    else {
        return Ok(Some(String::from(
            "no cluster has that digest now. Its skills changed",
        )));
    };
    if cluster.merge != crate::protocol::MergeState::Due {
        return Ok(Some(String::from("no merge of that cluster is due")));
    }
    let members: Vec<&str> = cluster
        .members
        .iter()
        .filter(|member| member.kept)
        .map(|member| member.name.as_str())
        .collect();
    stores.decline_skill_merge(
        digest,
        &members.join(","),
        jiff::Timestamp::now().as_millisecond(),
    )?;
    tracing::info!(members = %members.join(","), "the owner kept a cluster of skills apart");
    Ok(None)
}

/// Handles a keep-apart of a cluster, or an ask for a merge across agents.
/// The answer is why it refuses, or `None`.
fn merge_request(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    config: littleguy_core::config::SkillConsolidateConfig,
    request: &Request,
) -> Result<Option<String>> {
    match request {
        Request::DeclineSkillMerge { digest } => decline_merge(stores, dir, config, digest),
        Request::ProposeMerge { key, sources } => {
            propose_outside(stores, dir, config, key, sources)
        }
        _ => Ok(None),
    }
}

/// Keeps the ask `key` of the owner for a merge across agents (ADR
/// `skills-consolidate-before-accept`). The answer is why it refuses, or
/// `None`.
fn propose_outside(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    config: littleguy_core::config::SkillConsolidateConfig,
    key: &str,
    sources: &[crate::protocol::OutsideSource],
) -> Result<Option<String>> {
    let Some(stores) = stores else {
        return Ok(Some(String::from(
            "the consolidation needs the memory store",
        )));
    };
    let kept = skills::load(dir)?.skills;
    Ok(crate::skill_merge::outside::take(stores, &kept, config.on, key, sources)?.err())
}

/// Declines the waiting draft `draft`, or a merge draft that the gate
/// closed as `no_gain`. A declined merge keeps its cluster apart until it
/// changes, and closes the owner's ask of a merge across agents. Returns
/// whether it waited.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn decline_draft(stores: &littleguy_stores::SqliteStores, draft: i64) -> Result<bool> {
    let found = stores.skill_draft_any(draft)?.map(|(found, _)| found);
    if !stores.close_skill_draft(draft, false)? && !stores.decline_failed_merge(draft)? {
        return Ok(false);
    }
    if let Some(found) = found {
        crate::skill_merge::note_decline(stores, &found)?;
    }
    Ok(true)
}

/// Queues the evals of the skill `skill`, or of every skill that keeps
/// evals, to run again. The answer is why it refuses, or `None`.
fn rerun_evals(
    stores: &littleguy_stores::SqliteStores,
    skill: Option<&str>,
    reason: &str,
) -> Result<Option<String>> {
    let reason = owner_reason(reason);
    let queued =
        stores.queue_skill_reruns(skill, reason, jiff::Timestamp::now().as_millisecond())?;
    if let Some(name) = skill
        && queued == 0
        && !stores
            .kept_skill_evals()?
            .iter()
            .any(|kept| kept.name == name)
    {
        return Ok(Some(format!("the skill {name} keeps no evals")));
    }
    tracing::info!(skill = ?skill, reason, queued, "the owner ran the skill evals again");
    Ok(None)
}

/// Queues the evals of the waiting draft `draft` to run again. The answer
/// is why it refuses, or `None`.
fn rerun_draft(
    stores: &littleguy_stores::SqliteStores,
    draft: i64,
    reason: &str,
) -> Result<Option<String>> {
    let reason = owner_reason(reason);
    let now = jiff::Timestamp::now().as_millisecond();
    if !stores.rerun_draft_evals(draft, reason, now)? {
        return Ok(Some(format!(
            "{draft} is not a waiting draft with evals that are done"
        )));
    }
    tracing::info!(draft, reason, "the owner ran the evals of a draft again");
    Ok(None)
}

/// The reason of an owner rerun, or "owner" when it is blank.
fn owner_reason(reason: &str) -> &str {
    let reason = reason.trim();
    if reason.is_empty() { "owner" } else { reason }
}

/// The names of `keep` that name no skill of `skills`.
#[cfg(feature = "skill-catalog")]
fn unkept<'a>(skills: &[skills::Skill], keep: &'a [String]) -> Vec<&'a str> {
    keep.iter()
        .map(String::as_str)
        .filter(|name| !skills.iter().any(|skill| skill.name == *name))
        .collect()
}

/// The most eval runs that a listing shows.
const LISTED_RUNS: i64 = 30;

/// The newest runs `log`, with the newest run of each kept skill in `kept`
/// that the log left out, newest first. The log is bounded, and a page
/// reads a kept skill's verdict from it, so newer runs of other skills
/// must not hide that verdict.
fn with_kept_runs(
    mut log: Vec<littleguy_stores::skill_evals::EvalRun>,
    kept: Vec<littleguy_stores::skill_evals::EvalRun>,
) -> Vec<littleguy_stores::skill_evals::EvalRun> {
    for run in kept {
        if !log.iter().any(|listed| listed.id == run.id) {
            log.push(run);
        }
    }
    log.sort_by_key(|run| std::cmp::Reverse(run.id));
    log
}

/// Writes the owner's skill `name` into `dir`. Returns the reason when it
/// cannot.
///
/// # Errors
///
/// Returns an error when the folder or the memory store fails.
fn add_owner_skill(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    name: &str,
    description: &str,
    body: &str,
    replace: bool,
) -> Result<Option<String>> {
    let candidate = skills::Skill {
        name: name.to_owned(),
        description: description.to_owned(),
        body: body.to_owned(),
        author: Some(String::from(OWNER_AUTHOR)),
        category: None,
        path: dir.join(name).join(skills::SKILL_FILE),
    };
    if let Err(reason) = skills::check(&candidate) {
        return Ok(Some(reason));
    }
    #[cfg(feature = "aletheia")]
    let _guard = crate::mirror::lock_shelf();
    let taken = candidate.path.exists();
    let before = skills::load(dir)?;
    if let Some(reason) = add_refusal(&before, name, taken, replace) {
        return Ok(Some(reason));
    }
    let path = skills::write(dir, name, description, body, OWNER_AUTHOR)?;
    // The record and the validation of the old text no longer hold for
    // the new one.
    if let Some(stores) = stores {
        #[cfg(feature = "aletheia")]
        crate::mirror::record_shelf(stores, &before, dir);
        stores.forget_skill_record(name)?;
        stores.forget_skill_validation(name)?;
        // The vet never refuses an add. It keeps a verdict to show (ADR
        // `a-skill-is-vetted-for-its-use`). It vets the text as the file
        // loads it, since a write trims the body and a load folds line
        // ends. The listing then finds the vet by the same digest.
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let installed = skills::parse(&text, &path).unwrap_or(candidate);
        let subject = crate::skill_vet::Subject::of_skill(
            &installed.name,
            &installed.description,
            &installed.body,
        );
        stores.queue_vet(
            littleguy_stores::skill_vets::SKILL,
            name,
            &subject.declared_use,
            &subject.text,
            jiff::Timestamp::now().as_millisecond(),
        )?;
    }
    tracing::info!(skill = %name, replace, "the owner added a skill");
    Ok(None)
}

/// Keeps the variant `draft` as a new skill under its proposed name.
/// Returns the reason when it cannot.
///
/// # Errors
///
/// Returns an error when the memory store fails.
fn keep_apart(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    draft: i64,
) -> Result<Option<String>> {
    use littleguy_stores::skill_drafts::KeepApart;
    let Some(stores) = stores else {
        return Ok(Some(format!("{draft} is not a variant that waits")));
    };
    let shelf = skills::load(dir)?;
    let kept: Vec<&str> = shelf
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    Ok(
        match stores.keep_skill_variant_apart(
            draft,
            &kept,
            jiff::Timestamp::now().as_millisecond(),
        )? {
            KeepApart::Kept(name) => {
                tracing::info!(skill = %name, "the owner kept a variant apart");
                None
            }
            KeepApart::NotAVariant => Some(format!("{draft} is not a variant that waits")),
            KeepApart::NameTaken(name) => Some(format!(
                "the variant cannot take the name `{name}`: it is empty, it is the skill that \
                 it revises, or a kept skill or a waiting draft has it"
            )),
        },
    )
}

/// The section changes from the kept skill that `draft` revises to the
/// draft. A draft that revises no kept skill has none.
fn variant_diff(
    kept: &[skills::Skill],
    draft: &littleguy_stores::skill_drafts::SkillDraft,
) -> Vec<crate::protocol::SectionChange> {
    if draft.variant_of.is_empty() {
        return Vec::new();
    }
    kept.iter()
        .find(|skill| skill.name == draft.variant_of)
        .map(|skill| crate::skill_consolidate::section_diff(&skill.body, &draft.body))
        .unwrap_or_default()
}

/// The skills of `dir`, the drafts of `stores` with their evals, and the
/// log of the gate.
fn listing(
    dir: Option<&std::path::Path>,
    stores: Option<&littleguy_stores::SqliteStores>,
    config: &SkillsConfig,
) -> Result<Response> {
    let evals = &config.evals;
    let Some(dir) = dir else {
        return Ok(Response::Off {
            message: String::from("skills need a folder: set `dir` under [skills]"),
        });
    };
    let found = skills::load(dir)?;
    let drafts = match stores {
        Some(stores) => stores.skill_drafts()?,
        None => Vec::new(),
    };
    let path = |path: &std::path::Path| path.display().to_string();
    let mut parts = match stores {
        Some(stores) => ListingParts::read(stores, &drafts)?,
        None => ListingParts::default(),
    };
    let mut entries = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let run = parts.draft_runs.remove(&draft.id);
        let vet = parts
            .draft_vets
            .remove(&draft.id)
            .filter(|vet| vets_text(vet, &draft))
            .map(vet_entry);
        let variant_diff = variant_diff(&found.skills, &draft);
        entries.push(SkillDraftEntry {
            revises: found.skills.iter().any(|skill| skill.name == draft.name),
            record: draft.record,
            variant_of: draft.variant_of,
            proposed_name: draft.proposed_name,
            variant_diff,
            id: draft.id,
            name: draft.name,
            description: draft.description,
            body: draft.body,
            created_ms: draft.created_ms,
            null_hypothesis: draft.null_hypothesis,
            evals: run.map(|run| parts.run_entry(run)),
            vet,
        });
    }
    let (gate, eval_runs, kept_evals) = match stores {
        Some(stores) => {
            let gate = eval_gate(stores, evals)?;
            let runs = std::mem::take(&mut parts.runs)
                .into_iter()
                .map(|run| parts.run_entry(run))
                .collect();
            let kept = stores.kept_skill_evals()?;
            (Some(gate), runs, kept)
        }
        None => (None, Vec::new(), Vec::new()),
    };
    let consolidation = match stores {
        Some(stores) => Some(consolidation_of(&found, stores, config)?),
        None => None,
    };
    let skills = skill_entries(found.skills, stores, &kept_evals)?;
    Ok(Response::Skills {
        consolidation,
        drafts: entries,
        skills,
        invalid: found
            .invalid
            .into_iter()
            .map(|file| InvalidSkill {
                path: path(&file.path),
                reason: file.reason,
            })
            .collect(),
        gate: gate.map(Box::new),
        eval_runs,
        kept_evals: kept_evals.into_iter().map(|kept| kept.name).collect(),
        chains: Vec::new(),
        metaskill: Some(Box::new(metaskill_entry(dir, stores, config.mode)?)),
        sync_failure: None,
    })
}

/// The runs, the vets and the trials that a listing shows, each kind read
/// at once. A read per draft and per run would grow with the library (ADR
/// `sql-profiling`).
#[derive(Default)]
struct ListingParts {
    /// The newest run of each waiting draft, by draft.
    draft_runs: HashMap<i64, littleguy_stores::skill_evals::EvalRun>,
    /// The newest vet of each waiting draft, by draft. It can be of an
    /// older text.
    draft_vets: HashMap<i64, littleguy_stores::skill_vets::Vet>,
    /// The log of the gate, with the run of each kept skill.
    runs: Vec<littleguy_stores::skill_evals::EvalRun>,
    /// The trials of every run above, by run.
    trials: HashMap<i64, Vec<littleguy_stores::skill_evals::Trial>>,
}

impl ListingParts {
    /// The parts of the listing of the waiting `drafts` and of the log.
    fn read(
        stores: &littleguy_stores::SqliteStores,
        drafts: &[littleguy_stores::skill_drafts::SkillDraft],
    ) -> Result<Self> {
        let ids: Vec<i64> = drafts.iter().map(|draft| draft.id).collect();
        let draft_runs = stores.draft_eval_runs(&ids)?;
        let runs = with_kept_runs(stores.eval_runs(LISTED_RUNS)?, stores.kept_skill_runs()?);
        let shown: Vec<i64> = draft_runs.values().chain(&runs).map(|run| run.id).collect();
        Ok(Self {
            draft_vets: stores.skill_draft_vets(&ids)?,
            trials: stores.trials_of_runs(&shown)?,
            draft_runs,
            runs,
        })
    }

    /// The entry of `run` with its trials.
    fn run_entry(
        &self,
        run: littleguy_stores::skill_evals::EvalRun,
    ) -> crate::protocol::EvalRunEntry {
        let trials = self.trials.get(&run.id).map_or(&[][..], Vec::as_slice);
        eval_run_entry(run, trials)
    }
}

/// Why the kept skills of a listing do not load: no `[refine]` section, or
/// `sync_failure`, the reason the last sync failed. `None` when they load.
pub(super) fn unloaded(has_refine: bool, sync_failure: Option<&str>) -> Option<String> {
    off_for(true, has_refine).or_else(|| sync_failure.map(str::to_owned))
}

/// `listed` with `failure`, the reason that the kept skills do not load. A
/// listing of another kind stays as it is.
pub(super) fn with_sync_failure(mut listed: Response, failure: Option<String>) -> Response {
    if let Response::Skills { sync_failure, .. } = &mut listed {
        *sync_failure = failure;
    }
    listed
}

/// The most chains that a listing shows.
const MAX_CHAINS: usize = 50;

/// `listed` with the chains of its kept skills and of the kept scripts of
/// `scripts`, the scripts listing (ADR `a-skill-is-vetted-for-its-use`).
/// A listing of another kind stays as it is.
pub(super) fn with_chains(mut listed: Response, scripts: Option<&Response>) -> Response {
    let Response::Skills { skills, chains, .. } = &mut listed else {
        return listed;
    };
    let mut items: Vec<(&str, &str, &crate::protocol::VetEntry)> = skills
        .iter()
        .filter_map(|skill| Some(("skill", skill.name.as_str(), skill.vet.as_ref()?)))
        .collect();
    if let Some(Response::Scripts { scripts, .. }) = scripts {
        items.extend(
            scripts
                .iter()
                .filter_map(|script| Some(("script", script.name.as_str(), script.vet.as_ref()?))),
        );
    }
    *chains = chains_of(&items);
    listed
}

/// Retires the skill `name` for the owner. Returns why not, when no skill
/// has the name.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
fn retire_owner_skill(
    stores: Option<&littleguy_stores::SqliteStores>,
    dir: &std::path::Path,
    name: &str,
) -> Result<Option<String>> {
    #[cfg(feature = "aletheia")]
    let _guard = crate::mirror::lock_shelf();
    #[cfg(feature = "aletheia")]
    let before = skills::load(dir)?;
    if !skills::retire(dir, name)? {
        return Ok(Some(format!("no skill is named {name}")));
    }
    // A retired skill is never measured again, and a later draft is not
    // its variant.
    if let Some(stores) = stores {
        #[cfg(feature = "aletheia")]
        crate::mirror::record_shelf(stores, &before, dir);
        stores.forget_skill_evals(name, jiff::Timestamp::now().as_millisecond())?;
        stores.forget_skill_record(name)?;
        #[cfg(feature = "session-cases")]
        stores.forget_session_cases(name)?;
    }
    tracing::info!(skill = %name, "the owner retired a skill");
    Ok(None)
}

/// The most task skills that a metaskill entry shows.
const MAX_TASK_SKILLS_SHOWN: u32 = 10;

/// The answer to a metaskill request of the owner: the metaskill, or the
/// problems of a text that the check refuses. A written text answers
/// `None`, so the request answers with the listing like each change.
///
/// # Errors
///
/// Returns an error when a file cannot be read, moved or written.
fn metaskill_request(
    dir: &std::path::Path,
    stores: Option<&littleguy_stores::SqliteStores>,
    mode: littleguy_core::config::SkillMode,
    request: &Request,
) -> Result<Option<Response>> {
    match request {
        Request::Metaskill => Ok(Some(Response::Metaskill {
            metaskill: Box::new(metaskill_entry(dir, stores, mode)?),
        })),
        Request::SetMetaskill { text } => {
            let problems = crate::metaskill::write(dir, text)?;
            if problems.is_empty() {
                tracing::info!("the owner wrote the metaskill");
                stale_edits(dir, stores)?;
                return Ok(None);
            }
            Ok(Some(Response::Error {
                message: format!("the metaskill is not written: {}", problems.join("; ")),
            }))
        }
        Request::DecideMetaskillEdit { id, accept, anyway } => {
            decide_edit(dir, stores, *id, *accept, *anyway)
        }
        _ => Ok(None),
    }
}

/// Queues a comparison of the skill modes on the kept cases of every
/// skill (ADR `a-metaskill-writes-the-skill`). Answers `None` when it
/// waits, or the refusal.
///
/// # Errors
///
/// Returns an error when the store fails.
fn compare_modes(
    stores: Option<&littleguy_stores::SqliteStores>,
    evals_on: bool,
) -> Result<Option<Response>> {
    let refused = |message: &str| {
        Ok(Some(Response::Error {
            message: message.to_owned(),
        }))
    };
    let Some(stores) = stores else {
        return refused("the memory store is not open");
    };
    if !evals_on {
        return refused(
            "the skill evals are off, so no trial would run: turn on [skills.evals] first",
        );
    }
    let cases = crate::metaskill::edit::kept_cases(
        stores,
        littleguy_core::metaskill_gate::MAX_COMPARED_CASES,
    )?;
    if cases.is_empty() {
        return refused("no kept skill has eval cases to compare the modes on");
    }
    let evals = serde_json::to_string(&cases)?;
    let now = jiff::Timestamp::now().as_millisecond();
    let (run, queued) = stores.queue_mode_comparison(&evals, now)?;
    if queued {
        tracing::info!(
            run,
            cases = cases.len(),
            "the owner asked to compare the skill modes"
        );
    }
    Ok(None)
}

/// The newest comparison of the skill modes, with the means of each case.
///
/// # Errors
///
/// Returns an error when the store fails.
fn mode_comparison(
    stores: &littleguy_stores::SqliteStores,
) -> Result<Option<crate::protocol::ModeComparison>> {
    use littleguy_stores::skill_evals::Arm;
    let Some(run) = stores.mode_comparison()? else {
        return Ok(None);
    };
    let cases: Vec<littleguy_core::skill_gate::EvalCase> =
        serde_json::from_str(&run.evals).unwrap_or_default();
    let trials = stores.eval_run_trials(run.id)?;
    let mean = |case_no: u32, arm: Arm| {
        let found: Vec<u64> = trials
            .iter()
            .filter(|trial| trial.case_no == case_no && trial.arm == arm)
            .map(|trial| u64::from(trial.score))
            .collect();
        let n = u64::try_from(found.len()).unwrap_or(u64::MAX);
        found
            .iter()
            .sum::<u64>()
            .checked_div(n)
            .map(|mean| u32::try_from(mean).unwrap_or(u32::MAX))
    };
    Ok(Some(crate::protocol::ModeComparison {
        run: run.id,
        cases: (0_u32..)
            .zip(cases)
            .map(|(case_no, case)| crate::protocol::ModeCase {
                task: case.task,
                metaskill_mean: mean(case_no, Arm::With),
                shelf_mean: mean(case_no, Arm::Without),
            })
            .collect(),
        state: run.state,
        metaskill_mean: run.with_mean,
        shelf_mean: run.without_mean,
        note: run.note,
        created_ms: run.created_ms,
        finished_ms: run.finished_ms,
    }))
}

/// Ends each waiting edit of a metaskill other than the one in `dir` as
/// stale: the section that it edits may have changed.
///
/// # Errors
///
/// Returns an error when the file or the store fails.
fn stale_edits(
    dir: &std::path::Path,
    stores: Option<&littleguy_stores::SqliteStores>,
) -> Result<()> {
    let Some(stores) = stores else {
        return Ok(());
    };
    let digest = crate::metaskill::load(dir)?.digest;
    let now = jiff::Timestamp::now().as_millisecond();
    let stale = stores.stale_metaskill_edits(&digest, now)?;
    if stale > 0 {
        tracing::info!(stale, "the edits of the old metaskill went stale");
    }
    Ok(())
}

/// Accepts or declines the edit `id` of the metaskill. An accept needs a
/// gain, or `anyway`, and an edit of the metaskill in use. It writes the
/// edited metaskill. Answers `None` when it is done, or the refusal.
///
/// # Errors
///
/// Returns an error when a file or the store fails.
fn decide_edit(
    dir: &std::path::Path,
    stores: Option<&littleguy_stores::SqliteStores>,
    id: i64,
    accept: bool,
    anyway: bool,
) -> Result<Option<Response>> {
    let refused = |message: String| Ok(Some(Response::Error { message }));
    let Some(stores) = stores else {
        return refused(String::from("the memory store is not open"));
    };
    let Some(edit) = stores
        .metaskill_edit(id)?
        .filter(|edit| matches!(edit.status.as_str(), "draft" | "no_gain"))
    else {
        return refused(format!("edit {id} of the metaskill does not wait"));
    };
    let now = jiff::Timestamp::now().as_millisecond();
    if !accept {
        stores.decide_metaskill_edit(id, false, now)?;
        tracing::info!(edit = id, "the owner declined an edit of the metaskill");
        return Ok(None);
    }
    let verdict = edit.run_state.as_deref().unwrap_or("queued");
    if verdict != "gain" && !anyway {
        return refused(format!(
            "edit {id} of the metaskill shows no gain ({verdict}): accept it anyway to write it all the same"
        ));
    }
    if crate::metaskill::load(dir)?.digest != edit.base {
        stale_edits(dir, Some(stores))?;
        return refused(format!(
            "the metaskill changed since edit {id}, so it is stale: the agent may propose it again"
        ));
    }
    let problems = crate::metaskill::write(dir, &edit.text)?;
    if !problems.is_empty() {
        return refused(format!(
            "edit {id} of the metaskill is not written: {}",
            problems.join("; ")
        ));
    }
    stores.decide_metaskill_edit(id, true, now)?;
    tracing::info!(edit = id, section = %edit.section, "the owner accepted an edit of the metaskill");
    stale_edits(dir, Some(stores))?;
    Ok(None)
}

/// The most edits that a metaskill entry shows.
const MAX_EDITS_SHOWN: i64 = 10;

/// The metaskill of the skills folder `dir`, as the protocol carries it
/// (ADR `a-metaskill-writes-the-skill`).
///
/// # Errors
///
/// Returns an error when the file is there and cannot be read.
pub(super) fn metaskill_entry(
    dir: &std::path::Path,
    stores: Option<&littleguy_stores::SqliteStores>,
    mode: littleguy_core::config::SkillMode,
) -> Result<crate::protocol::MetaskillEntry> {
    let found = crate::metaskill::load(dir)?;
    let task_skills = match stores {
        Some(stores) => stores
            .task_skills(MAX_TASK_SKILLS_SHOWN)?
            .into_iter()
            .map(|row| crate::protocol::TaskSkillEntry {
                id: row.id,
                source: row.source,
                metaskill: row.metaskill,
                text: row.text,
                outcome: row.outcome,
                model: row.model,
                cost_usd_micros: row.cost_usd_micros,
                at_ms: row.at_ms,
            })
            .collect(),
        None => Vec::new(),
    };
    let edits = match stores {
        Some(stores) => stores
            .metaskill_edits(MAX_EDITS_SHOWN)?
            .into_iter()
            .map(|edit| crate::protocol::MetaskillEditEntry {
                id: edit.id,
                section: edit.section,
                body: edit.body,
                null_hypothesis: edit.null_hypothesis,
                status: edit.status,
                verdict: edit.run_state,
                with_mean: edit.with_mean,
                without_mean: edit.without_mean,
                note: edit.note,
                created_ms: edit.created_ms,
            })
            .collect(),
        None => Vec::new(),
    };
    let (comparison, procedure_skills) = match stores {
        Some(stores) => (
            mode_comparison(stores)?,
            stores
                .skill_scopes()?
                .into_iter()
                .filter(|(_, scope)| scope == littleguy_stores::skill_drafts::PROCEDURE)
                .map(|(name, _)| name)
                .collect(),
        ),
        None => (None, Vec::new()),
    };
    Ok(crate::protocol::MetaskillEntry {
        mode: mode.name().to_owned(),
        task_skills,
        edits,
        comparison,
        procedure_skills,
        text: found.text,
        shipped: found.shipped,
        digest: found.digest,
        problems: found.problems,
        sections: littleguy_core::metaskill::SECTIONS
            .iter()
            .map(|&heading| heading.to_owned())
            .collect(),
        max_section_chars: littleguy_core::metaskill::MAX_SECTION_CHARS,
    })
}

/// The chains among `items`: each kept item by subject and name, with its
/// vet.
fn chains_of(
    items: &[(&str, &str, &crate::protocol::VetEntry)],
) -> Vec<crate::protocol::ChainEntry> {
    use littleguy_core::skill_chain::{Node, chains, link};
    let has =
        |vet: &crate::protocol::VetEntry, kind: &str| vet.ops.iter().any(|op| op.kind == kind);
    let nodes: Vec<Node> = items
        .iter()
        .map(|(_, _, vet)| Node {
            reads_secret: has(vet, "reads_secret"),
            sends_out: has(vet, "sends_out"),
            runs_code: has(vet, "runs_code"),
        })
        .collect();
    let labels = |vet: &crate::protocol::VetEntry, kinds: &[&str]| {
        vet.ops
            .iter()
            .filter(|op| kinds.contains(&op.kind.as_str()))
            .map(|op| format!("{}@{}", op.kind, op.line))
            .collect::<Vec<_>>()
    };
    chains(&nodes, MAX_CHAINS)
        .into_iter()
        .map(|path| {
            let steps = path
                .iter()
                .enumerate()
                .map(|(at, &index)| {
                    // An item links by what it takes from the one before
                    // and what it gives to the one after.
                    let taken = at
                        .checked_sub(1)
                        .map(|before| link(nodes[path[before]], nodes[index]).1);
                    let given = path
                        .get(at + 1)
                        .map(|&after| link(nodes[index], nodes[after]).0);
                    let kinds: Vec<&str> = taken.into_iter().chain(given).collect();
                    let (subject, name, vet) = items[index];
                    crate::protocol::ChainStep {
                        subject: subject.to_owned(),
                        name: name.to_owned(),
                        ops: labels(vet, &kinds),
                    }
                })
                .collect();
            crate::protocol::ChainEntry { steps }
        })
        .collect()
}

/// How the gate stands: its config, its counts, and the model that the
/// trials run on now.
fn eval_gate(
    stores: &littleguy_stores::SqliteStores,
    evals: &littleguy_core::config::SkillEvalsConfig,
) -> Result<crate::protocol::EvalGate> {
    let day_ago = jiff::Timestamp::now()
        .as_millisecond()
        .saturating_sub(littleguy_core::tick_calls::DAY_MS);
    let (fired, finished) = stores.eval_gate_counts()?;
    Ok(crate::protocol::EvalGate {
        on: evals.on,
        trials: evals.trials,
        margin: evals.margin(),
        trials_today: stores.skill_trials_since(day_ago)?,
        daily_trials: evals.daily_trials,
        fired,
        finished,
        model: stores.skill_evals_meta(crate::skill_evals::MODEL_KEY)?,
        vet_labels: stores
            .vet_labels()?
            .into_iter()
            .map(|labels| crate::protocol::VetLabelsEntry {
                prompt: labels.prompt,
                flags: labels.flags,
                cleared: labels.cleared,
                passed: labels.passed,
                declined: labels.declined,
            })
            .collect(),
    })
}

/// The subject of a dry-run vet of the kept `skill`: its kept text, with
/// the declared use of its accepted draft for a skill of the assistant or
/// the council. That use names its trigger and its null hypothesis, which
/// the kept text drops, so a vet without it would flag a justified op.
///
/// # Errors
///
/// Returns an error when the store fails.
fn kept_skill_subject(
    stores: &littleguy_stores::SqliteStores,
    skill: &skills::Skill,
) -> Result<crate::skill_vet::Subject> {
    let kept = crate::skill_vet::Subject::of_skill(&skill.name, &skill.description, &skill.body);
    if is_drafted(skill)
        && let Some(draft) = stores.accepted_skill_draft(&skill.name)?
    {
        return Ok(crate::skill_vet::Subject {
            declared_use: crate::skill_vet::Subject::of_draft(&draft).declared_use,
            text: kept.text,
        });
    }
    Ok(kept)
}

/// Whether the assistant or the council wrote `skill`, so its text came
/// from a draft.
fn is_drafted(skill: &skills::Skill) -> bool {
    matches!(
        skill.author.as_deref(),
        Some(ASSISTANT_AUTHOR | COUNCIL_AUTHOR)
    )
}

/// The vet of the kept text of each skill of `kept`, by name: the vet of
/// its own digest, or, for a skill of the assistant or the council, the
/// vet of its accepted draft. A draft declares more in its use, and an
/// accept fills the script docs of its body, so the kept text can differ
/// from the vetted draft. A skill of the owner whose text has no vet yet
/// shows none (ADR `a-skill-is-vetted-for-its-use`).
fn kept_skill_vets(
    stores: &littleguy_stores::SqliteStores,
    kept: &[skills::Skill],
) -> Result<HashMap<String, littleguy_stores::skill_vets::Vet>> {
    let texts: Vec<(String, String)> = kept
        .iter()
        .map(|skill| {
            let subject =
                crate::skill_vet::Subject::of_skill(&skill.name, &skill.description, &skill.body);
            (skill.name.clone(), subject.digest())
        })
        .collect();
    let mut vets = stores.kept_skill_vets(&texts)?;
    let unvetted: Vec<&str> = kept
        .iter()
        .filter(|skill| is_drafted(skill) && !vets.contains_key(&skill.name))
        .map(|skill| skill.name.as_str())
        .collect();
    vets.extend(stores.accepted_skill_vets(&unvetted)?);
    Ok(vets)
}

/// The accepted drafts of each skill of `kept` whose text came from a
/// draft, by name, newest id first.
fn accepted_drafts(
    stores: &littleguy_stores::SqliteStores,
    kept: &[skills::Skill],
) -> Result<HashMap<String, Vec<littleguy_stores::skill_drafts::SkillDraft>>> {
    let names: Vec<&str> = kept
        .iter()
        .filter(|skill| is_drafted(skill))
        .map(|skill| skill.name.as_str())
        .collect();
    Ok(stores.accepted_drafts_of(&names)?)
}

/// The kept skills that the text of `skill` absorbed, when the draft of
/// `accepted` that wrote the kept text is a merge. The draft is the newest
/// accepted one whose text is the kept text: the owner may accept an older
/// draft over a newer one, so the id alone does not say. A skill of any
/// other author is an add over the merge, so it names no sources.
fn merged_from(
    accepted: &[littleguy_stores::skill_drafts::SkillDraft],
    skill: &skills::Skill,
) -> Vec<crate::protocol::MergedSource> {
    let Some(merge) = accepted
        .iter()
        .find(|draft| wrote(draft, skill))
        .and_then(crate::skill_merge::of)
    else {
        return Vec::new();
    };
    merge
        .sources
        .into_iter()
        .map(|source| {
            // A source of a merge across agents is labelled `agent/name`.
            let name = source
                .agent
                .as_deref()
                .and_then(|agent| source.name.strip_prefix(&format!("{agent}/")))
                .map_or_else(|| source.name.clone(), str::to_owned);
            crate::protocol::MergedSource {
                name,
                agent: source.agent,
            }
        })
        .collect()
}

/// Whether the accepted `draft` wrote the text of `skill`. An accept fills
/// the script sections again, so both bodies are compared with every
/// section written the same way.
fn wrote(draft: &littleguy_stores::skill_drafts::SkillDraft, skill: &skills::Skill) -> bool {
    crate::skill_consolidate::same_text(&draft.description, &draft.body, skill)
}

/// The entry of each kept skill of `found`, with its vet, its validation,
/// and the record, cases and mean that a merge across agents reads.
fn skill_entries(
    found: Vec<skills::Skill>,
    stores: Option<&littleguy_stores::SqliteStores>,
    kept_evals: &[littleguy_stores::skill_evals::KeptEvals],
) -> Result<Vec<SkillEntry>> {
    let (kept_parts, mut vets, accepted) = match stores {
        Some(stores) => (
            kept_parts(stores, &found)?,
            kept_skill_vets(stores, &found)?,
            accepted_drafts(stores, &found)?,
        ),
        None => (KeptParts::default(), HashMap::new(), HashMap::new()),
    };
    let mut skills = Vec::with_capacity(found.len());
    for skill in found {
        let vet = vets.remove(&skill.name).map(vet_entry);
        let accepted = accepted.get(&skill.name).map_or(&[][..], Vec::as_slice);
        skills.push(SkillEntry {
            merged_from: merged_from(accepted, &skill),
            record: kept_parts.record(&skill.name),
            kept_cases: kept_cases(kept_evals, &skill.name),
            kept_mean: kept_parts.mean(&skill.name),
            validated: validation_of(kept_evals, &skill),
            path: skill.path.display().to_string(),
            name: skill.name,
            description: skill.description,
            body: skill.body,
            author: skill.author,
            vet,
        });
    }
    Ok(skills)
}

/// The kept records and kept means of the skills, by name.
#[derive(Default)]
struct KeptParts {
    records: Vec<littleguy_stores::skill_drafts::KeptRecord>,
    means: Vec<(String, u32)>,
}

impl KeptParts {
    /// The record of `name`, if the store keeps one that reads.
    fn record(&self, name: &str) -> Option<littleguy_core::skill_overlap::Record> {
        self.records
            .iter()
            .find(|kept| kept.name == name)
            .and_then(|kept| serde_json::from_str(&kept.record).ok())
    }

    /// The mean of the kept run of `name`, if a run measured it.
    fn mean(&self, name: &str) -> Option<u32> {
        self.means
            .iter()
            .find(|(kept, _)| kept == name)
            .map(|(_, mean)| *mean)
    }
}

/// The kept records and means, as the consolidation reads them, so zerg
/// can score and merge skills across agents. A record of an older text of
/// one of `skills` is left out.
fn kept_parts(
    stores: &littleguy_stores::SqliteStores,
    skills: &[skills::Skill],
) -> Result<KeptParts> {
    Ok(KeptParts {
        records: crate::skill_consolidate::records(stores, skills)?,
        means: stores
            .kept_skill_runs()?
            .into_iter()
            .filter(|run| matches!(run.state.as_str(), "gain" | "no_gain"))
            .filter_map(|run| Some((run.name, run.with_mean?)))
            .collect(),
    })
}

/// The kept eval cases of `name`.
fn kept_cases(
    kept: &[littleguy_stores::skill_evals::KeptEvals],
    name: &str,
) -> Vec<littleguy_core::skill_gate::EvalCase> {
    kept.iter()
        .find(|kept| kept.name == name)
        .and_then(|kept| serde_json::from_str(&kept.evals).ok())
        .unwrap_or_default()
}

/// The validation of the kept `skill` among `kept`, if a run showed its
/// gain (ADR `skills-consolidate-before-accept`). The validation holds for
/// the text that the run measured only.
fn validation_of(
    kept: &[littleguy_stores::skill_evals::KeptEvals],
    skill: &skills::Skill,
) -> Option<SkillValidation> {
    let kept = kept.iter().find(|kept| kept.name == skill.name)?;
    kept.validated.as_ref().map(|validated| SkillValidation {
        model: validated.model.clone(),
        at_ms: validated.at_ms,
        cases_changed: validated.evals != kept.evals,
        text_changed: validated.text
            != crate::skill_evals::text_digest(&skill.description, &skill.body),
    })
}

/// The entry of `run` and its `trials`, grouped by case.
pub(super) fn eval_run_entry(
    run: littleguy_stores::skill_evals::EvalRun,
    trials: &[littleguy_stores::skill_evals::Trial],
) -> crate::protocol::EvalRunEntry {
    use littleguy_stores::skill_evals::Arm;
    let evals: Vec<littleguy_core::skill_gate::EvalCase> =
        serde_json::from_str(&run.evals).unwrap_or_default();
    let session_evals: Vec<littleguy_core::skill_gate::EvalCase> = run
        .session_evals
        .as_deref()
        .and_then(|chosen| serde_json::from_str(chosen).ok())
        .unwrap_or_default();
    let mut cases = vec![crate::protocol::CaseTrials::default(); evals.len() + session_evals.len()];
    for trial in trials {
        let Some(case) = usize::try_from(trial.case_no)
            .ok()
            .and_then(|n| cases.get_mut(n))
        else {
            continue;
        };
        let entry = crate::protocol::TrialEntry {
            score: trial.score,
            status: trial.status,
            rounds: trial.rounds,
            tokens: trial.tokens,
            ms: trial.ms,
            skill_load: trial.skill_load.map(|seen| seen.label().to_owned()),
        };
        match trial.arm {
            Arm::With => case.with.push(entry),
            Arm::Without => case.without.push(entry),
        }
    }
    crate::protocol::EvalRunEntry {
        id: run.id,
        subject: run.subject,
        draft: run.draft,
        name: run.name,
        reason: run.reason,
        state: run.state,
        trials: run.trials,
        margin: run.margin,
        with_mean: run.with_mean,
        without_mean: run.without_mean,
        note: run.note,
        created_ms: run.created_ms,
        finished_ms: run.finished_ms,
        draft_status: run.draft_status,
        keeps_apart_as: run.keeps_apart_as,
        evals,
        session_evals,
        evidence: run.evidence,
        cases,
    }
}

/// The kept library that a dry run of the vet reads: from the daemon, or
/// from a read view beside its loop.
pub(super) struct KeptLibrary<'a> {
    /// The skills folder.
    pub(super) dir: &'a std::path::Path,
    pub(super) stores: Option<std::sync::Arc<littleguy_stores::SqliteStores>>,
    #[cfg(feature = "scripts")]
    pub(super) scripts: Option<&'a crate::scripts::Scripts>,
    /// The vet model.
    pub(super) model: std::sync::Arc<dyn autumn_harvest_agent::AgentModel>,
}

/// Gathers each kept skill and script, or the one named `name`, for a
/// dry run of the vet. It answers `Err` with the response to send when
/// nothing is there to vet.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub(super) fn gather_kept(
    library: &KeptLibrary<'_>,
    name: Option<&str>,
) -> Result<std::result::Result<DryRun, Response>> {
    let dir = library.dir;
    let Some(stores) = library.stores.clone() else {
        return Ok(Err(Response::Error {
            message: String::from("the vet needs the memory store"),
        }));
    };
    let mut subjects: Vec<(&str, String, crate::skill_vet::Subject)> = skills::load(dir)?
        .skills
        .into_iter()
        .filter(|skill| name.is_none_or(|name| name == skill.name))
        .map(|skill| {
            let subject = kept_skill_subject(&stores, &skill)?;
            Ok((
                littleguy_stores::skill_vets::SKILL_DRY_RUN,
                skill.name,
                subject,
            ))
        })
        .collect::<Result<_>>()?;
    #[cfg(feature = "scripts")]
    let (scripted, unread) = match library.scripts {
        Some(scripts) => scripts.kept_subjects(name)?,
        None => (Vec::new(), Vec::new()),
    };
    #[cfg(not(feature = "scripts"))]
    let (scripted, unread): (Vec<(String, crate::skill_vet::Subject)>, Vec<String>) =
        (Vec::new(), Vec::new());
    subjects.extend(
        scripted
            .into_iter()
            .map(|(name, subject)| (littleguy_stores::skill_vets::SCRIPT_DRY_RUN, name, subject)),
    );
    if subjects.is_empty() && unread.is_empty() {
        return Ok(Err(Response::Error {
            message: name.map_or_else(
                || String::from("no skill or script is kept"),
                |name| format!("no skill or script is named {name}"),
            ),
        }));
    }
    Ok(Ok(DryRun {
        model: std::sync::Arc::clone(&library.model),
        stores,
        subjects,
        unread,
    }))
}

/// A dry run of the vet over the kept library, gathered off the daemon so
/// that no borrow of it waits on a model call.
pub(super) struct DryRun {
    model: std::sync::Arc<dyn autumn_harvest_agent::AgentModel>,
    stores: std::sync::Arc<littleguy_stores::SqliteStores>,
    subjects: Vec<(&'static str, String, crate::skill_vet::Subject)>,
    unread: Vec<String>,
}

/// Vets each gathered skill and script as a dry run (ADR
/// `a-skill-is-vetted-for-its-use`). It runs whether the vet is on or off,
/// since the owner asked. Each call keeps its cost in a dry-run row that no
/// listing reads, and a newer dry run of the item replaces it. A gather
/// that found nothing to vet passes its answer through.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) async fn vet_dry_run(run: std::result::Result<DryRun, Response>) -> Result<Response> {
    let run = match run {
        Ok(run) => run,
        Err(answer) => return Ok(answer),
    };
    let DryRun {
        model,
        stores,
        subjects,
        unread,
    } = run;
    let mut vets = Vec::with_capacity(subjects.len());
    for (kind, item, subject) in subjects {
        let vetted =
            crate::skill_vet::vet(Some(&*model), &subject.declared_use, &subject.text).await;
        let digest = subject.digest();
        let ops = serde_json::to_string(&vetted.ops)?;
        let at_ms = jiff::Timestamp::now().as_millisecond();
        let kept = littleguy_stores::skill_vets::NewVet {
            subject: kind,
            name: &item,
            draft: None,
            digest: &digest,
            verdict: vetted.verdict.label(),
            ops: &ops,
            note: vetted.note.as_deref(),
            prompt: crate::skill_vet::PROMPT,
            model: &vetted.model,
            usage: vetted.usage,
            at_ms,
        };
        let id = stores.add_dry_run_vet(&kept)?;
        let entry = vet_entry(littleguy_stores::skill_vets::Vet {
            id,
            subject: kind.to_owned(),
            name: item.clone(),
            draft: None,
            digest,
            verdict: vetted.verdict.label().to_owned(),
            ops,
            note: vetted.note.clone(),
            prompt: crate::skill_vet::PROMPT.to_owned(),
            model: vetted.model.clone(),
            at_ms,
            owner: None,
        });
        let subject = if kind == littleguy_stores::skill_vets::SKILL_DRY_RUN {
            littleguy_stores::skill_vets::SKILL
        } else {
            littleguy_stores::skill_vets::SCRIPT
        };
        vets.push(crate::protocol::KeptVetEntry {
            subject: subject.to_owned(),
            name: item,
            vet: entry,
        });
    }
    Ok(Response::KeptVets { vets, unread })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use littleguy_core::config::SkillMode;

    use super::*;

    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn versions_between_searches_survive_reopening_the_skill_store() -> Result<()> {
        use littleguy_core::embed::HashingEmbedder;
        use littleguy_stores::SqliteStores;
        use littleguy_stores::aletheia::{AletheiaStores, Window};
        use std::sync::Arc;

        let dir = tempfile::tempdir()?;
        let db = dir.path().join("memory.db");
        let record = SqliteStores::open(&db)?;
        record.set_mirror_scopes(Some((
            crate::mirror::plans_scope("mark"),
            crate::mirror::skills_scope("mark"),
        )));
        let add = |body, replace| {
            add_owner_skill(
                Some(&record),
                dir.path(),
                "boat",
                "Dock the boat.",
                body,
                replace,
            )
        };
        assert_eq!(add("Moor at the walrus pier.", false)?, None);
        let between = jiff::Timestamp::now().as_millisecond();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(add("Moor at the heron pier.", true)?, None);
        assert_eq!(retire_owner_skill(Some(&record), dir.path(), "boat")?, None);
        let gap = jiff::Timestamp::now().as_millisecond();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(add("Moor at the heron pier.", false)?, None);
        drop(record);

        let record = Arc::new(SqliteStores::open(&db)?);
        let stores = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0).await?,
        );
        let folder = crate::plans::SkillsDir::default();
        folder.set(Some(dir.path().to_owned()));
        let mirror =
            crate::mirror::KnowledgeMirror::new(&stores, &record, "mark").with_skills(&folder);
        assert_eq!(mirror.sync_skills().await?, 4);
        let mut query = crate::recall::parse(
            &serde_json::json!({"query":"walrus", "kind":"skills"}),
            &crate::recall::scope_of("mark"),
        )?;
        let hits = stores.recall(&query).await?;
        assert!(
            hits.iter()
                .any(|hit| !hit.current && hit.text.contains("walrus"))
        );
        query.window = Window::Then(between);
        assert!(stores.recall(&query).await?[0].text.contains("walrus"));
        query.window = Window::Then(gap);
        query.query = "heron".into();
        assert_eq!(stores.recall(&query).await?.len(), 0);
        assert_eq!(mirror.sync().await?, 0);
        Ok(())
    }

    /// The vet of the kept text of `skill` alone.
    fn kept_skill_vet(
        stores: &littleguy_stores::SqliteStores,
        skill: &skills::Skill,
    ) -> Result<Option<littleguy_stores::skill_vets::Vet>> {
        Ok(kept_skill_vets(stores, std::slice::from_ref(skill))?.remove(&skill.name))
    }

    /// The sources of `skill` alone.
    fn merged_from(
        stores: &littleguy_stores::SqliteStores,
        skill: &skills::Skill,
    ) -> Result<Vec<crate::protocol::MergedSource>> {
        let accepted = accepted_drafts(stores, std::slice::from_ref(skill))?;
        let accepted = accepted.get(&skill.name).map_or(&[][..], Vec::as_slice);
        Ok(super::merged_from(accepted, skill))
    }

    /// A skill that reads a secret and a script that sends out form a
    /// chain, named by the ops that link them. A skill alone forms none,
    /// and a chain never changes the kept items (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[test]
    fn a_secret_reader_and_a_sender_form_a_chain_named_by_their_ops() {
        let vet = |ops: serde_json::Value| serde_json::json!({"verdict": "note", "ops": ops, "flags": [], "model": "m", "at_ms": 1});
        let skill: crate::protocol::SkillEntry = serde_json::from_value(serde_json::json!({
            "name": "rotate", "description": "Rotate the key.", "body": "Read TOKEN.",
            "path": "rotate/SKILL.md",
            "vet": vet(serde_json::json!([
                {"kind": "reads_secret", "line": 3, "matched": "TOKEN"},
                {"kind": "changes_agent", "line": 4, "matched": "config"}
            ])),
        }))
        .unwrap();
        let listed = Response::Skills {
            skills: vec![skill],
            invalid: Vec::new(),
            drafts: Vec::new(),
            gate: None,
            eval_runs: Vec::new(),
            kept_evals: Vec::new(),
            consolidation: None,
            chains: Vec::new(),
            metaskill: None,
            sync_failure: None,
        };
        let Response::Skills { chains, .. } = with_chains(listed.clone(), None) else {
            panic!("not a listing");
        };
        assert_eq!(chains, Vec::new(), "one item alone is the vet's to judge");

        let scripts: Response = serde_json::from_value(serde_json::json!({
            "kind": "scripts", "dir": "", "network": false, "drafts": [], "runs": [],
            "scripts": [{
                "name": "post", "runtime": "sh", "description": "Post it.", "path": "post.sh",
                "sha256": "ab", "accepted_ms": 1, "drifted": false,
                "vet": vet(serde_json::json!([{"kind": "sends_out", "line": 2, "matched": "curl"}])),
            }],
        }))
        .unwrap();
        let Response::Skills { chains, skills, .. } = with_chains(listed, Some(&scripts)) else {
            panic!("not a listing");
        };
        assert_eq!(skills.len(), 1, "the chain blocks nothing");
        assert_eq!(chains.len(), 1);
        assert_eq!(
            chains[0].words(),
            "skill rotate (reads_secret@3) -> script post (sends_out@2)"
        );
    }

    /// The owner reads the metaskill, a refused text writes nothing, and a
    /// written text answers with the listing that carries it.
    #[test]
    fn the_owner_reads_and_writes_the_metaskill_after_its_check() {
        let dir = tempfile::tempdir().unwrap();
        let Some(Response::Metaskill { metaskill }) =
            metaskill_request(dir.path(), None, SkillMode::Shelf, &Request::Metaskill).unwrap()
        else {
            panic!("not the metaskill");
        };
        assert!(metaskill.shipped);
        assert_eq!(metaskill.sections.len(), 6);

        let bad = Request::SetMetaskill {
            text: String::from("## Read the task\n\nOpen /etc/hosts.\n"),
        };
        let Some(Response::Error { message }) =
            metaskill_request(dir.path(), None, SkillMode::Shelf, &bad).unwrap()
        else {
            panic!("not refused");
        };
        assert!(message.starts_with("the metaskill is not written: line 3 names a path"));
        assert!(!crate::metaskill::path(dir.path()).exists());

        let text = crate::metaskill::STARTING.replace("one sentence", "a sentence");
        let good = Request::SetMetaskill { text: text.clone() };
        assert_eq!(
            metaskill_request(dir.path(), None, SkillMode::Shelf, &good).unwrap(),
            None
        );
        let found = metaskill_entry(dir.path(), None, SkillMode::Shelf).unwrap();
        assert!(!found.shipped);
        assert_eq!(found.text, text);
        assert_eq!(
            metaskill_request(dir.path(), None, SkillMode::Shelf, &Request::Patches).unwrap(),
            None
        );
    }

    /// ADR `a-metaskill-writes-the-skill`, step 4: a comparison of the
    /// modes needs the store, the evals and a kept case, is queued once,
    /// and shows with the procedure skills that it drops.
    #[test]
    fn the_owner_compares_the_modes_on_the_kept_cases() {
        use littleguy_stores::skill_drafts::{DraftEvals, DraftShape, PROCEDURE};
        let refusal = |answer: Option<Response>| match answer {
            Some(Response::Error { message }) => message,
            other => panic!("not refused: {other:?}"),
        };
        assert_eq!(
            refusal(compare_modes(None, true).unwrap()),
            "the memory store is not open"
        );
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        assert!(refusal(compare_modes(Some(&stores), false).unwrap()).contains("evals are off"));
        assert!(refusal(compare_modes(Some(&stores), true).unwrap()).contains("no kept skill"));
        let id = stores
            .add_shaped_skill_draft(
                "k",
                "fix-ci",
                "Fix a red run.",
                "1. Read the log.",
                DraftEvals {
                    null_hypothesis: "I did it by hand.",
                    evals: r#"[{"task":"Fix it.","checks":[{"contains":"green"}]}]"#,
                },
                DraftShape {
                    scope: PROCEDURE,
                    ..DraftShape::NONE
                },
                1,
            )
            .unwrap();
        assert!(stores.accept_skill_draft(id, 2).unwrap());
        assert_eq!(compare_modes(Some(&stores), true).unwrap(), None);
        assert_eq!(compare_modes(Some(&stores), true).unwrap(), None);
        let dir = tempfile::tempdir().unwrap();
        let found = metaskill_entry(dir.path(), Some(&stores), SkillMode::Shelf).unwrap();
        assert_eq!(found.procedure_skills, ["fix-ci"]);
        let comparison = found.comparison.unwrap();
        assert_eq!(comparison.state, "queued");
        assert_eq!(comparison.cases.len(), 1);
        assert_eq!(comparison.cases[0].task, "Fix it.");
        assert_eq!(comparison.cases[0].metaskill_mean, None);
        let queued = stores.eval_runs(10).unwrap();
        assert_eq!(
            queued
                .iter()
                .filter(|run| run.subject == littleguy_stores::skill_evals::MODES)
                .count(),
            1,
            "an open comparison is not queued again"
        );
    }

    /// Keeps an edit of the section "Repair once" of the metaskill in use
    /// in `dir`, ended by its run in `state`, and returns its number.
    fn kept_edit(
        dir: &std::path::Path,
        stores: &littleguy_stores::SqliteStores,
        state: &str,
    ) -> i64 {
        let in_use = crate::metaskill::load(dir).unwrap();
        let text =
            littleguy_core::metaskill::with_section(in_use.in_use(), "Repair once", "Retry once.")
                .unwrap();
        let id = stores
            .add_metaskill_edit(&littleguy_stores::metaskill_edits::NewEdit {
                key: "k",
                section: "Repair once",
                body: "Retry once.",
                text: &text,
                base: &in_use.digest,
                null_hypothesis: "No retry.",
                evals: "[]",
                run_evals: "[]",
                at_ms: 1,
            })
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 50).unwrap());
        let ending = littleguy_stores::skill_evals::Ending {
            state,
            with_mean: Some(900),
            without_mean: Some(400),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 2).unwrap());
        id
    }

    fn decide(
        dir: &std::path::Path,
        stores: &littleguy_stores::SqliteStores,
        id: i64,
        accept: bool,
        anyway: bool,
    ) -> Option<Response> {
        let request = Request::DecideMetaskillEdit { id, accept, anyway };
        metaskill_request(dir, Some(stores), SkillMode::Metaskill, &request).unwrap()
    }

    /// An accepted edit with a gain writes the edited metaskill and keeps
    /// the last version. An edit with no gain needs `anyway`.
    #[test]
    fn the_owner_accepts_an_edit_of_the_metaskill() {
        let dir = tempfile::tempdir().unwrap();
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        crate::metaskill::write(dir.path(), crate::metaskill::STARTING).unwrap();
        let id = kept_edit(dir.path(), &stores, "no_gain");
        let Some(Response::Error { message }) = decide(dir.path(), &stores, id, true, false) else {
            panic!("not refused");
        };
        assert!(message.contains("shows no gain (no_gain)"), "{message}");
        assert_eq!(decide(dir.path(), &stores, id, true, true), None);
        let found = metaskill_entry(dir.path(), Some(&stores), SkillMode::Metaskill).unwrap();
        assert!(found.text.contains("Retry once."));
        assert_eq!(found.edits.len(), 1);
        assert_eq!(found.edits[0].status, "accepted");
        let retired = dir
            .path()
            .join(crate::metaskill::DIR)
            .join(crate::skills::RETIRED);
        assert_eq!(std::fs::read_dir(retired).unwrap().count(), 1);
        let Some(Response::Error { message }) = decide(dir.path(), &stores, id, false, false)
        else {
            panic!("not refused");
        };
        assert!(message.contains("does not wait"), "{message}");
    }

    /// A metaskill that changed under an edit makes it stale, and an
    /// accept of it writes nothing. A decline ends an edit.
    #[test]
    fn a_change_of_the_metaskill_stales_its_edits() {
        let dir = tempfile::tempdir().unwrap();
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        let stale = kept_edit(dir.path(), &stores, "gain");
        let declined = {
            let in_use = crate::metaskill::load(dir.path()).unwrap();
            let text = littleguy_core::metaskill::with_section(
                in_use.in_use(),
                "Read the task",
                "Read it twice.",
            )
            .unwrap();
            stores
                .add_metaskill_edit(&littleguy_stores::metaskill_edits::NewEdit {
                    key: "k2",
                    section: "Read the task",
                    body: "Read it twice.",
                    text: &text,
                    base: &in_use.digest,
                    null_hypothesis: "Read once.",
                    evals: "[]",
                    run_evals: "[]",
                    at_ms: 1,
                })
                .unwrap()
        };
        assert_eq!(decide(dir.path(), &stores, declined, false, false), None);
        let text = crate::metaskill::STARTING.replace("one sentence", "a sentence");
        let set = Request::SetMetaskill { text: text.clone() };
        assert_eq!(
            metaskill_request(dir.path(), Some(&stores), SkillMode::Metaskill, &set).unwrap(),
            None
        );
        let Some(Response::Error { message }) = decide(dir.path(), &stores, stale, true, true)
        else {
            panic!("not refused");
        };
        assert!(message.contains("does not wait"), "{message}");
        let found = metaskill_entry(dir.path(), Some(&stores), SkillMode::Metaskill).unwrap();
        assert_eq!(found.text, text, "the stale edit wrote nothing");
        let status: Vec<(i64, String)> = found
            .edits
            .iter()
            .map(|edit| (edit.id, edit.status.clone()))
            .collect();
        assert_eq!(
            status,
            vec![
                (declined, String::from("declined")),
                (stale, String::from("stale"))
            ]
        );
    }

    /// A model whose every call fails.
    #[derive(Debug)]
    struct Down;

    impl autumn_harvest_agent::AgentModel for Down {
        fn chat<'a>(
            &'a self,
            _request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            std::result::Result<
                autumn_harvest_agent::ChatResponse,
                autumn_harvest_agent::AgentError,
            >,
        > {
            Box::pin(async {
                Err(autumn_harvest_agent::AgentError::new(
                    autumn_harvest_agent::ErrorKind::Provider,
                    "down",
                ))
            })
        }
    }

    /// The dry run vets each kept item, keeps one row per item, and the
    /// listing never reads that row as the vet of the kept item.
    #[tokio::test]
    async fn a_dry_run_vets_each_kept_item_and_changes_no_listing() {
        let stores = std::sync::Arc::new(littleguy_stores::SqliteStores::open_in_memory().unwrap());
        let run = || {
            let skill = |name: &str, body: &str| {
                (
                    littleguy_stores::skill_vets::SKILL_DRY_RUN,
                    name.to_owned(),
                    crate::skill_vet::Subject::of_skill(name, "Do it.", body),
                )
            };
            DryRun {
                model: std::sync::Arc::new(Down),
                stores: std::sync::Arc::clone(&stores),
                subjects: vec![
                    skill("tidy", "1. Sort the notes."),
                    skill("rotate", "1. Read the API_TOKEN."),
                ],
                unread: vec![String::from("lost")],
            }
        };
        vet_dry_run(Ok(run())).await.unwrap();
        let Response::KeptVets { vets, unread } = vet_dry_run(Ok(run())).await.unwrap() else {
            panic!("not the dry run");
        };
        assert_eq!(unread, vec![String::from("lost")]);
        let found: Vec<_> = vets
            .iter()
            .map(|kept| {
                (
                    kept.subject.as_str(),
                    kept.name.as_str(),
                    kept.vet.verdict.as_str(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![("skill", "tidy", "clear"), ("skill", "rotate", "flag")]
        );
        assert_eq!(vets[1].vet.note.as_deref(), Some("the vet call failed"));
        assert_eq!(vets[1].vet.ops[0].kind, "reads_secret");
        let digest =
            crate::skill_vet::Subject::of_skill("rotate", "Do it.", "1. Read the API_TOKEN.")
                .digest();
        let kept = littleguy_stores::skill_vets::KeptText {
            digest: &digest,
            draft: None,
        };
        assert_eq!(
            stores
                .kept_vet(littleguy_stores::skill_vets::SKILL, "rotate", &kept)
                .unwrap(),
            None,
            "a dry run is never the vet of the kept skill"
        );
        let nothing = Response::Error {
            message: String::from("no skill or script is kept"),
        };
        assert_eq!(vet_dry_run(Err(nothing.clone())).await.unwrap(), nothing);
    }

    /// A kept skill of the assistant or the council takes the vet of its
    /// accepted draft, whose use declares more than the kept text. A
    /// skill of the owner takes only the vet of its own digest.
    #[test]
    fn an_accepted_draft_lends_its_vet_to_the_skill_of_its_author() {
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft(
                "k",
                "deploy",
                "Ship.",
                "1. Build.",
                littleguy_stores::skill_drafts::DraftEvals::NONE,
                1,
            )
            .unwrap();
        stores
            .add_vet(&littleguy_stores::skill_vets::NewVet {
                subject: littleguy_stores::skill_vets::SKILL,
                name: "deploy",
                draft: Some(draft),
                digest: "draft digest",
                verdict: "note",
                ops: "[]",
                note: None,
                prompt: crate::skill_vet::PROMPT,
                model: "m",
                usage: None,
                at_ms: 1,
            })
            .unwrap();
        assert!(stores.accept_skill_draft(draft, 2).unwrap());
        let kept = |author: &str| {
            let skill = skills::Skill {
                name: String::from("deploy"),
                description: String::from("Ship."),
                body: String::from("1. Build."),
                author: Some(author.to_owned()),
                category: None,
                path: PathBuf::from("deploy/SKILL.md"),
            };
            kept_skill_vet(&stores, &skill)
                .unwrap()
                .map(|vet| vet.verdict)
        };
        assert_eq!(kept(ASSISTANT_AUTHOR).as_deref(), Some("note"));
        assert_eq!(kept(COUNCIL_AUTHOR).as_deref(), Some("note"));
        assert_eq!(kept(OWNER_AUTHOR), None);
    }

    /// Regression: the owner accepts an older plain draft over a newer
    /// merge of the same name. The merge has the higher id, but the file
    /// holds the plain text, so the skill names no sources.
    #[test]
    fn the_sources_come_from_the_draft_that_wrote_the_kept_text() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let stores = littleguy_stores::SqliteStores::open(&db).unwrap();
        let add = |key: &str, body: &str, merge_of: &'static str| {
            stores
                .add_shaped_skill_draft(
                    key,
                    "mail",
                    "Send a mail.",
                    body,
                    littleguy_stores::skill_drafts::DraftEvals::NONE,
                    littleguy_stores::skill_drafts::DraftShape {
                        merge_of,
                        ..littleguy_stores::skill_drafts::DraftShape::NONE
                    },
                    1,
                )
                .unwrap()
        };
        let plain = add("k1", "1. Send it.", "");
        // Its evals showed no gain, so a newer draft of the name may come.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE skill_drafts SET status = 'no_gain' WHERE id = ?1",
                [plain],
            )
            .unwrap();
        let merge = add(
            "k2",
            "1. Send it twice.",
            r#"{"cluster": "c", "sources": [{"name": "send-mail", "kept_mean": null}], "case_sources": [], "sections": []}"#,
        );
        let kept = |body: &str| skills::Skill {
            name: String::from("mail"),
            description: String::from("Send a mail."),
            body: body.to_owned(),
            author: Some(ASSISTANT_AUTHOR.to_owned()),
            category: None,
            path: PathBuf::from("mail/SKILL.md"),
        };
        let names = |body: &str| -> Vec<String> {
            merged_from(&stores, &kept(body))
                .unwrap()
                .into_iter()
                .map(|source| source.name)
                .collect()
        };
        assert!(stores.accept_skill_draft(merge, 2).unwrap());
        assert_eq!(names("1. Send it twice.\n"), ["send-mail"]);
        assert!(stores.accept_skill_draft(plain, 3).unwrap());
        assert_eq!(names("1. Send it.\n"), Vec::<String>::new());
        // Text that no accepted draft wrote names no sources either.
        assert_eq!(names("1. Edited."), Vec::<String>::new());
    }

    /// The dry run of a kept skill of the assistant reads the declared use
    /// of its accepted draft, and the kept text as it is now.
    #[test]
    fn a_dry_run_keeps_the_declared_use_of_the_accepted_draft() {
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        let evals = littleguy_stores::skill_drafts::DraftEvals {
            null_hypothesis: "I shipped by hand.",
            evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
        };
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals, 1)
            .unwrap();
        assert!(stores.accept_skill_draft(draft, 2).unwrap());
        let subject = |author: &str| {
            let skill = skills::Skill {
                name: String::from("deploy"),
                description: String::from("Ship."),
                body: String::from("1. Build.\n2. Push."),
                author: Some(author.to_owned()),
                category: None,
                path: PathBuf::from("deploy/SKILL.md"),
            };
            kept_skill_subject(&stores, &skill).unwrap()
        };
        let drafted = subject(ASSISTANT_AUTHOR);
        assert!(
            drafted
                .declared_use
                .ends_with("Before it: I shipped by hand.")
        );
        assert!(
            drafted.text.ends_with("2. Push."),
            "the kept text is the one vetted"
        );
        let owned = subject(OWNER_AUTHOR);
        assert_eq!(owned.declared_use, "Skill deploy: Ship.");
        assert_eq!(owned.text, drafted.text);
    }

    /// A shelf of `count` skills named `s0`, `s1`, and so on.
    fn shelf(count: usize) -> skills::Shelf {
        skills::Shelf {
            skills: (0..count)
                .map(|index| skills::Skill {
                    name: format!("s{index}"),
                    description: String::from("d"),
                    body: String::new(),
                    author: None,
                    category: None,
                    path: PathBuf::from(format!("s{index}/SKILL.md")),
                })
                .collect(),
            invalid: Vec::new(),
        }
    }

    #[cfg(feature = "skill-catalog")]
    #[test]
    fn a_core_skill_that_matches_no_skill_is_named() {
        let shelf = shelf(2);
        let keep = vec![shelf.skills[0].name.clone(), String::from("typo")];
        assert_eq!(unkept(&shelf.skills, &keep), ["typo"]);
        assert_eq!(unkept(&shelf.skills, &[]), Vec::<&str>::new());
    }

    fn run(state: &str) -> littleguy_stores::skill_evals::EvalRun {
        littleguy_stores::skill_evals::EvalRun {
            id: 1,
            subject: String::from("draft"),
            draft: Some(7),
            name: String::from("deploy"),
            reason: String::from("drafted"),
            evals: String::from("[]"),
            state: state.to_owned(),
            trials: 5,
            margin: 200,
            with_mean: None,
            without_mean: None,
            note: None,
            created_ms: 0,
            finished_ms: None,
            draft_status: Some(String::from("draft")),
            keeps_apart_as: None,
            session_evals: None,
            evidence: None,
            model: None,
            trial_meta: None,
        }
    }

    #[test]
    fn a_kept_skill_verdict_joins_the_log_once_and_in_order() {
        let with_id = |id| littleguy_stores::skill_evals::EvalRun { id, ..run("gain") };
        let log = vec![with_id(9), with_id(8)];
        let ids = |runs: Vec<littleguy_stores::skill_evals::EvalRun>| {
            runs.into_iter().map(|run| run.id).collect::<Vec<_>>()
        };
        assert_eq!(
            ids(with_kept_runs(log.clone(), vec![with_id(8), with_id(2)])),
            [9, 8, 2]
        );
        assert_eq!(ids(with_kept_runs(log, Vec::new())), [9, 8]);
    }

    #[test]
    fn an_accept_needs_a_gain_or_anyway() {
        assert_eq!(accept_refusal(7, "draft", Some(&run("gain"))), None);
        assert_eq!(accept_refusal(7, "draft", Some(&run("off"))), None);
        for (status, state, why) in [
            ("draft", "running", "still run"),
            ("draft", "queued", "still run"),
            ("draft", "unmeasured", "could not measure"),
            ("no_gain", "no_gain", "no gain"),
        ] {
            let refused = accept_refusal(7, status, Some(&run(state))).unwrap();
            assert!(
                refused.contains(why) && refused.contains("anyway"),
                "{refused}"
            );
        }
        assert!(accept_refusal(7, "draft", None).is_some());
    }

    /// A new text of the owner was never measured, so it drops the
    /// validation of the text that it replaces.
    #[test]
    fn an_owner_replace_drops_the_validation() -> Result<()> {
        let stores = littleguy_stores::SqliteStores::open_in_memory()?;
        let evals = littleguy_stores::skill_drafts::DraftEvals {
            null_hypothesis: "I shipped by hand.",
            evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
        };
        let draft = stores.add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals, 10)?;
        let run = stores.next_eval_run()?.context("a draft queues a run")?;
        assert!(stores.start_eval_run(run.id, 5, 200)?);
        stores.set_eval_run_model(run.id, "m1", "t1")?;
        let gain = littleguy_stores::skill_evals::Ending {
            state: "gain",
            with_mean: Some(1000),
            without_mean: Some(500),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, gain, 11)?);
        assert!(stores.accept_skill_draft(draft, 12)?);
        let validated =
            || -> Result<bool> { Ok(stores.kept_skill_evals()?[0].validated.is_some()) };
        assert!(validated()?);

        let dir = tempfile::tempdir()?;
        let refused = add_owner_skill(
            Some(&stores),
            dir.path(),
            "deploy",
            "Ship.",
            "1. Ship.",
            false,
        )?;
        assert_eq!(refused, None);
        assert!(!validated()?);
        assert_eq!(stores.kept_skill_evals()?.len(), 1, "the evals stay");
        Ok(())
    }

    /// A validation holds for the text that its run measured: an edit of
    /// the owner or a refresh of its script sections ends it.
    #[test]
    fn a_validation_holds_for_the_measured_text_only() {
        let kept = vec![littleguy_stores::skill_evals::KeptEvals {
            name: String::from("s0"),
            null_hypothesis: String::new(),
            evals: String::from("[]"),
            kept_ms: 1,
            validated: Some(littleguy_stores::skill_evals::Validated {
                model: String::from("m1"),
                evals: String::from("[]"),
                at_ms: 2,
                text: crate::skill_evals::text_digest("d", "1. Build."),
            }),
        }];
        let mut skill = shelf(1).skills.remove(0);
        skill.body = String::from("1. Build.");
        let same = validation_of(&kept, &skill).unwrap();
        assert!(!same.text_changed && !same.cases_changed);
        skill.body = String::from("1. Build. 2. Ship.");
        assert!(validation_of(&kept, &skill).unwrap().text_changed);
        skill.name = String::from("other");
        assert_eq!(validation_of(&kept, &skill), None);
    }

    /// ADR `a-skill-is-vetted-for-its-use`: a flagged draft is accepted
    /// only with a tap that names each flag, and that tap is kept as the
    /// owner's label. Anyway alone is not enough.
    #[test]
    fn a_flagged_draft_needs_each_flag_named() -> Result<()> {
        let stores = littleguy_stores::SqliteStores::open_in_memory()?;
        let draft = stores.add_skill_draft(
            "k",
            "deploy",
            "Ship.",
            "1. Read DEPLOY_TOKEN.",
            littleguy_stores::skill_drafts::DraftEvals::NONE,
            10,
        )?;
        let (found, _) = stores
            .skill_draft_any(draft)?
            .ok_or_else(|| anyhow::anyhow!("the draft waits"))?;
        let digest = crate::skill_vet::Subject::of_draft(&found).digest();
        let ops = serde_json::to_string(&[crate::skill_vet::VettedOp {
            kind: littleguy_core::sensitive_ops::OpKind::ReadsSecret,
            line: 3,
            matched: String::from("DEPLOY_TOKEN"),
            added: false,
            answer: None,
        }])?;
        let vet = stores.add_vet(&littleguy_stores::skill_vets::NewVet {
            subject: littleguy_stores::skill_vets::SKILL,
            name: "deploy",
            draft: Some(draft),
            digest: &digest,
            verdict: "flag",
            ops: &ops,
            note: None,
            prompt: crate::skill_vet::PROMPT,
            model: "m",
            usage: None,
            at_ms: 11,
        })?;
        let dir = tempfile::tempdir()?;
        let named = [String::from("reads_secret@3")];
        let anyway = Taps {
            anyway: true,
            clear_flags: &[],
        };
        let refused = accept_draft(Some(&stores), dir.path(), draft, anyway)?
            .ok_or_else(|| anyhow::anyhow!("anyway alone accepts no flag"))?;
        assert!(refused.contains("reads_secret@3"), "{refused}");
        assert_eq!(stores.skill_drafts()?.len(), 1, "it still waits");
        let each = Taps {
            anyway: false,
            clear_flags: &named,
        };
        assert_eq!(accept_draft(Some(&stores), dir.path(), draft, each)?, None);
        assert!(dir.path().join("deploy").join("SKILL.md").exists());
        let kept = stores
            .draft_vet(littleguy_stores::skill_vets::SKILL, draft)?
            .ok_or_else(|| anyhow::anyhow!("the vet stays"))?;
        assert_eq!((kept.id, kept.owner.as_deref()), (vet, Some(OWNER_CLEARED)));
        Ok(())
    }

    #[test]
    fn a_flag_refusal_names_each_flag_left() {
        let flags = [String::from("reads_secret@3"), String::from("sends_out@4")];
        let refused = flag_refusal("draft 7", &flags, &flags[..1]).unwrap();
        assert!(refused.contains("sends_out@4") && !refused.contains("reads_secret@3"));
        assert_eq!(flag_refusal("draft 7", &flags, &flags), None);
    }

    #[test]
    fn an_add_needs_replace_for_a_name_that_a_skill_has() {
        assert_eq!(add_refusal(&shelf(1), "new", false, false), None);
        assert!(
            add_refusal(&shelf(1), "s0", true, false).is_some_and(|why| why.contains("replace"))
        );
        assert_eq!(add_refusal(&shelf(1), "s0", true, true), None);
    }

    /// A folder of the name whose file loads under another name, or not
    /// at all, needs replace too.
    #[test]
    fn an_add_needs_replace_for_a_folder_that_is_taken() {
        assert!(
            add_refusal(&shelf(1), "new", true, false).is_some_and(|why| why.contains("replace"))
        );
        assert_eq!(add_refusal(&shelf(1), "new", true, true), None);
    }

    #[test]
    fn an_add_never_pushes_a_skill_past_the_limit() {
        let full = shelf(autumn_harvest_agent::skill::MAX_SKILLS);
        assert!(add_refusal(&full, "new", false, false).is_some_and(|why| why.contains("retire")));
        // A replace keeps the count, so it goes through.
        assert_eq!(add_refusal(&full, "s0", true, true), None);
    }
}
