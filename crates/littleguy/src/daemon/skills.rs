//! The owner's side of skills, and the sync of the skills folder (ADR 0024).
//!
//! The `SKILL.md` files of the skills folder are the skills. The daemon puts
//! them in the profile overlay whenever the folder changes, so the running
//! assistant lists them in its prompt and loads them with `load_skill`. The
//! overlay is read at each op, so no restart is needed (autumn-harvest
//! #2658 does not bind it). The assistant drafts skills, and only the owner
//! turns a draft into a file.
//!
//! The module comes with the `skills` feature, which needs `refine`.

use std::path::PathBuf;

use anyhow::Result;

use super::Daemon;
use crate::protocol::{InvalidSkill, Request, Response, SkillDraftEntry, SkillEntry};
use crate::skills;

/// The author of a skill that the assistant drafted.
const ASSISTANT_AUTHOR: &str = "littleguy";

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

/// Why skills are off in this daemon, or `None` when they work.
fn off_reason(daemon: &Daemon) -> Option<String> {
    off_for(daemon.skills_dir().is_some(), daemon.refine.is_some())
}

/// Why skills are off with or without a folder and a refine section.
fn off_for(has_dir: bool, has_refine: bool) -> Option<String> {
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

/// The answer to a listing of the skills: off, or the skills of `dir`
/// and the drafts of `stores`.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub(super) fn listing_of(
    dir: Option<&std::path::Path>,
    has_refine: bool,
    stores: Option<&littleguy_stores::SqliteStores>,
) -> Result<Response> {
    if let Some(message) = off_for(dir.is_some(), has_refine) {
        return Ok(Response::Off { message });
    }
    listing(dir, stores)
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

    /// The skills folder of this daemon.
    pub(super) fn skills_dir(&self) -> Option<PathBuf> {
        self.kit
            .config
            .skills
            .dir
            .clone()
            .or_else(|| self.skills_default.clone())
    }

    /// Puts the skills of the folder in the overlay, when the folder changed
    /// since the last sync. A failure goes to the log once: the next change
    /// of the folder tries again.
    pub(super) async fn sync_skills(&mut self) {
        // The skill tools read the folder of the config that runs now.
        self.kit.skills_dir.set(self.skills_dir());
        {
            let (Some(dir), Some(refine)) = (self.skills_dir(), self.refine.as_deref()) else {
                return;
            };
            let stamp = skills::stamp(&dir);
            if self.skills_stamp.as_ref() == Some(&stamp) {
                return;
            }
            match skills::load(&dir) {
                Ok(found) => {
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
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(error = %format!("{error:#}"), "the skills did not reach the overlay");
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "the skills folder does not read");
                }
            }
            self.skills_stamp = Some(stamp);
        }
    }

    /// The listing of the skills and the drafts.
    fn skills_listing(&self) -> Result<Response> {
        listing(self.skills_dir().as_deref(), self.kit.stores.as_deref())
    }

    /// Handles one skills request of the owner. Each change answers with the
    /// listing after it, and syncs the overlay at once.
    pub(super) async fn skills_request(&mut self, request: Request) -> Result<Response> {
        if let Some(message) = off_reason(self) {
            return Ok(if matches!(request, Request::Skills) {
                Response::Off { message }
            } else {
                Response::Error { message }
            });
        }
        let Some(dir) = self.skills_dir() else {
            return self.skills_listing();
        };
        let refused = |message: String| Ok(Response::Error { message });
        match request {
            Request::AcceptSkill { draft } => {
                let found = match self.kit.stores.as_ref() {
                    Some(stores) => stores.skill_draft(draft)?,
                    None => None,
                };
                let Some(found) = found else {
                    return refused(format!("{draft} is not a draft that waits"));
                };
                skills::write(
                    &dir,
                    &found.name,
                    &found.description,
                    &found.body,
                    ASSISTANT_AUTHOR,
                )?;
                if let Some(stores) = self.kit.stores.as_ref() {
                    stores.close_skill_draft(draft, true)?;
                }
                tracing::info!(skill = %found.name, "the owner accepted a skill");
            }
            Request::DeclineSkill { draft } => {
                let closed = match self.kit.stores.as_ref() {
                    Some(stores) => stores.close_skill_draft(draft, false)?,
                    None => false,
                };
                if !closed {
                    return refused(format!("{draft} is not a draft that waits"));
                }
            }
            Request::AddSkill {
                name,
                description,
                body,
                replace,
            } => {
                let candidate = skills::Skill {
                    name: name.clone(),
                    description: description.clone(),
                    body: body.clone(),
                    author: Some(String::from(OWNER_AUTHOR)),
                    category: None,
                    path: dir.join(&name).join(skills::SKILL_FILE),
                };
                if let Err(reason) = skills::check(&candidate) {
                    return refused(reason);
                }
                let taken = candidate.path.exists();
                if let Some(reason) = add_refusal(&skills::load(&dir)?, &name, taken, replace) {
                    return refused(reason);
                }
                skills::write(&dir, &name, &description, &body, OWNER_AUTHOR)?;
                tracing::info!(skill = %name, replace, "the owner added a skill");
            }
            Request::RetireSkill { name } => {
                if !skills::retire(&dir, &name)? {
                    return refused(format!("no skill is named {name}"));
                }
                tracing::info!(skill = %name, "the owner retired a skill");
            }
            _ => {}
        }
        self.sync_skills().await;
        self.skills_listing()
    }
}

/// The names of `keep` that name no skill of `skills`.
#[cfg(feature = "skill-catalog")]
fn unkept<'a>(skills: &[skills::Skill], keep: &'a [String]) -> Vec<&'a str> {
    keep.iter()
        .map(String::as_str)
        .filter(|name| !skills.iter().any(|skill| skill.name == *name))
        .collect()
}

/// The skills of `dir` and the drafts of `stores`.
fn listing(
    dir: Option<&std::path::Path>,
    stores: Option<&littleguy_stores::SqliteStores>,
) -> Result<Response> {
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
    Ok(Response::Skills {
        drafts: drafts
            .into_iter()
            .map(|draft| SkillDraftEntry {
                revises: found.skills.iter().any(|skill| skill.name == draft.name),
                id: draft.id,
                name: draft.name,
                description: draft.description,
                body: draft.body,
                created_ms: draft.created_ms,
            })
            .collect(),
        skills: found
            .skills
            .into_iter()
            .map(|skill| SkillEntry {
                path: path(&skill.path),
                name: skill.name,
                description: skill.description,
                body: skill.body,
                author: skill.author,
            })
            .collect(),
        invalid: found
            .invalid
            .into_iter()
            .map(|file| InvalidSkill {
                path: path(&file.path),
                reason: file.reason,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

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
