//! Reflexes: what `lg` adds to the result of a tool call on its own (ADR
//! `a-reflex-answers-a-move`).
//!
//! The rules come from the config, as `[[reflex]]` tables, and from the
//! skills that load ([`littleguy_core::reflex_skill`]). A rule names a
//! move, such as a search of the code for a name. When a call makes that
//! move, its result also gets a short text: the name of a skill, a fixed
//! text, or the answer of a tool that only reads. `lg` knows nothing about
//! what such a tool answers. The fleet or the owner brings it.
//!
//! The parts:
//!
//! - [`littleguy_core::moves`] reads a call, and
//!   [`littleguy_core::reflex_rules`] reads the rules. Both are pure.
//! - [`measure::Measure`] says whether a rule speaks at all, and holds back
//!   one op in four to see whether the text changes anything.
//! - [`Book`] holds the rules and what each op did so far.
//! - [`Reflexed`] joins them around a tool. It never changes or stops the
//!   call. A question goes out beside the call, so a fast answer costs no
//!   time, and a slow one costs [`PATIENCE`] at most.

#[cfg(feature = "index-reflex")]
pub mod code_search;
#[cfg(feature = "index-reflex")]
pub mod index;
pub mod measure;

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{
    AgentError, BoxFuture, RunInfo, Tool, ToolCall, ToolContext, ToolDecision, ToolEffect,
    ToolPolicy,
};
use littleguy_core::moves::{self, Move, Outcome};
use littleguy_core::reflex::{End, end};
use littleguy_core::reflex_rules::{Ask, Expect, MAX_SUBJECTS, Reflex, Then, Values, When};
use littleguy_core::reflex_verdict::Act;
use serde_json::{Value, json};

use crate::guard::{REFLEX_KEY, Untrusted};
use measure::{Measure, Measured};

/// The longest wait for an answer, from the start of the question.
pub const PATIENCE: Duration = Duration::from_secs(2);

/// The most characters of one answer in a result.
pub const MAX_ANSWER_CHARS: usize = 2_000;

/// The subjects that the book remembers, of the newest runs.
const MEMORY: usize = 2_048;

/// The key of the texts that hold no outside text: the name of a skill, or
/// the words of the config. [`REFLEX_KEY`] would mark the conversation.
pub const NOTE_KEY: &str = "reflex_notes";

/// The tools that send words to the open web. No reflex asks them, because
/// nobody sees what goes out.
const NEVER_ASKED: [&str; 4] = ["web_fetch", "web_search", "api_get", "call_route"];

/// A subject that a rule met in a run, and how often.
struct Met {
    run: String,
    /// The name and the version of the rule. A rule of a skill can change
    /// while a run goes on.
    rule: (String, u32),
    subject: String,
    times: u32,
}

/// What the book knows about the runs. A restart or a reload clears it, so
/// a reflex can then speak again of a subject.
#[derive(Default)]
struct Memory {
    met: VecDeque<Met>,
    /// The skills that a run loaded.
    loaded: VecDeque<(String, String)>,
}

/// One reflex, ready to run.
struct Rule {
    reflex: Reflex,
    version: u32,
    /// The tool of [`Then::Ask`], when this daemon has it.
    asked: Option<Arc<dyn Tool>>,
}

impl Rule {
    /// The rule of `reflex`, which asks nothing.
    fn of(reflex: &Reflex) -> Self {
        Self {
            version: measure::version(reflex),
            reflex: reflex.clone(),
            asked: None,
        }
    }

    /// Whether a count in `met` belongs to this rule.
    fn is(&self, met: &Met) -> bool {
        met.rule.1 == self.version && met.rule.0 == self.reflex.name
    }

    const fn measured(&self) -> Measured<'_> {
        Measured::of(&self.reflex, self.version)
    }

    /// Whether the rule can add a text here.
    const fn works(&self) -> bool {
        !matches!(self.reflex.then, Then::Ask(_)) || self.asked.is_some()
    }

    /// The aim of the rule as a move, when it is one.
    const fn aim(&self) -> Option<&When> {
        match &self.reflex.expect {
            Expect::Follows(when) | Expect::Stops(when) => Some(when),
            Expect::Loads(_) => None,
        }
    }
}

/// The reflexes of the skills that load now. The daemon sets them when the
/// skills folder changes, and each book reads them at each call. So a skill
/// that the owner accepts brings its reflexes with no reload.
#[derive(Clone, Default)]
pub struct OfSkills {
    rules: Arc<RwLock<Arc<[Arc<Rule>]>>>,
    trial: Arc<AtomicBool>,
}

