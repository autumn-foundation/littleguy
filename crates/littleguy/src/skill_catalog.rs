//! Skills behind a catalog (ADR `skills-behind-a-catalog`).
//!
//! The engine lists the name and the summary of each skill in the system
//! prompt. So each new skill changed the system prompt. The prompt cache
//! matches an exact byte prefix, so each request then missed the cache
//! from Tier 0 on, and each kept thinking block was dropped.
//!
//! The skill lens keeps only the core skills in that listing, and adds one
//! fixed line that names `discover_skills`. The model finds each other
//! skill with `discover_skills`. It reads a skill with the engine tool
//! `load_skill`, as before, so the catalog needs no other tool. A new skill
//! that is not core then leaves the system prompt byte for byte as it was.
//!
//! The lens acts only when the request offers `discover_skills`. A run
//! without that tool sees the whole listing. A run without `load_skill`
//! has no skill, so the lens removes `discover_skills` from it. The kernel
//! `littleguy_core::catalog::lists_skill` decides each line, and Verus
//! proves it.

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::skill::SKILLS_HEADING;
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, ErrorKind, LOAD_SKILL_TOOL, TokenUsage, Tool, ToolContext, ToolEffect,
};
use littleguy_core::catalog::{self as kernel, DISCOVER_SKILLS};
use littleguy_models::prefix::split_snapshot;
use serde_json::{Value, json};

use crate::plans::SkillsDir;

/// The default number of matches of `discover_skills`.
pub const DEFAULT_LIMIT: usize = 20;

/// The most matches of one `discover_skills` call.
pub const MAX_LIMIT: usize = 100;

/// The sentence of the engine listing after its heading.
fn engine_sentence() -> String {
    format!("Call `{LOAD_SKILL_TOOL}` with a name to read a skill.")
}

/// The sentence of the lens listing after its heading. It is the same for
/// every set of skills.
fn lens_sentence() -> String {
    format!(
        "Call `{DISCOVER_SKILLS}` to find a skill. Call `{LOAD_SKILL_TOOL}` with a name to \
         read a skill."
    )
}

/// The head of the engine listing: the heading, a blank line and the
/// sentence.
fn engine_head() -> String {
    format!("{SKILLS_HEADING}\n\n{}\n", engine_sentence())
}

/// The lines of the engine listing in `text`, from the head to the end.
/// `None` when `text` is not such a listing. Each line is `- `name`: summary`,
/// with a name that a skill can have.
fn listing_lines(text: &str) -> Option<Vec<(&str, &str)>> {
    let rest = text.strip_prefix(engine_head().as_str())?;
    let mut lines = Vec::new();
    // The engine writes each skill as "\n- `name`: summary". A summary
    // holds no line break.
    for line in rest.strip_prefix('\n')?.split('\n') {
        let named = line.strip_prefix("- `")?;
        let (name, _) = named.split_once("`: ")?;
        if !kernel::is_skill_name(name) {
            return None;
        }
        lines.push((name, line));
    }
    Some(lines)
}

/// The system text `text` with only the skills of `keep` in its skill
/// listing, or `None` when it holds no engine listing.
///
/// The engine builds the system prompt as the system text, the listing,
/// then the memory snapshot. So the listing is the last part before the
/// snapshot. The lens looks there alone: a heading that the system text or
/// a note quotes stays as it is.
#[must_use]
pub fn shown_text(text: &str, keep: &BTreeSet<String>) -> Option<String> {
    let (before_snapshot, _) = split_snapshot(text);
    let head = engine_head();
    // The last head after a blank line is the listing. A text that starts
    // with the head is all listing. A system text that only starts with
    // the heading, such as "## Skills I have", is neither.
    let start = match before_snapshot.rfind(&format!("\n\n{head}")) {
        Some(index) => index + "\n\n".len(),
        None if before_snapshot.starts_with(&head) => 0,
        None => return None,
    };
    let lines = listing_lines(&before_snapshot[start..])?;
    let mut listing = format!("{SKILLS_HEADING}\n\n{}", lens_sentence());
    let kept: Vec<&str> = lines
        .iter()
        .filter(|(name, _)| kernel::lists_skill(true, keep.contains(*name)))
        .map(|(_, line)| *line)
        .collect();
    if !kept.is_empty() {
        listing.push('\n');
        for line in kept {
            listing.push('\n');
            listing.push_str(line);
        }
    }
    // `before_snapshot` is a prefix of `text`, so the listing ends where it
    // ends. The blank line and the snapshot after it stay as they are.
    let end = before_snapshot.len();
    Some(format!("{}{listing}{}", &text[..start], &text[end..]))
}

