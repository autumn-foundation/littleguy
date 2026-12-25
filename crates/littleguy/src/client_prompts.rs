//! The text of the prompt answers for `lg refine` (ADR
//! `a-prompt-edit-proves-itself`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use littleguy_core::skill_gate::Check;

use crate::protocol::{PromptCaseEntry, PromptEstimate, PromptRunEntry, PromptTrialEntry};

/// The most characters of a task in a listing.
const TASK_CHARS: usize = 60;

/// The cases, the runs and the size of the next run.
#[must_use]
pub fn render_cases(
    cases: &[PromptCaseEntry],
    runs: &[PromptRunEntry],
    estimate: &PromptEstimate,
) -> String {
    let mut text = String::new();
    if cases.is_empty() {
        text.push_str("no prompt cases. Add one with `lg refine case add`\n");
    }
    for case in cases {
        let lock = if case.read_only { " (read-only)" } else { "" };
        let _ = writeln!(
            text,
            "{}\t{}\t{}{lock}\t{}\t{}",
            case.id,
            case.side,
            case.source,
            short(&case.task),
            checks(&case.checks)
        );
    }
    let _ = writeln!(
        text,
        "\n{} train and {} held-out cases. The next run makes up to {} trials{}{}",
        estimate.train,
        estimate.held_out,
        estimate.trials,
        estimate
            .mean_trial_usd_micros
            .map(|micros| format!(
                ", about ${:.2}",
                dollars(micros.saturating_mul(estimate.trials))
            ))
            .unwrap_or_default(),
        estimate
            .max_trials
            .map(|cap| format!(", capped at {cap}"))
            .unwrap_or_default(),
    );
    if let Some(blocked) = &estimate.blocked {
        let _ = writeln!(text, "it cannot start yet: {blocked}");
    }
    if estimate.measure_blocked.is_none() && estimate.measure_trials > 0 {
        let _ = writeln!(
            text,
            "a measure of your own system prompt makes {} trials",
            estimate.measure_trials
        );
    }
    if !runs.is_empty() {
        text.push_str("\nruns, newest first:\n");
    }
    for run in runs {
        let _ = writeln!(text, "{}", run_line(run));
    }
    text.trim_end().to_owned()
}

/// A case that the model drafted, to save with `lg refine case add`.
#[must_use]
pub fn render_draft(task: &str, checks: &[Check]) -> String {
    format!(
        "a draft case. Nothing is saved.\ntask: {task}\nchecks: {}",
        self::checks(checks)
    )
}

/// One run: its line, its causes, its edits, its verdicts and its trials.
#[must_use]
pub fn render_run(run: &PromptRunEntry, report: &str, trials: &[PromptTrialEntry]) -> String {
    let mut text = run_line(run);
    if let Some(version) = run.version {
        let _ = write!(
            text,
            "\nthe winner waits as overlay version {version}. Run `lg refine show {version}`, \
             then `lg refine activate {version}` to use it"
        );
    }
    let better = match (run.kind.as_str(), run.state.as_str()) {
        ("measure", "gain") => Some("your text did better"),
        ("measure", "trim") => Some("your text is shorter and broke no case"),
        _ => None,
    };
    if let Some(better) = better {
        let _ = write!(
            text,
            "\n{better}. Put it in `system` of the config to use it"
        );
    }
    let report: serde_json::Value = serde_json::from_str(report).unwrap_or_default();
    if let Some(causes) = report["hypotheses"]
        .as_array()
        .filter(|list| !list.is_empty())
    {
        text.push_str("\n\ncauses:");
        for cause in causes {
            let kind = cause["kind"].as_str().unwrap_or("?");
            let memory = if kind == "knowledge" {
                " (teach this as a memory fact)"
            } else {
                ""
            };
            let _ = write!(
                text,
                "\n- [{kind}] {}: {}{memory}",
                cause["label"].as_str().unwrap_or_default(),
                cause["cause"].as_str().unwrap_or_default()
            );
        }
    }
    // A check and a measure write no edit and screen none.
    if let Some(edits) = report["candidates"]
        .as_array()
        .filter(|list| run.kind == "optimize" && !list.is_empty())
    {
        text.push_str("\n\nedits:");
        for edit in edits {
            let mean = edit["train_mean"]
                .as_u64()
                .map_or_else(|| String::from("-"), |mean| mean.to_string());
            let passed = if edit["passed"].as_bool() == Some(true) {
                "went on"
            } else {
                "screened out"
            };
            let _ = write!(
                text,
                "\n- {}: train mean {mean}, {passed}",
                edit["arm"].as_str().unwrap_or_default()
            );
        }
    }
    if let Some(judged) = report["held_out"]
        .as_array()
        .filter(|list| !list.is_empty())
    {
        text.push_str("\n\nheld out:");
        for verdict in judged {
            let _ = write!(
                text,
                "\n- {}: {}, fixed {} and broke {} cases",
                verdict["arm"].as_str().unwrap_or_default(),
                verdict["verdict"].as_str().unwrap_or_default(),
                verdict["fixed"].as_u64().unwrap_or_default(),
                verdict["broken"].as_u64().unwrap_or_default()
            );
        }
    }
    if !trials.is_empty() {
        text.push_str("\n\ntrials (mean score of 1000):");
        let mut arms: BTreeMap<(&str, &str), (u64, u64)> = BTreeMap::new();
        for trial in trials {
            let slot = arms
                .entry((trial.side.as_str(), trial.arm.as_str()))
                .or_default();
            slot.0 += u64::from(trial.score);
            slot.1 += 1;
        }
        for ((side, arm), (sum, n)) in arms {
            let _ = write!(text, "\n- {side} {arm}: {} over {n}", sum / n.max(1));
        }
    }
    text
}

fn run_line(run: &PromptRunEntry) -> String {
    let note = run
        .note
        .as_deref()
        .map(|note| format!(": {note}"))
        .unwrap_or_default();
    format!(
        "#{} {} {} ({}){note}",
        run.id, run.kind, run.state, run.reason
    )
}

fn checks(checks: &[Check]) -> String {
    checks
        .iter()
        .map(|check| match check {
            Check::Contains(text) => format!("has \"{text}\""),
            Check::Absent(text) => format!("lacks \"{text}\""),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() <= TASK_CHARS && line.len() == text.len() {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TASK_CHARS).collect();
    format!("{cut}...")
}

#[expect(clippy::cast_precision_loss, reason = "a cost shown to two decimals")]
fn dollars(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

#[cfg(test)]
mod tests;