impl std::fmt::Debug for OfSkills {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfSkills")
            .field("rules", &self.get().len())
            .finish_non_exhaustive()
    }
}

impl OfSkills {
    /// Takes `reflexes` in place of the ones before.
    #[cfg(feature = "skills")]
    pub fn set(&self, reflexes: &[Reflex]) {
        let rules = reflexes.iter().map(|one| Arc::new(Rule::of(one))).collect();
        *self.rules.write().unwrap_or_else(PoisonError::into_inner) = rules;
    }

    /// Holds no reflex back from now on: the run is a trial of a skill, and
    /// it compares the work with the skill and without it.
    #[cfg(feature = "skills")]
    pub fn in_trial(&self) {
        self.trial.store(true, Ordering::Relaxed);
    }

    /// The reflexes now.
    #[cfg(feature = "skills")]
    #[must_use]
    pub fn reflexes(&self) -> Vec<Reflex> {
        self.get().iter().map(|rule| rule.reflex.clone()).collect()
    }

    fn get(&self) -> Arc<[Arc<Rule>]> {
        Arc::clone(&self.rules.read().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The reflexes of the config and of the skills, and what each run did so
/// far.
pub struct Book {
    /// The rules of the config.
    rules: Vec<Arc<Rule>>,
    /// The rules of the skills. `None` when no skill can bring one.
    of_skills: Option<OfSkills>,
    /// The repository of each project, by its name.
    repos: BTreeMap<String, String>,
    measure: Measure,
    mark: Arc<Untrusted>,
    #[cfg(feature = "skills")]
    skills: crate::plans::SkillsDir,
    memory: Mutex<Memory>,
}

impl std::fmt::Debug for Book {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self
            .rules
            .iter()
            .map(|rule| rule.reflex.name.as_str())
            .collect();
        f.debug_struct("Book")
            .field("rules", &names)
            .finish_non_exhaustive()
    }
}

/// A rule that met a call, and what it does about it.
struct Pick {
    rule: Arc<Rule>,
    /// The subjects that the run met for the first time.
    subjects: Vec<String>,
    values: Values,
}

/// What a rule has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reply {
    /// No answer came in time, or the tool failed.
    Late,
    /// It has nothing to say.
    Nothing,
    /// This text.
    Text(String),
}

/// One move of a call as the rules see it.
struct Seen<'a> {
    run: &'a str,
    moves: &'a [Move],
    /// The repository of the project that the call names.
    repo: Option<&'a str>,
    /// How the script of the call ended. `None` before it ran.
    outcome: Option<&'a Outcome>,
}

impl Seen<'_> {
    /// The moves that `when` looks for. A rule that reads the output waits
    /// for it, and each other rule answers before the call runs.
    fn of<'b>(&'b self, when: &'b When) -> impl Iterator<Item = &'b Move> {
        let now = when.needs_outcome() == self.outcome.is_some();
        self.moves
            .iter()
            .filter(move |made| now && when.matches(made, self.outcome))
    }
}

impl Book {
    /// The book of `reflexes`, which ask `tools`, and of the skills in
    /// `of_skills`. `repos` names the repository of each project. `None`
    /// when no reflex can come.
    #[must_use]
    pub fn new(
        reflexes: &[Reflex],
        of_skills: Option<OfSkills>,
        tools: &[Arc<dyn Tool>],
        repos: BTreeMap<String, String>,
        measure: Measure,
        mark: &Arc<Untrusted>,
    ) -> Option<Self> {
        if reflexes.is_empty() && of_skills.is_none() {
            return None;
        }
        let rules = reflexes
            .iter()
            .map(|reflex| {
                let asked = match &reflex.then {
                    Then::Ask(ask) => asked(&reflex.name, ask, tools),
                    Then::Skill(_) | Then::Say(_) => None,
                };
                Arc::new(Rule {
                    asked,
                    ..Rule::of(reflex)
                })
            })
            .collect();
        Some(Self {
            rules,
            of_skills,
            repos,
            measure,
            mark: Arc::clone(mark),
            #[cfg(feature = "skills")]
            skills: crate::plans::SkillsDir::default(),
            memory: Mutex::default(),
        })
    }

    /// The book with the skills of `dir`, which its rules name.
    #[cfg(feature = "skills")]
    #[must_use]
    pub fn with_skills(mut self, dir: &crate::plans::SkillsDir) -> Self {
        self.skills = dir.clone();
        self
    }