/// `request` as the provider sees it, or `None` when nothing changes. The
/// rewrite is a pure function of `request` and `keep`, so the provider
/// cache stays valid.
///
/// A run with no `load_skill` has no skill, such as a research source run.
/// The lens then removes `discover_skills`, because the run cannot read
/// what it finds. The engine adds `load_skill` with the first skill.
#[must_use]
pub fn shown(request: &ChatRequest, keep: &BTreeSet<String>) -> Option<ChatRequest> {
    if !request
        .tools
        .iter()
        .any(|tool| tool.name == DISCOVER_SKILLS)
    {
        return None;
    }
    if !request
        .tools
        .iter()
        .any(|tool| tool.name == LOAD_SKILL_TOOL)
    {
        return Some(ChatRequest {
            tools: request
                .tools
                .iter()
                .filter(|tool| tool.name != DISCOVER_SKILLS)
                .cloned()
                .collect(),
            ..request.clone()
        });
    }
    let mut changed = false;
    let messages: Vec<ChatMessage> = request
        .messages
        .iter()
        .map(|message| {
            if message.role != ChatRole::System {
                return message.clone();
            }
            ChatMessage {
                role: message.role,
                content: message
                    .content
                    .iter()
                    .map(|part| match part {
                        ContentPart::Text(text) => shown_text(text, keep).map_or_else(
                            || part.clone(),
                            |seen| {
                                changed = true;
                                ContentPart::Text(seen)
                            },
                        ),
                        _ => part.clone(),
                    })
                    .collect(),
            }
        })
        .collect();
    changed.then(|| ChatRequest {
        messages,
        ..request.clone()
    })
}

/// `model` behind the skill lens: each request lists only the skills of
/// `keep`.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, keep: &[String]) -> Arc<dyn AgentModel> {
    Arc::new(SkillLens {
        inner: model,
        keep: keep.iter().cloned().collect(),
    })
}

/// A model that sees only the core skills in the skill listing.
#[derive(Debug)]
struct SkillLens {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The core skills.
    keep: BTreeSet<String>,
}

impl AgentModel for SkillLens {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match shown(request, &self.keep) {
                Some(seen) => self.inner.chat(&seen).await,
                None => self.inner.chat(request).await,
            }
        })
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match shown(request, &self.keep) {
                Some(seen) => self.inner.chat_stream(&seen, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

/// The `discover_skills` tool over the skills folder of `skills`.
#[must_use]
pub fn tool(skills: &SkillsDir) -> Arc<dyn Tool> {
    Arc::new(Discover {
        skills: skills.clone(),
    })
}

/// A tool error with `message`.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// `discover_skills`: find skills by words.
#[derive(Debug)]
struct Discover {
    /// The skills folder of the config that runs now.
    skills: SkillsDir,
}

impl Discover {
    fn run(&self, input: &Value) -> Result<Value, AgentError> {
        let query = match input.get("query") {
            None | Some(Value::Null) => "",
            Some(Value::String(query)) => query,
            Some(_) => return Err(refuse("`query` must be text")),
        };
        let limit = match input.get("limit") {
            None | Some(Value::Null) => DEFAULT_LIMIT,
            Some(value) => value
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| refuse(format!("`limit` must be from 1 to {MAX_LIMIT}")))?,
        };
        let mut known: Vec<(String, String)> = self
            .skills
            .get()
            .and_then(|dir| crate::skills::load(&dir).ok())
            .map(|shelf| {
                shelf
                    .skills
                    .into_iter()
                    .map(|skill| (skill.name, skill.description))
                    .collect()
            })
            .unwrap_or_default();
        // The engine lists skills in name order. The tool does too.
        known.sort();
        let found = kernel::rank(
            query,
            known
                .iter()
                .map(|(name, about)| (name.as_str(), about.as_str())),
        );
        let listed: Vec<Value> = found
            .iter()
            .take(limit)
            .filter_map(|index| known.get(*index))
            .map(|(name, about)| json!({"name": name, "description": about}))
            .collect();
        let next = if known.is_empty() {
            String::from("There is no skill yet.")
        } else if found.is_empty() {
            format!("No skill matches. Call {DISCOVER_SKILLS} with no query to list all.")
        } else {
            format!("Call {LOAD_SKILL_TOOL} with a name to read the skill.")
        };
        Ok(json!({
            "skills": listed,
            "matches": found.len(),
            "catalog": known.len(),
            "next": next,
        }))
    }
}

impl Tool for Discover {
    fn name(&self) -> &str {
        DISCOVER_SKILLS
    }

    fn description(&self) -> &'static str {
        "Find a skill: know-how that you read with load_skill. The skill list in \
         your prompt shows only the core skills. Look here before a task that a \
         skill may cover. Give words to find in the name and the description. \
         Give no query to list all skills."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Words to find. Give no query to list all skills.",
                },
                "limit": {
                    "type": "integer",
                    "description": "The most matches to return. The default is 20.",
                },
            },
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run(&input)))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn interruptible(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests;
