//! The overlap of two skills (ADR `skills-consolidate-before-accept`).
//!
//! A per-trace library of skills holds many variants of one procedure, and
//! the variants make skill selection fail (SKILL-DISCO, arXiv 2606.26669).
//! Confusable skills share behavior, not words (arXiv 2601.04748). So the
//! overlap reads what a skill does: the tools of its steps, in order, and
//! the tools that the turn which drafted it called. Titles, descriptions
//! and embeddings do not count.
//!
//! The score runs from 0 to [`FULL`]. It is the mean of these parts:
//!
//! - the longest common subsequence of the step tool lists, over the
//!   longer list;
//! - the Jaccard index of the tools named in the steps;
//! - the Jaccard index of the two traces, when both have one.
//!
//! The score is pure and deterministic, and it is symmetric. zerg keeps a
//! copy of it, so `tests/fixtures/skill_overlap.json` pins its values for
//! both repositories.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// The score of two skills that do the same thing.
pub const FULL: u32 = 1000;

/// The most steps of one record.
pub const MAX_STEPS: usize = 20;

/// The most tools that one step names.
pub const MAX_STEP_TOOLS: usize = 8;

/// The most characters of one text field of a record.
pub const MAX_FIELD_CHARS: usize = 500;

/// The most tool calls of a trace that the score reads.
pub const MAX_TRACE: usize = 200;

/// One step of a procedure: what it does, and the tools it calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// What the step does, such as "fetch the failing run".
    pub verb: String,
    /// The tools that the step calls, by catalog name. A step that only
    /// thinks names none.
    #[serde(default)]
    pub tools: Vec<String>,
}

/// The structure of a skill, beside its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// When the skill applies, in one sentence.
    pub trigger: String,
    /// The steps of the procedure, in order.
    pub steps: Vec<Step>,
    /// How the agent knows that it worked.
    pub check: String,
    /// When not to use the skill.
    pub boundary: String,
}

/// A skill as the score reads it: its record and the tool calls of the
/// turn that drafted it. A skill with no known turn has an empty trace.
#[derive(Debug, Clone, Copy)]
pub struct Sided<'a> {
    /// The record.
    pub record: &'a Record,
    /// The tool calls of the drafting turn, in order.
    pub trace: &'a [String],
}

/// Why `record` is refused, or `None` when it is valid.
#[must_use]
pub fn refusal(record: &Record) -> Option<String> {
    let texts = [
        ("trigger", record.trigger.as_str()),
        ("check", record.check.as_str()),
        ("boundary", record.boundary.as_str()),
    ];
    for (field, text) in texts {
        if text.trim().is_empty() {
            return Some(format!("the record needs a `{field}`"));
        }
        if text.chars().count() > MAX_FIELD_CHARS {
            return Some(format!(
                "the `{field}` of the record has more than {MAX_FIELD_CHARS} characters"
            ));
        }
    }
    if record.steps.is_empty() || record.steps.len() > MAX_STEPS {
        return Some(format!("the record needs 1 to {MAX_STEPS} steps"));
    }
    for (at, step) in record.steps.iter().enumerate() {
        let number = at + 1;
        if step.verb.trim().is_empty() {
            return Some(format!("step {number} of the record needs a `verb`"));
        }
        if step.verb.chars().count() > MAX_FIELD_CHARS {
            return Some(format!(
                "the `verb` of step {number} has more than {MAX_FIELD_CHARS} characters"
            ));
        }
        if step.tools.len() > MAX_STEP_TOOLS {
            return Some(format!(
                "step {number} names more than {MAX_STEP_TOOLS} tools"
            ));
        }
        if step.tools.iter().any(|tool| tool.trim().is_empty()) {
            return Some(format!("step {number} names an empty tool"));
        }
    }
    None
}

/// The first tool of `record` that `known` does not hold, with the number
/// of its step. The score compares tools by name, so a name that no tool
/// has lowers the score of two skills that do the same thing.
#[must_use]
pub fn unknown_tool(record: &Record, known: impl Fn(&str) -> bool) -> Option<(usize, &str)> {
    record.steps.iter().enumerate().find_map(|(at, step)| {
        step.tools
            .iter()
            .map(|tool| tool.trim())
            .find(|tool| !known(tool))
            .map(|tool| (at + 1, tool))
    })
}

