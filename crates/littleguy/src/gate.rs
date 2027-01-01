//! The context gate of the daemon (ADR `a-gate-picks-the-context`).
//!
//! Before each message op, the daemon lists the pieces of context that the
//! run could read: each skill of the skills folder and each catalog tool.
//! It asks the gate of `[gate]` one question for each, coarse to fine, in
//! one request. The pieces that pass go into one line under the clock line
//! of the message. The line names them, so the model reads a skill with
//! `load_skill` without a `discover_skills` round.
//!
//! After the op, the daemon records which pieces the line named and which
//! ones the run loaded, in `gate_log`. It records the loads with no gate
//! too. So an owner can see the load rate of each skill.
//!
//! A tick has no message. Its gate asks about each piece of work that it
//! reads from its plans ([`work`], ADR `a-tick-asks-the-gate-too`).
//!
//! A gate never blocks a message. A gate that fails or runs past
//! `timeout_ms` names nothing, and the op goes on.

use std::sync::Arc;

use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
use littleguy_core::MessageId;
use littleguy_core::config::{GateBackend, GateConfig};
use littleguy_core::gate::{self, Gate, Kind, Limits, Question};
use littleguy_stores::gate_log::Load;

/// The fingerprint of the rows of an op with no gate.
pub const NO_GATE: &str = "off";

/// The tool that reads a skill.
const LOAD_SKILL: &str = autumn_harvest_agent::skill::LOAD_SKILL_TOOL;

/// The gate of `config`, or `None` when the gate needs a key that the house
/// keys do not hold.
#[must_use]
pub fn build(config: &GateConfig, key: impl Fn(&str) -> Option<String>) -> Option<Arc<dyn Gate>> {
    match &config.backend {
        GateBackend::Words => Some(Arc::new(gate::WordsGate)),
        GateBackend::Jev {
            url,
            model,
            key_env,
        } => {
            let Some(key) = key(key_env).filter(|key| !key.trim().is_empty()) else {
                tracing::warn!(key_env, "the context gate has no key, so it names nothing");
                return None;
            };
            Some(Arc::new(littleguy_models::JevGate::new(
                url,
                model.clone(),
                key,
            )))
        }
    }
}

/// The questions about the skills of `skills` and the catalog tools of
/// `tools`, as `config` picks the kinds. A missing list adds nothing.
#[must_use]
pub fn questions(
    config: &GateConfig,
    skills: &[crate::skills::Skill],
    tools: &[(String, String)],
) -> Vec<Question> {
    let mut out = Vec::new();
    if config.picks(Kind::Skill) {
        out.extend(skills.iter().map(|skill| Question {
            kind: Kind::Skill,
            name: skill.name.clone(),
            about: skill.description.clone(),
            group: skill.category.clone(),
        }));
    }
    if config.picks(Kind::Tool) {
        out.extend(tools.iter().map(|(name, about)| Question {
            kind: Kind::Tool,
            name: name.clone(),
            about: about.clone(),
            group: None,
        }));
    }
    out
}

/// The fingerprint of a routing: the gate, the model that answered, the
/// bounds of `config` and the pieces offered. A change of any of them
/// starts a new measure in `gate_log`.
#[must_use]
pub fn fingerprint(gate: &str, model: &str, config: &GateConfig, questions: &[Question]) -> String {
    let mut offered: Vec<String> = questions
        .iter()
        .map(|piece| {
            format!(
                "{}:{}:{}",
                piece.kind.word(),
                piece.name,
                piece.group.as_deref().unwrap_or("")
            )
        })
        .collect();
    offered.sort();
    let digest = crate::fnv::fnv1a(&offered.join("\n"));
    format!(
        "{gate}/{model}/t{}/m{}/a{}/{digest:016x}",
        config.threshold, config.max, config.at_least
    )
}

