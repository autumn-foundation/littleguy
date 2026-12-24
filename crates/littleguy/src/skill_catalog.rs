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
//! The lens hides a skill only when the request offers `discover_skills`. A
//! run without that tool sees the whole listing. Each listing says that the
//! request wins over a skill (ADR `a-skill-proves-its-gain`). A run without `load_skill`
//! has no skill, so the lens removes `discover_skills` from it. The kernel
//! `littleguy_core::catalog::lists_skill` decides each line, and Verus
//! proves it.
//!
//! `discover_skills` ranks by the words of the name and the description.
//! With memory on, the mirror of AletheiaDB holds each skill (ADR 0050),
//! and the call ranks by the meaning too (ADR
//! `catalogs-search-by-meaning`).

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::skill::SKILLS_HEADING;
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, LOAD_SKILL_TOOL, TokenUsage, Tool, ToolContext, ToolEffect,
};
use littleguy_core::catalog::{self as kernel, DISCOVER_SKILLS};
use littleguy_models::prefix::split_snapshot;
use serde_json::{Value, json};

use crate::discover::{Ask, ByMeaning, discover_schema, more_hint};
use crate::plans::SkillsDir;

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

/// The rule after the listing sentence. `SkillNet` (arXiv 2603.04448) saw
/// skills override what the task asked for: a wrong output format or a
/// skipped step. It is the same for every set of skills.
const REQUEST_WINS: &str = "A skill says how you do a task by default. The request wins over \
     it: when the person asks for another format, step or result, do what they ask.";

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

/// The system text `text` with its skill listing rewritten, or `None` when
/// it holds no engine listing. The new listing says that the request wins
/// over a skill. With `keep`, it holds only those skills and names
/// `discover_skills`. With `None`, it holds each skill.
///
/// The engine builds the system prompt as the system text, the listing,
/// then the memory snapshot. So the listing is the last part before the
/// snapshot. The lens looks there alone: a heading that the system text or
/// a note quotes stays as it is.
#[must_use]
pub fn shown_text(text: &str, keep: Option<&BTreeSet<String>>) -> Option<String> {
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
    let sentence = keep.map_or_else(engine_sentence, |_| lens_sentence());
    let mut listing = format!("{SKILLS_HEADING}\n\n{sentence} {REQUEST_WINS}");
    let kept: Vec<&str> = lines
        .iter()
        .filter(|(name, _)| {
            kernel::lists_skill(
                keep.is_some(),
                keep.is_some_and(|keep| keep.contains(*name)),
            )
        })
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
///
/// A run with `load_skill` alone keeps each skill in its listing, such as a
/// run with the skill catalog off. Its listing gets the rule only.
#[must_use]
pub fn shown(request: &ChatRequest, keep: &BTreeSet<String>) -> Option<ChatRequest> {
    let offers = |name: &str| request.tools.iter().any(|tool| tool.name == name);
    let keep = offers(DISCOVER_SKILLS).then_some(keep);
    if !offers(LOAD_SKILL_TOOL) {
        keep?;
        let tools = request
            .tools
            .iter()
            .filter(|tool| tool.name != DISCOVER_SKILLS)
            .cloned()
            .collect();
        return Some(crate::request_parts::with_tools(request, tools));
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
    changed.then(|| crate::request_parts::with_messages(request, messages))
}

/// `model` behind the skill lens: each request that offers
/// `discover_skills` lists only the skills of `keep`.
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

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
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

/// The `discover_skills` tool over the skills folder of `skills`. With
/// `meaning`, it ranks by the meaning too.
#[must_use]
pub fn tool(skills: &SkillsDir, meaning: Option<ByMeaning>) -> Arc<dyn Tool> {
    Arc::new(Discover {
        skills: skills.clone(),
        meaning,
    })
}

/// `discover_skills`: find skills by words and by meaning.
#[derive(Debug)]
struct Discover {
    /// The skills folder of the config that runs now.
    skills: SkillsDir,
    /// The meaning search over the mirror of the skills.
    meaning: Option<ByMeaning>,
}

impl Discover {
    async fn run(&self, input: &Value) -> Result<Value, AgentError> {
        let ask = Ask::parse(input)?;
        let mut loaded: Vec<(String, String, String)> = self
            .skills
            .get()
            .and_then(|dir| crate::skills::load(&dir).ok())
            .map(|shelf| {
                shelf
                    .skills
                    .into_iter()
                    .map(|skill| (skill.name, skill.description, skill.body))
                    .collect()
            })
            .unwrap_or_default();
        // The engine lists skills in name order. The tool does too.
        loaded.sort();
        // The mirror embeds the description and the body, so a change to
        // either asks the meaning search again.
        let digest = crate::fnv::fnv1a(
            &loaded
                .iter()
                .map(|(name, about, body)| format!("{name}\0{about}\0{body}"))
                .collect::<Vec<_>>()
                .join("\0"),
        );
        let known: Vec<(String, String)> = loaded
            .into_iter()
            .map(|(name, about, _)| (name, about))
            .collect();
        let items: Vec<(&str, &str)> = known
            .iter()
            .map(|(name, about)| (name.as_str(), about.as_str()))
            .collect();
        let meaning = match &self.meaning {
            Some(meaning) => {
                let names: Vec<&str> = items.iter().map(|(name, _)| *name).collect();
                meaning.order(ask.query, &names, digest).await
            }
            None => Vec::new(),
        };
        let found = kernel::fuse(ask.query, &items, &meaning);
        let (start, end) = ask.page(found.len());
        let listed: Vec<Value> = found
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .filter_map(|index| known.get(*index))
            .map(|(name, about)| json!({"name": name, "description": about}))
            .collect();
        let next = if known.is_empty() {
            String::from("There is no skill yet.")
        } else if found.is_empty() {
            format!("No skill matches. Call {DISCOVER_SKILLS} with no query to list all.")
        } else {
            let use_it = format!("Call {LOAD_SKILL_TOOL} with a name to read the skill.");
            match more_hint(DISCOVER_SKILLS, start, end, found.len()) {
                Some(more) => format!("{more} {use_it}"),
                None => use_it,
            }
        };
        Ok(json!({
            "skills": listed,
            "matches": found.len(),
            "offset": start,
            "more": found.len() - end,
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
         skill may cover. Give words to find in the name and the description, \
         or say what the task is. \
         Give no query to list all skills, up to 100 a call. When `more` is \
         above 0, call again with the offset that `next` names."
    }

    fn input_schema(&self) -> Value {
        discover_schema("skills")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move { self.run(&input).await })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// A read changes nothing, so a repeat changes nothing (issue #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn interruptible(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests;
