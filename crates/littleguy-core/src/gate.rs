//! The context gate (ADR `a-gate-picks-the-context`).
//!
//! A gate is a "smart if". Before an op, it asks one yes or no question
//! for each piece of context that the assistant could read, and answers
//! each with a probability. The daemon names the pieces that pass in one
//! line at the head of the message. The skills and the catalog tools are
//! the first pieces.
//!
//! The idea comes from arXiv 2612.10543 (gwSkills). An agent with a large
//! skill library loads the right skill less and less often. A fast
//! decision model that answers one question per skill before the session,
//! and one line that names the skills it picks, brings the loading back.
//!
//! This module holds what every crate shares: the [`Gate`] trait, the
//! questions, the pick kernel that Verus proves, and [`WordsGate`], a gate
//! with no network. The model gates live in `littleguy-models`.

use std::fmt::Debug;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::model::BoxFuture;

/// The head of the gate line in a message. The pages and the answer lookup
/// remove the line, as they remove the clock line
/// ([`crate::clock::unstamped`]).
pub const GATE_MARK: &str = "[littleguy context]";

/// A sure yes, in thousandths. A probability is a whole number of
/// thousandths from 0 to [`SURE`], so the kernel needs no float.
pub const SURE: u16 = 1000;

/// What a question asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A skill that `load_skill` reads.
    Skill,
    /// A catalog tool that `execute_tool` calls.
    Tool,
    /// A hit of `recall` (ADR `recall-drops-what-does-not-fit`). It never
    /// goes into the gate line: the recall tool asks about its own hits.
    Recall,
    /// A procedure written for the task of the message (ADR
    /// `a-metaskill-writes-the-skill`). It has no pieces: only its need is
    /// asked, and a yes writes a task skill. It never goes into the gate
    /// line.
    Procedure,
}

impl Kind {
    /// The word for the kind in a question.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Tool => "tool",
            Self::Recall => "memory",
            Self::Procedure => "procedure",
        }
    }
}

/// One piece of context that a gate can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// What the piece is.
    pub kind: Kind,
    /// The name that the assistant reads it by.
    pub name: String,
    /// What the piece is for: the description of a skill or the summary
    /// of a tool.
    pub about: String,
    /// The group of the piece, such as the `category` of a skill.
    pub group: Option<String>,
}

/// One yes or no question of a request. The coarse questions come first,
/// then one question for each piece (ADR `a-gate-picks-the-context`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Does the message need a piece of this kind at all?
    Need(Kind),
    /// Does the message need a piece of this group?
    Group(Kind, String),
    /// Does the piece at this position fit the message?
    Piece(usize),
}

impl Ask {
    /// The question that a model gate asks about the message.
    #[must_use]
    pub fn text(&self, questions: &[Question]) -> String {
        match self {
            Self::Need(Kind::Procedure) => String::from(
                "Is this message a task with several steps, one that a written procedure \
                 would help the assistant to do well?",
            ),
            Self::Need(kind) => format!(
                "Does the assistant need a {} to answer this message well?",
                kind.word()
            ),
            Self::Group(kind, group) => format!(
                "Does the assistant need a {} about `{group}` to answer this message well?",
                kind.word()
            ),
            Self::Piece(index) => questions.get(*index).map_or_else(String::new, |piece| {
                let kind = piece.kind.word();
                format!(
                    "Would the {kind} `{}` help the assistant to answer this message? \
                     The {kind} says: {}",
                    piece.name, piece.about
                )
            }),
        }
    }
}

/// The questions of one request for `questions`: with `coarse`, one for
/// each kind and one for each group, then one for each piece.
#[must_use]
pub fn asks(questions: &[Question], coarse: bool) -> Vec<Ask> {
    let mut out = Vec::new();
    if coarse {
        let mut kinds: Vec<Kind> = questions.iter().map(|piece| piece.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        out.extend(kinds.into_iter().map(Ask::Need));
        let mut groups: Vec<(Kind, String)> = questions
            .iter()
            .filter_map(|piece| piece.group.clone().map(|group| (piece.kind, group)))
            .collect();
        groups.sort_unstable();
        groups.dedup();
        out.extend(
            groups
                .into_iter()
                .map(|(kind, group)| Ask::Group(kind, group)),
        );
    }
    out.extend((0..questions.len()).map(Ask::Piece));
    out
}

/// Answers one yes or no question for each ask.
pub trait Gate: Send + Sync + Debug {
    /// The name of the gate, for the log.
    fn name(&self) -> &str;

    /// Whether the gate answers coarse questions. A gate that cannot
    /// leaves each kind and group open.
    fn coarse(&self) -> bool {
        true
    }

    /// One probability for each ask, in thousandths, in the order of
    /// `asks`, and the model that answered. `state` is the message, and
    /// each [`Ask::Piece`] points into `questions`.
    ///
    /// # Errors
    ///
    /// Returns an error when the gate cannot answer. The op then goes on
    /// with no gate line.
    fn ask<'a>(
        &'a self,
        state: &'a str,
        asks: &'a [Ask],
        questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, AgentError>>;
}

/// What a gate answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    /// One probability for each ask, in thousandths.
    pub scores: Vec<u16>,
    /// The model that answered, such as `jev-1.14.0`. An alias such as
    /// `jev-latest` moves, so the answer names the real version.
    pub model: String,
}

