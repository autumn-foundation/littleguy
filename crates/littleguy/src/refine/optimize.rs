//! The parts of the refine state that the prompt optimizer uses (ADR
//! `a-prompt-edit-proves-itself`): the overlay that runs, one edit per
//! cause, and the stored winner.
//!
//! An edit is checked against the ceilings of the refine policy, as a
//! proposal is, but it is not stored. Only the winner of a run is.

use anyhow::{Context, Result, bail};
use autumn_harvest_agent::{
    ChatMessage, ChatRequest, ChatRole, ContentPart, Dimension, Evidence, OverlayProposer,
    OverlayValidator, ProfileOverlay, ProfileOverlayStore, ProposeContext, Provenance,
};
use littleguy_core::ASSISTANT_KIND;

use super::{MAX_ATTEMPTS, PROPOSER_ID, Refine, decode};

/// The words before the evidence of one edit. The proposer reads them as
/// the first block of its evidence.
const EDIT_BRIEF: &str = "Fix only the cause below. Change the system prompt, the guardrails \
     or the tool guidance, and nothing else. Keep every rule that the cause does not touch. \
     Prefer a short, precise change to a long one.";

impl Refine {
    /// The overlay that runs now, or an empty one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub async fn active_overlay(&self) -> Result<ProfileOverlay> {
        Ok(self
            .store
            .active(ASSISTANT_KIND)
            .await?
            .map(|stored| stored.overlay().clone())
            .unwrap_or_default())
    }

    /// The length in characters of the prompt text that `overlay` runs:
    /// its system prompt, or the one of the profile, then its guardrails
    /// and its tool guidance.
    #[must_use]
    pub fn prompt_chars(&self, overlay: &ProfileOverlay) -> u64 {
        let profile_system = self
            .base
            .agent_profile(ASSISTANT_KIND)
            .and_then(|profile| profile.system);
        let system = overlay
            .system
            .as_deref()
            .or(profile_system.as_deref())
            .unwrap_or_default();
        let chars = system.chars().count()
            + overlay
                .guardrails
                .as_deref()
                .unwrap_or_default()
                .chars()
                .count()
            + overlay
                .tool_guidance
                .values()
                .map(|text| text.chars().count())
                .sum::<usize>();
        u64::try_from(chars).unwrap_or(u64::MAX)
    }

    /// Asks the proposer for an edit of `base` that fixes the cause in
    /// `evidence`. The edit keeps every part of `base` but the prompt, the
    /// guardrails and the tool guidance. Returns `None` when the proposer
    /// kept `base`.
    ///
    /// # Errors
    ///
    /// Returns an error when the model fails, or when no attempt gives an
    /// overlay inside the ceilings.
    pub async fn edit(
        &self,
        base: &ProfileOverlay,
        evidence: &str,
    ) -> Result<Option<ProfileOverlay>> {
        let profile = self
            .base
            .agent_profile(ASSISTANT_KIND)
            .context("the assistant has no profile")?;
        let policy = self.store.policy(ASSISTANT_KIND).await?.policy;
        let ceilings = policy.ceilings.resolve(&profile);
        let evidence = Evidence::text(format!("{EDIT_BRIEF}\n\n{evidence}"));
        let mut rejection: Option<String> = None;
        for attempt in 1..=MAX_ATTEMPTS {
            let reply = {
                let mut context =
                    ProposeContext::new(Dimension::Inv, &evidence, &profile, &ceilings, base);
                context.attempt = attempt;
                context.rejection = rejection.as_deref();
                self.proposer
                    .propose(&context)
                    .await
                    .map_err(|error| anyhow::anyhow!("the proposer failed: {error}"))?
            };
            let proposed = match decode(reply) {
                Ok(overlay) => overlay,
                Err(reason) => {
                    rejection = Some(reason);
                    continue;
                }
            };
            let overlay = prompt_parts_of(base, proposed);
            if &overlay == base {
                return Ok(None);
            }
            match self.base.validate(ASSISTANT_KIND, &overlay, &policy) {
                Ok(()) => return Ok(Some(overlay)),
                Err(error) => rejection = Some(error.to_string()),
            }
        }
        bail!(
            "the proposer gave no valid edit in {MAX_ATTEMPTS} attempts. The last reason: {}",
            rejection.unwrap_or_default()
        )
    }

    /// Stores the winner of a run as an inactive version by `lg-refine`.
    /// The owner activates it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store refuses it.
    pub async fn store_winner(&self, overlay: &ProfileOverlay) -> Result<u64> {
        let version = self
            .store
            .put(ASSISTANT_KIND, overlay, Provenance::operator(PROPOSER_ID))
            .await?;
        Ok(version.get())
    }

    /// One call to the model of the proposer, with `system` and `user`.
    /// Returns the text of the answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the model fails.
    pub async fn ask(&self, system: &str, user: &str) -> Result<String> {
        let request = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, user),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let response = self
            .model
            .chat(&request)
            .await
            .map_err(|error| anyhow::anyhow!("the model call failed: {error}"))?;
        Ok(response
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect())
    }
}

/// `base` with the prompt, the guardrails and the tool guidance of
/// `proposed`. An edit never changes the model, the bounds, `read_only` or
/// the skills (ADR `a-prompt-edit-proves-itself`).
#[must_use]
pub fn prompt_parts_of(base: &ProfileOverlay, proposed: ProfileOverlay) -> ProfileOverlay {
    ProfileOverlay {
        system: proposed.system,
        guardrails: proposed.guardrails,
        tool_guidance: proposed.tool_guidance,
        ..base.clone()
    }
}

/// The control of a check run: `active` with the prompt, the guardrails and
/// the tool guidance of the config. Every other part stays, the skills too.
#[must_use]
pub fn control_of(active: &ProfileOverlay) -> ProfileOverlay {
    ProfileOverlay {
        system: None,
        guardrails: None,
        tool_guidance: std::collections::BTreeMap::new(),
        ..active.clone()
    }
}

/// Whether `overlay` sets a prompt part, so a check run has an edit to
/// measure.
#[must_use]
pub fn has_prompt_edit(overlay: &ProfileOverlay) -> bool {
    overlay.system.is_some() || overlay.guardrails.is_some() || !overlay.tool_guidance.is_empty()
}

#[cfg(test)]
mod tests;
