//! The pure builder: one [`RunRecord`] to one [`Trajectory`].
//!
//! The loader reads the record from the engine history. The builder only
//! maps it, so the tests can build every case by hand. Each rule of
//! `ATIF` holds by construction:
//! - the step ids run from 1 with no gap;
//! - a system or user step has no field of an agent step;
//! - an agent step with no model call has no metrics;
//! - each result names a tool call of its own step;
//! - each tool argument is a JSON object;
//! - each timestamp is ISO 8601 with an offset.

use autumn_harvest_agent::{ContentPart, StopReason};
use jiff::Timestamp;
use serde_json::{Value, json};

use super::Info;
use super::model::{
    Agent, FinalMetrics, Metrics, Object, Observation, ObservationResult, SCHEMA_VERSION, Source,
    Step, ToolCall, Trajectory,
};

/// What the engine recorded about one op: one owner message and the whole
/// tool loop that it ran.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunRecord {
    /// The run id of the op, `<incarnation>:s<segment>`.
    pub run_id: String,
    /// The message id of the op, when its signal names one.
    pub message_id: Option<String>,
    /// The system prompt of the first window of the op.
    pub system: Option<Prompt>,
    /// The message that started the op.
    pub user: Option<Said>,
    /// Each model turn that completed, in history order.
    pub turns: Vec<Turn>,
    /// The answer of the op, from the state that the op left.
    pub answer: Option<String>,
    /// How the op ended, as the engine names the stop, such as
    /// `completed`.
    pub stop: Option<String>,
}

/// The system prompt of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The text.
    pub text: String,
    /// When the turn that sent it was scheduled.
    pub at: Option<Timestamp>,
    /// Whether it comes from an earlier op, because the window of this op
    /// starts as a delta on it.
    pub copied: bool,
}

/// One message and its time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// The text.
    pub text: String,
    /// When the engine recorded it.
    pub at: Option<Timestamp>,
}

/// What the engine put in the window before a turn, besides the results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Before {
    /// A message from a person during the op, such as a steer.
    User(Said),
    /// A notice of the engine, such as the notice of a context reset.
    Notice(Said),
    /// The window was reset: a new system prompt, and the progress notes
    /// that the model saved.
    Reset {
        /// The system prompt of the new window.
        system: String,
        /// The progress notes that the new window shows.
        notes: Option<String>,
        /// When the turn of the new window was scheduled.
        at: Option<Timestamp>,
    },
}

/// The tokens of one turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// The prompt tokens, cached ones included.
    pub prompt: u64,
    /// The tokens that the model wrote.
    pub completion: u64,
    /// The prompt tokens read from the provider cache.
    pub cached: u64,
    /// The prompt tokens written to the provider cache.
    pub cache_write: u64,
}

/// One completed model turn and the results of its calls.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// When the engine recorded the reply.
    pub at: Option<Timestamp>,
    /// What the engine put in the window before this turn.
    pub before: Vec<Before>,
    /// The model id of the cost ledger, such as `openai:gpt-5`.
    pub model: Option<String>,
    /// The reply: text and tool calls.
    pub content: Vec<ContentPart>,
    /// Why the model stopped.
    pub stop: StopReason,
    /// The tokens.
    pub usage: Usage,
    /// The cost in millionths of a US dollar. `None` is unpriced.
    pub cost_usd_micros: Option<u64>,
    /// How long the model call took.
    pub latency_ms: Option<u64>,
    /// The model calls of the turn. A cache hit has none.
    pub llm_calls: u32,
    /// The result of each call of the reply that has one.
    pub results: Vec<CallResult>,
}

/// The result of one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult {
    /// The id of the call.
    pub call_id: String,
    /// The result text.
    pub content: String,
    /// Whether the call failed or was denied, when the record says.
    pub is_error: Option<bool>,
    /// Where the loader found the result.
    pub from: Origin,
}

/// Where the loader found a tool result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The tool-call activity.
    Activity,
    /// The window of a later turn of the op.
    Window,
    /// The transcript that the op left.
    Transcript,
    /// The policy decision of the turn: the call was denied.
    Decision,
}

impl Origin {
    /// The name of the source in a result's `extra`.
    const fn name(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Window => "window",
            Self::Transcript => "transcript",
            Self::Decision => "decision",
        }
    }
}