/// The bounds of a pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The probability that a piece needs, in thousandths.
    pub threshold: u16,
    /// The most pieces of each kind.
    pub max: usize,
    /// The pieces of each kind that pass even under the threshold.
    pub at_least: usize,
}

/// The score of a piece whose kind or group is `open` or not. A closed
/// piece stays under `threshold`, and keeps its order among the closed
/// pieces up to that bound.
#[must_use]
pub const fn damped(p: u16, open: bool, threshold: u16) -> u16 {
    // mirror-begin damped
    if open || p < threshold {
        p
    } else if threshold > 0 {
        threshold - 1
    } else {
        0
    }
    // mirror-end damped
}

/// The positions in `questions` of the pieces that pass, by kind and then
/// best first. `scores` answers `asks` one for one.
#[must_use]
pub fn choose(questions: &[Question], asks: &[Ask], scores: &[u16], limits: Limits) -> Vec<usize> {
    let score_of = |wanted: &Ask| {
        asks.iter()
            .position(|ask| ask == wanted)
            .and_then(|at| scores.get(at).copied())
    };
    let passes = |wanted: &Ask| score_of(wanted).is_none_or(|p| p >= limits.threshold);
    let mut kinds: Vec<Kind> = questions.iter().map(|piece| piece.kind).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let mut out = Vec::new();
    for kind in kinds {
        let need = passes(&Ask::Need(kind));
        let mut members: Vec<usize> = (0..questions.len())
            .filter(|&index| questions[index].kind == kind)
            .collect();
        // A closed kind or group damps each piece to one score. The pick
        // sorts stably, so this order by the raw score breaks those ties
        // by relevance, not by the order of the library.
        members.sort_by_key(|&index| std::cmp::Reverse(score_of(&Ask::Piece(index)).unwrap_or(0)));
        let effective: Vec<u16> = members
            .iter()
            .map(|&index| {
                let group = questions[index]
                    .group
                    .as_ref()
                    .is_none_or(|group| passes(&Ask::Group(kind, group.clone())));
                let p = score_of(&Ask::Piece(index)).unwrap_or(0);
                damped(p, need && group, limits.threshold)
            })
            .collect();
        out.extend(
            pick(&effective, limits.threshold, limits.max, limits.at_least)
                .into_iter()
                .map(|at| members[at]),
        );
    }
    out
}

/// Whether the answer to [`Ask::Need`] of `kind` reaches `threshold`.
/// A need that `asks` does not hold is a no, so a gate that asks no coarse
/// question never says yes to [`Kind::Procedure`].
#[must_use]
pub fn needs(kind: Kind, asks: &[Ask], scores: &[u16], threshold: u16) -> bool {
    asks.iter()
        .position(|ask| *ask == Ask::Need(kind))
        .and_then(|at| scores.get(at))
        .is_some_and(|&p| p >= threshold)
}

/// `p` in thousandths. A value out of range is clamped, and a value that
/// is not a number is a sure no.
#[must_use]
pub fn thousandths(p: f64) -> u16 {
    if p.is_nan() {
        return 0;
    }
    let clamped = p.clamp(0.0, 1.0) * f64::from(SURE);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is clamped to 0..=1000 before the cast"
    )]
    let whole = clamped.round() as u16;
    whole
}

/// Whether the piece at `rank` passes. `rank` counts from 0, best first.
/// A piece passes when it is inside the first `max`, and its probability
/// `p` reaches `threshold`, or it is inside the first `at_least`.
#[must_use]
pub const fn takes(rank: usize, p: u16, threshold: u16, max: usize, at_least: usize) -> bool {
    // mirror-begin takes
    rank < max && (p >= threshold || rank < at_least)
    // mirror-end takes
}