    /// `tool` with the reflexes that can answer it. A tool that none of them
    /// can answer stays as it is. A skill can bring a reflex later, so then
    /// each tool takes the wrapper.
    #[must_use]
    pub fn wrap(self: &Arc<Self>, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        let name = tool.name();
        let meets = |rule: &Rule| {
            rule.works()
                && (rule.reflex.when.can_meet(name)
                    || rule.aim().is_some_and(|aim| aim.can_meet(name)))
        };
        if self.of_skills.is_none() && !self.rules.iter().any(|rule| meets(rule)) {
            return tool;
        }
        // The flow rules read the labels of the tool. So a result that can
        // hold the answer of another tool carries the labels of both. A
        // skill never asks a tool, so its rules bring no label.
        let mut labels = tool.labels().to_vec();
        let has_project = tool.input_schema()["properties"]["project"].is_object();
        for rule in &self.rules {
            let answers =
                rule.reflex.when.can_meet(name) && (has_project || !rule.reflex.needs_repo());
            for label in rule
                .asked
                .iter()
                .filter(|_| answers)
                .flat_map(|asked| asked.labels())
            {
                if !labels.contains(label) {
                    labels.push(label.clone());
                }
            }
        }
        Arc::new(Reflexed {
            inner: tool,
            book: Arc::clone(self),
            labels,
        })
    }

    /// Each rule now: the ones of the config, then the ones of the skills.
    fn now(&self) -> Vec<Arc<Rule>> {
        let skills = self.of_skills.as_ref().map(OfSkills::get);
        let skills = skills.iter().flat_map(|rules| rules.iter());
        self.rules.iter().chain(skills).cloned().collect()
    }

