//! A try of a reflex on the past calls (ADR `a-reflex-answers-a-move`).
//!
//! The runtime database keeps each tool call for `[runs] keep_days`. So
//! before a reflex starts, the owner and the assistant see in how many tasks
//! it would have spoken, with no model and no cost. It refuses nothing: a
//! case can be new.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use autumn_harvest_agent::skill::LOAD_SKILL_TOOL;
use autumn_harvest_agent::{AGENT_WORKFLOW_NAME, AgentId};
use littleguy_core::Config;
use littleguy_core::moves;
use littleguy_core::reflex_past::{PastCall, speaks};
use littleguy_core::reflex_rules::Reflex;
use littleguy_stores::past_calls::{self, Task};
use littleguy_stores::runtime_reads::RuntimeReads;

use crate::protocol::{PastMatch, ReflexTry};

/// The longest read of the past. The runtime database of a busy assistant
/// has gigabytes, and a person or a run waits for the answer.
const READ_TIME: Duration = Duration::from_secs(5);

/// The most calls that a try shows.
const MAX_SHOWN: usize = 3;

/// The most characters of what a shown call is about.
const MAX_SHOWN_CHARS: usize = 120;

/// The past calls of one assistant.
#[derive(Debug, Clone)]
pub struct Past {
    runtime: Arc<RuntimeReads>,
    assistant: AgentId,
    /// The repository of each project, by its name.
    repos: BTreeMap<String, String>,
}

impl Past {
    /// The calls of `assistant` in `runtime`, with the projects of `config`.
    #[must_use]
    pub fn new(runtime: &Arc<RuntimeReads>, assistant: &AgentId, config: &Config) -> Self {
        Self {
            runtime: Arc::clone(runtime),
            assistant: assistant.clone(),
            repos: super::repos(config),
        }
    }

    /// Runs each of `rules` over the past calls, in a thread that may block.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime database cannot be read.
    pub async fn try_on(self, rules: Vec<Reflex>) -> Result<Vec<ReflexTry>> {
        tokio::task::spawn_blocking(move || self.read(&rules, Instant::now() + READ_TIME))
            .await
            .context("the read of the past calls stopped")?
    }

    /// The tries of `rules` over the tasks that it reads until `until`.
    fn read(&self, rules: &[Reflex], until: Instant) -> Result<Vec<ReflexTry>> {
        let mut tries: Vec<ReflexTry> = rules
            .iter()
            .map(|rule| ReflexTry {
                name: rule.name.clone(),
                spoke: 0,
                tasks: 0,
                whole: true,
                calls: Vec::new(),
            })
            .collect();
        if rules.is_empty() {
            return Ok(tries);
        }
        let whole = past_calls::walk(
            self.runtime.as_ref(),
            AGENT_WORKFLOW_NAME,
            self.assistant.as_str(),
            until,
            |task| {
                let calls = self.calls(rules, task)?;
                for (rule, tried) in rules.iter().zip(&mut tries) {
                    tried.tasks += 1;
                    let Some((at, subject)) = speaks(rule, &calls) else {
                        continue;
                    };
                    tried.spoke += 1;
                    if tried.calls.len() < MAX_SHOWN {
                        tried.calls.push(shown(&task.calls[at], &subject));
                    }
                }
                Ok(())
            },
        )?;
        for tried in &mut tries {
            tried.whole = whole;
        }
        Ok(tries)
    }

    /// The calls of `task` as the rules read them, with each result that one
    /// of `rules` needs.
    fn calls(
        &self,
        rules: &[Reflex],
        task: &Task<'_>,
    ) -> Result<Vec<PastCall>, autumn_harvest_agent::AgentError> {
        let mut calls: Vec<PastCall> = task
            .calls
            .iter()
            .map(|call| PastCall {
                moves: moves::of_call(&call.tool, &call.arguments),
                outcome: None,
                loads: (call.tool == LOAD_SKILL_TOOL)
                    .then(|| call.arguments["name"].as_str().map(str::to_owned))
                    .flatten(),
                in_repo: call.arguments["project"]
                    .as_str()
                    .is_some_and(|project| self.repos.contains_key(project)),
            })
            .collect();
        let needed: Vec<&str> = calls
            .iter()
            .zip(&task.calls)
            .filter(|(read, _)| rules.iter().any(|rule| read.needs_outcome(rule)))
            .map(|(_, call)| call.activity.as_str())
            .collect();
        let results = task.results(&needed)?;
        for (read, call) in calls.iter_mut().zip(&task.calls) {
            read.outcome = results
                .get(&call.activity)
                .and_then(|text| serde_json::from_str(text).ok())
                .and_then(|result| moves::outcome(&result));
        }
        Ok(calls)
    }
}

/// `call`, which is about `subject`, as a person reads it.
fn shown(call: &past_calls::PastCall, subject: &str) -> PastMatch {
    let line = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text: String = line.chars().take(MAX_SHOWN_CHARS).collect();
    if text.len() < line.len() {
        text.push('…');
    }
    PastMatch {
        at_ms: call.at_ms,
        tool: call.tool.clone(),
        text,
    }
}

#[cfg(test)]
mod tests;