/// The positions of the pieces that pass, best first.
///
/// The pieces go in order of their probability, high to low. Pieces with
/// equal probabilities keep their order. [`takes`] then decides each one
/// by its rank. So the result is never longer than `max`, and each piece
/// past the first `at_least` reaches `threshold`.
#[must_use]
pub fn pick(scores: &[u16], threshold: u16, max: usize, at_least: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    // A stable sort keeps the order between equal scores.
    order.sort_by_key(|&index| std::cmp::Reverse(scores[index]));
    order
        .into_iter()
        .enumerate()
        .filter(|&(rank, index)| takes(rank, scores[index], threshold, max, at_least))
        .map(|(_, index)| index)
        .collect()
}

/// The thousandths of each point of a [`WordsGate`] score. Two points,
/// such as one word of the name, reach a threshold of one half.
pub const WORD_POINT: u16 = 250;

/// The fewest characters of a message word that matches the text about a
/// piece. Shorter words, such as "the" and "with", are in most texts.
pub const MIN_ABOUT_WORD: usize = 5;

/// A gate with no network and no model.
///
/// It counts the words that the message shares with each piece: two points for a word of the name, one
/// for a long word of the text about it. It is the stand-in of a model
/// gate for tests and for an owner with no key. It is the deterministic
/// rule that a model gate replaces, so it misses each piece whose words
/// differ from the message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WordsGate;

impl WordsGate {
    /// The score of each question, in thousandths.
    #[must_use]
    pub fn scores(state: &str, questions: &[Question]) -> Vec<u16> {
        let words: Vec<String> = state
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .filter(|word| word.chars().count() >= crate::catalog::MIN_TEXT_WORD)
            .map(str::to_lowercase)
            .collect();
        questions
            .iter()
            .map(|question| {
                let name = question.name.to_lowercase();
                let about = question.about.to_lowercase();
                let points: usize = words
                    .iter()
                    .map(|word| {
                        2 * usize::from(name.contains(word.as_str()))
                            + usize::from(
                                word.chars().count() >= MIN_ABOUT_WORD
                                    && about.contains(word.as_str()),
                            )
                    })
                    .sum();
                u16::try_from(points)
                    .unwrap_or(u16::MAX)
                    .saturating_mul(WORD_POINT)
                    .min(SURE)
            })
            .collect()
    }
}

impl Gate for WordsGate {
    fn name(&self) -> &'static str {
        "words"
    }

    fn coarse(&self) -> bool {
        false
    }

    fn ask<'a>(
        &'a self,
        state: &'a str,
        asks: &'a [Ask],
        questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, AgentError>> {
        Box::pin(async move {
            let scores = Self::scores(state, questions);
            Ok(Answers {
                scores: asks
                    .iter()
                    .map(|ask| match ask {
                        Ask::Piece(index) => scores.get(*index).copied().unwrap_or(0),
                        Ask::Need(_) | Ask::Group(..) => SURE,
                    })
                    .collect(),
                model: String::from("words"),
            })
        })
    }
}

/// The gate line of the picked pieces, or `None` when no piece passed.
/// The line names the skills first, then the tools, each in the order of
/// `picked`.
#[must_use]
pub fn line(picked: &[&Question]) -> Option<String> {
    fits(picked, "this message").map(|names| format!("{GATE_MARK} {names}"))
}

/// What a tick reads beside a piece of its work, such as a due goal: the
/// words of [`line`], with no mark (ADR `a-tick-asks-the-gate-too`). `None`
/// when no piece passed.
#[must_use]
pub fn work_line(picked: &[&Question]) -> Option<String> {
    fits(picked, "this work")
}