    /// What `rule` does with a match in `run`. `before` counts the texts of
    /// this call that the log does not hold yet.
    fn act(&self, rule: &Rule, run: &str, before: u32) -> Act {
        let act = self.measure.act(&rule.measured(), run, before);
        let trial = |skills: &OfSkills| skills.trial.load(Ordering::Relaxed);
        if act == Act::Hold && self.of_skills.as_ref().is_some_and(trial) {
            return Act::Speak;
        }
        act
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts each move of `seen` that a rule looks for after its text.
    fn aims(&self, seen: &Seen<'_>) {
        for rule in &self.now() {
            if rule.aim().is_some_and(|aim| seen.of(aim).next().is_some()) {
                self.measure.came(&rule.measured(), seen.run);
            }
        }
    }

    /// Notes that `run` loads `skill`. It is the aim of each rule that names
    /// the skill, and such a rule then has nothing more to say.
    pub fn loaded(&self, run: &str, skill: &str) {
        for rule in &self.now() {
            if matches!(&rule.reflex.expect, Expect::Loads(name) if name == skill) {
                self.measure.came(&rule.measured(), run);
            }
        }
        let load = (run.to_owned(), skill.to_owned());
        let mut memory = self.memory();
        if !memory.loaded.contains(&load) {
            memory.loaded.push_back(load);
            if memory.loaded.len() > MEMORY {
                memory.loaded.pop_front();
            }
        }
    }

    /// The rules that `seen` meets and that do not rest. `before` counts the
    /// texts that this call already gets.
    fn picks(&self, seen: &Seen<'_>, before: usize) -> Vec<Pick> {
        let mut picks: Vec<Pick> = Vec::new();
        for rule in self.now() {
            if !rule.works() || (rule.reflex.needs_repo() && seen.repo.is_none()) {
                continue;
            }
            let found: Vec<(Move, String)> = seen
                .of(&rule.reflex.when)
                .flat_map(|made| {
                    let subjects = rule.reflex.when.subjects(made);
                    subjects.into_iter().map(|one| (made.clone(), one))
                })
                .collect();
            let fresh = self.fresh(seen.run, &rule, found);
            let Some((made, _)) = fresh.first() else {
                continue;
            };
            let made = made.clone();
            let texts = u32::try_from(before + picks.len()).unwrap_or(u32::MAX);
            let act = self.act(&rule, seen.run, texts);
            let subjects: Vec<String> = fresh.into_iter().map(|(_, subject)| subject).collect();
            if act == Act::Rest {
                continue;
            }
            picks.push(Pick {
                rule,
                values: Values {
                    subjects: subjects.join(" "),
                    repo: seen.repo.unwrap_or_default().to_owned(),
                    made: Some(made),
                },
                subjects,
            });
        }
        picks
    }

    /// Counts the subjects of `found` for `rule` in `run`, and returns the
    /// few that the run met now as often as the rule asks.
    fn fresh(&self, run: &str, rule: &Rule, found: Vec<(Move, String)>) -> Vec<(Move, String)> {
        let mut memory = self.memory();
        let mut fresh: Vec<(Move, String)> = Vec::new();
        let mut counted: Vec<String> = Vec::new();
        for (made, subject) in found {
            // One call counts once for a subject. The names that do not fit
            // stay new, so a later call can ask about them.
            if fresh.len() == MAX_SUBJECTS || counted.contains(&subject) {
                continue;
            }
            counted.push(subject.clone());
            let met = memory
                .met
                .iter_mut()
                .find(|met| met.run == run && rule.is(met) && met.subject == subject);
            let now = if let Some(met) = met {
                met.times = met.times.saturating_add(1);
                met.times
            } else {
                memory.met.push_back(Met {
                    run: run.to_owned(),
                    rule: (rule.reflex.name.clone(), rule.version),
                    subject: subject.clone(),
                    times: 1,
                });
                1
            };
            if now == rule.reflex.when.times {
                fresh.push((made, subject));
            }
        }
        while memory.met.len() > MEMORY {
            memory.met.pop_front();
        }
        drop(memory);
        fresh
    }

    /// Takes back the count of `pick` in `run`: it got no answer, so the next
    /// such call can ask again.
    fn forget(&self, run: &str, pick: &Pick) {
        for met in &mut self.memory().met {
            if met.run == run && pick.rule.is(met) && pick.subjects.contains(&met.subject) {
                met.times = met.times.saturating_sub(1);
            }
        }
    }

    /// What the rule of `pick` has to say about the call of `ctx`.
    async fn reply(&self, ctx: &ToolContext, pick: &Pick) -> Reply {
        let rule = &pick.rule;
        match &rule.reflex.then {
            Then::Say(text) => Reply::Text(pick.values.say(text)),
            Then::Skill(skill) => self.skill(ctx.run_id.as_str(), skill),
            Then::Ask(ask) => match &rule.asked {
                Some(tool) => answer(tool.as_ref(), ctx, pick.values.ask(ask)).await,
                None => Reply::Nothing,
            },
        }
    }

    /// The text that names `skill`. Nothing when the run loaded it, or when
    /// the folder does not hold it.
    #[cfg(feature = "skills")]
    fn skill(&self, run: &str, skill: &str) -> Reply {
        let loaded = self
            .memory()
            .loaded
            .iter()
            .any(|(of, name)| of == run && name == skill);
        // The shelf holds each skill by its declared name, as `load_skill`
        // does. The name of its folder can differ.
        let dir = self.skills.get().filter(|_| !loaded);
        let held = dir.and_then(|dir| crate::skills::load(&dir).ok());
        let found = held.and_then(|held| held.skills.into_iter().find(|has| has.name == skill));
        found.map_or(Reply::Nothing, |found| {
            Reply::Text(format!(
                "The skill {skill} is for this: {} Read it with load_skill.",
                found.description.trim()
            ))
        })
    }

    /// A build with no skills has none to name.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with skills reads the skills folder"
    )]
    const fn skill(&self, _run: &str, _skill: &str) -> Reply {
        Reply::Nothing
    }

    /// Adds the replies to `value`, the result of a call of `tool`, and
    /// records each one.
    fn add(
        &self,
        run: &str,
        tool: &str,
        value: &mut Value,
        picks: Vec<(Pick, Reply)>,
        waited: Duration,
    ) {
        for (pick, reply) in picks {
            let rule = &pick.rule;
            if reply == Reply::Late {
                self.forget(run, &pick);
            }
            // Another reflex can speak while this one waits for its answer, so
            // the room in the op counts again here.
            let act = self.act(rule, run, 0);
            let text = match &reply {
                _ if act == Act::Rest => None,
                // A result of another shape has no place for a text.
                Reply::Text(text) if value.is_object() => Some(text),
                _ => None,
            };
            let asked = pick.subjects.len();
            let answered = if reply == Reply::Late { 0 } else { asked };
            let known = if text.is_some() { asked } else { 0 };
            let end = end(true, asked, asked, answered, known);
            if let Some(text) = text {
                self.measure
                    .said(&rule.measured(), run, act, text.chars().count());
            }
            let spoke = text.filter(|_| act == Act::Speak);
            if let Some(text) = spoke {
                let key = if rule.asked.is_some() {
                    // The mark comes first, so no later call can read the
                    // answer without it.
                    self.mark.see();
                    REFLEX_KEY
                } else {
                    NOTE_KEY
                };
                append(value, key, json!({"from": rule.reflex.name, "text": text}));
            }
            log(&rule.reflex.name, run, tool, act, end, spoke, waited);
        }
    }
}