/// What the gate did for one op.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Routed {
    /// The line for the head of the message, or `None` when no piece
    /// passed.
    pub line: Option<String>,
    /// Each piece and its probability, in the order of the questions.
    pub scored: Vec<(Question, u16)>,
    /// The positions in `scored` of the pieces that the line names.
    pub named: Vec<usize>,
    /// The routing fingerprint, or [`NO_GATE`].
    pub fingerprint: String,
    /// Whether the gate said that the message is a task with steps (ADR
    /// `a-metaskill-writes-the-skill`). It is `false` when it was not
    /// asked.
    pub procedure: bool,
}

impl Routed {
    /// Whether the line names a skill. A named kept skill wins over a task
    /// skill.
    #[must_use]
    pub fn names_a_skill(&self) -> bool {
        self.named
            .iter()
            .filter_map(|&at| self.scored.get(at))
            .any(|(piece, _)| piece.kind == Kind::Skill)
    }
}

impl Routed {
    /// The pieces that the gate named, best first.
    #[must_use]
    pub fn picked(&self) -> Vec<&Question> {
        self.named
            .iter()
            .filter_map(|&at| self.scored.get(at))
            .map(|(piece, _)| piece)
            .collect()
    }

    /// The name and the probability of each piece that the gate named.
    #[must_use]
    pub fn names(&self) -> Vec<(&str, u16)> {
        self.named
            .iter()
            .filter_map(|&at| self.scored.get(at))
            .map(|(piece, p)| (piece.name.as_str(), *p))
            .collect()
    }

    /// The routing of an op with no gate.
    #[must_use]
    pub fn none() -> Self {
        Self {
            fingerprint: NO_GATE.to_owned(),
            ..Self::default()
        }
    }
}

/// Asks `gate` about `text`. With `procedure`, it also asks whether the
/// message is a task with steps, when the gate asks coarse questions. A
/// gate that fails or runs past the timeout of `config` names nothing.
pub async fn route(
    gate: &dyn Gate,
    config: &GateConfig,
    text: &str,
    questions: Vec<Question>,
    procedure: bool,
) -> Routed {
    // A gate that answers no coarse question cannot judge a task, and the
    // words gate answers every need with a sure yes.
    let procedure = procedure && gate.coarse();
    if questions.is_empty() && !procedure {
        return Routed::none();
    }
    let mut asks = gate::asks(&questions, gate.coarse());
    if procedure {
        asks.push(gate::Ask::Need(Kind::Procedure));
    }
    let answered = tokio::time::timeout(config.timeout, gate.ask(text, &asks, &questions)).await;
    let answers = match answered {
        Ok(Ok(answers)) if answers.scores.len() == asks.len() => answers,
        Ok(Ok(answers)) => {
            tracing::warn!(
                asked = asks.len(),
                answered = answers.scores.len(),
                "the context gate answered another count, so it names nothing"
            );
            return Routed::none();
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, gate = gate.name(), "the context gate failed, so it names nothing");
            return Routed::none();
        }
        Err(_) => {
            tracing::warn!(
                gate = gate.name(),
                "the context gate ran late, so it names nothing"
            );
            return Routed::none();
        }
    };
    let limits = Limits {
        threshold: config.threshold,
        max: config.max,
        at_least: config.at_least,
    };
    let named = gate::choose(&questions, &asks, &answers.scores, limits);
    let procedure = gate::needs(Kind::Procedure, &asks, &answers.scores, config.threshold);
    let line = gate::line(&named.iter().map(|&at| &questions[at]).collect::<Vec<_>>());
    let fingerprint = fingerprint(gate.name(), &answers.model, config, &questions);
    let scored = questions
        .into_iter()
        .enumerate()
        .map(|(at, piece)| {
            let p = asks
                .iter()
                .position(|ask| *ask == gate::Ask::Piece(at))
                .and_then(|slot| answers.scores.get(slot).copied())
                .unwrap_or(0);
            (piece, p)
        })
        .collect();
    Routed {
        line,
        scored,
        named,
        fingerprint,
        procedure,
    }
}