/// The names of the picked pieces that fit `what`, and how to read each.
fn fits(picked: &[&Question], what: &str) -> Option<String> {
    let names = |kind: Kind| {
        picked
            .iter()
            .filter(|question| question.kind == kind)
            .map(|question| format!("`{}`", question.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let skills = names(Kind::Skill);
    let tools = names(Kind::Tool);
    let mut parts = Vec::new();
    if !skills.is_empty() {
        parts.push(format!(
            "Skills that fit {what}: {skills}. Read each with `load_skill` before you start."
        ));
    }
    if !tools.is_empty() {
        parts.push(format!(
            "Tools that fit {what}: {tools}. Read each with `describe_tool`, then call it with `execute_tool`."
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn question(kind: Kind, name: &str, about: &str) -> Question {
        Question {
            kind,
            name: name.to_owned(),
            about: about.to_owned(),
            group: None,
        }
    }

    fn grouped(name: &str, group: &str) -> Question {
        Question {
            group: Some(group.to_owned()),
            ..question(Kind::Skill, name, "x")
        }
    }

    const LIMITS: Limits = Limits {
        threshold: 500,
        max: 4,
        at_least: 0,
    };

    #[test]
    fn the_pick_keeps_four_over_the_threshold_best_first() {
        let scores = [100, 900, 500, 499, 700, 950, 600];
        assert_eq!(pick(&scores, 500, 4, 0), [5, 1, 4, 6]);
        assert_eq!(pick(&scores, 500, 10, 0), [5, 1, 4, 6, 2]);
    }

    #[test]
    fn with_no_pass_the_pick_names_none_or_the_floor() {
        let scores = [100, 300, 200];
        assert_eq!(pick(&scores, 500, 4, 0), Vec::<usize>::new());
        // The paper names the two best when none passes.
        assert_eq!(pick(&scores, 500, 4, 2), [1, 2]);
        assert_eq!(pick(&scores, 500, 1, 2), [1]);
        assert_eq!(pick(&[], 500, 4, 2), Vec::<usize>::new());
    }

    #[test]
    fn equal_scores_keep_their_order() {
        assert_eq!(pick(&[600, 600, 600], 500, 2, 0), [0, 1]);
    }

    #[test]
    fn a_probability_becomes_thousandths() {
        assert_eq!(thousandths(0.5), 500);
        assert_eq!(thousandths(0.98), 980);
        assert_eq!(thousandths(1.7), SURE);
        assert_eq!(thousandths(-0.2), 0);
        assert_eq!(thousandths(f64::NAN), 0);
    }

    #[test]
    fn the_line_names_skills_then_tools() {
        let skill = question(Kind::Skill, "triage-inbox", "Sort the inbox.");
        let tool = question(Kind::Tool, "gmail", "Read mail.");
        let line = line(&[&tool, &skill]).unwrap();
        assert!(line.starts_with(GATE_MARK));
        let skills = line.find("`triage-inbox`").unwrap();
        let tools = line.find("`gmail`").unwrap();
        assert!(skills < tools);
        assert!(line.contains("load_skill") && line.contains("execute_tool"));
        assert!(!line.contains('\n'));
        assert_eq!(super::line(&[]), None);
    }

    #[test]
    fn the_work_line_names_the_work_with_no_mark() {
        let line = work_line(&[&question(Kind::Skill, "triage-inbox", "Sorts mail.")]).unwrap();
        assert!(line.starts_with("Skills that fit this work: `triage-inbox`."));
        assert!(line.contains("load_skill"));
        assert_eq!(work_line(&[]), None);
    }

    #[test]
    fn the_words_gate_finds_a_name_and_long_words() {
        let questions = [
            question(Kind::Skill, "triage-inbox", "How Mark sorts his mail."),
            question(
                Kind::Skill,
                "surrogate",
                "Build a waveform surrogate model.",
            ),
            question(Kind::Tool, "calendar", "Read the events of the week."),
        ];
        let scores = WordsGate::scores("Please triage my inbox for the week", &questions);
        assert_eq!(scores[0], SURE);
        assert_eq!(scores[1], 0);
        // "week" is short, so the text about the calendar does not match.
        assert_eq!(scores[2], 0);
        // Two long words of the text make two points.
        let scores = WordsGate::scores("fit a waveform model", &questions);
        assert_eq!(scores[1], 2 * WORD_POINT);
    }

    #[test]
    fn each_ask_has_its_question() {
        let questions = [question(Kind::Tool, "gmail", "Read mail.")];
        let text = Ask::Piece(0).text(&questions);
        assert!(text.contains("tool `gmail`") && text.ends_with("Read mail."));
        assert!(
            Ask::Need(Kind::Skill)
                .text(&questions)
                .contains("need a skill")
        );
        assert!(
            Ask::Group(Kind::Skill, String::from("mail"))
                .text(&questions)
                .contains("skill about `mail`")
        );
        assert_eq!(Ask::Piece(9).text(&questions), "");
        assert!(
            Ask::Need(Kind::Procedure)
                .text(&questions)
                .contains("task with several steps")
        );
    }

    #[test]
    fn a_procedure_need_is_read_alone_and_names_no_piece() {
        let questions = [question(Kind::Skill, "triage-inbox", "Sort the inbox.")];
        let mut asked = asks(&questions, true);
        asked.push(Ask::Need(Kind::Procedure));
        let scores = [900, 900, 800];
        assert!(needs(Kind::Procedure, &asked, &scores, 500));
        assert!(!needs(Kind::Procedure, &asked, &[900, 900, 400], 500));
        // A need that was not asked is a no.
        assert!(!needs(Kind::Procedure, &asks(&questions, true), &scores, 0));
        let limits = Limits {
            threshold: 500,
            max: 4,
            at_least: 0,
        };
        let named = choose(&questions, &asked, &scores, limits);
        assert_eq!(named, [0]);
        let line = line(&[&questions[0]]).unwrap();
        assert!(!line.contains("procedure"), "{line}");
    }

    #[test]
    fn the_coarse_asks_come_first_once_each() {
        let questions = [
            grouped("a", "mail"),
            grouped("b", "mail"),
            question(Kind::Tool, "t", "x"),
            grouped("c", "code"),
        ];
        assert_eq!(
            asks(&questions, true),
            [
                Ask::Need(Kind::Skill),
                Ask::Need(Kind::Tool),
                Ask::Group(Kind::Skill, String::from("code")),
                Ask::Group(Kind::Skill, String::from("mail")),
                Ask::Piece(0),
                Ask::Piece(1),
                Ask::Piece(2),
                Ask::Piece(3),
            ]
        );
        assert_eq!(asks(&questions, false).len(), 4);
    }

    #[test]
    fn a_closed_kind_or_group_names_nothing() {
        let questions = [
            grouped("a", "mail"),
            grouped("b", "code"),
            question(Kind::Tool, "t", "x"),
        ];
        let asks = asks(&questions, true);
        // Need skill, need tool, group code, group mail, then a, b, t.
        let scores = [900, 100, 900, 200, 950, 800, 990];
        assert_eq!(choose(&questions, &asks, &scores, LIMITS), [1]);
        // With a floor, the closed pieces still name the best one.
        let floor = Limits {
            at_least: 1,
            ..LIMITS
        };
        assert_eq!(choose(&questions, &asks, &scores, floor), [1, 2]);
        // With no coarse asks, every kind and group is open.
        let flat = super::asks(&questions, false);
        assert_eq!(
            choose(&questions, &flat, &[950, 800, 990], LIMITS),
            [0, 1, 2]
        );
    }

    #[test]
    fn the_floor_of_a_closed_kind_takes_the_most_relevant_piece() {
        let questions = [
            question(Kind::Skill, "a", "x"),
            question(Kind::Skill, "b", "x"),
        ];
        let asks = asks(&questions, true);
        // Need skill is closed, so both pieces damp to one score.
        let scores = [100, 600, 990];
        let floor = Limits {
            at_least: 1,
            ..LIMITS
        };
        assert_eq!(choose(&questions, &asks, &scores, floor), [1]);
    }

    #[test]
    fn a_damped_score_stays_under_the_threshold() {
        assert_eq!(damped(900, true, 500), 900);
        assert_eq!(damped(900, false, 500), 499);
        assert_eq!(damped(300, false, 500), 300);
        assert_eq!(damped(900, false, 0), 0);
    }

    #[tokio::test]
    async fn the_words_gate_answers_each_ask() {
        let questions = [question(Kind::Skill, "triage-inbox", "x")];
        let gate = WordsGate;
        assert_eq!(gate.name(), "words");
        assert!(!gate.coarse());
        let asks = [Ask::Need(Kind::Skill), Ask::Piece(0)];
        let answers = gate.ask("triage inbox", &asks, &questions).await.unwrap();
        assert_eq!(answers.scores, [SURE, SURE]);
        assert_eq!(answers.model, "words");
    }

    proptest! {
        #[test]
        fn the_pick_obeys_its_bounds(
            scores in prop::collection::vec(0u16..=SURE, 0..40),
            threshold in 0u16..=SURE,
            max in 0usize..8,
            at_least in 0usize..4,
        ) {
            let picked = pick(&scores, threshold, max, at_least);
            prop_assert!(picked.len() <= max);
            prop_assert!(picked.len() >= at_least.min(max).min(scores.len()));
            for (rank, &index) in picked.iter().enumerate() {
                if rank >= at_least {
                    prop_assert!(scores[index] >= threshold);
                }
            }
            for pair in picked.windows(2) {
                prop_assert!(scores[pair[0]] >= scores[pair[1]]);
            }
            // No piece left out beats a picked one past the floor.
            let passing = scores.iter().filter(|&&p| p >= threshold).count();
            prop_assert!(picked.len() >= passing.min(max));
        }
    }
}