/// The tools of the steps of `record`, in order, one entry per call.
fn step_tools(record: &Record) -> Vec<&str> {
    record
        .steps
        .iter()
        .flat_map(|step| step.tools.iter().map(|tool| tool.trim()))
        .collect()
}

/// The length of the longest common subsequence of `a` and `b`.
fn lcs(a: &[&str], b: &[&str]) -> usize {
    let mut row = vec![0_usize; b.len() + 1];
    for left in a {
        let mut diagonal = 0;
        for (at, right) in b.iter().enumerate() {
            let above = row[at + 1];
            row[at + 1] = if left == right {
                diagonal + 1
            } else {
                above.max(row[at])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// `part / whole` in thousandths, rounded down. An empty whole is 0.
fn per_mille(part: usize, whole: usize) -> u32 {
    if whole == 0 {
        return 0;
    }
    let scaled = part.min(whole) * FULL as usize / whole;
    u32::try_from(scaled).unwrap_or(FULL)
}

/// The Jaccard index of `a` and `b` as sets, in thousandths. Two empty
/// sets share nothing that the score can see, so they score 0.
fn jaccard<'a>(a: impl IntoIterator<Item = &'a str>, b: impl IntoIterator<Item = &'a str>) -> u32 {
    let a: BTreeSet<&str> = a.into_iter().collect();
    let b: BTreeSet<&str> = b.into_iter().collect();
    per_mille(a.intersection(&b).count(), a.union(&b).count())
}

/// The first [`MAX_TRACE`] calls of `trace`, trimmed.
fn trace_of(trace: &[String]) -> Vec<&str> {
    trace
        .iter()
        .take(MAX_TRACE)
        .map(|tool| tool.trim())
        .collect()
}

/// The overlap of `a` and `b`, from 0 to [`FULL`].
#[must_use]
pub fn overlap(a: Sided<'_>, b: Sided<'_>) -> u32 {
    let (left, right) = (step_tools(a.record), step_tools(b.record));
    let sequence = per_mille(lcs(&left, &right), left.len().max(right.len()));
    let tools = jaccard(left.iter().copied(), right.iter().copied());
    let (trace_a, trace_b) = (trace_of(a.trace), trace_of(b.trace));
    if trace_a.is_empty() || trace_b.is_empty() {
        u32::midpoint(sequence, tools)
    } else {
        (sequence + tools + jaccard(trace_a, trace_b)) / 3
    }
}

/// The root of `at` in the union-find forest `root`, with path halving.
const fn find(root: &mut [usize], mut at: usize) -> usize {
    while root[at] != at {
        root[at] = root[root[at]];
        at = root[at];
    }
    at
}

/// The single-link clusters of `items` at `link`.
///
/// Two items whose overlap is at or above `link` share a cluster, and so
/// does every item linked to them through others. Each cluster lists its
/// indices in order, and the clusters come in the order of their first
/// index. An item that links to none is a cluster of one.
#[must_use]
pub fn clusters(items: &[Sided<'_>], link: u32) -> Vec<Vec<usize>> {
    let mut root: Vec<usize> = (0..items.len()).collect();
    for i in 0..items.len() {
        for j in i + 1..items.len() {
            if overlap(items[i], items[j]) >= link {
                let (a, b) = (find(&mut root, i), find(&mut root, j));
                // The lower index is the root, so the order is stable.
                root[a.max(b)] = a.min(b);
            }
        }
    }
    let mut found: Vec<Vec<usize>> = Vec::new();
    let mut slot: Vec<Option<usize>> = vec![None; items.len()];
    for at in 0..items.len() {
        let top = find(&mut root, at);
        if let Some(index) = slot[top] {
            found[index].push(at);
        } else {
            slot[top] = Some(found.len());
            found.push(vec![at]);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn clusters_link_through_a_chain_and_keep_order() {
        let a = record(&[&["a"], &["b"], &["c"]]);
        let b = record(&[&["a"], &["b"], &["c"], &["d"]]);
        let c = record(&[&["b"], &["c"], &["d"], &["e"]]);
        let far = record(&[&["mail"]]);
        let items = [
            sided(&far, &[]),
            sided(&a, &[]),
            sided(&b, &[]),
            sided(&c, &[]),
        ];
        // a-b scores 750, b-c 675 and a-c 450: c joins through b.
        assert_eq!(clusters(&items, 650), vec![vec![0], vec![1, 2, 3]]);
        assert_eq!(clusters(&items, 700), vec![vec![0], vec![1, 2], vec![3]]);
        assert_eq!(
            clusters(&items, 1000),
            vec![vec![0], vec![1], vec![2], vec![3]]
        );
        assert_eq!(clusters(&items, 0), vec![vec![0, 1, 2, 3]]);
        assert_eq!(clusters(&[], 450), Vec::<Vec<usize>>::new());
    }

    fn record(steps: &[&[&str]]) -> Record {
        Record {
            trigger: "a red CI run".to_owned(),
            steps: steps
                .iter()
                .map(|tools| Step {
                    verb: "do".to_owned(),
                    tools: tools.iter().map(|&tool| tool.to_owned()).collect(),
                })
                .collect(),
            check: "the run is green".to_owned(),
            boundary: "not for a fork".to_owned(),
        }
    }

    fn sided<'a>(record: &'a Record, trace: &'a [String]) -> Sided<'a> {
        Sided { record, trace }
    }

    #[test]
    fn a_skill_scores_full_against_itself() {
        let one = record(&[&["fetch"], &["read_file", "grep"], &["write_file"]]);
        assert_eq!(overlap(sided(&one, &[]), sided(&one, &[])), FULL);
        let trace = vec!["fetch".to_owned(), "grep".to_owned()];
        assert_eq!(overlap(sided(&one, &trace), sided(&one, &trace)), FULL);
    }

    #[test]
    fn skills_with_no_shared_tool_score_zero() {
        let one = record(&[&["fetch"], &["grep"]]);
        let two = record(&[&["send_mail"], &["wake"]]);
        assert_eq!(overlap(sided(&one, &[]), sided(&two, &[])), 0);
    }

    #[test]
    fn words_do_not_count() {
        let mut one = record(&[&["fetch"]]);
        let mut two = record(&[&["grep"]]);
        one.trigger = "deploy the site".to_owned();
        two.trigger = "deploy the site".to_owned();
        one.steps[0].verb = "deploy".to_owned();
        two.steps[0].verb = "deploy".to_owned();
        assert_eq!(overlap(sided(&one, &[]), sided(&two, &[])), 0);
    }

    #[test]
    fn order_counts_through_the_sequence_part() {
        let one = record(&[&["a"], &["b"], &["c"]]);
        let two = record(&[&["c"], &["b"], &["a"]]);
        // Same tools, so the Jaccard part is full; the LCS is 1 of 3.
        assert_eq!(
            overlap(sided(&one, &[]), sided(&two, &[])),
            u32::midpoint(333, 1000)
        );
    }

    #[test]
    fn the_trace_joins_only_when_both_have_one() {
        let one = record(&[&["a"], &["b"]]);
        let two = record(&[&["a"], &["b"]]);
        let trace = vec!["x".to_owned()];
        let other = vec!["y".to_owned()];
        assert_eq!(overlap(sided(&one, &trace), sided(&two, &[])), FULL);
        assert_eq!(
            overlap(sided(&one, &trace), sided(&two, &other)),
            (FULL + FULL) / 3
        );
    }

    #[test]
    fn the_first_unknown_tool_is_found_with_its_step() {
        let known = |tool: &str| ["fetch", "grep"].contains(&tool);
        let good = record(&[&["fetch"], &[], &[" grep ", "fetch"]]);
        assert_eq!(unknown_tool(&good, known), None);
        let bad = record(&[&["fetch"], &["grep", "gerp"], &["nope"]]);
        assert_eq!(unknown_tool(&bad, known), Some((2, "gerp")));
    }

    #[test]
    fn a_record_is_checked() {
        assert_eq!(refusal(&record(&[&["fetch"]])), None);
        assert!(refusal(&record(&[])).is_some());
        let mut bad = record(&[&["fetch"]]);
        bad.check = "  ".to_owned();
        assert!(refusal(&bad).unwrap().contains("check"));
        let mut long = record(&[&["fetch"]]);
        long.boundary = "x".repeat(MAX_FIELD_CHARS + 1);
        assert!(refusal(&long).is_some());
        let many: Vec<&[&str]> = vec![&["a"]; MAX_STEPS + 1];
        assert!(refusal(&record(&many)).is_some());
        let wide = record(&[&["a"; MAX_STEP_TOOLS + 1]]);
        assert!(refusal(&wide).unwrap().contains("tools"));
        let blank = record(&[&[" "]]);
        assert!(refusal(&blank).unwrap().contains("empty tool"));
    }

    /// One pair of the shared vectors.
    #[derive(Deserialize)]
    struct Vector {
        a: Record,
        #[serde(default)]
        a_trace: Vec<String>,
        b: Record,
        #[serde(default)]
        b_trace: Vec<String>,
        score: u32,
    }

    #[test]
    fn the_shared_vectors_hold() {
        let vectors: Vec<Vector> =
            serde_json::from_str(include_str!("../tests/fixtures/skill_overlap.json")).unwrap();
        assert!(vectors.len() >= 5);
        for (at, vector) in vectors.iter().enumerate() {
            let a = sided(&vector.a, &vector.a_trace);
            let b = sided(&vector.b, &vector.b_trace);
            assert_eq!(overlap(a, b), vector.score, "vector {at}");
            assert_eq!(overlap(b, a), vector.score, "vector {at} reversed");
        }
    }

    fn tools() -> impl Strategy<Value = Vec<Vec<String>>> {
        prop::collection::vec(
            prop::collection::vec(prop::sample::select(vec!["a", "b", "c", "d", "e"]), 0..4)
                .prop_map(|tools| tools.into_iter().map(str::to_owned).collect()),
            1..8,
        )
    }

    fn of(steps: Vec<Vec<String>>) -> Record {
        Record {
            trigger: "t".to_owned(),
            steps: steps
                .into_iter()
                .map(|tools| Step {
                    verb: "v".to_owned(),
                    tools,
                })
                .collect(),
            check: "c".to_owned(),
            boundary: "b".to_owned(),
        }
    }

    proptest! {
        #[test]
        fn the_score_is_symmetric_and_bounded(
            one in tools(),
            two in tools(),
            trace_a in prop::collection::vec("[a-e]", 0..6),
            trace_b in prop::collection::vec("[a-e]", 0..6),
        ) {
            let (one, two) = (of(one), of(two));
            let forward = overlap(sided(&one, &trace_a), sided(&two, &trace_b));
            let back = overlap(sided(&two, &trace_b), sided(&one, &trace_a));
            prop_assert_eq!(forward, back);
            prop_assert!(forward <= FULL);
        }

        #[test]
        fn clusters_partition_and_keep_every_link(
            all in prop::collection::vec(tools(), 0..7),
            link in 0u32..=FULL,
        ) {
            let records: Vec<Record> = all.into_iter().map(of).collect();
            let items: Vec<Sided<'_>> = records.iter().map(|one| sided(one, &[])).collect();
            let found = clusters(&items, link);
            let mut seen: Vec<usize> = found.iter().flatten().copied().collect();
            seen.sort_unstable();
            prop_assert_eq!(seen, (0..items.len()).collect::<Vec<_>>());
            let home = |at: usize| found.iter().position(|cluster| cluster.contains(&at));
            for i in 0..items.len() {
                for j in i + 1..items.len() {
                    if overlap(items[i], items[j]) >= link {
                        prop_assert_eq!(home(i), home(j));
                    }
                }
            }
        }

        #[test]
        fn a_record_with_a_tool_scores_full_against_itself(one in tools()) {
            let one = of(one);
            let full = if step_tools(&one).is_empty() { 0 } else { FULL };
            prop_assert_eq!(overlap(sided(&one, &[]), sided(&one, &[])), full);
        }
    }
}