/// The pieces that the op loaded: each skill that a `load_skill` call
/// named, and each call of a tool of `catalog`, in the messages of
/// `op`. A piece counts once.
#[must_use]
pub fn loaded(op: &[ChatMessage], catalog: &[String]) -> Vec<(Kind, String)> {
    let mut out: Vec<(Kind, String)> = op
        .iter()
        .filter(|message| message.role == ChatRole::Assistant)
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::ToolCall {
                name, arguments, ..
            } if name == LOAD_SKILL => arguments
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(|skill| (Kind::Skill, skill.to_owned())),
            ContentPart::ToolCall { name, .. } if catalog.contains(name) => {
                Some((Kind::Tool, name.clone()))
            }
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The messages of the op that `asked` opened: from the last user message
/// whose text is `asked`, up to the next user message. The note of an undo
/// is part of the op. An op that the transcript does not hold has no
/// messages.
#[must_use]
pub fn op_messages<'a>(transcript: &'a [ChatMessage], asked: &str) -> &'a [ChatMessage] {
    let asked = littleguy_core::clock::unstamped(asked.trim()).trim();
    transcript
        .iter()
        .rposition(|message| {
            message.role == ChatRole::User
                && message.content.iter().any(|part| {
                    matches!(part, ContentPart::Text(text)
                        if littleguy_core::clock::unstamped(text.trim()).trim() == asked)
                })
        })
        // A tick can run after the op in the same drive. The op ends at the
        // next user message, so a tick load is not counted.
        .map_or(&[], |start| op_from(transcript, start))
}

/// The messages of the newest tick of `transcript`, up to the next user
/// message. A transcript with no tick has none.
#[must_use]
pub fn tick_messages(transcript: &[ChatMessage]) -> &[ChatMessage] {
    transcript
        .iter()
        .rposition(|message| {
            message.role == ChatRole::User
                && message.content.iter().any(
                    |part| matches!(part, ContentPart::Text(text) if crate::wake::is_tick(text)),
                )
        })
        .map_or(&[], |start| op_from(transcript, start))
}

/// The messages of `transcript` from `start` up to the next user message.
/// The note of an undo is part of the op.
fn op_from(transcript: &[ChatMessage], start: usize) -> &[ChatMessage] {
    let end = transcript[start + 1..]
        .iter()
        .position(crate::engine_note::opens_turn)
        .map_or(transcript.len(), |at| start + 1 + at);
    &transcript[start..end]
}

/// The rows of one op: each piece that the line named or that the op
/// loaded. A tick has no `message`.
#[must_use]
pub fn loads(
    routed: &Routed,
    loaded: &[(Kind, String)],
    at_ms: i64,
    message: Option<&MessageId>,
) -> Vec<Load> {
    let mut rows: Vec<Load> = routed
        .named
        .iter()
        .filter_map(|&at| routed.scored.get(at))
        .map(|(piece, p)| Load {
            at_ms,
            fingerprint: routed.fingerprint.clone(),
            kind: piece.kind.word().to_owned(),
            name: piece.name.clone(),
            p: Some(*p),
            routed: true,
            loaded: loaded.contains(&(piece.kind, piece.name.clone())),
            message: message.cloned(),
        })
        .collect();
    for (kind, name) in loaded {
        if rows
            .iter()
            .any(|row| row.kind == kind.word() && row.name == *name)
        {
            continue;
        }
        let p = routed
            .scored
            .iter()
            .find(|(piece, _)| piece.kind == *kind && piece.name == *name)
            .map(|(_, p)| *p);
        rows.push(Load {
            at_ms,
            fingerprint: routed.fingerprint.clone(),
            kind: kind.word().to_owned(),
            name: name.clone(),
            p,
            routed: false,
            loaded: true,
            message: message.cloned(),
        });
    }
    rows
}

#[cfg(test)]
mod tests;
pub mod work;