/// One line of the log for a rule that met a call. It holds no text and no
/// subject, because a subject can be any text, such as a key.
fn log(
    reflex: &str,
    run: &str,
    tool: &str,
    act: Act,
    end: End,
    added: Option<&String>,
    waited: Duration,
) {
    tracing::info!(
        reflex,
        run,
        tool,
        act = act.word(),
        end = end.word(),
        added_bytes = added.map_or(0, String::len),
        waited_ms = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
        "a reflex met a call"
    );
}

/// The tool of `ask` in `tools`. The reflex calls it with no policy
/// between, so the tool must only read, and never the open web.
fn asked(name: &str, ask: &Ask, tools: &[Arc<dyn Tool>]) -> Option<Arc<dyn Tool>> {
    let found = tools.iter().find(|tool| {
        tool.name() == ask.tool
            && tool.effect() == ToolEffect::ReadOnly
            && !NEVER_ASKED.contains(&tool.name())
    });
    if found.is_none() {
        tracing::warn!(
            reflex = name,
            tool = ask.tool,
            "a reflex asks a tool that is not here or does more than read, so it stays silent"
        );
    }
    found.cloned()
}

/// The context of a question beside the call of `ctx`. It keeps the run, the
/// workspace and the end of that call. Its approval, precondition and effect
/// key are not for the question.
fn beside(ctx: &ToolContext) -> ToolContext {
    let mut own = ToolContext::new(ctx.run_id.clone(), "reflex");
    own.session_id.clone_from(&ctx.session_id);
    own.step = ctx.step;
    own.workspace.clone_from(&ctx.workspace);
    own.cancel = ctx.cancel.clone();
    own.deadline = ctx.deadline;
    own.principal.clone_from(&ctx.principal);
    own
}

/// The answer of `tool` to `input` beside the call of `ctx`, cut to
/// [`MAX_ANSWER_CHARS`].
async fn answer(
    tool: &dyn Tool,
    ctx: &ToolContext,
    input: serde_json::Map<String, Value>,
) -> Reply {
    let ctx = beside(ctx);
    let call = tool.execute(Value::Object(input), &ctx);
    let text = match tokio::time::timeout(PATIENCE, call).await {
        // An MCP tool gives its answer as a text.
        Ok(Ok(Value::String(text))) => text,
        Ok(Ok(Value::Null)) => String::new(),
        Ok(Ok(value)) => value.to_string(),
        Ok(Err(_)) | Err(_) => return Reply::Late,
    };
    let text: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(MAX_ANSWER_CHARS)
        .collect();
    if text.is_empty() {
        Reply::Nothing
    } else {
        Reply::Text(text)
    }
}

/// Adds `entry` to the list `key` of `value`, after what another reflex put
/// there.
fn append(value: &mut Value, key: &str, entry: Value) {
    if let Some(fields) = value.as_object_mut() {
        match fields.entry(key).or_insert_with(|| json!([])) {
            Value::Array(list) => list.push(entry),
            other => *other = json!([entry]),
        }
    }
}

/// A tool with the reflexes of a [`Book`].
struct Reflexed {
    inner: Arc<dyn Tool>,
    book: Arc<Book>,
    labels: Vec<String>,
}

impl std::fmt::Debug for Reflexed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reflexed")
            .field("inner", &self.inner)
            .field("book", &self.book)
            .finish_non_exhaustive()
    }
}