/// The trajectory of `record`.
#[must_use]
pub fn trajectory(record: &RunRecord, info: &Info) -> Trajectory {
    let mut steps = Steps::default();
    if let Some(system) = &record.system {
        let step = steps.push(Source::System, &system.text, system.at);
        if system.copied {
            step.is_copied_context = Some(true);
        }
    }
    if let Some(user) = &record.user {
        steps.push(Source::User, &user.text, user.at);
    }
    for turn in &record.turns {
        for before in &turn.before {
            steps.before(before);
        }
        steps.turn(turn, info);
    }
    let answer = record.answer.clone().or_else(|| last_answer(&record.turns));
    if let Some(step) = steps.last_agent() {
        let extra = step.extra.get_or_insert_with(Object::new);
        if let Some(answer) = &answer {
            extra.insert(String::from("final_answer"), json!(answer));
        }
        if let Some(stop) = &record.stop {
            extra.insert(String::from("stop"), json!(stop));
        }
    }
    let mut steps = steps.0;
    if steps.is_empty() {
        // Harbor needs one step. An op with no record keeps its run id.
        steps.push(Step::new(1, Source::System, ""));
    }
    let mut extra = Object::new();
    extra.insert(String::from("run_id"), json!(record.run_id));
    if let Some(answer) = &answer {
        extra.insert(String::from("final_answer"), json!(answer));
    }
    if let Some(stop) = &record.stop {
        extra.insert(String::from("stop"), json!(stop));
    }
    let model_name = info
        .model_name
        .clone()
        .or_else(|| record.turns.iter().find_map(|turn| turn.model.clone()));
    Trajectory {
        schema_version: String::from(SCHEMA_VERSION),
        session_id: info
            .session_id
            .clone()
            .or_else(|| record.message_id.clone())
            .or_else(|| Some(record.run_id.clone())),
        trajectory_id: None,
        agent: Agent {
            name: info.name.clone(),
            version: info.version.clone(),
            model_name,
            tool_definitions: None,
            extra: info.extra.as_ref().map(object),
        },
        final_metrics: Some(totals(&steps)),
        notes: notes(record),
        steps,
        continued_trajectory_ref: None,
        extra: Some(extra),
        subagent_trajectories: None,
    }
}

/// The steps so far.
#[derive(Debug, Default)]
struct Steps(Vec<Step>);

impl Steps {
    /// Adds a step of `source` and gives it back.
    fn push(&mut self, source: Source, text: &str, at: Option<Timestamp>) -> &mut Step {
        let id = u64::try_from(self.0.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut step = Step::new(id, source, text);
        step.timestamp = at.map(iso);
        self.0.push(step);
        let last = self.0.len() - 1;
        &mut self.0[last]
    }

    /// Adds the step of what the engine put in the window before a turn.
    fn before(&mut self, before: &Before) {
        match before {
            Before::User(said) => {
                let step = self.push(Source::User, &said.text, said.at);
                step.extra = Some(one("mid_op", json!(true)));
            }
            Before::Notice(said) => {
                let step = self.push(Source::System, &said.text, said.at);
                step.extra = Some(one("engine_notice", json!(true)));
            }
            Before::Reset { system, notes, at } => {
                let step = self.push(Source::System, system, *at);
                step.extra = Some(one(
                    "context_management",
                    json!({"type": "compaction", "boundary": "replace"}),
                ));
                step.observation = notes.as_ref().map(|notes| Observation {
                    results: vec![ObservationResult {
                        source_call_id: None,
                        content: Some(notes.clone()),
                        subagent_trajectory_ref: None,
                        extra: Some(one("progress_notes", json!(true))),
                    }],
                });
            }
        }
    }

    /// Adds the agent step of `turn`.
    fn turn(&mut self, turn: &Turn, info: &Info) {
        let calls: Vec<ToolCall> = turn
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments: args,
                } => Some(ToolCall {
                    tool_call_id: id.clone(),
                    function_name: name.clone(),
                    arguments: arguments(args),
                    extra: None,
                }),
                ContentPart::Text(_) | ContentPart::ToolResult { .. } => None,
            })
            .collect();
        let results: Vec<ObservationResult> = calls
            .iter()
            .filter_map(|call| {
                let result = turn
                    .results
                    .iter()
                    .find(|result| result.call_id == call.tool_call_id)?;
                Some(observed(result))
            })
            .collect();
        let step = self.push(Source::Agent, &text_of(&turn.content), turn.at);
        step.model_name.clone_from(&turn.model);
        step.reasoning_effort.clone_from(&info.reasoning_effort);
        step.llm_call_count = Some(turn.llm_calls);
        let mut extra = Object::new();
        if turn.llm_calls == 0 {
            // A cache hit made no call, so the step has no metrics.
            extra.insert(String::from("cache_hit"), json!(true));
            extra.insert(String::from("stop_reason"), stop_name(turn.stop));
        } else {
            step.metrics = Some(metrics(turn));
        }
        step.extra = (!extra.is_empty()).then_some(extra);
        step.tool_calls = (!calls.is_empty()).then_some(calls);
        step.observation = (!results.is_empty()).then_some(Observation { results });
    }

    /// The last agent step, if any.
    fn last_agent(&mut self) -> Option<&mut Step> {
        self.0
            .iter_mut()
            .rev()
            .find(|step| step.source == Source::Agent)
    }
}

