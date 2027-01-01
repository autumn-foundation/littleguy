//! The index reflex that is built in: a code search asks the index (ADR
//! `a-code-search-asks-the-index`).
//!
//! It goes away. The index is no part of `lg`, so its owner brings the same
//! reflex in the config, as the `[[reflex]]` with the name `index`, and this
//! one then stands down.
//!
//! [`Reflexed`] wraps `run_code`, and [`Index`] gives the answer.

use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext};
use littleguy_core::moves::{self, Move, Search};
use littleguy_core::reflex::{End, end};
use littleguy_core::reflex_verdict::Act;
use serde_json::{Value, json};

use crate::guard::REFLEX_KEY;
use crate::projects::Projects;

use super::index::Index;
use super::measure::{INDEX, Measure};
use super::{PATIENCE, together};

/// `run_code` with the index reflex.
pub struct Reflexed {
    inner: Arc<dyn Tool>,
    projects: Arc<Projects>,
    index: Arc<Index>,
    measure: Measure,
}

impl std::fmt::Debug for Reflexed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reflexed")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

/// One line of the log: a call that the trigger met.
struct Met<'a> {
    run: &'a str,
    project: &'a str,
    /// What the reflex does in this op: it speaks, holds or rests.
    act: Act,
    /// The searches of files in the script.
    searches: usize,
    /// The names of code that they look for.
    names: usize,
    asked: usize,
    end: End,
    /// The names that the index knows. A name that it does not know stays
    /// out of the log, because it can be any text, such as a key.
    known: &'a [String],
    added_bytes: usize,
    /// How long the call waited for the index after it ended.
    waited: Duration,
}

impl Met<'_> {
    fn log(&self) {
        tracing::info!(
            reflex = "index",
            run = self.run,
            project = self.project,
            act = self.act.word(),
            searches = self.searches,
            names = self.names,
            asked = self.asked,
            end = self.end.word(),
            known = ?self.known,
            added_bytes = self.added_bytes,
            waited_ms = u64::try_from(self.waited.as_millis()).unwrap_or(u64::MAX),
            "a reflex met a call"
        );
    }
}

impl Reflexed {
    /// `inner`, the `run_code` of `projects`, with the answers of `index`
    /// as `measure` lets them through.
    #[must_use]
    pub fn wrap(
        inner: Arc<dyn Tool>,
        projects: Arc<Projects>,
        index: Arc<Index>,
        measure: Measure,
    ) -> Arc<dyn Tool> {
        Arc::new(Self {
            inner,
            projects,
            index,
            measure,
        })
    }

    /// The project and the repository of a call that searches the code of a
    /// project, with its searches.
    fn trigger(&self, input: &Value) -> Option<(&str, &str, Vec<Search>)> {
        let text = |key: &str| input.get(key).and_then(Value::as_str);
        if !matches!(text("runtime")?, "bash" | "sh") {
            return None;
        }
        let project = self.projects.config.project(text("project")?)?;
        let searches: Vec<Search> = moves::of_script(text("code")?)
            .into_iter()
            .filter_map(|act| match act {
                Move::Searches(search) => Some(search),
                _ => None,
            })
            .collect();
        (!searches.is_empty()).then_some((&project.name, &project.repo, searches))
    }

    async fn run(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let Some((project, repo, searches)) = self.trigger(&input) else {
            return self.inner.execute(input, ctx).await;
        };
        let mut names: Vec<String> = Vec::new();
        for name in searches
            .iter()
            .filter(|search| search.in_code())
            .flat_map(Search::symbols)
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let run = ctx.run_id.as_str();
        let act = if names.is_empty() {
            Act::Rest
        } else {
            // The search is also a later one of an earlier text in the run.
            self.measure.came(&INDEX, run);
            self.measure.act(&INDEX, run, 0)
        };
        // A held op asks too. So it waits as long as the others, and it
        // counts only when there was a text to hold back.
        let asked = if act == Act::Rest {
            Vec::new()
        } else {
            self.index.fresh(run, repo, &names)
        };
        let count = asked.len();
        let call = std::pin::pin!(self.inner.execute(input, ctx));
        let ask = std::pin::pin!(self.index.ask(run, repo, asked.clone(), PATIENCE));
        let (result, reply, waited) = together(call, ask).await;
        let end = end(
            result.is_ok(),
            names.len(),
            count,
            reply.answered,
            reply.known.len(),
        );
        if result.is_err() {
            // No answer reached the run, so its next try can ask again.
            for name in &asked {
                self.index.forget(run, repo, name);
            }
        }
        let mut added_bytes = 0;
        let result = result.map(|mut value| {
            if end == End::Added
                && let Some(fields) = value.as_object_mut()
            {
                self.measure
                    .said(&INDEX, run, act, reply.text.chars().count());
                if act == Act::Hold {
                    return value;
                }
                added_bytes = reply.text.len();
                // The answer is outside text. The mark comes first, so no
                // later call can read the text without it.
                self.index.mark();
                fields.insert(
                    REFLEX_KEY.to_owned(),
                    json!([{ "from": "index", "text": reply.text }]),
                );
            }
            value
        });
        Met {
            run,
            project,
            act,
            searches: searches.len(),
            names: names.len(),
            asked: count,
            end,
            known: &reply.known,
            added_bytes,
            waited,
        }
        .log();
        result
    }
}

impl Tool for Reflexed {
    // The labels are those of the inner tool. `run_code` of a project Sprite
    // already carries the outside-text label, which the answer needs too.
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(self.run(input, ctx))
    }
}

#[cfg(test)]
mod tests;
