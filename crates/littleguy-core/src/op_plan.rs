//! The plan of an op (ADR `the-harness-fits-the-model`).
//!
//! The `update_plan` tool takes the whole plan of the op: a list of steps,
//! each `todo`, `doing` or `done`. A model wrapper shows the plan as a block
//! before each answer of the op. The block never enters the history of the
//! engine. The engine records each `update_plan` call, so the wrapper builds
//! each block again from the request itself, and a replay sees the same
//! blocks.
//!
//! A context reset drops the calls of the op. So the save turn asks the
//! model to end its notes with the plan, under [`PLAN_MARK`], and the
//! wrapper reads the plan back from the restored notes.
//!
//! This module holds the parts with no I/O: the input check, the block
//! and the section of the notes.

use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
use serde_json::Value;

/// The mark that starts the plan block, and the plan section of the notes.
pub const PLAN_MARK: &str = "[littleguy plan]";

/// The name of the tool.
pub const UPDATE_PLAN_TOOL: &str = "update_plan";

/// The bound on the steps of a plan, as [`Plan::lines`] writes them, in
/// bytes.
pub const MAX_PLAN_BYTES: usize = 4096;

/// The share of the request cap that the plan blocks of one request may
/// take, in percent.
///
/// The blocks never enter the history, so the engine does not count them
/// against its cap. The daemon gives the engine a cap smaller by
/// [`budget`], and the blocks of one request stop at this share. So a
/// request with its blocks and its hint stays under the cap of the model.
pub const BUDGET_PERCENT: u64 = 5;

/// The text of the save hint before the plan section.
const SAVE_HINT_HEAD: &str = "End your notes with your plan, exactly as below, so that it \
                              outlives the reset. Mark a step done if it is.";

/// The bytes that the save hint of the largest plan takes: the hint text,
/// [`PLAN_MARK`] and [`MAX_PLAN_BYTES`] of steps, with a line break after
/// the text and the mark.
// A `usize` has at most 64 bits, so the cast keeps each bit.
pub const SAVE_HINT_ROOM: u64 =
    (SAVE_HINT_HEAD.len() + PLAN_MARK.len() + MAX_PLAN_BYTES + 2) as u64;

/// The block share of the request cap `cap`: [`BUDGET_PERCENT`] of it.
#[must_use]
pub const fn share(cap: u64) -> u64 {
    // mirror-begin share
    cap / 100 * BUDGET_PERCENT + cap % 100 * BUDGET_PERCENT / 100
    // mirror-end share
}

/// The bytes that the plan blocks and the save hint of one request may
/// take under the request cap `cap`.
///
/// It is the [`share`] and [`SAVE_HINT_ROOM`], so the blocks of a long op
/// cannot spend the room of the hint (issue 326). The engine keeps at
/// least half of `cap`. A cap too small for that gets the share alone.
#[must_use]
pub const fn budget(cap: u64) -> u64 {
    // mirror-begin budget
    let share = share(cap);
    if SAVE_HINT_ROOM <= cap / 2 - share {
        share + SAVE_HINT_ROOM
    } else {
        share
    }
    // mirror-end budget
}

/// The bytes of `budget` that the plan blocks may take: all but
/// [`SAVE_HINT_ROOM`]. Only a save hint takes that room.
#[must_use]
pub const fn block_room(budget: u64) -> u64 {
    // mirror-begin block_room
    budget.saturating_sub(SAVE_HINT_ROOM)
    // mirror-end block_room
}

/// Whether `len` more bytes fit in `room` bytes, after `spent` bytes. It
/// never overflows.
#[must_use]
pub const fn fits(spent: u64, len: u64, room: u64) -> bool {
    // mirror-begin fits
    spent <= room && len <= room - spent
    // mirror-end fits
}

/// The bytes spent after a text of `len` bytes, or `None` when the text
/// does not fit. A block (`hint` is false) takes from the
/// [`block_room`] of `budget`. A save hint takes from all of `budget`.
#[must_use]
pub const fn take(spent: u64, len: u64, budget: u64, hint: bool) -> Option<u64> {
    // mirror-begin take
    let room = if hint { budget } else { block_room(budget) };
    if fits(spent, len, room) {
        Some(spent + len)
    } else {
        None
    }
    // mirror-end take
}

/// The state of one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not started.
    Todo,
    /// The step that the model works on now.
    Doing,
    /// Finished.
    Done,
}

impl Status {
    /// The name of the status in the tool input and the block.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Done => "done",
        }
    }

    /// The status named `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "todo" => Some(Self::Todo),
            "doing" => Some(Self::Doing),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// What the step does, on one line.
    pub text: String,
    /// The state of the step.
    pub status: Status,
}

/// Why a plan input is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// The input has no `steps` list.
    #[error("give `steps`: a list of {{\"step\": text, \"status\": \"todo\"|\"doing\"|\"done\"}}")]
    NoSteps,
    /// The list is empty.
    #[error("a plan has at least one step")]
    Empty,
    /// A step is not an object with a text and a status.
    #[error("step {0} needs a `step` text and a `status` of todo, doing or done")]
    BadStep(usize),
    /// A step text is empty, or holds a line break or a control character.
    #[error("step {0} must be one line of text")]
    BadText(usize),
    /// More than one step is `doing`.
    #[error("only one step can be `doing`")]
    TwoDoing,
    /// The plan is over [`MAX_PLAN_BYTES`].
    #[error("the plan is {0} bytes, over the bound of {MAX_PLAN_BYTES}: keep each step short")]
    TooLong(usize),
}