impl Reflexed {
    /// Awaits `call`, the call of the inner tool with `input`, and adds the
    /// texts to its output. `output` finds the output in what the call gives.
    async fn around<T>(
        &self,
        input: Value,
        ctx: &ToolContext,
        call: BoxFuture<'_, Result<T, AgentError>>,
        output: fn(&mut T) -> &mut Value,
    ) -> Result<T, AgentError> {
        let tool = self.inner.name();
        let run = ctx.run_id.as_str();
        let made = moves::of_call(tool, &input);
        let repo = input["project"]
            .as_str()
            .and_then(|project| self.book.repos.get(project))
            .map(String::as_str);
        let mut seen = Seen {
            run,
            moves: &made,
            repo,
            outcome: None,
        };
        self.book.aims(&seen);
        let early = self.book.picks(&seen, 0);
        let (result, replies, waited) = {
            let ask = std::pin::pin!(self.replies(ctx, &early));
            together(call, ask).await
        };
        let mut done = match result {
            Ok(done) => done,
            Err(error) => {
                // No text reached the run, so its next try can get one.
                for pick in &early {
                    self.book.forget(run, pick);
                }
                return Err(error);
            }
        };
        let count = early.len();
        let value = output(&mut done);
        let mut picks: Vec<(Pick, Reply)> = early.into_iter().zip(replies).collect();
        let outcome = moves::outcome(value);
        let mut waited = waited;
        if outcome.is_some() {
            seen.outcome = outcome.as_ref();
            self.book.aims(&seen);
            let late = self.book.picks(&seen, count);
            let started = Instant::now();
            let replies = self.replies(ctx, &late).await;
            waited += started.elapsed();
            picks.extend(late.into_iter().zip(replies));
        }
        self.book.add(run, tool, value, picks, waited);
        Ok(done)
    }

    /// The reply of each pick, all asked at once. The questions stay in this
    /// task, so a server gets the trace and the session of the call.
    async fn replies(&self, ctx: &ToolContext, picks: &[Pick]) -> Vec<Reply> {
        futures_util::future::join_all(picks.iter().map(|pick| self.book.reply(ctx, pick))).await
    }
}

/// Runs `call` and `ask` side by side. A call that fails does not wait for
/// the answers. Returns how long the call waited for them after it ended.
async fn together<T, R: Default>(
    mut call: impl Future<Output = Result<T, AgentError>> + Unpin,
    mut ask: impl Future<Output = R> + Unpin,
) -> (Result<T, AgentError>, R, Duration) {
    tokio::select! {
        // An answer that is ready costs no wait, so it goes first.
        biased;
        reply = &mut ask => (call.await, reply, Duration::ZERO),
        result = &mut call => {
            if result.is_err() {
                return (result, R::default(), Duration::ZERO);
            }
            let ended = Instant::now();
            let reply = ask.await;
            (result, reply, ended.elapsed())
        }
    }
}

impl Tool for Reflexed {
    fn labels(&self) -> &[String] {
        &self.labels
    }

    crate::tools::forward_tool!(but labels);

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        let call = self.inner.execute(input.clone(), ctx);
        Box::pin(self.around(input, ctx, call, |value| value))
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        // The undo of the inner tool goes on as it is.
        let call = self.inner.execute_effect(input.clone(), ctx);
        Box::pin(self.around(input, ctx, call, |done| &mut done.output))
    }

    /// A question about an earlier call is no new move, so it gets no text.
    fn reconcile<'a>(
        &'a self,
        input: Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.inner.reconcile(input, capture, ctx)
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.inner.compensate(token, ctx)
    }
}

/// The policy `inner`, which also tells `book` of each skill that a run
/// loads. The engine owns `load_skill`, so no wrapper of a tool sees it.
#[derive(Debug)]
pub struct Loads {
    /// The policy that decides.
    pub inner: Arc<dyn ToolPolicy>,
    /// The book that counts the loads.
    pub book: Arc<Book>,
}

impl Loads {
    /// `policy` with the loads told to `book`, when there is one.
    pub fn wrap(policy: Arc<dyn ToolPolicy>, book: Option<Arc<Book>>) -> Arc<dyn ToolPolicy> {
        match book {
            Some(book) => Arc::new(Self {
                inner: policy,
                book,
            }),
            None => policy,
        }
    }
}

impl ToolPolicy for Loads {
    fn decide<'a>(
        &'a self,
        call: &'a ToolCall,
        tool: Option<&'a dyn Tool>,
        info: &'a RunInfo,
    ) -> BoxFuture<'a, ToolDecision> {
        Box::pin(async move {
            let decision = self.inner.decide(call, tool, info).await;
            if call.name.as_str() == autumn_harvest_agent::skill::LOAD_SKILL_TOOL
                && matches!(decision, ToolDecision::Allow)
                && let Some(skill) = call.arguments["name"].as_str()
            {
                self.book.loaded(info.run_id.as_str(), skill);
            }
            decision
        })
    }
}

#[cfg(test)]
mod tests;
