//! `plan` changes the ideas and the goals (ADR 0020), and takes back its
//! own write (ADR `a-plan-write-takes-back-itself`).
//!
//! Each call that lands returns an undo token. Its target is `idea:<id>`
//! or `goal:<id>`. The token holds no text of the call.
//!
//! - The undo of a call that filed an item withdraws it: the idea is
//!   dropped, or the goal is declined. An item that later work names, or
//!   that the owner decided, stays.
//! - The undo of a call that wrote a note removes the note. An idea that
//!   the note concluded is open again, and a goal that it finished is
//!   active again with its old check.
//!
//! The store reads and writes in one transaction, and
//! [`littleguy_core::plan_undo`] picks the step.
//!
//! The class is `Residue`, never `Clean`: no fence keeps a late forward
//! out. A refusal is `ErrorKind::Refused`, because it changed nothing. Any
//! other kind reads as an unknown outcome, and holds the next `plan` call.

use std::sync::Arc;

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, Reversibility, UndoToken,
};
use autumn_harvest_agent::{AgentError, Tool, ToolContext, ToolEffect};
use littleguy_core::call_key;
use littleguy_core::refusal::as_refusal;
use littleguy_core::wake_undo::Step;
use littleguy_stores::SqliteStores;
use serde_json::{Value, json};

use crate::plans::{executed, id, now_ms, object, refuse, text};
use crate::tool_input::{flag, optional_whole};

/// The prefix of the target of an idea.
const IDEA: &str = "idea:";

/// The prefix of the target of a goal.
const GOAL: &str = "goal:";

/// The longest time between two checks of a goal, in minutes.
const MAX_CHECK_MINUTES: i64 = littleguy_stores::plans::MAX_CHECK_EVERY_SECS / 60;

/// The actions of `plan`. Each one keeps the name of the tool that it
/// replaced, so a prompt that names one still reads (ADR
/// `one-tool-per-family`).
const PLAN_ACTIONS: [&str; 5] = [
    "add_idea",
    "research_idea",
    "conclude_idea",
    "propose_goal",
    "goal_progress",
];

/// What the model reads about `plan`.
const DESCRIPTION: &str = "Change your ideas and goals. One action per call:\n\
         - add_idea (title, body): file an idea, something worth planning or researching \
         that might become a goal. File one when the owner mentions something worth \
         exploring, or when you notice one yourself.\n\
         - research_idea (idea, note): add a research note to an open idea: what you found, \
         what is still unknown, and what it would take.\n\
         - conclude_idea (idea, note): conclude an open idea that your research answered \
         and that needs no goal. The note says the answer. You cannot conclude an idea \
         while a goal from it waits for the owner. The idea leaves the open list \
         of list_plans; the owner sees it under Answered on the Workspace page and can \
         reopen it. To act on an idea, propose a goal instead.\n\
         - propose_goal (title, why, check_every_minutes, from_idea): propose a goal, a \
         thing to do. It does nothing until the owner accepts it on the Workspace page; \
         tell them you proposed it. Name the idea it comes from, if any. Ask for checks \
         when the goal means watching something over time.\n\
         - goal_progress (goal, note, finished): note progress on an active goal, or a \
         check that found nothing new. A goal with checks is due again one interval \
         later. Set `finished` when the goal is done.";

/// What one call did: its answer, the item, and how to take it back.
struct Done {
    answer: Value,
    target: String,
    inverse: Inverse,
}

impl Done {
    /// The call filed the item `target`.
    const fn filed(answer: Value, target: String) -> Self {
        Self {
            answer,
            target,
            inverse: Inverse::Discard,
        }
    }

    /// The call wrote a note on the item `target`.
    fn noted(answer: Value, target: String) -> Self {
        Self {
            answer,
            target,
            inverse: Inverse::Native {
                data: json!({"wrote": "note"}),
            },
        }
    }
}

/// The `plan` tool over `stores`.
pub fn tool(stores: &Arc<SqliteStores>) -> Arc<dyn Tool> {
    Arc::new(PlanTool {
        stores: Arc::clone(stores),
    })
}

/// The `plan` tool: it changes the ideas and the goals, and takes back its
/// own write.
#[derive(Debug)]
struct PlanTool {
    stores: Arc<SqliteStores>,
}

impl PlanTool {
    fn run(&self, input: &Value, ctx: &ToolContext) -> Result<Done, AgentError> {
        // Each `Tool` error here is a rule that the call broke, before any
        // write. A store that fails gives another kind.
        self.change(input, &call_key(ctx), now_ms())
            .map_err(as_refusal)
    }