/// The result of one call as an observation.
fn observed(result: &CallResult) -> ObservationResult {
    let mut extra = one("from", json!(result.from.name()));
    if let Some(is_error) = result.is_error {
        extra.insert(String::from("is_error"), json!(is_error));
    }
    ObservationResult {
        source_call_id: Some(result.call_id.clone()),
        content: Some(result.content.clone()),
        subagent_trajectory_ref: None,
        extra: Some(extra),
    }
}

/// The metrics of a turn that made a model call.
fn metrics(turn: &Turn) -> Metrics {
    let mut extra = Object::new();
    extra.insert(
        String::from("cache_write_tokens"),
        json!(turn.usage.cache_write),
    );
    if let Some(latency) = turn.latency_ms {
        extra.insert(String::from("latency_ms"), json!(latency));
    }
    extra.insert(String::from("stop_reason"), stop_name(turn.stop));
    Metrics {
        prompt_tokens: Some(turn.usage.prompt),
        completion_tokens: Some(turn.usage.completion),
        cached_tokens: Some(turn.usage.cached),
        cost_usd: turn.cost_usd_micros.map(dollars),
        extra: Some(extra),
        ..Metrics::default()
    }
}

/// The sums over the agent steps of `steps`.
fn totals(steps: &[Step]) -> FinalMetrics {
    let metrics: Vec<&Metrics> = steps
        .iter()
        .filter_map(|step| step.metrics.as_ref())
        .collect();
    let sum = |field: fn(&Metrics) -> Option<u64>| {
        metrics
            .iter()
            .filter_map(|metrics| field(metrics))
            .reduce(u64::saturating_add)
    };
    let costs: Vec<f64> = metrics
        .iter()
        .filter_map(|metrics| metrics.cost_usd)
        .collect();
    let calls = steps
        .iter()
        .filter_map(|step| step.llm_call_count)
        .map(u64::from)
        .sum::<u64>();
    FinalMetrics {
        total_prompt_tokens: sum(|metrics| metrics.prompt_tokens),
        total_completion_tokens: sum(|metrics| metrics.completion_tokens),
        total_cached_tokens: sum(|metrics| metrics.cached_tokens),
        total_cost_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
        total_steps: Some(u64::try_from(steps.len()).unwrap_or(u64::MAX)),
        extra: Some(one("llm_call_count", json!(calls))),
    }
}

/// The notes of a trajectory that leaves a part out.
fn notes(record: &RunRecord) -> Option<String> {
    let mut notes = Vec::new();
    if record.system.is_none() {
        notes.push("The history of this op holds no system prompt.");
    }
    if record.user.is_none() {
        notes.push("The history of this op holds no message that started it.");
    }
    if record.turns.is_empty() {
        notes.push("The history of this op holds no completed model turn.");
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

/// The answer of the last turn with no tool call.
fn last_answer(turns: &[Turn]) -> Option<String> {
    let last = turns.last()?;
    let calls = last
        .content
        .iter()
        .any(|part| matches!(part, ContentPart::ToolCall { .. }));
    (!calls).then(|| text_of(&last.content))
}

/// The text parts of a reply, joined.
fn text_of(content: &[ContentPart]) -> String {
    content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            ContentPart::ToolCall { .. } | ContentPart::ToolResult { .. } => None,
        })
        .collect()
}

/// The arguments of a call as an object. A string that holds JSON is
/// decoded. Anything else that is not an object goes in `value`, and a
/// string that does not decode goes in `raw`.
#[must_use]
pub fn arguments(value: &Value) -> Object {
    match value {
        Value::Object(object) => object.clone(),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(object)) => object,
            Ok(other) => one("value", other),
            Err(_) => one("raw", json!(text)),
        },
        other => one("value", other.clone()),
    }
}

/// `value` as an object: an object stays, anything else goes in `value`.
fn object(value: &Value) -> Object {
    match value {
        Value::Object(object) => object.clone(),
        other => one("value", other.clone()),
    }
}

/// An object with one key.
fn one(key: &str, value: Value) -> Object {
    let mut object = Object::new();
    object.insert(String::from(key), value);
    object
}

/// The engine name of a stop reason, such as `end_turn`.
fn stop_name(stop: StopReason) -> Value {
    serde_json::to_value(stop).unwrap_or(Value::Null)
}

/// Millionths of a dollar as dollars.
#[expect(
    clippy::cast_precision_loss,
    reason = "a cost below 2^52 micro-dollars, 4.5 billion dollars, is exact"
)]
fn dollars(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// `at` in ISO 8601 with microseconds and an explicit offset, a form that
/// `datetime.fromisoformat` of each Python 3 reads.
#[must_use]
pub fn iso(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
}