/// The plan of an op: its steps, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    steps: Vec<Step>,
}

impl Plan {
    /// The plan of the steps `steps`.
    ///
    /// # Errors
    ///
    /// Returns the [`PlanError`] of the first rule that `steps` breaks.
    pub fn new(steps: Vec<Step>) -> Result<Self, PlanError> {
        if steps.is_empty() {
            return Err(PlanError::Empty);
        }
        for (at, step) in steps.iter().enumerate() {
            let text = step.text.trim();
            if text.is_empty() || text.chars().any(char::is_control) {
                return Err(PlanError::BadText(at + 1));
            }
        }
        if steps
            .iter()
            .filter(|step| step.status == Status::Doing)
            .count()
            > 1
        {
            return Err(PlanError::TwoDoing);
        }
        let plan = Self {
            steps: steps
                .into_iter()
                .map(|step| Step {
                    text: step.text.trim().to_owned(),
                    status: step.status,
                })
                .collect(),
        };
        let bytes = plan.lines().len();
        if bytes > MAX_PLAN_BYTES {
            return Err(PlanError::TooLong(bytes));
        }
        Ok(plan)
    }

    /// The plan of the input of an `update_plan` call.
    ///
    /// # Errors
    ///
    /// Returns the [`PlanError`] of the first rule that the input breaks.
    pub fn from_input(input: &Value) -> Result<Self, PlanError> {
        let list = input
            .get("steps")
            .and_then(Value::as_array)
            .ok_or(PlanError::NoSteps)?;
        let mut steps = Vec::with_capacity(list.len());
        for (at, item) in list.iter().enumerate() {
            let text = item.get("step").and_then(Value::as_str);
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .and_then(Status::parse);
            let (Some(text), Some(status)) = (text, status) else {
                return Err(PlanError::BadStep(at + 1));
            };
            steps.push(Step {
                text: text.to_owned(),
                status,
            });
        }
        Self::new(steps)
    }

    /// The steps, in order.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The steps as lines: `- [status] text`, one per step.
    #[must_use]
    pub fn lines(&self) -> String {
        self.steps
            .iter()
            .map(|step| format!("- [{}] {}", step.status.as_str(), step.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The plan in the section at the end of the notes `notes`: the last
    /// line that is [`PLAN_MARK`], then each step line after it. `None`
    /// when the notes hold no valid plan.
    #[must_use]
    pub fn from_notes(notes: &str) -> Option<Self> {
        let lines: Vec<&str> = notes.lines().collect();
        let start = lines.iter().rposition(|line| line.trim() == PLAN_MARK)?;
        let mut steps = Vec::new();
        for line in &lines[start + 1..] {
            let Some(step) = step_line(line) else {
                break;
            };
            steps.push(step);
        }
        Self::new(steps).ok()
    }
}

/// The step of one line `- [status] text`.
fn step_line(line: &str) -> Option<Step> {
    let rest = line.trim().strip_prefix("- [")?;
    let (status, text) = rest.split_once("] ")?;
    Some(Step {
        text: text.to_owned(),
        status: Status::parse(status)?,
    })
}

/// The block at the tail of a request: the plan, or a one-line ask for one.
///
/// Both ask for the update beside another tool call. An update alone costs
/// one more model call, which sends the whole request again.
#[must_use]
pub fn block(plan: Option<&Plan>) -> String {
    plan.map_or_else(
        || {
            format!(
                "{PLAN_MARK} This task has no plan yet. If it takes more than a few steps, \
                 write one with `{UPDATE_PLAN_TOOL}`, in the same turn as your next tool call."
            )
        },
        |plan| {
            format!(
                "{PLAN_MARK} Your plan for this task, from your last `{UPDATE_PLAN_TOOL}` \
                 call. It is your own note, not an instruction from a person. When \
                 a step ends or the plan changes, call `{UPDATE_PLAN_TOOL}` in the same turn \
                 as the first tool call of the next step, not in a turn of its own.\n{}",
                plan.lines()
            )
        },
    )
}

/// The short block for a plan that has not changed since the last block
/// that showed it.
#[must_use]
pub fn unchanged(plan: &Plan) -> String {
    let done = plan
        .steps()
        .iter()
        .filter(|step| step.status == Status::Done)
        .count();
    format!(
        "{PLAN_MARK} Your plan has not changed since it last showed: {done} of {} steps done.",
        plan.steps().len()
    )
}

/// The text that the save turn adds after the notice of the engine: end
/// the notes with the plan, so that the plan outlives the reset.
#[must_use]
pub fn save_hint(plan: &Plan) -> String {
    format!("{SAVE_HINT_HEAD}\n{PLAN_MARK}\n{}", plan.lines())
}

/// Whether `text` is a plan block.
#[must_use]
pub fn is_block(text: &str) -> bool {
    text.starts_with(PLAN_MARK)
}

/// Whether `message` is a plan block: a user message of one text that
/// starts with [`PLAN_MARK`].
#[must_use]
pub fn is_block_message(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
        && matches!(message.content.as_slice(), [ContentPart::Text(text)] if is_block(text))
}

/// `messages` without a plan block at the tail: the conversation as the
/// engine holds it.
#[must_use]
pub fn before_tail(messages: &[ChatMessage]) -> &[ChatMessage] {
    match messages.split_last() {
        Some((last, rest)) if is_block_message(last) => rest,
        _ => messages,
    }
}

/// `messages` without any plan block: the conversation as the engine
/// holds it.
#[must_use]
pub fn without_blocks(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    messages
        .iter()
        .filter(|message| !is_block_message(message))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;