    fn change(&self, input: &Value, key: &str, now: i64) -> Result<Done, AgentError> {
        let stores = &self.stores;
        match text(input, "action")? {
            "add_idea" => {
                let idea =
                    stores.add_idea(key, text(input, "title")?, text(input, "body")?, now)?;
                Ok(Done::filed(json!({"idea": idea}), format!("{IDEA}{idea}")))
            }
            "research_idea" => {
                let idea = id(input, "idea")?;
                stores.research_idea(key, idea, text(input, "note")?, now)?;
                let answer = json!({"idea": idea, "noted": true});
                Ok(Done::noted(answer, format!("{IDEA}{idea}")))
            }
            "conclude_idea" => {
                let idea = id(input, "idea")?;
                stores.conclude_idea(key, idea, text(input, "note")?, now)?;
                let answer = json!({"idea": idea, "status": "answered"});
                Ok(Done::noted(answer, format!("{IDEA}{idea}")))
            }
            "propose_goal" => {
                let every = optional_whole(input, "check_every_minutes")?
                    .map(|minutes| minutes.saturating_mul(60));
                let idea = optional_whole(input, "from_idea")?;
                let (title, why) = (text(input, "title")?, text(input, "why")?);
                let goal = stores.propose_goal(key, title, why, every, idea, now)?;
                let answer = json!({"goal": goal, "status": "proposed"});
                Ok(Done::filed(answer, format!("{GOAL}{goal}")))
            }
            "goal_progress" => {
                let goal = id(input, "goal")?;
                let finished = flag(input, "finished")?;
                stores.goal_progress(key, goal, text(input, "note")?, finished, now)?;
                let answer = json!({"goal": goal, "finished": finished});
                Ok(Done::noted(answer, format!("{GOAL}{goal}")))
            }
            other => Err(refuse(format!(
                "there is no action `{other}`. Use one of: {}",
                PLAN_ACTIONS.join(", ")
            ))),
        }
    }

    /// The undo of the call that `token` names.
    fn undo(&self, token: &UndoToken) -> Result<CompensationStatus, AgentError> {
        let (stores, key) = (&self.stores, token.key());
        let target = token.target().as_str();
        let item = |prefix| target.strip_prefix(prefix)?.parse::<i64>().ok();
        let step = match (token.inverse(), item(IDEA), item(GOAL)) {
            (Inverse::Discard, Some(idea), _) => stores.undo_idea(key, idea)?,
            (Inverse::Discard, _, Some(goal)) => stores.undo_goal(key, goal)?,
            (Inverse::Native { .. }, Some(idea), _) => stores.undo_idea_note(key, idea)?,
            (Inverse::Native { .. }, _, Some(goal)) => {
                stores.undo_goal_note(key, goal, now_ms())?
            }
            _ => return Ok(CompensationStatus::Unsupported),
        };
        Ok(match step {
            Step::Apply => CompensationStatus::Restored,
            Step::AlreadyRestored => CompensationStatus::AlreadyRestored,
            Step::Conflict => CompensationStatus::Conflict,
        })
    }
}

impl Tool for PlanTool {
    fn name(&self) -> &'static str {
        "plan"
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        object(
            &json!({
                "action": {"type": "string", "enum": PLAN_ACTIONS},
                "title": {"type": "string", "description": "add_idea, propose_goal: a short name."},
                "body": {"type": "string", "description": "add_idea: what the idea is, and why it might matter."},
                "idea": {"type": "integer", "description": "research_idea, conclude_idea: the id of the idea."},
                "note": {"type": "string", "description": "research_idea, conclude_idea, goal_progress: the note. For conclude_idea, the answer, and why the idea needs no more work."},
                "why": {"type": "string", "description": "propose_goal: why it matters, and what done looks like."},
                "check_every_minutes": {"type": "integer", "minimum": 1, "maximum": MAX_CHECK_MINUTES, "description": "propose_goal: how often to check on it, from one minute to one year, if at all."},
                "from_idea": {"type": "integer", "description": "propose_goal: the idea that it comes from."},
                "goal": {"type": "integer", "description": "goal_progress: the id of the goal."},
                "finished": {"type": "boolean", "description": "goal_progress: the goal is done."},
            }),
            &["action"],
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        let done = self.run(&input, ctx).map(|done| done.answer);
        Box::pin(std::future::ready(done))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Internal
    }

    /// The store keys each write by the call key, so a call that a restart
    /// starts again lands once (issue #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Residue
    }

    fn compensates(&self) -> bool {
        true
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let done = self
            .run(&input, ctx)
            .map(|done| executed(done.answer, done.target, done.inverse, ctx));
        Box::pin(std::future::ready(done))
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(std::future::ready(self.undo(token)))
    }
}

#[cfg(test)]
mod tests;
